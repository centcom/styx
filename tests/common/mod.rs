#![allow(dead_code)]

use std::io::{Cursor, Write};

use axum::{
    Router,
    body::{Body, Bytes},
    http::{HeaderMap, Request, StatusCode},
};
use http_body_util::BodyExt;
use styx::{
    config::Config,
    state::{App, AppState},
};
use tempfile::TempDir;
use tower::ServiceExt;
use zip::{ZipWriter, write::SimpleFileOptions};

pub const TOKEN: &str = "token";

pub struct Env {
    pub app: AppState,
    pub router: Router,
    pub dir: TempDir,
}

pub async fn env_with(tweak: impl FnOnce(&mut Config)) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display();
    let mut cfg: Config = toml::from_str(&format!(
        r#"
        base_url = "http://cdn.test/"
        [storage]
        database = "{d}/styx.db"
        blobs = "{d}/blobs"
        builds = "{d}/builds"
        packs = "{d}/packs"
        [cdn]
        default_fork = "public"
        [logging.console]
        enabled = false
        [metrics]
        enabled = false
        [forks.public]
        update_token = "{TOKEN}"
        [forks.private]
        update_token = "{TOKEN}"
        private = true
        private_users = {{ user = "pass" }}
        [forks.notoken]
        "#
    ))
    .unwrap();
    tweak(&mut cfg);
    cfg.validate().unwrap();
    let app = App::new(cfg).await.unwrap();
    styx::manifest::rebuild_all(&app).await.unwrap();
    let router = styx::api::router(app.clone());
    Env { app, router, dir }
}

pub async fn env() -> Env {
    env_with(|_| {}).await
}

pub fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        w.start_file(*name, SimpleFileOptions::default()).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Resp {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

impl Env {
    pub async fn send(&self, req: Request<Body>) -> Resp {
        let r = self.router.clone().oneshot(req).await.unwrap();
        let status = r.status();
        let headers = r.headers().clone();
        let body = r.into_body().collect().await.unwrap().to_bytes();
        Resp {
            status,
            headers,
            body,
        }
    }

    pub async fn get(&self, uri: &str) -> Resp {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    pub async fn post_auth(&self, uri: &str, body: impl Into<Body>) -> Resp {
        self.send(
            Request::post(uri)
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("content-type", "application/json")
                .body(body.into())
                .unwrap(),
        )
        .await
    }

    pub async fn upload(&self, fork: &str, version: &str, name: &str, data: Vec<u8>) -> Resp {
        self.send(
            Request::post(format!("/fork/{fork}/publish/file"))
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("robust-cdn-publish-file", name)
                .header("robust-cdn-publish-version", version)
                .body(Body::from(data))
                .unwrap(),
        )
        .await
    }

    pub async fn publish(&self, fork: &str, version: &str, client: &[(&str, &[u8])]) {
        let r = self
            .post_auth(
                &format!("/fork/{fork}/publish/start"),
                format!(r#"{{"version":"{version}","engineVersion":"250.0.0"}}"#),
            )
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
        let r = self
            .upload(fork, version, "SS14.Client.zip", make_zip(client))
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
        let server = make_zip(&[
            ("Robust.Server", b"#!/bin/sh"),
            ("Content.Server.dll", b"dll"),
        ]);
        let r = self
            .upload(fork, version, "SS14.Server_linux-x64.zip", server)
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
        let r = self
            .post_auth(
                &format!("/fork/{fork}/publish/finish"),
                format!(r#"{{"version":"{version}"}}"#),
            )
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
        styx::jobs::ingest_fork(&self.app, fork).await.unwrap();
    }

    pub async fn download(&self, uri: &str, indices: &[i32], zstd: bool) -> Resp {
        let body: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let mut b = Request::post(uri)
            .header("content-type", "application/octet-stream")
            .header("x-robust-download-protocol", "1");
        if zstd {
            b = b.header("accept-encoding", "zstd");
        }
        self.send(b.body(Body::from(body)).unwrap()).await
    }
}

pub fn decode_download(resp: &Resp, count: usize) -> (i32, Vec<Vec<u8>>) {
    let data = if resp.header("content-encoding") == Some("zstd") {
        zstd::stream::decode_all(&resp.body[..]).unwrap()
    } else {
        resp.body.to_vec()
    };
    let rd = |p: usize| i32::from_le_bytes(data[p..p + 4].try_into().unwrap());
    let flags = rd(0);
    let mut pos = 4;
    let mut files = Vec::new();
    for _ in 0..count {
        let size = rd(pos) as usize;
        pos += 4;
        let mut clen = 0;
        if flags & 1 != 0 {
            clen = rd(pos) as usize;
            pos += 4;
        }
        let n = if clen > 0 { clen } else { size };
        let blob = &data[pos..pos + n];
        pos += n;
        let file = if clen > 0 {
            zstd::bulk::decompress(blob, size).unwrap()
        } else {
            blob.to_vec()
        };
        assert_eq!(file.len(), size);
        files.push(file);
    }
    assert_eq!(pos, data.len(), "trailing bytes");
    (flags, files)
}

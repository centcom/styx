mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use common::*;
use std::sync::Arc;

const FILE: &[u8] = b"test content";

fn big() -> Vec<u8> {
    "the quick brown fox jumps over the lazy dog\n"
        .repeat(5000)
        .into_bytes()
}

fn noise(n: usize) -> Vec<u8> {
    let mut x = 0x12345678u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

async fn env_published() -> Env {
    let e = env().await;
    let big = big();
    let noise = noise(100_000);
    e.publish(
        "public",
        "1.0.0",
        &[
            ("test.txt", FILE),
            ("big.txt", &big),
            ("dir/noise.bin", &noise),
            ("dir/", b""),
        ],
    )
    .await;
    e
}

#[tokio::test]
async fn status() {
    let e = env_published().await;
    let r = e.get("/control/status").await;
    assert_eq!(r.status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(v["status"], "OK");
    assert_eq!(v["contentVersions"], 1);
}

#[tokio::test]
async fn manifest_plain_and_zstd() {
    let e = env_published().await;
    assert_eq!(
        e.get("/fork/public/version/9.9.9/manifest").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        e.get("/fork/nope/version/1.0.0/manifest").await.status,
        StatusCode::NOT_FOUND
    );

    let r = e.get("/fork/public/version/1.0.0/manifest").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("content-type"), Some("text/plain; charset=utf-8"));
    let hash = r.header("x-manifest-hash").unwrap().to_owned();
    let text = r.text();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines[0], "Robust Content Manifest 1");
    assert_eq!(lines.len(), 4);
    assert_eq!(
        lines[3],
        "8D3BD9BFD005F4179699B9212273284C6DE851AE910EEE2FD1BB0D96EDE65A3D test.txt"
    );
    assert!(lines[1].ends_with(" big.txt"));
    assert!(lines[2].ends_with(" dir/noise.bin"));
    assert_eq!(
        hex::encode_upper(styx::blob::blake2b(text.as_bytes())),
        hash
    );

    let r = e
        .send(
            Request::get("/fork/public/version/1.0.0/manifest")
                .header("accept-encoding", "gzip, zstd")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.header("content-encoding"), Some("zstd"));
    assert_eq!(
        zstd::stream::decode_all(&r.body[..]).unwrap(),
        text.as_bytes()
    );
}

#[tokio::test]
async fn download_options() {
    let e = env().await;
    let r = e
        .send(
            Request::options("/fork/public/version/1.0.0/download")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(r.header("x-robust-download-min-protocol"), Some("1"));
    assert_eq!(r.header("x-robust-download-max-protocol"), Some("1"));
}

#[tokio::test]
async fn download_validation() {
    let e = env_published().await;
    let uri = "/fork/public/version/1.0.0/download";
    let r = e
        .send(Request::post(uri).body(Body::from(vec![0u8; 4])).unwrap())
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = e
        .send(
            Request::post(uri)
                .header("content-type", "application/octet-stream")
                .header("x-robust-download-protocol", "2")
                .body(Body::from(vec![0u8; 4]))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        e.download(uri, &[3], false).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        e.download(uri, &[-1], false).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        e.download(uri, &[0, 0], false).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        e.download("/fork/public/version/2.0.0/download", &[0], false)
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let r = e.download(uri, &[], false).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(&r.body[..], &1i32.to_le_bytes());

    let r = e
        .send(
            Request::post(uri)
                .header("content-type", "application/octet-stream")
                .header("x-robust-download-protocol", "1")
                .body(Body::from(vec![0u8; 400_004]))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn download_pre_compressed() {
    let e = env_published().await;
    let r = e
        .download("/fork/public/version/1.0.0/download", &[2], true)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("content-encoding"), None);
    assert_eq!(r.header("x-robust-download-total-size"), Some("12"));
    assert_eq!(
        r.header("content-length").unwrap(),
        r.body.len().to_string()
    );
    let (flags, files) = decode_download(&r, 1);
    assert_eq!(flags, 1);
    assert_eq!(files[0], FILE);

    let r = e
        .download("/fork/public/version/1.0.0/download", &[0], false)
        .await;
    let (flags, files) = decode_download(&r, 1);
    assert_eq!(flags, 1);
    assert_eq!(files[0], big());
    let clen = i32::from_le_bytes(r.body[8..12].try_into().unwrap());
    assert!(clen > 0 && (clen as usize) < big().len());
}

#[tokio::test]
async fn download_stream_compressed() {
    let e = env_published().await;
    let r = e
        .download("/fork/public/version/1.0.0/download", &[2, 0, 1], true)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("content-encoding"), Some("zstd"));
    assert_eq!(r.header("content-length"), None);
    let (flags, files) = decode_download(&r, 3);
    assert_eq!(flags, 0);
    assert_eq!(files, vec![FILE.to_vec(), big(), noise(100_000)]);
}

#[tokio::test]
async fn download_plain() {
    let e = env_published().await;
    let r = e
        .download("/fork/public/version/1.0.0/download", &[1, 0, 2], false)
        .await;
    assert_eq!(r.header("content-encoding"), None);
    assert_eq!(
        r.header("content-length").unwrap(),
        r.body.len().to_string()
    );
    let (flags, files) = decode_download(&r, 3);
    assert_eq!(flags, 0);
    assert_eq!(files, vec![noise(100_000), big(), FILE.to_vec()]);
}

#[tokio::test]
async fn download_many_files_crosses_batches() {
    let e = env().await;
    let owned: Vec<(String, Vec<u8>)> = (0..3000)
        .map(|i| {
            (
                format!("f/{i:05}.txt"),
                format!("file number {i} ").repeat(i % 50 + 1).into_bytes(),
            )
        })
        .collect();
    let files: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    e.publish("public", "1.0.0", &files).await;

    let idx: Vec<i32> = (0..3000).rev().collect();
    for zstd in [true, false] {
        let r = e
            .download("/fork/public/version/1.0.0/download", &idx, zstd)
            .await;
        let (_, got) = decode_download(&r, idx.len());
        for (i, data) in idx.iter().zip(got) {
            assert_eq!(data, owned[*i as usize].1);
        }
    }
    let idx: Vec<i32> = (0..3000).step_by(7).collect();
    let r = e
        .download("/fork/public/version/1.0.0/download", &idx, true)
        .await;
    let (flags, got) = decode_download(&r, idx.len());
    assert_eq!(flags, 1);
    assert_eq!(got[5], owned[35].1);
}

#[tokio::test]
async fn compat_routes() {
    let e = env_published().await;
    let r = e.get("/version/1.0.0/manifest").await;
    assert_eq!(r.status, StatusCode::OK);
    let r = e.download("/version/1.0.0/download", &[2], false).await;
    assert_eq!(decode_download(&r, 1).1[0], FILE);

    let e = env_with(|c| c.cdn.default_fork = None).await;
    assert_eq!(
        e.get("/version/1.0.0/manifest").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        e.download("/version/1.0.0/download", &[0], false)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn control_update_auth() {
    let e = env().await;
    let post = |auth: Option<&str>, fork: &str| {
        let mut b = Request::post(format!("/fork/{fork}/control/update"));
        if let Some(a) = auth {
            b = b.header("authorization", a);
        }
        b.body(Body::empty()).unwrap()
    };
    assert_eq!(
        e.send(post(None, "public")).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        e.send(post(Some("Bearer wrong"), "public")).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        e.send(post(Some("Basic dG9rZW4="), "public")).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        e.send(post(Some("Bearer token"), "nope")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        e.send(post(Some("Bearer token"), "public")).await.status,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        e.send(post(Some("Bearer "), "notoken")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn private_fork_basic_auth() {
    let e = env().await;
    e.publish("private", "1.0.0", &[("a.txt", b"a")]).await;
    let get = |auth: Option<&str>, uri: &str| {
        let mut b = Request::get(uri);
        if let Some(a) = auth {
            b = b.header("authorization", format!("Basic {}", base64_encode(a)));
        }
        b.body(Body::empty()).unwrap()
    };
    for uri in [
        "/fork/private/manifest",
        "/fork/private",
        "/fork/private/version/1.0.0/file/SS14.Client.zip",
    ] {
        let r = e.send(get(None, uri)).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{uri}");
        assert!(r.header("www-authenticate").unwrap().contains("Basic"));
        assert_eq!(
            e.send(get(Some("user:wrong"), uri)).await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            e.send(get(Some("nobody:pass"), uri)).await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            e.send(get(Some("user:pass"), uri)).await.status,
            StatusCode::OK,
            "{uri}"
        );
    }
    let r = e
        .send(get(Some("user:pass"), "/fork/private/manifest"))
        .await;
    assert_eq!(r.header("content-type"), Some("application/json"));
}

fn base64_encode(s: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(s)
}

#[tokio::test]
async fn fork_manifest_json() {
    let e = env_published().await;
    assert_eq!(
        e.get("/fork/nope/manifest").await.status,
        StatusCode::NOT_FOUND
    );
    let r = e.get("/fork/public/manifest").await;
    assert_eq!(r.status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    let b = &v["builds"]["1.0.0"];
    assert_eq!(
        b["client"]["url"],
        "http://cdn.test/fork/public/version/1.0.0/file/SS14.Client.zip"
    );
    assert_eq!(b["client"]["sha256"].as_str().unwrap().len(), 64);
    assert!(b["client"].get("size").is_none());
    let srv = &b["server"]["linux-x64"];
    assert_eq!(
        srv["url"],
        "http://cdn.test/fork/public/version/1.0.0/file/SS14.Server_linux-x64.zip"
    );
    assert!(srv["size"].as_i64().unwrap() > 0);
    assert!(b["time"].as_str().unwrap().ends_with('Z'));

    let etag = r.header("etag").unwrap().to_owned();
    let r = e
        .send(
            Request::get("/fork/public/manifest")
                .header("if-none-match", etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn build_file_and_build_json() {
    let e = env_published().await;
    let r = e
        .get("/fork/public/version/1.0.0/file/SS14.Server_linux-x64.zip")
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("content-type"), Some("application/zip"));

    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(r.body.to_vec())).unwrap();
    let mut s = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("build.json").unwrap(), &mut s).unwrap();
    let bj: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(bj["fork_id"], "public");
    assert_eq!(bj["version"], "1.0.0");
    assert_eq!(bj["engine_version"], "250.0.0");
    assert_eq!(
        bj["download"],
        "http://cdn.test/fork/{FORK_ID}/version/{FORK_VERSION}/file/SS14.Client.zip"
    );
    assert_eq!(
        bj["manifest_url"],
        "http://cdn.test/fork/{FORK_ID}/version/{FORK_VERSION}/manifest"
    );
    assert!(bj["built_on_commit_id"].is_null());
    let m = e.get("/fork/public/version/1.0.0/manifest").await;
    assert_eq!(bj["manifest_hash"], m.header("x-manifest-hash").unwrap());

    let c = e
        .get("/fork/public/version/1.0.0/file/SS14.Client.zip")
        .await;
    assert_eq!(
        bj["hash"],
        hex::encode_upper(<sha2::Sha256 as sha2::Digest>::digest(&c.body))
    );

    let r = e
        .send(
            Request::get("/fork/public/version/1.0.0/file/SS14.Client.zip")
                .header("range", "bytes=0-3")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(&r.body[..], b"PK\x03\x04");

    assert_eq!(
        e.get("/fork/public/version/1.0.0/file/..%2Fstyx.db")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        e.get("/fork/public/version/2.0.0/file/SS14.Client.zip")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        e.get("/fork/public/version/1.0.0/file/nope.zip")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn build_page() {
    let e = env_published().await;
    assert_eq!(e.get("/fork/nope").await.status, StatusCode::NOT_FOUND);
    let r = e.get("/fork/public").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    let html = r.text();
    assert!(html.contains("1.0.0"));
    assert!(html.contains("Linux x64 (Intel, AMD)"));
    assert!(html.contains("/fork/public/version/1.0.0/file/SS14.Server_linux-x64.zip"));

    let e = env().await;
    assert!(
        e.get("/fork/public")
            .await
            .text()
            .contains("no server builds yet")
    );
}

#[tokio::test]
async fn publish_validation() {
    let e = env_published().await;
    let start = |v: &str| format!(r#"{{"version":"{v}","engineVersion":"1"}}"#);
    for bad in ["../x", ".hidden", "a/b", ""] {
        let r = e.post_auth("/fork/public/publish/start", start(bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = e
        .post_auth("/fork/public/publish/start", start("1.0.0"))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = e
        .post_auth("/fork/public/publish/start", r#"{"version":"2"}"#)
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    assert_eq!(
        e.upload("public", "nope", "x.zip", vec![1]).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        e.post_auth("/fork/public/publish/start", start("2.0.0"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        e.upload("public", "2.0.0", "../x.zip", vec![1])
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        e.upload("public", "2.0.0", "x.zip", vec![1]).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        e.upload("public", "2.0.0", "x.zip", vec![1]).await.status,
        StatusCode::CONFLICT
    );

    let r = e
        .post_auth("/fork/public/publish/finish", r#"{"version":"2.0.0"}"#)
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!e.app.version_dir("public", "2.0.0").exists());
    let r = e
        .post_auth("/fork/public/publish/finish", r#"{"version":"2.0.0"}"#)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    assert_eq!(
        e.post_auth("/fork/public/publish/start", start("3.0.0"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        e.upload("public", "3.0.0", "x.zip", vec![1]).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        e.post_auth("/fork/public/publish/start", start("3.0.0"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert!(!e.app.version_dir("public", "3.0.0").join("x.zip").exists());
}

#[tokio::test]
async fn one_shot_publish() {
    let e = env().await;
    let client = make_zip(&[("a.txt", b"aaa"), ("b.txt", FILE)]);
    let server = make_zip(&[("build.json", b"{}"), ("Robust.Server", b"x")]);
    let archive = make_zip(&[
        ("SS14.Client.zip", &client),
        ("SS14.Server_win-x64.zip", &server),
        ("junk.txt", b"ignored"),
    ]);

    let url = serve_archive(archive).await;
    let body = format!(r#"{{"version":"5.0.0","engineVersion":"1","archive":"{url}"}}"#);
    let r = e.post_auth("/fork/public/publish", body.clone()).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    assert_eq!(
        e.post_auth("/fork/public/publish", body).await.status,
        StatusCode::CONFLICT
    );
    styx::jobs::ingest_fork(&e.app, "public").await.unwrap();

    let dir = e.app.version_dir("public", "5.0.0");
    assert!(!dir.join("junk.txt").exists());
    let r = e
        .get("/fork/public/version/5.0.0/file/SS14.Server_win-x64.zip")
        .await;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(r.body.to_vec())).unwrap();
    assert_eq!(
        zip.file_names()
            .filter(|n| n.as_deref().ok() == Some("build.json"))
            .count(),
        1
    );
    let mut s = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("build.json").unwrap(), &mut s).unwrap();
    assert!(s.contains("\"fork_id\":\"public\""));

    let v: serde_json::Value =
        serde_json::from_slice(&e.get("/fork/public/manifest").await.body).unwrap();
    assert!(v["builds"]["5.0.0"]["server"]["win-x64"].is_object());

    let r = e
        .post_auth(
            "/fork/public/publish",
            r#"{"version":"6.0.0","engineVersion":"1","archive":""}"#,
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn publish_without_base_url_fails() {
    let e = env_with(|c| c.base_url = None).await;
    let r = e
        .post_auth(
            "/fork/public/publish/start",
            r#"{"version":"1","engineVersion":"1"}"#,
        )
        .await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn path_base() {
    let e = env_with(|c| c.path_base = Some("/cdn".into())).await;
    assert_eq!(e.get("/cdn/control/status").await.status, StatusCode::OK);
    assert_eq!(e.get("/control/status").await.status, StatusCode::OK);
}

#[tokio::test]
async fn same_version_in_two_forks() {
    let e = env().await;
    e.publish("public", "1.0.0", &[("a.txt", b"public")]).await;
    e.publish("private", "1.0.0", &[("a.txt", b"private")])
        .await;
    let r = e
        .download("/fork/private/version/1.0.0/download", &[0], false)
        .await;
    assert_eq!(decode_download(&r, 1).1[0], b"private");
    let r = e
        .download("/fork/public/version/1.0.0/download", &[0], false)
        .await;
    assert_eq!(decode_download(&r, 1).1[0], b"public");
}

#[tokio::test]
async fn prune_keeps_latest_and_gc() {
    let e = env_with(|c| {
        let f = c.forks.get_mut("public").unwrap();
        f.prune_builds_days = 1;
        f.prune_content = true;
    })
    .await;
    e.publish(
        "public",
        "1.0.0",
        &[("a.txt", b"old only"), ("s.txt", b"shared")],
    )
    .await;
    e.publish(
        "public",
        "2.0.0",
        &[("a.txt", b"new"), ("s.txt", b"shared")],
    )
    .await;
    let old = styx::db::now_ms() - 10 * 86_400_000;
    sqlx::query("UPDATE fork_version SET published_time = ?")
        .bind(old)
        .execute(&e.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE content_version SET time_added = ?")
        .bind(old)
        .execute(&e.app.db)
        .await
        .unwrap();

    assert_eq!(styx::jobs::prune_fork(&e.app, "public").await.unwrap(), 1);
    let v: serde_json::Value =
        serde_json::from_slice(&e.get("/fork/public/manifest").await.body).unwrap();
    assert!(v["builds"]["1.0.0"].is_null());
    assert!(v["builds"]["2.0.0"].is_object());
    assert!(!e.app.version_dir("public", "1.0.0").exists());

    let r = styx::jobs::gc(&e.app, false, false).await.unwrap();
    assert_eq!(r.versions, 1);
    assert_eq!(r.blobs, 1);
    assert_eq!(
        e.get("/fork/public/version/1.0.0/manifest").await.status,
        StatusCode::NOT_FOUND
    );
    let r = e
        .download("/fork/public/version/2.0.0/download", &[0, 1], false)
        .await;
    assert_eq!(
        decode_download(&r, 2).1,
        vec![b"new".to_vec(), b"shared".to_vec()]
    );
    assert_eq!(styx::verify::run(&e.app).await.unwrap(), 0);
}

#[tokio::test]
async fn reingest_is_incremental() {
    let e = env().await;
    let big = big();
    e.publish("public", "1.0.0", &[("a.txt", &big), ("b.txt", b"one")])
        .await;
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM content")
        .fetch_one(&e.app.db)
        .await
        .unwrap();
    e.publish("public", "1.0.1", &[("a.txt", &big), ("b.txt", b"two")])
        .await;
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM content")
        .fetch_one(&e.app.db)
        .await
        .unwrap();
    assert_eq!(after, before + 1);
}

fn many_files() -> Vec<(String, Vec<u8>)> {
    (0..2000)
        .map(|i| {
            let data = if i % 5 == 0 {
                noise(3000 + i)
            } else {
                format!("prototype {i} line\n")
                    .repeat(i % 300 + 1)
                    .into_bytes()
            };
            (format!("Resources/{i:05}.yml"), data)
        })
        .collect()
}

async fn env_many(tweak: impl FnOnce(&mut styx::config::Config)) -> (Env, Vec<(String, Vec<u8>)>) {
    let e = env_with(|c| {
        c.cdn.stream_pack_chunk_kb = 64;
        c.cdn.stream_pack_level = 5;
        tweak(c);
    })
    .await;
    let owned = many_files();
    let files: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    e.publish("public", "1.0.0", &files).await;
    (e, owned)
}

fn check(owned: &[(String, Vec<u8>)], idx: &[i32], got: Vec<Vec<u8>>) {
    assert_eq!(got.len(), idx.len());
    for (i, data) in idx.iter().zip(got) {
        assert_eq!(data, owned[*i as usize].1, "file {i}");
    }
}

#[tokio::test]
async fn stream_packs_full_and_partial() {
    let (e, owned) = env_many(|_| {}).await;
    let uri = "/fork/public/version/1.0.0/download";
    let all: Vec<i32> = (0..2000).collect();
    let before = e.download(uri, &all, true).await;

    styx::background::build_packs(&e.app).await.unwrap();
    let info = e
        .app
        .versions
        .get(&e.app.db, "public", "1.0.0")
        .await
        .unwrap()
        .unwrap();
    let pack = info.pack.as_ref().expect("pack built");
    assert!(pack.chunks.len() > 10);

    let r = e.download(uri, &all, true).await;
    assert_eq!(r.header("content-encoding"), Some("zstd"));
    check(&owned, &all, decode_download(&r, all.len()).1);
    assert_ne!(r.body, before.body);

    let mixed: Vec<i32> = (0..2000)
        .filter(|i| i % 97 != 3)
        .chain([3, 100])
        .filter({
            let mut seen = std::collections::HashSet::new();
            move |i| seen.insert(*i)
        })
        .collect();
    let r = e.download(uri, &mixed, true).await;
    check(&owned, &mixed, decode_download(&r, mixed.len()).1);

    let rev: Vec<i32> = (0..2000).rev().collect();
    let r = e.download(uri, &rev, true).await;
    check(&owned, &rev, decode_download(&r, rev.len()).1);

    let r = e.download(uri, &all, false).await;
    assert_eq!(r.header("content-encoding"), None);
    check(&owned, &all, decode_download(&r, all.len()).1);
}

#[tokio::test]
async fn packs_keep_only_latest_versions() {
    let e = env_with(|c| c.cdn.stream_pack_versions = 1).await;
    e.publish("public", "1.0.0", &[("a.txt", b"one")]).await;
    styx::background::build_packs(&e.app).await.unwrap();
    e.publish("public", "2.0.0", &[("a.txt", b"two")]).await;
    sqlx::query(
        "UPDATE content_version SET time_added = time_added + 1000 WHERE version = '2.0.0'",
    )
    .execute(&e.app.db)
    .await
    .unwrap();
    styx::background::build_packs(&e.app).await.unwrap();
    let packs: Vec<String> = sqlx::query_scalar(
        "SELECT cv.version FROM stream_pack sp JOIN content_version cv ON cv.id = sp.version_id",
    )
    .fetch_all(&e.app.db)
    .await
    .unwrap();
    assert_eq!(packs, vec!["2.0.0".to_string()]);
    assert_eq!(
        std::fs::read_dir(&e.app.cfg.storage.packs).unwrap().count(),
        1
    );
}

#[tokio::test]
async fn fast_ingest_then_recompress_is_safe_for_inflight() {
    let (e, owned) = env_many(|c| c.cdn.blob_compress_level = 9).await;
    let levels: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT level FROM content")
        .fetch_all(&e.app.db)
        .await
        .unwrap();
    assert_eq!(levels, vec![3]);

    let old = e
        .app
        .versions
        .get(&e.app.db, "public", "1.0.0")
        .await
        .unwrap()
        .unwrap();
    let n = styx::background::recompress(&e.app).await.unwrap();
    assert!(n > 1000);
    let (lvl, var): (i64, i64) = sqlx::query_as("SELECT MIN(level), MIN(variant) FROM content")
        .fetch_one(&e.app.db)
        .await
        .unwrap();
    assert_eq!((lvl, var), (9, 1));
    assert_eq!(styx::background::recompress(&e.app).await.unwrap(), 0);

    let all: Arc<[u32]> = (0..2000u32).collect();
    let s = styx::download::stream(
        e.app.blobs.clone(),
        old.entries.clone(),
        all.clone(),
        styx::download::Mode::PreCompressed,
        None,
    );
    futures::pin_mut!(s);
    let mut body = Vec::new();
    while let Some(b) = futures::StreamExt::next(&mut s).await {
        body.extend_from_slice(&b.unwrap());
    }
    let resp = Resp {
        status: StatusCode::OK,
        headers: Default::default(),
        body: body.into(),
    };
    let idx: Vec<i32> = (0..2000).collect();
    check(&owned, &idx, decode_download(&resp, 2000).1);

    let r = e
        .download("/fork/public/version/1.0.0/download", &[0, 1, 2], false)
        .await;
    check(&owned, &[0, 1, 2], decode_download(&r, 3).1);
    assert_eq!(styx::verify::run(&e.app).await.unwrap(), 0);
}

async fn serve_archive(archive: Vec<u8>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = axum::Router::new().route(
        "/artifact.zip",
        axum::routing::get(move || {
            let a = archive.clone();
            async move { a }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, srv).await.unwrap() });
    format!("http://{addr}/artifact.zip")
}

async fn builds(e: &Env) -> serde_json::Value {
    let v: serde_json::Value =
        serde_json::from_slice(&e.get("/fork/public/manifest").await.body).unwrap();
    v["builds"].clone()
}

async fn prune_version(e: &Env, version: &str) {
    sqlx::query("UPDATE fork_version SET published_time = 0 WHERE name = ?")
        .bind(version)
        .execute(&e.app.db)
        .await
        .unwrap();
    assert_eq!(styx::jobs::prune_fork(&e.app, "public").await.unwrap(), 1);
}

#[tokio::test]
async fn republishing_a_pruned_version_shows_up() {
    let e = env_with(|c| c.forks.get_mut("public").unwrap().prune_builds_days = 1).await;
    e.publish("public", "1.0.0", &[("a.txt", b"one")]).await;
    e.publish("public", "2.0.0", &[("a.txt", b"two")]).await;
    prune_version(&e, "1.0.0").await;
    assert!(builds(&e).await["1.0.0"].is_null());

    e.publish("public", "1.0.0", &[("a.txt", b"one")]).await;
    assert!(builds(&e).await["1.0.0"].is_object());
}

#[tokio::test]
async fn republishing_with_other_content_serves_the_new_content() {
    let e = env_with(|c| c.forks.get_mut("public").unwrap().prune_builds_days = 1).await;
    e.publish("public", "1.0.0", &[("a.txt", b"old")]).await;
    e.publish("public", "2.0.0", &[("a.txt", b"two")]).await;
    prune_version(&e, "1.0.0").await;

    e.publish("public", "1.0.0", &[("a.txt", b"new")]).await;
    assert!(builds(&e).await["1.0.0"].is_object());
    let r = e
        .download("/fork/public/version/1.0.0/download", &[0], false)
        .await;
    assert_eq!(decode_download(&r, 1).1, vec![b"new".to_vec()]);
}

#[tokio::test]
async fn one_shot_retry_after_leftovers_were_ingested_shows_up() {
    let e = env().await;
    let client = make_zip(&[("a.txt", b"aaa")]);
    let dir = e.app.version_dir("public", "3.0.0");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SS14.Client.zip"), &client).unwrap();
    assert_eq!(styx::jobs::ingest_fork(&e.app, "public").await.unwrap(), 1);

    let url = serve_archive(make_zip(&[("SS14.Client.zip", &client)])).await;
    let r = e
        .post_auth(
            "/fork/public/publish",
            format!(r#"{{"version":"3.0.0","engineVersion":"1","archive":"{url}"}}"#),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    styx::jobs::ingest_fork(&e.app, "public").await.unwrap();
    assert!(builds(&e).await["3.0.0"].is_object());
}

#[tokio::test]
async fn a_version_being_published_is_left_alone() {
    let e = env().await;
    let r = e
        .post_auth(
            "/fork/public/publish/start",
            r#"{"version":"4.0.0","engineVersion":"1"}"#,
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let guard = e.app.lock_publish("public", "4.0.0").unwrap();

    for (uri, body) in [
        (
            "/fork/public/publish/start",
            r#"{"version":"4.0.0","engineVersion":"1"}"#,
        ),
        ("/fork/public/publish/finish", r#"{"version":"4.0.0"}"#),
        (
            "/fork/public/publish",
            r#"{"version":"4.0.0","engineVersion":"1","archive":"http://127.0.0.1:1/x.zip"}"#,
        ),
    ] {
        assert_eq!(
            e.post_auth(uri, body).await.status,
            StatusCode::CONFLICT,
            "{uri}"
        );
    }

    sqlx::query("UPDATE publish_in_progress SET start_time = 0")
        .execute(&e.app.db)
        .await
        .unwrap();
    styx::jobs::delete_timed_out_publishes(&e.app)
        .await
        .unwrap();
    assert!(e.app.version_dir("public", "4.0.0").exists());
    drop(guard);
    styx::jobs::delete_timed_out_publishes(&e.app)
        .await
        .unwrap();
    assert!(!e.app.version_dir("public", "4.0.0").exists());
}

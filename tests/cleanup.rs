mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::*;

fn big(word: &str) -> Vec<u8> {
    format!("{word} the quick brown fox jumps over the lazy dog\n")
        .repeat(5000)
        .into_bytes()
}

async fn read_all(e: &Env, entries: Arc<[styx::download::EntryMeta]>) -> Vec<Vec<u8>> {
    let n = entries.len();
    let all: Arc<[u32]> = (0..n as u32).collect();
    let s = styx::download::stream(
        e.app.blobs.clone(),
        entries,
        all,
        styx::download::Mode::Plain,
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
    decode_download(&resp, n).1
}

#[tokio::test]
async fn daily_gc_spares_downloads_in_flight() {
    let e = env_with(|c| {
        let f = c.forks.get_mut("public").unwrap();
        f.prune_builds_days = 1;
        f.prune_content = true;
    })
    .await;
    let old = big("old");
    e.publish("public", "1.0.0", &[("a.txt", &old)]).await;
    e.publish("public", "2.0.0", &[("a.txt", &big("new"))])
        .await;
    for sql in [
        "UPDATE fork_version SET published_time = 0 WHERE name = '1.0.0'",
        "UPDATE content_version SET time_added = 0 WHERE version = '1.0.0'",
    ] {
        sqlx::query(sql).execute(&e.app.db).await.unwrap();
    }
    let inflight = e
        .app
        .versions
        .get(&e.app.db, "public", "1.0.0")
        .await
        .unwrap()
        .unwrap();

    styx::jobs::prune_all(&e.app).await.unwrap();
    assert_eq!(
        e.get("/fork/public/version/1.0.0/manifest").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(read_all(&e, inflight.entries.clone()).await, vec![old]);
}

#[tokio::test]
async fn old_blob_variants_are_swept_on_start() {
    let e = env().await;
    let data = big("a");
    e.publish("public", "1.0.0", &[("a.txt", &data)]).await;
    let h = styx::blob::blake2b(&data);
    assert!(e.app.blobs.exists(&h, 0));
    assert!(styx::background::recompress(&e.app).await.unwrap() > 0);
    assert!(e.app.blobs.exists(&h, 0) && e.app.blobs.exists(&h, 1));

    let tmp = e.app.blobs.path(&h, 0).with_file_name(".leftover.1.2.tmp");
    std::fs::write(&tmp, b"half written").unwrap();

    assert_eq!(
        styx::background::sweep_stale_blobs(&e.app).await.unwrap(),
        2
    );
    assert!(!e.app.blobs.exists(&h, 0));
    assert!(!tmp.exists());
    let r = e
        .download("/fork/public/version/1.0.0/download", &[0], false)
        .await;
    assert_eq!(decode_download(&r, 1).1, vec![data]);
    assert_eq!(styx::verify::run(&e.app).await.unwrap(), 0);
}

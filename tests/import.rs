mod common;

use axum::http::StatusCode;
use common::*;

fn big() -> Vec<u8> {
    "the quick brown fox jumps over the lazy dog\n"
        .repeat(5000)
        .into_bytes()
}

async fn robust_content_db(path: &std::path::Path, version: &str, files: &[(&str, &[u8])]) {
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true);
    let db = sqlx::SqlitePool::connect_with(opts).await.unwrap();
    for sql in [
        "CREATE TABLE Fork (Id INTEGER PRIMARY KEY, Name TEXT)",
        "CREATE TABLE Content (Id INTEGER PRIMARY KEY, Hash BLOB, Size INTEGER, Compression INTEGER, Data BLOB)",
        "CREATE TABLE ContentVersion (Id INTEGER PRIMARY KEY, ForkId INTEGER, Version TEXT, TimeAdded TEXT, \
         ManifestHash BLOB, ManifestData BLOB, CountDistinctBlobs INTEGER)",
        "CREATE TABLE ContentManifestEntry (VersionId INTEGER, ManifestIdx INTEGER, ContentId INTEGER)",
        "INSERT INTO Fork VALUES (1, 'public')",
    ] {
        sqlx::query(sql).execute(&db).await.unwrap();
    }
    let hashes: Vec<_> = files.iter().map(|(_, d)| styx::blob::blake2b(d)).collect();
    let manifest =
        styx::ingest::manifest_text(files.iter().zip(&hashes).map(|((n, _), h)| (*n, h)));
    sqlx::query("INSERT INTO ContentVersion VALUES (1, 1, ?, '2026-01-01T00:00:00', ?, ?, ?)")
        .bind(version)
        .bind(&styx::blob::blake2b(&manifest)[..])
        .bind(zstd::bulk::compress(&manifest, 3).unwrap())
        .bind(files.len() as i64)
        .execute(&db)
        .await
        .unwrap();
    for (i, ((_, data), hash)) in files.iter().zip(&hashes).enumerate() {
        sqlx::query("INSERT INTO Content VALUES (?, ?, ?, 0, ?)")
            .bind(i as i64 + 1)
            .bind(&hash[..])
            .bind(data.len() as i64)
            .bind(*data)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO ContentManifestEntry VALUES (1, ?, ?)")
            .bind(i as i64)
            .bind(i as i64 + 1)
            .execute(&db)
            .await
            .unwrap();
    }
    db.close().await;
}

#[tokio::test]
async fn importing_blobs_styx_already_recompressed_keeps_them_intact() {
    let e = env().await;
    let big = big();
    e.publish("public", "1.0.0", &[("big.txt", &big)]).await;
    assert!(styx::background::recompress(&e.app).await.unwrap() > 0);

    let src = e.dir.path().join("content.db");
    robust_content_db(&src, "0.9.0", &[("big.txt", &big), ("new.txt", b"new")]).await;
    styx::import::run(&e.app, Some(&src), None).await.unwrap();

    for (uri, n, want) in [
        ("/fork/public/version/1.0.0/download", 1, vec![big.clone()]),
        (
            "/fork/public/version/0.9.0/download",
            2,
            vec![big.clone(), b"new".to_vec()],
        ),
    ] {
        let idx: Vec<i32> = (0..n).collect();
        for zstd in [false, true] {
            let r = e.download(uri, &idx, zstd).await;
            assert_eq!(r.status, StatusCode::OK, "{uri}");
            assert_eq!(decode_download(&r, n as usize).1, want, "{uri}");
        }
    }
    assert_eq!(styx::verify::run(&e.app).await.unwrap(), 0);
}

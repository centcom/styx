#[tokio::test]
async fn a_database_from_a_newer_styx_still_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("styx.db");
    let db = styx::db::connect(&path).await.unwrap();
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (99990101000000, 'from the future', 1, x'00', 0)",
    )
    .execute(&db)
    .await
    .unwrap();
    db.close().await;

    styx::db::connect(&path).await.unwrap();
}

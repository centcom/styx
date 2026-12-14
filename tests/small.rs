mod common;

use axum::http::StatusCode;
use common::*;

#[tokio::test]
async fn content_of_a_fork_not_in_the_config_is_not_served() {
    let e = env().await;
    e.publish("public", "1.0.0", &[("a.txt", b"a")]).await;
    sqlx::query("INSERT INTO fork (name) VALUES ('ghost')")
        .execute(&e.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE content_version SET fork_id = (SELECT id FROM fork WHERE name = 'ghost')")
        .execute(&e.app.db)
        .await
        .unwrap();

    assert_eq!(
        e.get("/fork/ghost/version/1.0.0/manifest").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        e.download("/fork/ghost/version/1.0.0/download", &[0], false)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

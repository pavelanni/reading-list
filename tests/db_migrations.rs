//! Both migrators (app and tg-oauth) run on one database.

use reading_list::db::Db;

#[tokio::test]
async fn in_memory_db_has_oauth_tables() {
    let db = Db::in_memory().await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM oauth_grant")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 0);
    // The app's own tables are still there.
    sqlx::query("SELECT count(*) FROM article")
        .fetch_one(db.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn oauth_store_shares_the_pool() {
    let db = Db::in_memory().await.unwrap();
    let _store: tg_oauth::store::SqliteStore = db.oauth_store();
}

//! The store for keys only Tivio uses (migration 28).

mod common;

use sqlx::PgPool;
use tivio::tivio_keys::{self, KeyState};

const KEY: [u8; 32] = common::SECRET_KEY;
async fn set(pool: &PgPool, secret: &[u8; 32], name: &str, value: Option<&str>) {
    let mut conn = pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, secret, name, value)
        .await
        .unwrap();
}

#[tokio::test]
async fn set_get_roundtrip() {
    let Some(url) = common::db_url("set_get_roundtrip") else {
        return;
    };
    let pool = common::pool(&url).await;
    assert_eq!(
        tivio_keys::get(&pool, &KEY, "tvdb_unset").await.unwrap(),
        KeyState::Missing
    );
    set(
        &pool,
        &KEY,
        "tvdb_t_set_get_roundtrip",
        Some("  abc-123 \n"),
    )
    .await;
    assert_eq!(
        tivio_keys::get(&pool, &KEY, "tvdb_t_set_get_roundtrip")
            .await
            .unwrap(),
        KeyState::Present("abc-123".into())
    );
    let plain: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tivio.tivio_keys WHERE name = $1 AND position('abc-123'::bytea in sealed) > 0",
    )
    .bind("tvdb_t_set_get_roundtrip")
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(plain, 0, "the value must not be stored in plain text");
    set(&pool, &KEY, "tvdb_t_set_get_roundtrip", None).await;
}

#[tokio::test]
async fn delete_with_none() {
    let Some(url) = common::db_url("delete_with_none") else {
        return;
    };
    let pool = common::pool(&url).await;
    set(&pool, &KEY, "tvdb_t_delete_with_none", Some("x")).await;
    set(&pool, &KEY, "tvdb_t_delete_with_none", None).await;
    assert_eq!(
        tivio_keys::get(&pool, &KEY, "tvdb_t_delete_with_none")
            .await
            .unwrap(),
        KeyState::Missing
    );
    set(&pool, &KEY, "tvdb_t_delete_with_none", Some("x")).await;
    set(&pool, &KEY, "tvdb_t_delete_with_none", Some("   ")).await;
    assert_eq!(
        tivio_keys::get(&pool, &KEY, "tvdb_t_delete_with_none")
            .await
            .unwrap(),
        KeyState::Missing
    );
}

#[tokio::test]
async fn other_secret_is_unreadable() {
    let Some(url) = common::db_url("other_secret_is_unreadable") else {
        return;
    };
    let pool = common::pool(&url).await;
    set(
        &pool,
        &KEY,
        "tvdb_t_other_secret_is_unreadable",
        Some("secret-value"),
    )
    .await;
    assert_eq!(
        tivio_keys::get(&pool, &[9u8; 32], "tvdb_t_other_secret_is_unreadable")
            .await
            .unwrap(),
        KeyState::Unreadable
    );
    set(&pool, &KEY, "tvdb_t_other_secret_is_unreadable", None).await;
}

//! Tivio's own switches set by Root (migration 30): `tivio.tivio_settings`
//! (name → JSON value). They are never handed out to profiles or apps; a
//! missing row is the switch's default.

use sqlx::{PgConnection, PgPool};

/// The add-on serves its episode lists (`meta`, [`crate::series_meta`]).
/// Default off: an app that does not know the fixed episode ids yet would
/// otherwise switch to Tivio's lists on deploy. Root turns it on on the
/// Integrationen page once the apps are updated.
pub const SERVE_SERIES_META: &str = "serve_series_meta";

/// Whether the switch `name` is on; `false` without a row, for a value
/// that is no boolean and when the database cannot be read (logged).
pub async fn enabled(db: &PgPool, name: &str) -> bool {
    let value: Result<Option<serde_json::Value>, sqlx::Error> =
        sqlx::query_scalar("SELECT value FROM tivio.tivio_settings WHERE name = $1")
            .bind(name)
            .fetch_optional(db)
            .await;
    match value {
        Ok(value) => value.and_then(|v| v.as_bool()).unwrap_or(false),
        Err(_) => {
            tracing::warn!(error = "database", "Tivio-Einstellung nicht lesbar");
            false
        }
    }
}

/// Sets the switch `name`, in the caller's transaction or connection.
pub async fn set_in(conn: &mut PgConnection, name: &str, on: bool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO tivio.tivio_settings (name, value) VALUES ($1, $2)
         ON CONFLICT (name) DO UPDATE SET value = excluded.value, updated_at = now()",
    )
    .bind(name)
    .bind(serde_json::Value::Bool(on))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

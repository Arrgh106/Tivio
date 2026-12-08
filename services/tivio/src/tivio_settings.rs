//! Tivio's own switches set by Root (migration 30): `tivio.tivio_settings`
//! (name → JSON value). They are never handed out to profiles or apps; a
//! missing row is the switch's default.

use sqlx::{PgConnection, PgPool};

/// The add-on serves its episode lists (`meta`, [`crate::series_meta`]).
/// Default off: an app that does not know the fixed episode ids yet would
/// otherwise switch to Tivio's lists on deploy. Root turns it on on the
/// Integrationen page once the apps are updated.
///
/// Since Teil C the switch covers movies and series ("Infos liefern"), and
/// with it the add-on also serves its catalogs, search and collections
/// (they need the infos; their own switch is gone, migration 36).
///
/// While it is on, the apps get Tivio's add-on only ("Nur das
/// Tivio-Add-on", migrations 35 and 36: `tivio.only_tivio_addon()` hides
/// every other add-on row from them and ignores their add-on writes; the
/// manifest says so in `behaviorHints.tivio.only_tivio`).
pub const SERVE_SERIES_META: &str = "serve_series_meta";

/// The add-on serves subtitles ([`crate::subtitles`]); independent of the
/// other switches.
pub const SERVE_SUBTITLES: &str = "serve_subtitles";

/// The languages of the subtitles (JSON array of ISO 639-1 codes, see
/// [`subtitle_languages`]).
pub const SUBTITLE_LANGUAGES: &str = "subtitle_languages";

/// The server's country (ISO 3166-1, `DE`), see [`crate::locale`].
pub const COUNTRY: &str = "country";

/// The server's content language (TMDB's `xx-XX`, `de-DE`), see
/// [`crate::locale`].
pub const CONTENT_LANGUAGE: &str = "content_language";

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

/// The subtitle languages Root chose (ISO 639-1, in the order stored);
/// `de` and `en` without a row or with a value that is no list, none when
/// Root chose none, and `de` and `en` when the database cannot be read
/// (logged).
pub async fn subtitle_languages(db: &PgPool) -> Vec<String> {
    let value: Result<Option<serde_json::Value>, sqlx::Error> =
        sqlx::query_scalar("SELECT value FROM tivio.tivio_settings WHERE name = $1")
            .bind(SUBTITLE_LANGUAGES)
            .fetch_optional(db)
            .await;
    let default = || vec!["de".to_owned(), "en".to_owned()];
    match value {
        Ok(Some(serde_json::Value::Array(items))) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        Ok(_) => default(),
        Err(_) => {
            tracing::warn!(error = "database", "Tivio-Einstellung nicht lesbar");
            default()
        }
    }
}

/// Stores the subtitle languages, in the caller's transaction or connection.
pub async fn set_subtitle_languages_in(
    conn: &mut PgConnection,
    languages: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO tivio.tivio_settings (name, value) VALUES ($1, $2)
         ON CONFLICT (name) DO UPDATE SET value = excluded.value, updated_at = now()",
    )
    .bind(SUBTITLE_LANGUAGES)
    .bind(serde_json::json!(languages))
    .execute(conn)
    .await?;
    Ok(())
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

/// The texts stored under `names` (a value that is no text is left out).
pub async fn texts(db: &PgPool, names: &[&str]) -> Result<Vec<(String, String)>, sqlx::Error> {
    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT name, value FROM tivio.tivio_settings WHERE name = ANY($1)")
            .bind(names)
            .fetch_all(db)
            .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(name, value)| value.as_str().map(|v| (name, v.to_owned())))
        .collect())
}

/// Stores the text `value` under `name`, in the caller's transaction or
/// connection.
pub async fn set_text_in(
    conn: &mut PgConnection,
    name: &str,
    value: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO tivio.tivio_settings (name, value) VALUES ($1, $2)
         ON CONFLICT (name) DO UPDATE SET value = excluded.value, updated_at = now()",
    )
    .bind(name)
    .bind(serde_json::Value::String(value.to_owned()))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

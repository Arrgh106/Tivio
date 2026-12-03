//! The language of the request entry and its clips: the profile's TMDB
//! language (as the apps sync it), else the device's `Accept-Language`,
//! else English.

use axum::http::{HeaderMap, header};
use serde_json::Value;
use sqlx::PgPool;

use crate::db::ProfileRef;
use crate::i18n::Lang;

/// The language for a request entry of `profile` asked with `headers`.
pub async fn entry_lang(db: &PgPool, profile: ProfileRef, headers: &HeaderMap) -> Lang {
    let stored = match profile_language(db, profile).await {
        Ok(language) => language,
        Err(_) => {
            tracing::warn!(error = "database", "Anfrage: Profilsprache nicht lesbar");
            None
        }
    };
    let accept = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok());
    pick(stored, accept)
}

/// The TMDB language of the profile's settings (mobile before TV), via
/// `tivio.profile_tmdb_language_settings` (migration 25).
async fn profile_language(db: &PgPool, profile: ProfileRef) -> sqlx::Result<Option<&'static str>> {
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT platform, settings FROM tivio.profile_tmdb_language_settings($1, $2)",
    )
    .bind(profile.user_id)
    .bind(i32::from(profile.profile_index))
    .fetch_all(db)
    .await?;
    let blob = |platform: &str| {
        rows.iter()
            .find(|(p, _)| p == platform)
            .map(|(_, settings)| settings)
    };
    Ok(crate::web::sync_data::stored_language(
        blob("mobile"),
        blob("tv"),
    ))
}

/// German or English by the profile's language, else by the device's,
/// else English.
fn pick(profile: Option<&str>, accept: Option<&str>) -> Lang {
    profile
        .and_then(Lang::accepted)
        .or_else(|| accept.and_then(Lang::accepted))
        .unwrap_or(Lang::En)
}

/// The code a request link carries.
pub fn lang_code(lang: Lang) -> &'static str {
    match lang {
        Lang::De => "de",
        Lang::En => "en",
    }
}

/// TMDB's `language` for the entry's language (title names).
pub fn tmdb_code(lang: Lang) -> &'static str {
    match lang {
        Lang::De => "de-DE",
        Lang::En => "en-US",
    }
}

/// The language of a code from [`lang_code`]; English for anything else.
pub fn lang_from_code(code: &str) -> Lang {
    match code {
        "de" => Lang::De,
        _ => Lang::En,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_language_first_then_device_then_english() {
        assert_eq!(pick(Some("de-DE"), None), Lang::De);
        assert_eq!(pick(Some("de-DE"), Some("en")), Lang::De);
        assert_eq!(pick(Some("en-US"), Some("de")), Lang::En);
        assert_eq!(pick(Some("fr-FR"), Some("de-DE,en;q=0.5")), Lang::De);
        assert_eq!(pick(None, Some("fr")), Lang::En);
        assert_eq!(pick(None, None), Lang::En);
    }

    #[test]
    fn codes() {
        assert_eq!(lang_code(Lang::De), "de");
        assert_eq!(lang_code(Lang::En), "en");
        assert_eq!(lang_from_code("de"), Lang::De);
        assert_eq!(lang_from_code("en"), Lang::En);
        assert_eq!(lang_from_code("xx"), Lang::En);
    }
}

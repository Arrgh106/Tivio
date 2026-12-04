//! Root's standards in the database (migration 27):
//! `tivio.integration_standards` (setting id → value) and
//! `tivio.integration_standard_keys` (provider → key sealed with the AAD
//! `integration_key:{provider}` and its [`key_hash`]). A setting or key
//! without a row is "nicht festgelegt".

use std::collections::BTreeMap;

use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use super::decide::{self, KeyStandard, Standards, key_hash};
use crate::crypto;
use crate::db::Error;
use crate::settings_schema::{self as schema, Platform, services};

fn key_aad(provider: &str) -> String {
    format!("integration_key:{provider}")
}

/// The credential field of the integration key of `provider` (`api_key`,
/// `client_id`), as the dashboard writes it (mobile's definition, else
/// TV's); `None` for a provider without a key on the integrations page.
pub fn key_field(provider: &str) -> Option<&'static str> {
    services::keys()
        .find(|k| k.provider == provider)
        .and_then(|k| {
            k.credential(Platform::Mobile)
                .or_else(|| k.credential(Platform::Tv))
        })
        .map(|c| c.field.as_str())
}

/// The standards Root has set. A key that does not open with `secret`
/// (changed `TIVIO_SECRET_KEY`) comes with `plain: None`; a provider that
/// is no longer a key of the page is left out.
pub async fn load(db: &PgPool, secret: &[u8; 32]) -> Result<Standards, Error> {
    let values: Vec<(String, Value)> =
        sqlx::query_as("SELECT setting_id, value FROM tivio.integration_standards")
            .fetch_all(db)
            .await?;
    let rows: Vec<(String, Vec<u8>, String)> =
        sqlx::query_as("SELECT provider, sealed, key_hash FROM tivio.integration_standard_keys")
            .fetch_all(db)
            .await?;
    let mut keys = BTreeMap::new();
    for (provider, sealed, hash) in rows {
        let Some(field) = key_field(&provider) else {
            continue;
        };
        let plain = crypto::open(secret, &key_aad(&provider), &sealed)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok());
        keys.insert(
            provider.clone(),
            KeyStandard {
                provider,
                field: field.to_owned(),
                plain,
                hash,
            },
        );
    }
    Ok(Standards {
        values: values.into_iter().collect(),
        keys,
    })
}

/// Root's standard TMDB key, `None` without one or when it does not open
/// with `secret` (changed `TIVIO_SECRET_KEY`). One row is read, nothing
/// else is opened.
pub async fn tmdb_key(db: &PgPool, secret: &[u8; 32]) -> Result<Option<String>, Error> {
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT sealed FROM tivio.integration_standard_keys WHERE provider = 'tmdb'",
    )
    .fetch_optional(db)
    .await?;
    Ok(sealed.and_then(|sealed| {
        crypto::open(secret, &key_aad("tmdb"), &sealed)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|key| !key.trim().is_empty())
    }))
}

/// Sets (`Some`, a value in the form of [`services::ServiceSetting::shown_field`])
/// or unsets (`None`: "nicht festgelegt") standards of the integrations
/// section, all or none. Unsetting resets nothing already distributed.
pub async fn save_values(db: &PgPool, changes: &[(String, Option<Value>)]) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    save_values_in(&mut tx, changes).await?;
    tx.commit().await?;
    Ok(())
}

/// [`save_values`] on `conn`, in the caller's transaction (with the keys
/// and the audit entry of the same save).
pub async fn save_values_in(
    conn: &mut PgConnection,
    changes: &[(String, Option<Value>)],
) -> Result<(), Error> {
    if changes.iter().any(|(id, value)| {
        decide::integration_setting(id).is_none() || matches!(value, Some(Value::Null))
    }) {
        return Err(Error::Invalid("Integrations-Einstellung"));
    }
    for (id, value) in changes {
        match value {
            Some(value) => {
                sqlx::query(
                    "INSERT INTO tivio.integration_standards (setting_id, value)
                     VALUES ($1, $2)
                     ON CONFLICT (setting_id)
                     DO UPDATE SET value = excluded.value, updated_at = now()
                     WHERE tivio.integration_standards.value IS DISTINCT FROM excluded.value",
                )
                .bind(id)
                .bind(value)
                .execute(&mut *conn)
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM tivio.integration_standards WHERE setting_id = $1")
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
            }
        }
    }
    Ok(())
}

/// Sets (`Some`, trimmed; sealed, never stored in plain text) or removes
/// (`None`) the standard key of `provider`; `field` must be its
/// credential field ([`key_field`]). Removing deletes the key at the
/// next reconciliation from every profile that still has it unchanged.
pub async fn save_key(
    db: &PgPool,
    secret: &[u8; 32],
    provider: &str,
    field: &str,
    key: Option<&str>,
) -> Result<(), Error> {
    let mut conn = db.acquire().await?;
    save_key_in(&mut conn, secret, provider, field, key).await
}

/// [`save_key`] on `conn`, e.g. in the caller's transaction.
pub async fn save_key_in(
    conn: &mut PgConnection,
    secret: &[u8; 32],
    provider: &str,
    field: &str,
    key: Option<&str>,
) -> Result<(), Error> {
    if key_field(provider) != Some(field) {
        return Err(Error::Invalid("Integrations-Schlüssel"));
    }
    match key {
        Some(key) => {
            let Ok(Some(plain)) = schema::parse_credential(key) else {
                return Err(Error::Invalid("Schlüssel"));
            };
            let sealed = crypto::seal(secret, &key_aad(provider), plain.as_bytes());
            sqlx::query(
                "INSERT INTO tivio.integration_standard_keys (provider, sealed, key_hash)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (provider)
                 DO UPDATE SET sealed = excluded.sealed, key_hash = excluded.key_hash,
                               updated_at = now()",
            )
            .bind(provider)
            .bind(&sealed)
            .bind(key_hash(&plain))
            .execute(&mut *conn)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM tivio.integration_standard_keys WHERE provider = $1")
                .bind(provider)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

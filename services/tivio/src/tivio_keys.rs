//! Keys only Tivio uses itself (migration 28), e.g. the TVDB API key and
//! PIN: `tivio.tivio_keys` (name → value sealed with the AAD
//! `tivio_key:{name}`). They are never distributed to profiles or apps.

use sqlx::{PgConnection, PgPool};

use crate::crypto;
use crate::db::Error;

/// TVDB's API key ([`crate::tvdb`]).
pub const TVDB_APIKEY: &str = "tvdb_apikey";
/// TVDB's subscriber PIN (optional).
pub const TVDB_PIN: &str = "tvdb_pin";

/// The Trakt client id (public API key) for reading lists
/// ([`crate::lists`]).
pub const TRAKT_CLIENT_ID: &str = "trakt_client_id";

/// What the store holds for a key.
#[derive(PartialEq, Eq)]
pub enum KeyState {
    /// No row.
    Missing,
    /// A row that does not open with the server secret (changed
    /// `TIVIO_SECRET_KEY`) or is not text.
    Unreadable,
    Present(String),
}

/// Never prints the value: it is a secret (API key or PIN).
impl std::fmt::Debug for KeyState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "Missing",
            Self::Unreadable => "Unreadable",
            Self::Present(_) => "Present(***)",
        })
    }
}

fn aad(name: &str) -> String {
    format!("tivio_key:{name}")
}

/// The state of the key `name`.
pub async fn get(db: &PgPool, secret: &[u8; 32], name: &str) -> Result<KeyState, Error> {
    let sealed: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT sealed FROM tivio.tivio_keys WHERE name = $1")
            .bind(name)
            .fetch_optional(db)
            .await?;
    Ok(match sealed {
        None => KeyState::Missing,
        Some(sealed) => crypto::open(secret, &aad(name), &sealed)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map_or(KeyState::Unreadable, KeyState::Present),
    })
}

/// Sets (`Some`, trimmed; sealed) or removes (`None`, or an empty value) the
/// key `name`, in the caller's transaction or connection. The name must be
/// lower-case letters, digits and underscores.
pub async fn set_in(
    conn: &mut PgConnection,
    secret: &[u8; 32],
    name: &str,
    value: Option<&str>,
) -> Result<(), Error> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(Error::Invalid("Schlüsselname"));
    }
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(plain) => {
            let sealed = crypto::seal(secret, &aad(name), plain.as_bytes());
            sqlx::query(
                "INSERT INTO tivio.tivio_keys (name, sealed) VALUES ($1, $2)
                 ON CONFLICT (name)
                 DO UPDATE SET sealed = excluded.sealed, updated_at = now()",
            )
            .bind(name)
            .bind(&sealed)
            .execute(&mut *conn)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM tivio.tivio_keys WHERE name = $1")
                .bind(name)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::KeyState;

    #[test]
    fn debug_never_shows_the_value() {
        let shown = format!("{:?}", KeyState::Present("secret".into()));
        assert!(!shown.contains("secret"), "{shown}");
        assert_eq!(shown, "Present(***)");
    }
}

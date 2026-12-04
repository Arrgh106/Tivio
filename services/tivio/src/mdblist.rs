//! MDBList (`https://api.mdblist.com`): only the connection test of Root's
//! standard key on the integrations page (`GET /user?apikey=…`). The apps
//! use the key themselves; Tivio asks nothing else.
//!
//! The key is part of the request URL: errors are logged without it, and of
//! the answer only the user name is shown (nothing is logged).

use std::time::Duration;

use reqwest::{Client, Url};
use serde_json::Value;

use crate::key_check::{self, CheckError};
use crate::net::NetPolicy;

/// Production base URL.
pub const API_BASE: &str = "https://api.mdblist.com/";
const TIMEOUT: Duration = Duration::from_secs(5);
const SERVICE: &str = "MDBList";
/// Longest user name shown (characters).
const MAX_NAME_CHARS: usize = 100;

pub struct Mdblist {
    base: Url,
    client: Client,
}

impl std::fmt::Debug for Mdblist {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mdblist")
            .field("base", &self.base.as_str())
            .finish()
    }
}

impl Mdblist {
    /// MDBList at `base`; production uses [`API_BASE`] with the public-only
    /// policy, tests a local mock with `AllowPrivate`.
    pub fn new(base: Url, policy: NetPolicy) -> Self {
        Self {
            base,
            client: crate::net::client(policy, TIMEOUT),
        }
    }

    /// The connection test of `api_key`: `Ok(Some(user name))` when the
    /// answer names the user, `Ok(None)` when it is accepted without one.
    /// An answer with an `error` text counts as not accepted.
    pub async fn check(&self, api_key: &str) -> Result<Option<String>, CheckError> {
        let api_key = api_key.trim();
        if api_key.is_empty() {
            return Err(CheckError::Unauthorized);
        }
        let mut url = self.base.clone();
        url.set_query(None);
        url.path_segments_mut()
            .map_err(|()| CheckError::Unexpected)?
            .pop_if_empty()
            .push("user");
        url.query_pairs_mut().append_pair("apikey", api_key);
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| key_check::unreachable(SERVICE, e))?;
        key_check::check_status(SERVICE, resp.status())?;
        let body: Value = resp
            .json()
            .await
            .map_err(|e| key_check::unreadable(SERVICE, e))?;
        user_name(&body)
    }
}

/// The user name of an answer of `/user`; an `error` text is a key not
/// accepted, anything but an object an unexpected answer.
fn user_name(body: &Value) -> Result<Option<String>, CheckError> {
    let Some(object) = body.as_object() else {
        tracing::warn!("MDBList-Verbindungstest: Antwort ist kein Objekt");
        return Err(CheckError::Unexpected);
    };
    if object
        .get("error")
        .and_then(Value::as_str)
        .is_some_and(|e| !e.trim().is_empty())
    {
        tracing::warn!("MDBList-Verbindungstest: Schlüssel nicht akzeptiert");
        return Err(CheckError::Unauthorized);
    }
    Ok(["user_name", "username", "name"]
        .iter()
        .filter_map(|field| object.get(*field).and_then(Value::as_str))
        .find_map(clean))
}

/// Trimmed, without control characters, at most [`MAX_NAME_CHARS`];
/// `None` when empty.
fn clean(value: &str) -> Option<String> {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn user_names() {
        assert_eq!(
            user_name(&json!({"user_name": " anna\u{7} ", "api_requests": 1000})),
            Ok(Some("anna".into()))
        );
        assert_eq!(
            user_name(&json!({"username": "bert"})),
            Ok(Some("bert".into()))
        );
        assert_eq!(user_name(&json!({"user_name": "  "})), Ok(None));
        assert_eq!(user_name(&json!({"user_name": 5})), Ok(None));
        assert_eq!(user_name(&json!({})), Ok(None));
        assert_eq!(
            user_name(&json!({"error": "Invalid API key!"})),
            Err(CheckError::Unauthorized)
        );
        assert_eq!(user_name(&json!([1])), Err(CheckError::Unexpected));
        assert_eq!(user_name(&json!("x")), Err(CheckError::Unexpected));
        let long = "x".repeat(500);
        assert_eq!(
            user_name(&json!({"user_name": long}))
                .unwrap()
                .unwrap()
                .chars()
                .count(),
            MAX_NAME_CHARS
        );
    }
}

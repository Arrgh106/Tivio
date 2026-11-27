//! Client for the Nuvio sync data: the same Supabase interfaces the Nuvio
//! account dashboard uses, reached through Kong with the anon key and the
//! signed-in user's own access token (spec 7.9, ruling R28). Row-level
//! security, the sync events and the validation of the RPCs apply exactly as
//! for the apps; Tivio never touches these tables as `tivio_app`.
//!
//! - [`NuvioClient::rpc`]: PostgREST RPC, `POST {kong}/rest/v1/rpc/{name}`
//! - [`NuvioClient::select`]: PostgREST table read under RLS,
//!   `GET {kong}/rest/v1/{table}?{query}` (the dashboard lists add-ons and
//!   plugins this way)
//! - [`NuvioClient::count`]: exact row count under RLS, the same read with
//!   `Prefer: count=exact` and `Range: 0-0` (the dashboard counts the
//!   watched history this way)
//! - [`NuvioClient::function`]: edge function, `POST {kong}/functions/v1/{name}`
//!
//! Access tokens, request bodies and upstream responses never appear in
//! errors or logs.

use std::fmt;
use std::time::Duration;

use reqwest::{Client, Method, RequestBuilder, StatusCode, redirect};
use serde::de::DeserializeOwned;

const TIMEOUT: Duration = Duration::from_secs(10);
/// Largest response accepted from Kong.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// What went wrong talking to Kong; never carries tokens or upstream text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NuvioError {
    /// 401: the access token is not accepted (the session is useless).
    #[error("Zugriffstoken abgelehnt (401)")]
    Unauthorized,
    /// 403: the token is valid, the operation is not allowed.
    #[error("Zugriff verweigert (403)")]
    Forbidden,
    /// Any other 4xx (validation inside an RPC, unknown function …).
    #[error("Anfrage abgelehnt (Status {0})")]
    Rejected(u16),
    /// 5xx, a timeout or no connection.
    #[error("Dienst nicht verfügbar")]
    Unavailable,
    /// The answer was too large or not the expected JSON.
    #[error("Antwort nicht lesbar")]
    Decode,
}

/// Kong client; cheap to clone.
#[derive(Clone)]
pub struct NuvioClient {
    kong_url: String,
    anon_key: String,
    http: Client,
}

impl fmt::Debug for NuvioClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NuvioClient")
            .field("kong_url", &self.kong_url)
            .finish_non_exhaustive()
    }
}

/// RPC, table and function names are fixed identifiers in our code; anything
/// else would change the path.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

impl NuvioClient {
    pub fn new(kong_url: &str, anon_key: &str) -> NuvioClient {
        let http = Client::builder()
            .timeout(TIMEOUT)
            .redirect(redirect::Policy::none())
            .build()
            .expect("reqwest client");
        NuvioClient {
            kong_url: kong_url.trim_end_matches('/').to_owned(),
            anon_key: anon_key.to_owned(),
            http,
        }
    }

    fn request(&self, method: Method, path: &str, access_token: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.kong_url))
            .header("apikey", &self.anon_key)
            .bearer_auth(access_token)
    }

    /// Calls the PostgREST RPC `name` with `args` (a JSON object of `p_…`
    /// parameters). `T = ()` for functions returning `void`.
    pub async fn rpc<T: DeserializeOwned>(
        &self,
        access_token: &str,
        name: &str,
        args: serde_json::Value,
    ) -> Result<T, NuvioError> {
        if !valid_name(name) {
            return Err(NuvioError::Rejected(400));
        }
        let request = self
            .request(Method::POST, &format!("/rest/v1/rpc/{name}"), access_token)
            .json(&args);
        self.send(request, name).await
    }

    /// Reads rows of `table` with a PostgREST query string such as
    /// `select=*&user_id=eq.…&order=sort_order.asc` (callers encode values).
    pub async fn select<T: DeserializeOwned>(
        &self,
        access_token: &str,
        table: &str,
        query: &str,
    ) -> Result<Vec<T>, NuvioError> {
        if !valid_name(table) {
            return Err(NuvioError::Rejected(400));
        }
        let request = self.request(
            Method::GET,
            &format!("/rest/v1/{table}?{query}"),
            access_token,
        );
        self.send(request, table).await
    }

    /// Counts the rows of `table` matching `query` from the `Content-Range`
    /// answer (`0-0/123`); `None` when Kong sends no total.
    pub async fn count(
        &self,
        access_token: &str,
        table: &str,
        query: &str,
    ) -> Result<Option<u64>, NuvioError> {
        if !valid_name(table) {
            return Err(NuvioError::Rejected(400));
        }
        let request = self
            .request(
                Method::GET,
                &format!("/rest/v1/{table}?{query}"),
                access_token,
            )
            .header("Prefer", "count=exact")
            .header("Range", "0-0");
        let response = self.execute(request, table).await?;
        Ok(response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total))
    }

    /// Calls the edge function `name` with a JSON `body`.
    pub async fn function<T: DeserializeOwned>(
        &self,
        access_token: &str,
        name: &str,
        body: serde_json::Value,
    ) -> Result<T, NuvioError> {
        if !valid_name(name) {
            return Err(NuvioError::Rejected(400));
        }
        let request = self
            .request(Method::POST, &format!("/functions/v1/{name}"), access_token)
            .json(&body);
        self.send(request, name).await
    }

    /// Sends `request`; anything but a 2xx becomes a [`NuvioError`].
    async fn execute(
        &self,
        request: RequestBuilder,
        what: &str,
    ) -> Result<reqwest::Response, NuvioError> {
        let response = request.send().await.map_err(|e| {
            // reqwest errors carry the URL, which holds no secret here
            // (the token travels in a header), but keep the log short.
            tracing::warn!(
                call = what,
                timeout = e.is_timeout(),
                "Kong nicht erreichbar"
            );
            NuvioError::Unavailable
        })?;
        let status = response.status();
        if !status.is_success() {
            tracing::info!(call = what, status = status.as_u16(), "Kong lehnte ab");
            return Err(match status {
                StatusCode::UNAUTHORIZED => NuvioError::Unauthorized,
                StatusCode::FORBIDDEN => NuvioError::Forbidden,
                s if s.is_server_error() => NuvioError::Unavailable,
                s => NuvioError::Rejected(s.as_u16()),
            });
        }
        Ok(response)
    }

    async fn send<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
        what: &str,
    ) -> Result<T, NuvioError> {
        let mut response = self.execute(request, what).await?;
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| NuvioError::Unavailable)?
        {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(NuvioError::Decode);
            }
            body.extend_from_slice(&chunk);
        }
        // `void` RPCs answer 204 or an empty body.
        let body: &[u8] = if body.iter().all(u8::is_ascii_whitespace) {
            b"null"
        } else {
            &body
        };
        serde_json::from_slice(body).map_err(|_| {
            tracing::warn!(call = what, "Kong-Antwort nicht lesbar");
            NuvioError::Decode
        })
    }
}

/// The total of a PostgREST `Content-Range` (`0-0/123`, `*/0`).
fn parse_content_range_total(value: &str) -> Option<u64> {
    value.rsplit_once('/')?.1.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range_total() {
        assert_eq!(parse_content_range_total("0-0/123"), Some(123));
        assert_eq!(parse_content_range_total("*/0"), Some(0));
        assert_eq!(parse_content_range_total("0-0/*"), None);
        assert_eq!(parse_content_range_total("kaputt"), None);
    }

    #[test]
    fn names_are_plain_identifiers() {
        for ok in ["sync_push_addons", "addons", "delete-account"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "../auth/v1/admin", "addons?x=1", "Addons", "a/b", "a b"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn debug_hides_the_anon_key() {
        let client = NuvioClient::new("http://kong:8000/", "geheimer-anon-key");
        let debug = format!("{client:?}");
        assert!(debug.contains("http://kong:8000"));
        assert!(!debug.contains("geheimer-anon-key"));
    }
}

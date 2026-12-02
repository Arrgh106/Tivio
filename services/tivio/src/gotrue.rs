//! Client for GoTrue: login, refresh, recovery and the admin API.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::db::UserId;
use crate::session::Tokens;

/// GoTrue's "ban forever": 100 years.
const BAN_FOREVER: &str = "876000h";

#[derive(Debug, thiserror::Error)]
pub enum GoTrueError {
    /// GoTrue answered with an error status (wrong password, invalid token, ...).
    #[error("GoTrue lehnte die Anfrage ab ({0})")]
    Rejected(StatusCode),
    /// GoTrue timed out, is overloaded or failing (408, 429, 5xx): try again later.
    #[error("GoTrue vorübergehend nicht verfügbar ({0})")]
    Unavailable(StatusCode),
    #[error("GoTrue nicht erreichbar")]
    Transport(#[source] reqwest::Error),
    #[error("unerwartete Antwort von GoTrue")]
    Decode,
}

pub type Result<T> = std::result::Result<T, GoTrueError>;

#[derive(Clone)]
pub struct GoTrue {
    inner: Arc<Inner>,
}

struct Inner {
    http: reqwest::Client,
    base_url: String,
    anon_key: String,
    service_role_key: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: String,
    expires_at: Option<i64>,
    expires_in: Option<i64>,
}

impl From<TokenResponse> for Tokens {
    fn from(t: TokenResponse) -> Tokens {
        let expires_at = t
            .expires_at
            .unwrap_or_else(|| crate::session::unix_now() + t.expires_in.unwrap_or(0));
        Tokens {
            access_token: t.access_token,
            refresh_token: t.refresh_token,
            expires_at,
        }
    }
}

#[derive(Deserialize)]
struct UserResponse {
    id: UserId,
}

impl GoTrue {
    pub fn new(base_url: &str, anon_key: &str, service_role_key: &str) -> GoTrue {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("HTTP client");
        GoTrue {
            inner: Arc::new(Inner {
                http,
                base_url: base_url.trim_end_matches('/').to_owned(),
                anon_key: anon_key.to_owned(),
                service_role_key: service_role_key.to_owned(),
            }),
        }
    }

    pub async fn password_login(&self, email: &str, password: &str) -> Result<Tokens> {
        let request = self
            .public(Method::POST, "/token?grant_type=password")
            .json(&json!({ "email": email, "password": password }));
        Ok(parse::<TokenResponse>(request).await?.into())
    }

    pub async fn refresh(&self, refresh_token: &str) -> Result<Tokens> {
        let request = self
            .public(Method::POST, "/token?grant_type=refresh_token")
            .json(&json!({ "refresh_token": refresh_token }));
        Ok(parse::<TokenResponse>(request).await?.into())
    }

    pub async fn verify_recovery(&self, token_hash: &str) -> Result<Tokens> {
        let request = self
            .public(Method::POST, "/verify")
            .json(&json!({ "type": "recovery", "token_hash": token_hash }));
        Ok(parse::<TokenResponse>(request).await?.into())
    }

    pub async fn set_password(&self, access_token: &str, password: &str) -> Result<()> {
        let request = self
            .public(Method::PUT, "/user")
            .bearer_auth(access_token)
            .json(&json!({ "password": password }));
        send(request).await.map(drop)
    }

    /// Ends the session of `access_token` (its refresh tokens) in GoTrue.
    /// `scope=local` leaves the user's other sessions alone, e.g. the
    /// account's other apps on the same GoTrue.
    pub async fn logout(&self, access_token: &str) -> Result<()> {
        let request = self
            .public(Method::POST, "/logout?scope=local")
            .bearer_auth(access_token);
        send(request).await.map(drop)
    }

    /// Ends every other session of the user of `access_token` (their refresh
    /// tokens), keeping this one: the Nuvio dashboard's "Sign out all other
    /// devices" (`signOut({ scope: "others" })`).
    pub async fn logout_others(&self, access_token: &str) -> Result<()> {
        let request = self
            .public(Method::POST, "/logout?scope=others")
            .bearer_auth(access_token);
        send(request).await.map(drop)
    }

    /// Creates a confirmed account with a random password nobody knows;
    /// the user sets their own through a recovery link.
    pub async fn admin_create_user(&self, email: &str) -> Result<UserId> {
        let password = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let request = self
            .admin(Method::POST, "/admin/users")
            .json(&json!({ "email": email, "password": password, "email_confirm": true }));
        Ok(parse::<UserResponse>(request).await?.id)
    }

    /// Returns the `hashed_token` of a new recovery link (for `/verify`).
    pub async fn admin_generate_recovery(&self, email: &str) -> Result<String> {
        let request = self
            .admin(Method::POST, "/admin/generate_link")
            .json(&json!({ "type": "recovery", "email": email }));
        let body: Value = parse(request).await?;
        body.get("hashed_token")
            .or_else(|| body.get("properties").and_then(|p| p.get("hashed_token")))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(GoTrueError::Decode)
    }

    pub async fn admin_ban(&self, id: UserId, banned: bool) -> Result<()> {
        let duration = if banned { BAN_FOREVER } else { "none" };
        let request = self
            .admin(Method::PUT, &format!("/admin/users/{id}"))
            .json(&json!({ "ban_duration": duration }));
        send(request).await.map(drop)
    }

    /// Sets the account's address, confirmed: no mail is sent, the user
    /// signs in with it at once. GoTrue answers 422 when another account
    /// has it.
    pub async fn admin_set_email(&self, id: UserId, email: &str) -> Result<()> {
        let request = self
            .admin(Method::PUT, &format!("/admin/users/{id}"))
            .json(&json!({ "email": email, "email_confirm": true }));
        send(request).await.map(drop)
    }

    pub async fn admin_delete(&self, id: UserId) -> Result<()> {
        send(self.admin(Method::DELETE, &format!("/admin/users/{id}")))
            .await
            .map(drop)
    }

    fn public(&self, method: Method, path: &str) -> RequestBuilder {
        self.inner
            .http
            .request(method, format!("{}{path}", self.inner.base_url))
            .header("apikey", &self.inner.anon_key)
    }

    fn admin(&self, method: Method, path: &str) -> RequestBuilder {
        self.inner
            .http
            .request(method, format!("{}{path}", self.inner.base_url))
            .header("apikey", &self.inner.service_role_key)
            .bearer_auth(&self.inner.service_role_key)
    }
}

async fn send(request: RequestBuilder) -> Result<reqwest::Response> {
    let response = request
        .send()
        .await
        .map_err(|e| GoTrueError::Transport(e.without_url()))?;
    let status = response.status();
    if status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
    {
        return Err(GoTrueError::Unavailable(status));
    }
    if !status.is_success() {
        return Err(GoTrueError::Rejected(status));
    }
    Ok(response)
}

async fn parse<T: DeserializeOwned>(request: RequestBuilder) -> Result<T> {
    send(request)
        .await?
        .json()
        .await
        .map_err(|_| GoTrueError::Decode)
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn client(server: &MockServer) -> GoTrue {
        GoTrue::new(&format!("{}/", server.uri()), "anon", "service")
    }

    fn token_body() -> Value {
        json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 3600, "expires_at": 1_900_000_000, "user": { "id": uuid::Uuid::nil() } })
    }

    #[tokio::test]
    async fn password_login_sends_anon_key() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(query_param("grant_type", "password"))
            .and(header("apikey", "anon"))
            .and(body_json(json!({ "email": "a@b.de", "password": "pw" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(token_body()))
            .expect(1)
            .mount(&server)
            .await;
        let tokens = client(&server)
            .password_login("a@b.de", "pw")
            .await
            .unwrap();
        assert_eq!(
            (
                tokens.access_token.as_str(),
                tokens.refresh_token.as_str(),
                tokens.expires_at
            ),
            ("at", "rt", 1_900_000_000)
        );
    }

    #[tokio::test]
    async fn wrong_password_is_rejected() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(
                ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })),
            )
            .mount(&server)
            .await;
        let err = client(&server)
            .password_login("a@b.de", "pw")
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            GoTrueError::Rejected(StatusCode::BAD_REQUEST)
        ));
    }

    #[tokio::test]
    async fn overload_and_server_errors_are_unavailable() {
        for code in [408, 429, 500, 502, 503] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(code))
                .mount(&server)
                .await;
            let err = client(&server).refresh("rt").await.unwrap_err();
            assert!(
                matches!(err, GoTrueError::Unavailable(s) if s.as_u16() == code),
                "{code}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn expires_at_falls_back_to_expires_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/verify"))
            .and(body_json(json!({ "type": "recovery", "token_hash": "th" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 60 }),
            ))
            .mount(&server)
            .await;
        let tokens = client(&server).verify_recovery("th").await.unwrap();
        let now = crate::session::unix_now();
        assert!((now + 59..=now + 61).contains(&tokens.expires_at));
    }

    #[tokio::test]
    async fn set_password_uses_user_token() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/user"))
            .and(header("authorization", "Bearer user-at"))
            .and(header("apikey", "anon"))
            .and(body_json(json!({ "password": "neu" })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "id": uuid::Uuid::nil() })),
            )
            .expect(1)
            .mount(&server)
            .await;
        client(&server)
            .set_password("user-at", "neu")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn logout_uses_user_token_and_local_scope() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/logout"))
            .and(query_param("scope", "local"))
            .and(header("authorization", "Bearer user-at"))
            .and(header("apikey", "anon"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        client(&server).logout("user-at").await.unwrap();
    }

    #[tokio::test]
    async fn logout_others_uses_user_token_and_others_scope() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/logout"))
            .and(query_param("scope", "others"))
            .and(header("authorization", "Bearer user-at"))
            .and(header("apikey", "anon"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        client(&server).logout_others("user-at").await.unwrap();
    }

    #[tokio::test]
    async fn admin_calls_use_service_key() {
        let server = MockServer::start().await;
        let id = uuid::Uuid::new_v4();
        let admin = || {
            Mock::given(header("authorization", "Bearer service")).and(header("apikey", "service"))
        };
        admin()
            .and(method("POST"))
            .and(path("/admin/users"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "id": id, "email": "a@b.de" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        admin()
            .and(method("PUT"))
            .and(path(format!("/admin/users/{id}")))
            .and(body_json(json!({ "ban_duration": "876000h" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": id })))
            .expect(1)
            .mount(&server)
            .await;
        admin()
            .and(method("PUT"))
            .and(path(format!("/admin/users/{id}")))
            .and(body_json(json!({ "ban_duration": "none" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": id })))
            .expect(1)
            .mount(&server)
            .await;
        admin()
            .and(method("PUT"))
            .and(path(format!("/admin/users/{id}")))
            .and(body_json(
                json!({ "email": "neu@b.de", "email_confirm": true }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": id })))
            .expect(1)
            .mount(&server)
            .await;
        admin()
            .and(method("DELETE"))
            .and(path(format!("/admin/users/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;

        let gotrue = client(&server);
        assert_eq!(gotrue.admin_create_user("a@b.de").await.unwrap(), id);
        gotrue.admin_ban(id, true).await.unwrap();
        gotrue.admin_ban(id, false).await.unwrap();
        gotrue.admin_set_email(id, "neu@b.de").await.unwrap();
        gotrue.admin_delete(id).await.unwrap();
    }

    #[tokio::test]
    async fn create_user_sends_confirmed_email_and_random_password() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/admin/users"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "id": uuid::Uuid::nil() })),
            )
            .mount(&server)
            .await;
        client(&server).admin_create_user("a@b.de").await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["email"], "a@b.de");
        assert_eq!(body["email_confirm"], true);
        assert_eq!(body["password"].as_str().unwrap().len(), 43);
    }

    #[tokio::test]
    async fn generate_recovery_reads_hashed_token_in_both_shapes() {
        for (body, expected) in [
            (json!({ "hashed_token": "top" }), "top"),
            (
                json!({ "properties": { "hashed_token": "nested" } }),
                "nested",
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/admin/generate_link"))
                .and(body_json(json!({ "type": "recovery", "email": "a@b.de" })))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
            assert_eq!(
                client(&server)
                    .admin_generate_recovery("a@b.de")
                    .await
                    .unwrap(),
                expected
            );
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "action_link": "x" })))
            .mount(&server)
            .await;
        assert!(matches!(
            client(&server).admin_generate_recovery("a@b.de").await,
            Err(GoTrueError::Decode)
        ));
    }
}

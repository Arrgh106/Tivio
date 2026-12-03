//! Client for the v3 API of Radarr and Sonarr (connection test, choice lists).

use std::fmt;
use std::time::Duration;

use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::net::{self, NetPolicy};
use crate::providers::Probe;

pub const READ_TIMEOUT: Duration = Duration::from_secs(10);
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ServiceKind {
    Radarr,
    Sonarr,
}

impl ServiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceKind::Radarr => "radarr",
            ServiceKind::Sonarr => "sonarr",
        }
    }

    pub fn parse(s: &str) -> Option<ServiceKind> {
        match s {
            "radarr" => Some(ServiceKind::Radarr),
            "sonarr" => Some(ServiceKind::Sonarr),
            _ => None,
        }
    }

    /// The `appName` the service reports in `system/status`.
    fn app_name(self) -> &'static str {
        match self {
            ServiceKind::Radarr => "Radarr",
            ServiceKind::Sonarr => "Sonarr",
        }
    }
}

#[derive(Clone)]
pub struct Arr {
    pub kind: ServiceKind,
    pub base: Url,
    pub api_key: String,
}

impl fmt::Debug for Arr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Arr")
            .field("kind", &self.kind)
            .field("base", &"***")
            .field("api_key", &"***")
            .finish()
    }
}

/// One reason a service gave for refusing a request (HTTP 400).
#[derive(Debug, Deserialize)]
pub struct ValidationFailure {
    #[serde(rename = "errorCode")]
    pub error_code: Option<String>,
    #[serde(rename = "propertyName")]
    pub property_name: Option<String>,
}

/// Carries neither the address nor the key.
#[derive(Debug)]
pub enum ArrError {
    Unreachable,
    Timeout,
    AuthFailed,
    Blocked,
    Unexpected,
    Validation(Vec<ValidationFailure>),
}

impl fmt::Display for ArrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ArrError::Unreachable => "Dienst nicht erreichbar",
            ArrError::Timeout => "Zeitüberschreitung",
            ArrError::AuthFailed => "Anmeldung abgelehnt",
            ArrError::Blocked => "Adresse nicht erlaubt",
            ArrError::Unexpected => "Unerwartete Antwort",
            ArrError::Validation(_) => "Anfrage abgelehnt",
        })
    }
}

impl std::error::Error for ArrError {}

#[derive(Debug, Deserialize)]
pub struct Choice {
    pub id: i32,
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct RootFolder {
    pub path: String,
}

fn client() -> reqwest::Client {
    static CLIENTS: net::Clients = net::Clients::new(WRITE_TIMEOUT);
    CLIENTS.get(NetPolicy::AllowPrivate)
}

impl Arr {
    pub fn new(kind: ServiceKind, base: Url, api_key: String) -> Arr {
        Arr {
            kind,
            base,
            api_key,
        }
    }

    fn url(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        let joined = format!("{}/api/v3/{path}", url.path().trim_end_matches('/'));
        url.set_path(&joined);
        url
    }

    fn request(&self, method: Method, path: &str, timeout: Duration) -> reqwest::RequestBuilder {
        client()
            .request(method, self.url(path))
            .header("X-Api-Key", &self.api_key)
            .header("Accept", "application/json")
            .timeout(timeout)
    }

    pub async fn probe(&self) -> Probe {
        #[derive(Deserialize)]
        struct Status {
            #[serde(rename = "appName")]
            app_name: String,
        }
        let result = self
            .request(Method::GET, "system/status", READ_TIMEOUT)
            .send()
            .await;
        Probe::from_response(result, |s: Status| {
            if s.app_name == self.kind.app_name() {
                Probe::Connected
            } else {
                Probe::Unexpected
            }
        })
        .await
    }

    pub async fn quality_profiles(&self) -> Result<Vec<Choice>, ArrError> {
        self.get("qualityprofile", &[], READ_TIMEOUT).await
    }

    pub async fn root_folders(&self) -> Result<Vec<RootFolder>, ArrError> {
        self.get("rootfolder", &[], READ_TIMEOUT).await
    }

    pub(crate) async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        timeout: Duration,
    ) -> Result<T, ArrError> {
        let req = self.request(Method::GET, path, timeout).query(query);
        finish(req.send().await).await
    }

    // Used by the request tasks that follow.
    #[allow(dead_code)]
    pub(crate) async fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<T, ArrError> {
        let req = self.request(method, path, timeout).json(body);
        finish(req.send().await).await
    }
}

async fn finish<T: DeserializeOwned>(
    result: reqwest::Result<reqwest::Response>,
) -> Result<T, ArrError> {
    let resp = result.map_err(|e| {
        if net::is_blocked_error(&e) {
            ArrError::Blocked
        } else if e.is_timeout() {
            ArrError::Timeout
        } else {
            ArrError::Unreachable
        }
    })?;
    let status = resp.status();
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(ArrError::AuthFailed);
    }
    if status.is_redirection() {
        return Err(ArrError::Unreachable);
    }
    if status == StatusCode::BAD_REQUEST {
        return match resp.json::<Vec<ValidationFailure>>().await {
            Ok(failures) => Err(ArrError::Validation(failures)),
            Err(_) => Err(ArrError::Unexpected),
        };
    }
    if !status.is_success() {
        return Err(ArrError::Unexpected);
    }
    resp.json::<T>().await.map_err(|e| {
        if e.is_timeout() {
            ArrError::Timeout
        } else {
            ArrError::Unexpected
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // `send` is crate-private, so this test lives here and not in tests/arr.rs.
    #[tokio::test]
    async fn validation_errors_are_parsed() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v3/movie"))
            .and(header("X-Api-Key", "k"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!(
                [{"propertyName":"TmdbId","errorCode":"MovieExistsValidator"}]
            )))
            .mount(&server)
            .await;
        let arr = Arr::new(
            ServiceKind::Radarr,
            server.uri().parse().unwrap(),
            "k".into(),
        );
        let err = arr
            .send::<Value>(Method::POST, "movie", &serde_json::json!({}), WRITE_TIMEOUT)
            .await
            .unwrap_err();
        match err {
            ArrError::Validation(v) => {
                assert_eq!(v[0].error_code.as_deref(), Some("MovieExistsValidator"));
                assert_eq!(v[0].property_name.as_deref(), Some("TmdbId"));
            }
            other => panic!("{other:?}"),
        }
    }
}

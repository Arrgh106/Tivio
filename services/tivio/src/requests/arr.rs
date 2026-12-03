//! Client for the v3 API of Radarr and Sonarr (connection test, choice
//! lists, tags, queue, commands). The requests themselves are in
//! [`super::radarr`] and [`super::sonarr`].

use std::fmt;
use std::time::Duration;

use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::db::UserId;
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

/// The tag of a profile: `tivio-{first 8 characters of the account id}-p{index}`.
/// Stable and without personal data; who is behind it shows the Tivio log.
pub fn profile_tag(user: UserId, profile_index: i16) -> String {
    let id = user.simple().to_string();
    format!("tivio-{}-p{profile_index}", &id[..8])
}

/// What a request achieved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestResult {
    /// Added or monitored; the service searches.
    Requested,
    /// Already in the queue (or added at the same moment by someone else).
    AlreadyDownloading,
    /// Already there (all aired episodes of the scope have a file; a movie
    /// with a file is left unchanged).
    AlreadyAvailable,
}

/// One entry of `queue/details`.
#[derive(Debug, Deserialize)]
pub struct QueueItem {
    pub size: f64,
    pub sizeleft: f64,
    pub timeleft: Option<String>,
    #[serde(rename = "estimatedCompletionTime")]
    pub eta: Option<String>,
    #[serde(rename = "trackedDownloadState")]
    pub state: Option<String>,
    #[serde(rename = "episodeId")]
    pub episode_id: Option<i64>,
    #[serde(rename = "seasonNumber")]
    pub season_number: Option<u32>,
}

impl QueueItem {
    /// Downloaded share in percent, 0..=100 (0 while the size is unknown).
    pub fn progress(&self) -> u8 {
        if self.size <= 0.0 {
            return 0;
        }
        let done = (self.size - self.sizeleft) / self.size * 100.0;
        done.round().clamp(0.0, 100.0) as u8
    }

    /// Downloaded and being moved into the library – also while the
    /// download client still unpacks it: Radarr/Sonarr then still report
    /// `downloading`, but with nothing left to download.
    pub fn importing(&self) -> bool {
        match self.state.as_deref() {
            Some("importPending" | "importing") => true,
            Some("downloading") | None => self.size > 0.0 && self.sizeleft <= 0.0,
            // Stuck or failed (importBlocked, importFailed, failed, …).
            _ => false,
        }
    }
}

#[derive(Deserialize)]
struct Tag {
    id: i32,
    label: String,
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

    /// The id of the tag `label`, created if missing.
    pub async fn ensure_tag(&self, label: &str) -> Result<i32, ArrError> {
        let tags: Vec<Tag> = self.get("tag", &[], READ_TIMEOUT).await?;
        if let Some(tag) = tags.iter().find(|t| t.label.eq_ignore_ascii_case(label)) {
            return Ok(tag.id);
        }
        let created: Tag = self
            .send(
                Method::POST,
                "tag",
                &serde_json::json!({ "label": label }),
                WRITE_TIMEOUT,
            )
            .await?;
        Ok(created.id)
    }

    /// Starts a command (`POST /command`), e.g. a search.
    pub async fn command(&self, body: Value) -> Result<(), ArrError> {
        self.send_ignoring_body(Method::POST, "command", &body, WRITE_TIMEOUT)
            .await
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

    /// Like [`Arr::send`] for answers whose body is not needed (some are
    /// empty, e.g. `202 Accepted`).
    pub(crate) async fn send_ignoring_body(
        &self,
        method: Method,
        path: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<(), ArrError> {
        let req = self.request(method, path, timeout).json(body);
        checked(req.send().await).await.map(drop)
    }
}

async fn finish<T: DeserializeOwned>(
    result: reqwest::Result<reqwest::Response>,
) -> Result<T, ArrError> {
    let resp = checked(result).await?;
    resp.json::<T>().await.map_err(|e| {
        if e.is_timeout() {
            ArrError::Timeout
        } else {
            ArrError::Unexpected
        }
    })
}

/// The response if its status is a success.
async fn checked(
    result: reqwest::Result<reqwest::Response>,
) -> Result<reqwest::Response, ArrError> {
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
    Ok(resp)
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

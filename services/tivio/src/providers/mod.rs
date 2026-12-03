//! Stream providers: look up a requested movie/episode on a media server
//! and return direct-play stream candidates.

pub mod index_cache;
pub mod jellyfin;
pub mod plex;
pub mod xtream;

use async_trait::async_trait;

/// Outcome of a connection test from the web UI. Deliberately coarse: it
/// never carries a server's response, an address or a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Connected,
    /// No connection, timeout, TLS failure or a redirect.
    Unreachable,
    /// The server rejected the credential (401/403, Xtream `auth: 0`).
    AuthFailed,
    /// Something answered, but not like this server type does.
    Unexpected,
    /// The address is not allowed for this source (see [`crate::net`]).
    Blocked,
    /// No credential is stored to test with.
    NoCredential,
}

impl Probe {
    /// Classifies a response; for a success, `check` decides on the parsed body.
    pub(crate) async fn from_response<T: serde::de::DeserializeOwned>(
        result: reqwest::Result<reqwest::Response>,
        check: impl FnOnce(T) -> Probe,
    ) -> Probe {
        let resp = match result {
            Ok(resp) => resp,
            Err(e) if crate::net::is_blocked_error(&e) => return Probe::Blocked,
            Err(_) => return Probe::Unreachable,
        };
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Probe::AuthFailed;
        }
        if status.is_redirection() {
            return Probe::Unreachable;
        }
        if !status.is_success() {
            return Probe::Unexpected;
        }
        match resp.json::<T>().await {
            Ok(body) => check(body),
            Err(_) => Probe::Unexpected,
        }
    }
}

/// What the add-on was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaRef {
    Movie {
        imdb: Option<String>,
        tmdb: Option<u64>,
    },
    Episode {
        imdb: Option<String>,
        tmdb: Option<u64>,
        season: u32,
        episode: u32,
    },
}

/// One playable version of an item on a media server.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamCandidate {
    pub url: String,
    pub height: Option<u32>,
    /// `"HDR"` or `"DV"`.
    pub hdr: Option<&'static str>,
    /// Lower-case ISO 639-1 codes where known.
    pub languages: Vec<String>,
    pub size_bytes: Option<u64>,
    pub filename: Option<String>,
}

impl std::fmt::Debug for StreamCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamCandidate")
            .field("url", &redact_url(&self.url))
            .field("height", &self.height)
            .field("hdr", &self.hdr)
            .field("languages", &self.languages)
            .field("size_bytes", &self.size_bytes)
            .field("filename", &self.filename)
            .finish()
    }
}

/// Masks secrets in a URL for logs and `Debug` output: the values of the
/// `api_key` / `X-Plex-Token` / `token` / `username` / `password` query parameters and the
/// two path segments (user, password) following `/movie/`, `/series/`, `/live/`
/// (Xtream stream URLs).
pub fn redact_url(url: &str) -> String {
    let (base, query) = match url.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (url, None),
    };
    let mut out = redact_path(base);
    if let Some(query) = query {
        let parts: Vec<String> = query
            .split('&')
            .map(|p| match p.split_once('=') {
                Some((k, _)) if SECRET_PARAMS.iter().any(|s| k.eq_ignore_ascii_case(s)) => {
                    format!("{k}=***")
                }
                _ => p.to_string(),
            })
            .collect();
        out.push('?');
        out.push_str(&parts.join("&"));
    }
    out
}

const SECRET_PARAMS: [&str; 5] = ["api_key", "x-plex-token", "token", "username", "password"];

fn redact_path(base: &str) -> String {
    // "https://host/a/b" splits into ["https:", "", "host", "a", "b"]; the host
    // (index 2 with a scheme) is never a path marker.
    let first_path = if base.contains("://") { 3 } else { 1 };
    let mut segs: Vec<String> = base.split('/').map(str::to_string).collect();
    let mut i = first_path;
    while i < segs.len() {
        if matches!(segs[i].as_str(), "movie" | "series" | "live") {
            for s in segs.iter_mut().skip(i + 1).take(2) {
                *s = "***".to_string();
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    segs.join("/")
}

#[async_trait]
pub trait StreamProvider: Send + Sync {
    async fn streams(&self, m: &MediaRef) -> anyhow::Result<Vec<StreamCandidate>>;
    /// Builds the library index of this access now unless it exists (warm-up
    /// before the first stream request).
    async fn warm(&self) -> anyhow::Result<()>;
    /// The state of the library index of this access; never starts a build.
    fn warmth(&self) -> index_cache::Warmth;
    /// Marks the built library index of this access stale and starts its
    /// refresh in the background, at most once per
    /// [`index_cache::STALE_EVERY`]; never waits for the refresh. For a title
    /// Radarr/Sonarr has but the index does not know yet. Does nothing for
    /// providers whose library does not come from Radarr/Sonarr.
    async fn refresh_index(&self) {}
}

/// `"<Quelle> · <2160p|1080p|720p|SD> <HDR|DV> · <DE, EN>"`; empty parts are omitted.
pub fn label(source_name: &str, c: &StreamCandidate) -> String {
    let mut out = source_name.to_string();
    let mut quality = Vec::new();
    if let Some(h) = c.height {
        quality.push(match h {
            1700.. => "2160p",
            1000.. => "1080p",
            700.. => "720p",
            _ => "SD",
        });
    }
    if let Some(h) = c.hdr {
        quality.push(h);
    }
    if !quality.is_empty() {
        out.push_str(" · ");
        out.push_str(&quality.join(" "));
    }
    if !c.languages.is_empty() {
        out.push_str(" · ");
        let langs: Vec<String> = c.languages.iter().map(|l| l.to_uppercase()).collect();
        out.push_str(&langs.join(", "));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::redact_url;

    #[test]
    fn redacts_existing_query_params() {
        assert_eq!(
            redact_url("https://j/x?static=true&api_key=S&X-Plex-Token=T"),
            "https://j/x?static=true&api_key=***&X-Plex-Token=***"
        );
        assert_eq!(redact_url("https://j/x"), "https://j/x");
    }

    #[test]
    fn redacts_xtream_path_segments() {
        assert_eq!(
            redact_url("https://tv.example/movie/U/P/11.mkv"),
            "https://tv.example/movie/***/***/11.mkv"
        );
        assert_eq!(
            redact_url("http://h:8080/sub/series/U/P/9.mp4"),
            "http://h:8080/sub/series/***/***/9.mp4"
        );
        assert_eq!(
            redact_url("http://h/live/U/P/1.ts"),
            "http://h/live/***/***/1.ts"
        );
    }

    #[test]
    fn redacts_xtream_query_params() {
        assert_eq!(
            redact_url("http://h/player_api.php?username=U&password=P&action=get_series"),
            "http://h/player_api.php?username=***&password=***&action=get_series"
        );
    }

    #[test]
    fn host_named_movie_is_untouched() {
        assert_eq!(redact_url("https://movie/a/b"), "https://movie/a/b");
    }
}

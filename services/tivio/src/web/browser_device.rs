//! Tivio's own browser sessions as devices (spec "Geräte und Kopieren",
//! part 6): after a login, and on the devices page when the own session is
//! missing, Tivio registers the GoTrue session of the browser through
//! `register_current_session` (migration 23 allows the name "Tivio Web"),
//! so `/manage/geraete` marks it as "Dieses Gerät".
//!
//! Browser and system come from the `User-Agent` with a small detection of
//! the common browsers; anything unknown stays empty. Registering is a
//! courtesy: a failure or a slow gateway (more than [`TIMEOUT`]) is logged
//! and nothing else happens.

use std::future::Future;
use std::time::Duration;

use axum::http::{HeaderMap, header};
use serde::de::IgnoredAny;
use serde_json::{Value, json};

use crate::AppState;
use crate::sync_api::SyncError;

/// The client name of Tivio's browser sessions in `user_session_devices`.
pub const CLIENT_NAME: &str = "Tivio Web";
/// The RPC that registers the caller's session.
pub const RPC: &str = "register_current_session";
/// Longest wait for the registration; a login never waits longer.
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// Browser and system of a `User-Agent`; `None` when not recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserInfo {
    pub browser: Option<&'static str>,
    pub system: Option<&'static str>,
}

/// Recognises the browser and the system of a `User-Agent`. Order matters:
/// Edge, Opera, Vivaldi and Samsung Internet also send `Chrome/`, Chrome
/// also sends `Safari/`, iOS sends `like Mac OS X` and Android `Linux`.
pub fn detect(user_agent: &str) -> BrowserInfo {
    let has = |needle: &str| user_agent.contains(needle);
    let any = |needles: &[&str]| needles.iter().any(|n| has(n));
    let browser = if any(&["Edg/", "EdgA/", "EdgiOS/", "Edge/"]) {
        Some("Edge")
    } else if any(&["OPR/", "OPiOS/", "Opera"]) {
        Some("Opera")
    } else if has("Vivaldi/") {
        Some("Vivaldi")
    } else if has("SamsungBrowser/") {
        Some("Samsung Internet")
    } else if any(&["Firefox/", "FxiOS/"]) {
        Some("Firefox")
    } else if any(&["Chrome/", "CriOS/"]) {
        Some("Chrome")
    } else if has("Safari/") {
        Some("Safari")
    } else {
        None
    };
    let system = if has("Windows") {
        Some("Windows")
    } else if has("iPad") {
        Some("iPadOS")
    } else if any(&["iPhone", "iPod"]) {
        Some("iOS")
    } else if has("CrOS") {
        Some("ChromeOS")
    } else if has("Android") {
        Some("Android")
    } else if any(&["Macintosh", "Mac OS X"]) {
        Some("macOS")
    } else if any(&["Linux", "X11"]) {
        Some("Linux")
    } else {
        None
    };
    BrowserInfo { browser, system }
}

/// The request's `User-Agent`, empty when missing or not text.
pub fn user_agent(headers: &HeaderMap) -> &str {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

/// The arguments of `register_current_session` for a browser with this
/// `User-Agent`: "Tivio Web", Tivio's version, the system as platform and
/// the browser as device name (unknown: `null`).
pub fn args(user_agent: &str) -> Value {
    let info = detect(user_agent);
    json!({
        "p_client_name": CLIENT_NAME,
        "p_client_version": env!("CARGO_PKG_VERSION"),
        "p_platform": info.system,
        "p_device_name": info.browser,
    })
}

/// Waits at most [`TIMEOUT`] for a registration call; `true` when it
/// succeeded. Failures are only logged (never the token or the answer).
pub async fn register<F>(call: F) -> bool
where
    F: Future<Output = Result<IgnoredAny, SyncError>>,
{
    match tokio::time::timeout(TIMEOUT, call).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "Tivio-Sitzung nicht als Gerät angemeldet");
            false
        }
        Err(_) => {
            tracing::warn!("Tivio-Sitzung nicht als Gerät angemeldet: Zeitüberschreitung");
            false
        }
    }
}

/// Registers the session of a fresh login (its access token) for the
/// browser of `headers`.
pub async fn register_login(state: &AppState, access_token: &str, headers: &HeaderMap) {
    let args = args(user_agent(headers));
    register(state.sync_api.rpc::<IgnoredAny>(access_token, RPC, args)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_and_systems_are_recognised() {
        let cases: &[(&str, Option<&str>, Option<&str>)] = &[
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
                Some("Chrome"),
                Some("Windows"),
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
                Some("Edge"),
                Some("Windows"),
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0",
                Some("Firefox"),
                Some("Windows"),
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15",
                Some("Safari"),
                Some("macOS"),
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 OPR/114.0.0.0",
                Some("Opera"),
                Some("macOS"),
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Vivaldi/7.0",
                Some("Vivaldi"),
                Some("Linux"),
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0",
                Some("Firefox"),
                Some("Linux"),
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
                Some("Safari"),
                Some("iOS"),
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0.6778.73 Mobile/15E148 Safari/604.1",
                Some("Chrome"),
                Some("iOS"),
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) FxiOS/133.0 Mobile/15E148 Safari/605.1.15",
                Some("Firefox"),
                Some("iOS"),
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) EdgiOS/131.0 Mobile/15E148 Safari/605.1.15",
                Some("Edge"),
                Some("iOS"),
            ),
            (
                "Mozilla/5.0 (iPad; CPU OS 17_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.7 Mobile/15E148 Safari/604.1",
                Some("Safari"),
                Some("iPadOS"),
            ),
            (
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
                Some("Chrome"),
                Some("Android"),
            ),
            (
                "Mozilla/5.0 (Linux; Android 14; SM-S921B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/26.0 Chrome/122.0.0.0 Mobile Safari/537.36",
                Some("Samsung Internet"),
                Some("Android"),
            ),
            (
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36 EdgA/131.0.0.0",
                Some("Edge"),
                Some("Android"),
            ),
            (
                "Mozilla/5.0 (Android 14; Mobile; rv:133.0) Gecko/133.0 Firefox/133.0",
                Some("Firefox"),
                Some("Android"),
            ),
            (
                "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
                Some("Chrome"),
                Some("ChromeOS"),
            ),
            ("curl/8.5.0", None, None),
            ("", None, None),
        ];
        for (ua, browser, system) in cases {
            assert_eq!(
                detect(ua),
                BrowserInfo {
                    browser: *browser,
                    system: *system
                },
                "{ua}"
            );
        }
    }

    #[test]
    fn arguments_name_tivio_web_and_its_version() {
        let args = args(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0",
        );
        assert_eq!(
            args,
            json!({
                "p_client_name": "Tivio Web",
                "p_client_version": env!("CARGO_PKG_VERSION"),
                "p_platform": "Windows",
                "p_device_name": "Firefox",
            })
        );
        // Unknown: nothing invented.
        let args = super::args("");
        assert_eq!(args["p_platform"], Value::Null);
        assert_eq!(args["p_device_name"], Value::Null);
    }
}

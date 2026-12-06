//! A profile's add-on list, read-only, for the pages that need it: the
//! collections' catalog sources and the auto-play filters of the settings
//! pages. Tivio no longer shows or manages add-ons itself (part C: the
//! add-ons page is gone, see [`super::addons`]); the managed Tivio row is
//! kept by [`crate::addon_rows`].
//!
//! Reading: the PostgREST table read the Nuvio dashboard makes,
//! `GET /rest/v1/addons?select=*&user_id=eq.…&profile_id=eq.…&order=sort_order.asc,created_at.asc`
//! with the user's access token (row-level security limits it to the
//! user's own rows, and to the Tivio row while Tivio serves its catalogs,
//! migration 35). Also the URL check and manifest loading the collections
//! use.

use std::sync::LazyLock;
use std::time::Duration;

use reqwest::Url;
use serde::Deserialize;
use serde_json::Value;

use super::Account;
use super::sync::{SyncProfile, UserApi};
use crate::net::{self, NetPolicy};
use crate::sync_api::SyncError;

const URL_MAX_LEN: usize = 2048;
const NAME_MAX_CHARS: usize = 100;
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(5);
const MANIFEST_MAX_BYTES: usize = 512 * 1024;

/// A row as PostgREST returns it (`select=*`, only the fields used here).
#[derive(Deserialize)]
struct Row {
    url: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default = "enabled_default")]
    enabled: bool,
}

fn enabled_default() -> bool {
    true
}

/// The list of profile `source`, as the Nuvio dashboard reads it.
async fn read_rows(
    api: &UserApi<'_>,
    account: &Account,
    source: i16,
) -> Result<Vec<Row>, SyncError> {
    let query = format!(
        "select=*&user_id=eq.{}&profile_id=eq.{source}&order=sort_order.asc,created_at.asc",
        account.user_id
    );
    api.select("addons", &query).await
}

/// An add-on of a profile's list (for the collections' catalog sources).
pub(super) struct InstalledAddon {
    pub url: String,
    pub name: Option<String>,
    pub enabled: bool,
}

/// The add-ons `profile` uses: its own list, or profile 1's when it shares
/// the primary add-ons.
pub(super) async fn installed_addons(
    api: &UserApi<'_>,
    account: &Account,
    profile: &SyncProfile,
) -> Result<Vec<InstalledAddon>, SyncError> {
    let source = if profile.uses_primary_addons {
        1
    } else {
        profile.index
    };
    Ok(read_rows(api, account, source)
        .await?
        .into_iter()
        .map(|row| InstalledAddon {
            url: row.url,
            name: row.name,
            enabled: row.enabled,
        })
        .collect())
}

/// Names of the enabled entries of the add-on list `profile` uses, as the
/// dashboard offers them for the auto-play filters.
pub(super) async fn enabled_names(
    api: &UserApi<'_>,
    account: &Account,
    profile: &SyncProfile,
) -> Result<Vec<String>, SyncError> {
    let source = if profile.uses_primary_addons {
        1
    } else {
        profile.index
    };
    Ok(read_rows(api, account, source)
        .await?
        .into_iter()
        .filter(|row| row.enabled)
        .filter_map(|row| row.name.map(|n| n.trim().to_owned()))
        .filter(|n| !n.is_empty())
        .collect())
}

/// An http(s) URL with a host, without credentials or fragment. Add-on URLs
/// are normalised like the Nuvio dashboard does: `/manifest.json` is
/// appended when the path does not end with it.
pub(super) fn valid_url(value: &str, manifest: bool) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > URL_MAX_LEN {
        return None;
    }
    let mut url = Url::parse(value).ok()?;
    let ok = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none();
    if !ok {
        return None;
    }
    if !manifest {
        return Some(value.to_owned());
    }
    if !url.path().to_ascii_lowercase().ends_with("/manifest.json") {
        let path = format!("{}/manifest.json", url.path().trim_end_matches('/'));
        url.set_path(&path);
    }
    let normalised = url.to_string();
    (normalised.len() <= URL_MAX_LEN).then_some(normalised)
}

pub(super) enum ManifestError {
    /// The address is not allowed for this account (SSRF guard).
    Blocked,
    /// Not reachable, not 2xx, too large or not a JSON object.
    Failed,
}

static MANIFEST_CLIENTS: LazyLock<net::Clients> =
    LazyLock::new(|| net::Clients::new(MANIFEST_TIMEOUT));

/// `value` without control characters, at most 100 characters, trimmed.
pub(super) fn clean_name(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Loads an add-on manifest (a JSON object). The URL may carry the add-on's
/// configuration and secrets, so it is never logged; neither is anything
/// the server answered.
pub(super) async fn fetch_manifest(
    url: &str,
    policy: NetPolicy,
) -> Result<serde_json::Map<String, Value>, ManifestError> {
    let parsed = Url::parse(url).map_err(|_| ManifestError::Failed)?;
    net::check_url(&parsed, policy).map_err(|_| ManifestError::Blocked)?;
    let mut response = MANIFEST_CLIENTS
        .get(policy)
        .get(parsed)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| {
            if net::is_blocked_error(&e) {
                ManifestError::Blocked
            } else {
                tracing::info!(timeout = e.is_timeout(), "Manifest nicht erreichbar");
                ManifestError::Failed
            }
        })?;
    if !response.status().is_success() {
        tracing::info!(status = response.status().as_u16(), "Manifest abgelehnt");
        return Err(ManifestError::Failed);
    }
    if response
        .content_length()
        .is_some_and(|len| len > MANIFEST_MAX_BYTES as u64)
    {
        return Err(ManifestError::Failed);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ManifestError::Failed)? {
        if body.len() + chunk.len() > MANIFEST_MAX_BYTES {
            return Err(ManifestError::Failed);
        }
        body.extend_from_slice(&chunk);
    }
    let Ok(Value::Object(manifest)) = serde_json::from_slice::<Value>(&body) else {
        return Err(ManifestError::Failed);
    };
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_validated_and_add_on_urls_normalised() {
        assert_eq!(
            valid_url(" https://a.example/manifest.json ", true).as_deref(),
            Some("https://a.example/manifest.json")
        );
        assert_eq!(
            valid_url("https://a.example/cfg/abc/", true).as_deref(),
            Some("https://a.example/cfg/abc/manifest.json")
        );
        assert_eq!(
            valid_url("http://192.168.3.28:7000", true).as_deref(),
            Some("http://192.168.3.28:7000/manifest.json")
        );
        assert_eq!(
            valid_url("https://bilder.example/cover.png", false).as_deref(),
            Some("https://bilder.example/cover.png")
        );
        for bad in [
            "",
            "ftp://a.example/manifest.json",
            "https://u:p@a.example/manifest.json",
            "https://u@a.example/manifest.json",
            "https://a.example/manifest.json#x",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "a.example/manifest.json",
        ] {
            assert_eq!(valid_url(bad, true), None, "{bad}");
            assert_eq!(valid_url(bad, false), None, "{bad}");
        }
        assert_eq!(
            valid_url(&format!("https://a.example/{}", "x".repeat(3000)), false),
            None
        );
    }
}

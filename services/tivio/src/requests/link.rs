//! Request links in the add-on's stream list:
//! `{TIVIO_PUBLIC_URL}/addon/{key}/anfrage/{blob}.mp4` (the fallback clip),
//! and the app contract's `requestUrl` (the same path without `.mp4`, for
//! `POST`) and `statusUrl` (`…/anfrage-stand/{blob}`, for `GET`).
//!
//! The blob is a [`RequestTarget`] sealed with the instance key and bound
//! to the add-on key (AAD `tivio-request:{hash}`), like the play links
//! ([`crate::addon::seal_play`]). It names what the opened page shows and
//! for which profile and language the entry was made; it lives a day.
//!
//! Links of the former "whole series" request (`k: "series"`) no longer
//! open (404): that entry is not offered anymore and its links lived a day.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

/// What a request link asks for.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Movie,
    /// The opened episode alone.
    Episode,
    /// The season of the opened episode.
    Season,
    /// A status entry: never acts.
    Status,
}

/// The sealed content of a request link.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct RequestTarget {
    pub k: RequestKind,
    /// Stremio type and id of the opened page (`movie/tt123`,
    /// `series/tmdb:1399:1:2`).
    pub i: String,
    /// TMDB id, if known.
    pub m: Option<u64>,
    /// Season.
    pub s: Option<u32>,
    /// Episode (only in episode requests; links issued before it existed
    /// lack it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e: Option<u32>,
    /// Season and episode the label names when the app shows the episode
    /// under other numbers than `s`/`e` (a series in DVD or absolute
    /// order; `s`/`e` stay the aired numbers Sonarr counts in). `None`:
    /// the label names `s`/`e`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ls: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub le: Option<u32>,
    /// Account and profile the entry was listed for.
    pub u: uuid::Uuid,
    pub p: i16,
    /// Language of the entry and its clips: `de` or `en`.
    pub l: String,
    /// Issued at (unix seconds).
    pub t: i64,
}

/// How long a request link stays valid.
pub const REQUEST_MAX_AGE_SECS: i64 = 24 * 60 * 60;
/// Accepted clock skew for links issued "in the future".
const CLOCK_SKEW_SECS: i64 = 5 * 60;

impl RequestTarget {
    /// What one request is about, for the lock and the last clip:
    /// `movie:{m}`, `episode:{m}:{s}:{e}`, `season:{m}:{s}`, `status:{i}`.
    pub fn scope(&self) -> String {
        let m = self.m.unwrap_or(0);
        let s = self.s.unwrap_or(0);
        match self.k {
            RequestKind::Movie => format!("movie:{m}"),
            RequestKind::Episode => format!("episode:{m}:{s}:{}", self.e.unwrap_or(0)),
            RequestKind::Season => format!("season:{m}:{s}"),
            RequestKind::Status => format!("status:{}", self.i),
        }
    }
}

/// The request scopes ([`RequestTarget::scope`]) that cover a page: a
/// movie's, or for an episode its own and its season's.
pub fn page_scopes(tmdb: u64, season: Option<u32>, episode: Option<u32>) -> Vec<String> {
    match (season, episode) {
        (None, _) => vec![format!("movie:{tmdb}")],
        (Some(s), Some(e)) => vec![
            format!("episode:{tmdb}:{s}:{e}"),
            format!("season:{tmdb}:{s}"),
        ],
        (Some(s), None) => vec![format!("season:{tmdb}:{s}")],
    }
}

/// AAD of a request link: binds it to the add-on key it was issued for.
fn request_aad(key: &str) -> String {
    format!("tivio-request:{}", crate::crypto::hash_addon_key(key))
}

/// The blob of a request link (base64url of the sealed target).
pub fn seal_request(secret: &[u8; 32], key: &str, target: &RequestTarget) -> String {
    let plain = serde_json::to_vec(target).expect("a request target always serialises");
    URL_SAFE_NO_PAD.encode(crate::crypto::seal(secret, &request_aad(key), &plain))
}

/// The target of a blob; `None` when it was issued for another key, was
/// changed, or is older than [`REQUEST_MAX_AGE_SECS`] (or too far ahead).
pub fn open_request(secret: &[u8; 32], key: &str, blob: &str, now: i64) -> Option<RequestTarget> {
    let sealed = URL_SAFE_NO_PAD.decode(blob).ok()?;
    let plain = crate::crypto::open(secret, &request_aad(key), &sealed).ok()?;
    let target: RequestTarget = serde_json::from_slice(&plain).ok()?;
    let fresh = target.t <= now.saturating_add(CLOCK_SKEW_SECS)
        && now.saturating_sub(target.t) <= REQUEST_MAX_AGE_SECS;
    fresh.then_some(target)
}

/// The URL of a request link (the clip players open).
pub fn request_link(public_url: &str, key: &str, blob: &str) -> String {
    format!("{}.mp4", request_url(public_url, key, blob))
}

/// The app contract's `requestUrl`: `POST` requests.
pub fn request_url(public_url: &str, key: &str, blob: &str) -> String {
    format!(
        "{}/addon/{key}/anfrage/{blob}",
        public_url.trim_end_matches('/')
    )
}

/// The app contract's `statusUrl`: `GET` tells the current state.
pub fn status_link(public_url: &str, key: &str, blob: &str) -> String {
    format!(
        "{}/addon/{key}/anfrage-stand/{blob}",
        public_url.trim_end_matches('/')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: [u8; 32] = [3u8; 32];
    const NOW: i64 = 1_800_000_000;

    fn target(k: RequestKind, t: i64) -> RequestTarget {
        RequestTarget {
            k,
            i: "series/tmdb:1399:1:2".to_owned(),
            m: Some(1399),
            s: Some(1),
            e: (k == RequestKind::Episode).then_some(2),
            ls: None,
            le: None,
            u: uuid::Uuid::from_u128(42),
            p: 2,
            l: "de".to_owned(),
            t,
        }
    }

    #[test]
    fn seal_open_roundtrip() {
        let t = target(RequestKind::Season, NOW);
        let blob = seal_request(&SECRET, "key-a", &t);
        assert!(
            blob.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(open_request(&SECRET, "key-a", &blob, NOW), Some(t));
    }

    #[test]
    fn other_key_cannot_open() {
        let blob = seal_request(&SECRET, "key-a", &target(RequestKind::Season, NOW));
        assert_eq!(open_request(&SECRET, "key-b", &blob, NOW), None);
        assert_eq!(open_request(&[4u8; 32], "key-a", &blob, NOW), None);
        let mut broken = blob.clone();
        broken.replace_range(10..11, if &blob[10..11] == "A" { "B" } else { "A" });
        assert_eq!(open_request(&SECRET, "key-a", &broken, NOW), None);
        assert_eq!(open_request(&SECRET, "key-a", "not base64!", NOW), None);
    }

    #[test]
    fn expiry() {
        let open_at = |t: i64| {
            let blob = seal_request(&SECRET, "k", &target(RequestKind::Season, t));
            open_request(&SECRET, "k", &blob, NOW)
        };
        assert!(open_at(NOW - REQUEST_MAX_AGE_SECS).is_some());
        assert!(open_at(NOW - REQUEST_MAX_AGE_SECS - 1).is_none());
        assert!(open_at(NOW + CLOCK_SKEW_SECS).is_some());
        assert!(open_at(NOW + CLOCK_SKEW_SECS + 1).is_none());
        assert!(open_at(i64::MIN).is_none());
        assert!(open_at(i64::MAX).is_none());
    }

    #[test]
    fn scope_forms() {
        let scope = |k| target(k, NOW).scope();
        assert_eq!(scope(RequestKind::Movie), "movie:1399");
        assert_eq!(scope(RequestKind::Episode), "episode:1399:1:2");
        assert_eq!(scope(RequestKind::Season), "season:1399:1");
        assert_eq!(scope(RequestKind::Status), "status:series/tmdb:1399:1:2");
        assert_eq!(
            page_scopes(1399, Some(1), Some(2)),
            vec![scope(RequestKind::Episode), scope(RequestKind::Season)]
        );
        assert_eq!(
            page_scopes(1399, None, None),
            vec![scope(RequestKind::Movie)]
        );
    }

    #[test]
    fn old_links_without_episode_open_and_series_links_do_not() {
        // A season link as issued before episode requests (no `e`).
        let plain = |k: &str| {
            serde_json::json!({
                "k": k, "i": "series/tmdb:1399:1:2", "m": 1399, "s": 1,
                "u": uuid::Uuid::from_u128(42), "p": 2, "l": "de", "t": NOW,
            })
        };
        let seal = |v: serde_json::Value| {
            URL_SAFE_NO_PAD.encode(crate::crypto::seal(
                &SECRET,
                &request_aad("k"),
                v.to_string().as_bytes(),
            ))
        };
        let season = open_request(&SECRET, "k", &seal(plain("season")), NOW).unwrap();
        assert_eq!((season.k, season.e), (RequestKind::Season, None));
        assert_eq!(
            open_request(&SECRET, "k", &seal(plain("series")), NOW),
            None
        );
        // A season link carries no `e`.
        let blob = seal_request(&SECRET, "k", &target(RequestKind::Season, NOW));
        let sealed = URL_SAFE_NO_PAD.decode(blob).unwrap();
        let plain = crate::crypto::open(&SECRET, &request_aad("k"), &sealed).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert!(v.get("e").is_none(), "{v}");
    }

    #[test]
    fn link_form() {
        assert_eq!(
            request_link("https://tivio.example/", "KEY", "BLOB"),
            "https://tivio.example/addon/KEY/anfrage/BLOB.mp4"
        );
        assert_eq!(
            request_url("https://tivio.example/", "KEY", "BLOB"),
            "https://tivio.example/addon/KEY/anfrage/BLOB"
        );
        assert_eq!(
            status_link("https://tivio.example", "KEY", "BLOB"),
            "https://tivio.example/addon/KEY/anfrage-stand/BLOB"
        );
    }
}

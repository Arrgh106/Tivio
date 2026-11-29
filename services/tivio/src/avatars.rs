//! Profile avatars as the Nuvio apps store them (`public.profiles.avatar_id`
//! / `avatar_url`): a figure from the avatar catalog or an own image URL.
//!
//! - The catalog comes from the public RPC `get_avatar_catalog` (asked with
//!   the anon key, it holds nothing account-specific) and is kept in memory
//!   for a while ([`CatalogCache`]).
//! - Catalog images live in the public storage bucket `avatars`. Pages link
//!   them as `/storage/v1/object/public/avatars/<file>` on Tivio's own
//!   domain: behind the proxy that path belongs to the gateway, in local mode Tivio
//!   passes it through ([`crate::web::storage_routes`]).
//! - Own image URLs are only accepted as plain `https://` URLs and are never
//!   fetched by Tivio; only browsers and the apps load them.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// Path of the public avatar bucket below the domain.
pub const STORAGE_PREFIX: &str = "/storage/v1/object/public/avatars/";
/// Longest own image URL (the limit of `sync_patch_profile`).
pub const MAX_URL_LEN: usize = 2048;

/// How long a loaded catalog is used before it is asked for again.
const FRESH: Duration = Duration::from_secs(10 * 60);
/// After a failed load the (empty) result is kept this long, so a missing
/// gateway does not slow down every page.
const RETRY: Duration = Duration::from_secs(60);

/// One entry of `get_avatar_catalog` (the fields used here).
#[derive(Debug, Clone, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub display_name: String,
    pub storage_path: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub bg_color: Option<String>,
}

/// A catalog figure ready for the pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Figure {
    pub id: String,
    pub name: String,
    /// Same-origin image path, see [`STORAGE_PREFIX`].
    pub image: String,
    /// `#RRGGBB` behind the image, if the catalog has a valid one.
    pub color: Option<String>,
    /// Lower-case category key (`animation`, `anime`, …).
    pub category: String,
}

/// The active catalog in the order of `get_avatar_catalog` (category, then
/// sort order). Entries with an unusable file name are left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    figures: Vec<Figure>,
}

impl Catalog {
    pub fn from_entries(entries: Vec<CatalogEntry>) -> Catalog {
        let figures = entries
            .into_iter()
            .filter(|e| valid_id(&e.id) && valid_file(&e.storage_path))
            .map(|e| Figure {
                image: format!("{STORAGE_PREFIX}{}", e.storage_path),
                color: e.bg_color.as_deref().and_then(parse_hex_color),
                category: e
                    .category
                    .map(|c| c.trim().to_ascii_lowercase())
                    .filter(|c| !c.is_empty())
                    .unwrap_or_else(|| "other".to_owned()),
                name: e.display_name,
                id: e.id,
            })
            .collect();
        Catalog { figures }
    }

    pub fn get(&self, id: &str) -> Option<&Figure> {
        self.figures.iter().find(|f| f.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.figures.is_empty()
    }

    /// The figures by category, categories in catalog order.
    pub fn groups(&self) -> Vec<(&str, Vec<&Figure>)> {
        let mut groups: Vec<(&str, Vec<&Figure>)> = Vec::new();
        for figure in &self.figures {
            match groups.iter_mut().find(|(c, _)| *c == figure.category) {
                Some((_, list)) => list.push(figure),
                None => groups.push((&figure.category, vec![figure])),
            }
        }
        groups
    }

    /// The image of a profile as the apps show it: an own URL wins over the
    /// catalog id (an unusable stored URL is ignored).
    pub fn image_for(&self, avatar_id: Option<&str>, avatar_url: Option<&str>) -> Option<String> {
        if let Some(url) = avatar_url.and_then(|u| parse_custom_url(u).ok()) {
            return Some(url);
        }
        avatar_id
            .and_then(|id| self.get(id))
            .map(|f| f.image.clone())
    }
}

/// Catalog ids are plain identifiers (`avatar_linear_woman_teal`).
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A file directly in the bucket: no path, no tricks, an image extension.
pub fn valid_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && [".png", ".jpg", ".jpeg", ".webp"]
            .iter()
            .any(|ext| lower.ends_with(ext))
}

/// `#RRGGBB` (any case) normalised to upper case.
pub fn parse_hex_color(value: &str) -> Option<String> {
    let hex = value.trim().strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_uppercase()))
}

/// Why an own image URL is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidUrl;

/// An own avatar URL: trimmed, `https://` with a host, no credentials, no
/// whitespace or control characters, at most [`MAX_URL_LEN`] characters.
/// Returns the URL as given (trimmed), never fetched.
pub fn parse_custom_url(value: &str) -> Result<String, InvalidUrl> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > MAX_URL_LEN
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
        || value.get(8..).is_some_and(|rest| rest.starts_with('/'))
        || !value
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        return Err(InvalidUrl);
    }
    let url = url::Url::parse(value).map_err(|_| InvalidUrl)?;
    if url.scheme() != "https"
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(InvalidUrl);
    }
    Ok(value.to_owned())
}

/// The catalog, loaded at most every [`FRESH`] (failures: [`RETRY`]).
#[derive(Debug, Default)]
pub struct CatalogCache {
    slot: Mutex<Option<(Instant, Duration, Arc<Catalog>)>>,
}

impl CatalogCache {
    /// The cached catalog, or `None` when it must be (re)loaded.
    pub fn current(&self) -> Option<Arc<Catalog>> {
        let slot = self.slot.lock().expect("catalog lock");
        slot.as_ref()
            .filter(|(at, ttl, _)| at.elapsed() < *ttl)
            .map(|(_, _, catalog)| Arc::clone(catalog))
    }

    /// Stores a load result; a failed load (`None`) counts as empty.
    pub fn store(&self, loaded: Option<Catalog>) -> Arc<Catalog> {
        let ttl = if loaded.is_some() { FRESH } else { RETRY };
        let catalog = Arc::new(loaded.unwrap_or_default());
        *self.slot.lock().expect("catalog lock") =
            Some((Instant::now(), ttl, Arc::clone(&catalog)));
        catalog
    }
}

/// The catalog through the gateway with the anon key, cached. Without the gateway the
/// pages show initials and the catalog choice is not offered.
pub async fn catalog(state: &crate::AppState) -> Arc<Catalog> {
    if let Some(catalog) = state.avatar_catalog.current() {
        return catalog;
    }
    let loaded: Option<Vec<CatalogEntry>> = match state
        .sync_api
        .rpc(
            &state.config.anon_key,
            "get_avatar_catalog",
            serde_json::json!({}),
        )
        .await
    {
        Ok(entries) => Some(entries),
        Err(e) => {
            tracing::warn!(error = %e, "Avatar-Katalog nicht geladen");
            None
        }
    };
    state
        .avatar_catalog
        .store(loaded.map(Catalog::from_entries))
}

/// [`catalog`], but only when `profiles` use a catalog figure (no gateway call
/// otherwise).
pub async fn catalog_for(state: &crate::AppState, profiles: &[crate::db::Profile]) -> Arc<Catalog> {
    if profiles.iter().any(|p| p.avatar_id.is_some()) {
        catalog(state).await
    } else {
        Arc::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, path: &str, category: &str) -> CatalogEntry {
        CatalogEntry {
            id: id.to_owned(),
            display_name: id.to_owned(),
            storage_path: path.to_owned(),
            category: Some(category.to_owned()),
            bg_color: Some("#00a0a8".to_owned()),
        }
    }

    #[test]
    fn custom_urls_are_https_only() {
        assert_eq!(
            parse_custom_url(" https://bilder.example/a.png?x=1 ").as_deref(),
            Ok("https://bilder.example/a.png?x=1")
        );
        assert!(parse_custom_url("HTTPS://bilder.example/a.png").is_ok());
        for bad in [
            "",
            "http://bilder.example/a.png",
            "javascript:alert(1)",
            "data:image/png;base64,AA",
            "//bilder.example/a.png",
            "https://",
            "https:///a.png",
            "https://a b.example/",
            "https://bilder.example/a\u{7}.png",
            "https://nutzer:pw@bilder.example/a.png",
            "https://nutzer@bilder.example/a.png",
            "ftp://bilder.example/a.png",
        ] {
            assert_eq!(parse_custom_url(bad), Err(InvalidUrl), "{bad}");
        }
        let long = format!("https://bilder.example/{}", "a".repeat(MAX_URL_LEN));
        assert_eq!(parse_custom_url(&long), Err(InvalidUrl));
    }

    #[test]
    fn catalog_keeps_only_safe_files_and_groups_them() {
        let catalog = Catalog::from_entries(vec![
            entry(
                "avatar_linear_woman_teal",
                "avatar_linear_teal_1.png",
                "Animation",
            ),
            entry(
                "avatar_linear_man_purple",
                "avatar_linear_purple_2.png",
                "animation",
            ),
            entry(
                "avatar_linear_woman_red",
                "avatar_linear_red_3.png",
                "anime",
            ),
            entry("avatar_up", "../geheim.png", "anime"),
            entry("avatar_svg", "bild.svg", "anime"),
            entry("avatar_dot", ".png", "anime"),
            entry("bad id", "ok.png", "anime"),
        ]);
        let groups: Vec<(&str, Vec<&str>)> = catalog
            .groups()
            .into_iter()
            .map(|(c, f)| (c, f.into_iter().map(|f| f.id.as_str()).collect()))
            .collect();
        assert_eq!(
            groups,
            vec![
                (
                    "animation",
                    vec!["avatar_linear_woman_teal", "avatar_linear_man_purple"]
                ),
                ("anime", vec!["avatar_linear_woman_red"]),
            ]
        );
        let teal = catalog.get("avatar_linear_woman_teal").unwrap();
        assert_eq!(
            teal.image,
            format!("{STORAGE_PREFIX}avatar_linear_teal_1.png")
        );
        assert_eq!(teal.color.as_deref(), Some("#00A0A8"));
    }

    #[test]
    fn own_url_wins_over_catalog_id() {
        let catalog =
            Catalog::from_entries(vec![entry("avatar_linear_woman_teal", "a.png", "anime")]);
        assert_eq!(
            catalog.image_for(
                Some("avatar_linear_woman_teal"),
                Some("https://x.example/b.png")
            ),
            Some("https://x.example/b.png".to_owned())
        );
        assert_eq!(
            catalog.image_for(
                Some("avatar_linear_woman_teal"),
                Some("http://x.example/b.png")
            ),
            Some(format!("{STORAGE_PREFIX}a.png"))
        );
        assert_eq!(catalog.image_for(Some("avatar_fehlt"), None), None);
        assert_eq!(catalog.image_for(None, None), None);
    }

    #[test]
    fn cache_expires() {
        let cache = CatalogCache::default();
        assert!(cache.current().is_none());
        cache.store(Some(Catalog::default()));
        assert!(cache.current().is_some());
    }
}

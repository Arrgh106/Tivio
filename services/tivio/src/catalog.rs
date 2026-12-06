//! The add-on's `catalog` answers: search (Stremio's `search` extra) over
//! TMDB, in the central TMDB language ([`crate::tmdb_discover`]).
//!
//! Titles are named by their IMDb id (`tt...`) where TMDB knows it, else by
//! `tmdb:<id>`. Search answers are kept for [`SEARCH_TTL`] (answers only; a
//! TMDB failure is an empty list and is not remembered, nor is an answer
//! in which an id lookup failed). Nothing here
//! carries a key or an add-on key.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::AppState;
use crate::tmdb::TtlCache;
use crate::tmdb_discover::{self as discover, Item, Kind, Source};

/// How long a search answer is reused.
const SEARCH_TTL: Duration = Duration::from_secs(15 * 60);
const SEARCH_CACHE_MAX: usize = 256;
/// Longest query handed on to TMDB (characters).
const MAX_QUERY_CHARS: usize = 200;

type SearchKey = (Kind, String, String);

static SEARCHES: Mutex<Option<TtlCache<SearchKey, Value>>> = Mutex::new(None);

/// The manifest's catalogs: one search per type.
pub fn manifest_catalogs() -> Vec<Value> {
    ["movie", "series"]
        .into_iter()
        .map(|kind| {
            json!({
                "type": kind,
                "id": SEARCH_ID,
                "name": "Suche",
                "extra": [{"name": "search", "isRequired": true}],
            })
        })
        .collect()
}

/// The id of the search catalog.
pub const SEARCH_ID: &str = "tivio-search";

/// Parses Stremio's extra segment `search=...&skip=...&genre=...`
/// (percent-decoded; the segment must come without `.json` and not yet
/// decoded). A part without `=` is a key with an empty value.
pub fn parse_extra(s: &str) -> HashMap<String, String> {
    form_urlencoded::parse(s.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// The first page (20) of TMDB's search for `query` as `{"metas": [...]}`.
/// A blank query, TMDB without a key and any TMDB failure give an empty
/// list.
pub async fn search(state: &AppState, kind: Kind, query: &str, lang: &str) -> Value {
    let query: String = query.trim().chars().take(MAX_QUERY_CHARS).collect();
    if query.is_empty() {
        return empty();
    }
    let cache_key = (kind, lang.to_owned(), query.to_lowercase());
    let cached = SEARCHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .and_then(|c| c.get(&cache_key, Instant::now()));
    if let Some(answer) = cached {
        return answer;
    }
    let items = match discover::list(state, kind, &Source::Search(query), 1, lang).await {
        Ok(items) => items,
        Err(e) => {
            tracing::debug!(error = %e, "Katalog: Suche ohne Ergebnis");
            return empty();
        }
    };
    let (ids, conclusive) = discover::stremio_ids_checked(state, &items).await;
    let answer = json!({
        "metas": items.iter().zip(&ids).map(|(item, id)| meta_preview(item, id)).collect::<Vec<_>>(),
    });
    // An id lookup failed: a `tmdb:<id>` here may be a `tt...` on the next
    // request, so the answer is not kept.
    if !conclusive {
        return answer;
    }
    SEARCHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(|| TtlCache::new(SEARCH_CACHE_MAX))
        .insert(cache_key, answer.clone(), SEARCH_TTL, Instant::now());
    answer
}

/// `{"metas": []}`.
pub fn empty() -> Value {
    json!({ "metas": [] })
}

/// One entry of a catalog; absent values are left out.
fn meta_preview(item: &Item, id: &str) -> Value {
    let mut meta = Map::new();
    meta.insert("id".into(), json!(id));
    meta.insert("type".into(), json!(item.kind.as_stremio()));
    meta.insert("name".into(), json!(item.name));
    if let Some(poster) = &item.poster {
        meta.insert("poster".into(), json!(poster));
    }
    if let Some(year) = &item.year {
        meta.insert("releaseInfo".into(), json!(year));
    }
    if let Some(overview) = &item.overview {
        meta.insert("description".into(), json!(overview));
    }
    Value::Object(meta)
}

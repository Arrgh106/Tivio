//! Root's page "Serien-Reihenfolge" under `/manage/verwaltung/serien-reihenfolge`: which
//! episode order (aired, DVD or absolute) Tivio shows for a series
//! ([`crate::series_order`]). Tivio detects the order from the household
//! library; Root can set it for all accounts or take it back to automatic.
//!
//! The search finds a series by IMDb id (`tt…`), TVDB id or name (TVDB's
//! search). Every series shown has a row: its name, the order detected (or
//! set), and a choice "Automatisch / Ausstrahlung / DVD / Absolut" that
//! offers only the orders TVDB knows for it (aired always; an order Root
//! set earlier stays selectable). Below the search result the page lists
//! every series with an order set. Saving goes through the bar of unsaved
//! changes (`settings-form.js`; without script the form has a save button
//! of its own) and writes only the rows that differ from what is stored;
//! each change has an audit entry (`series_order.update`, order or `auto`).
//! The cached `meta` of the series is dropped by [`series_order::set_override`],
//! so the next request follows the new order.
//!
//! Without TVDB access (not stored, or not readable) the page cannot search
//! and says so; the stored orders are still listed (without names) and can
//! be taken back. Root only ([`Admin`]): `404` for user sessions. The page
//! shows no keys; TVDB's answers are shown as names and orders only.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Form, Router};
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::json;

use super::admin::{Admin, internal};
use super::layout::{self, Nav};
use super::sources::see_other;
use super::{STATIC_PREFIX, asset_version};
use crate::AppState;
use crate::addon::tvdb_credentials;
use crate::db;
use crate::i18n::{Lang, Texts};
use crate::series_order::{self, Order, OrderSource};
use crate::tvdb::{Credentials, SeriesInfo, TvdbError};

pub const SERIES_ORDER_PATH: &str = "/manage/verwaltung/serien-reihenfolge";

/// Series listed with a stored order at most.
const MAX_OVERRIDES: i64 = 50;
/// Rows a save may carry at most (search hits plus stored orders).
const MAX_ROWS: usize = 100;
/// Longest search text (characters).
const MAX_QUERY_CHARS: usize = 100;
/// How long TVDB may take for the rows of a page.
const LOOKUP_BUDGET: Duration = Duration::from_secs(6);
/// Audit action of a change; the target is `series:{tvdb id}`.
const AUDIT_ACTION: &str = "series_order.update";
/// Audit action of "Alle neu erkennen"; the target is `series:*`.
const AUDIT_REDETECT: &str = "series_order.redetect";

pub fn routes() -> Router<AppState> {
    Router::new().route(SERIES_ORDER_PATH, get(page).post(save))
}

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    #[serde(default)]
    q: String,
    /// Series changed by the save this page follows.
    #[serde(default)]
    gespeichert: Option<u32>,
    /// Follows "Alle neu erkennen".
    #[serde(default)]
    neu: Option<u32>,
}

struct ChoiceView {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

struct RowView {
    id: u64,
    name: String,
    year: Option<String>,
    /// The order in force: `aired`, `dvd` or `absolute`.
    order: &'static str,
    /// `auto` or `admin`.
    source: &'static str,
    /// "Erkannt: DVD" / "Festgelegt: DVD".
    status: String,
    choices: Vec<ChoiceView>,
}

#[derive(Template)]
#[template(path = "admin_series_order.html")]
struct SeriesOrderTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    action: &'static str,
    static_prefix: &'static str,
    asset_version: &'static str,
    /// TVDB access stored and readable.
    searchable: bool,
    query: &'a str,
    /// `None`: nothing searched.
    results: Option<Vec<RowView>>,
    overrides: Vec<RowView>,
    notice: Option<String>,
    error: Option<&'static str>,
}

fn order_label(t: &'static Texts, order: Order) -> &'static str {
    match order {
        Order::Aired => t.order_aired,
        Order::Dvd => t.order_dvd,
        Order::Absolute => t.order_absolute,
    }
}

fn tvdb_lang(lang: Lang) -> &'static str {
    match lang {
        Lang::De => "deu",
        Lang::En => "eng",
    }
}

/// A search text as TVDB is asked: trimmed, without control characters, at
/// most [`MAX_QUERY_CHARS`].
fn clean_query(query: &str) -> String {
    query
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_QUERY_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// What a search text names.
enum Lookup<'a> {
    Imdb(&'a str),
    Tvdb(u64),
    Name(&'a str),
}

fn lookup(query: &str) -> Lookup<'_> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if query.strip_prefix("tt").is_some_and(digits) {
        return Lookup::Imdb(query);
    }
    match query.parse::<u64>() {
        Ok(id) if digits(query) && id > 0 && i64::try_from(id).is_ok() => Lookup::Tvdb(id),
        _ => Lookup::Name(query),
    }
}

/// The series ids a search text leads to (in TVDB's order); `Err` when TVDB
/// could not be asked.
async fn find(
    state: &AppState,
    creds: &Credentials,
    lang: Lang,
    query: &str,
    deadline: Instant,
) -> Result<Vec<u64>, TvdbError> {
    match lookup(query) {
        Lookup::Tvdb(id) => Ok(vec![id]),
        Lookup::Imdb(imdb) => Ok(state
            .tvdb
            .series_for_remote_id(creds, imdb, deadline)
            .await?
            .into_iter()
            .collect()),
        Lookup::Name(name) => Ok(state
            .tvdb
            .search_series(creds, name, tvdb_lang(lang), deadline)
            .await?
            .into_iter()
            .map(|hit| hit.id)
            .collect()),
    }
}

/// The row of series `id`: name and orders from TVDB (when asked and
/// answering), the order in force from [`series_order::effective_until`]
/// within the page's `deadline` (a detection still running goes on on its
/// own; the row then says "erkennt …" with the order for now).
async fn row(
    state: &AppState,
    creds: Option<&Credentials>,
    lang: Lang,
    id: u64,
    deadline: Instant,
) -> Option<RowView> {
    let t = lang.texts();
    let info: Option<SeriesInfo> = match creds {
        Some(creds) => state
            .tvdb
            .series_info(creds, id, tvdb_lang(lang), deadline)
            .await
            .ok(),
        None => None,
    };
    let imdb = info.as_ref().and_then(|i| i.imdb.as_deref());
    let effective = series_order::effective_until(state, id, imdb, deadline).await;
    let fixed = (effective.source == OrderSource::Admin).then_some(effective.order);
    let offered = |tvdb: &str| {
        info.as_ref()
            .is_some_and(|i| i.orders.iter().any(|o| o == tvdb))
    };
    let mut choices = vec![ChoiceView {
        value: "",
        label: t.order_auto,
        selected: fixed.is_none(),
    }];
    for order in [Order::Aired, Order::Dvd, Order::Absolute] {
        // Aired always; another order when TVDB knows it, or Root set it.
        if order == Order::Aired || offered(order.as_tvdb()) || fixed == Some(order) {
            choices.push(ChoiceView {
                value: order.as_str(),
                label: order_label(t, order),
                selected: fixed == Some(order),
            });
        }
    }
    // A series TVDB does not know (or without access) only to take back.
    if info.is_none() && fixed.is_none() {
        return None;
    }
    let (status, source) = match effective.source {
        OrderSource::Auto if !effective.complete => (t.series_order_detecting, "auto"),
        OrderSource::Auto => (t.series_order_detected, "auto"),
        OrderSource::Admin => (t.series_order_fixed, "admin"),
    };
    Some(RowView {
        id,
        name: info.as_ref().map_or_else(
            || t.series_order_unknown_name.replace("{id}", &id.to_string()),
            |i| i.name.clone(),
        ),
        year: info.as_ref().and_then(|i| i.year.clone()),
        order: effective.order.as_str(),
        source,
        status: status.replace("{order}", order_label(t, effective.order)),
        choices,
    })
}

/// The series with an order set, newest change first.
async fn stored_overrides(state: &AppState) -> Result<Vec<u64>, sqlx::Error> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT tvdb_series FROM tivio.series_order
          WHERE override IS NOT NULL ORDER BY updated_at DESC, tvdb_series LIMIT $1",
    )
    .bind(MAX_OVERRIDES)
    .fetch_all(&state.db)
    .await?;
    Ok(ids
        .into_iter()
        .filter_map(|id| u64::try_from(id).ok())
        .collect())
}

async fn page(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Query(params): Query<PageQuery>,
) -> Response {
    let t = lang.texts();
    let creds = tvdb_credentials(&state).await;
    let deadline = Instant::now() + LOOKUP_BUDGET;
    let query = clean_query(&params.q);
    let mut error = None;
    let mut searched: Option<Vec<u64>> = None;
    if let (Some(creds), false) = (&creds, query.is_empty()) {
        match find(&state, creds, lang, &query, deadline).await {
            Ok(ids) => searched = Some(ids),
            Err(_) => error = Some(t.series_order_search_failed),
        }
    }
    let stored = match stored_overrides(&state).await {
        Ok(ids) => ids,
        Err(e) => return internal(lang, e),
    };
    let shown: HashSet<u64> = searched.iter().flatten().copied().collect();
    let results = join_all(
        searched
            .iter()
            .flatten()
            .map(|id| row(&state, creds.as_ref(), lang, *id, deadline)),
    )
    .await;
    let results = searched
        .is_some()
        .then(|| results.into_iter().flatten().collect());
    let overrides = join_all(
        stored
            .iter()
            .filter(|id| !shown.contains(id))
            .map(|id| row(&state, creds.as_ref(), lang, *id, deadline)),
    )
    .await
    .into_iter()
    .flatten()
    .collect();
    let saved = params.gespeichert;
    let notice = saved
        .map(|n| {
            if n == 0 {
                t.series_order_unchanged.to_owned()
            } else {
                t.series_order_saved.replace("{n}", &n.to_string())
            }
        })
        .or_else(|| params.neu.map(|_| t.series_order_redetected.to_owned()));
    let body = layout::render(&SeriesOrderTemplate {
        t,
        csrf: &root.csrf,
        action: SERIES_ORDER_PATH,
        static_prefix: STATIC_PREFIX,
        asset_version: asset_version(),
        searchable: creds.is_some(),
        query: &query,
        results,
        overrides,
        notice,
        error,
    });
    (
        StatusCode::OK,
        layout::page(
            lang,
            t.nav_admin_series_order,
            Some(root.viewer(Nav::AdminSeriesOrder)),
            body,
        ),
    )
        .into_response()
}

/// Sets or takes back the orders of the submitted rows (`serie` = id,
/// `o:<id>` = `aired`, `dvd`, `absolute` or empty for automatic); only the
/// rows that differ from what is stored are written. Nothing is written
/// unless every row is valid.
async fn save(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let bad = || StatusCode::BAD_REQUEST.into_response();
    if form.iter().any(|(n, _)| n == "neu_erkennen") {
        return redetect(&state, lang, &root).await;
    }
    let mut wanted: Vec<(u64, Option<Order>)> = Vec::new();
    let mut seen = HashSet::new();
    let values: HashMap<&str, &str> = form
        .iter()
        .filter_map(|(n, v)| n.strip_prefix("o:").map(|id| (id, v.as_str())))
        .collect();
    for (name, value) in &form {
        if name != "serie" {
            continue;
        }
        // Stored as `bigint`: an id past its range is no series.
        let Some(id) = value
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0 && i64::try_from(*id).is_ok())
        else {
            return bad();
        };
        if !seen.insert(id) {
            continue;
        }
        let Some(choice) = values.get(id.to_string().as_str()) else {
            continue;
        };
        let order = match choice.trim() {
            "" => None,
            name => match Order::parse(name) {
                Some(order) => Some(order),
                None => return bad(),
            },
        };
        wanted.push((id, order));
    }
    if wanted.len() > MAX_ROWS {
        return bad();
    }
    let query = form
        .iter()
        .find(|(n, _)| n == "q")
        .map(|(_, v)| clean_query(v))
        .unwrap_or_default();
    let ids: Vec<i64> = wanted
        .iter()
        .filter_map(|(id, _)| i64::try_from(*id).ok())
        .collect();
    let stored: Vec<(i64, Option<String>)> = match sqlx::query_as(
        "SELECT tvdb_series, override FROM tivio.series_order WHERE tvdb_series = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&state.db)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let stored: HashMap<u64, Option<Order>> = stored
        .into_iter()
        .map(|(id, order)| (id as u64, order.as_deref().and_then(Order::parse)))
        .collect();
    let mut changed = 0u32;
    for (id, order) in wanted {
        if stored.get(&id).copied().flatten() == order {
            continue;
        }
        let result = async {
            series_order::set_override(&state.db, id, order).await?;
            db::audit(
                &state.db,
                &root.actor,
                AUDIT_ACTION,
                &format!("series:{id}"),
                json!({"order": order.map_or("auto", Order::as_str)}),
            )
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))
        }
        .await;
        if let Err(e) = result {
            return internal(lang, e);
        }
        changed += 1;
    }
    let mut next = form_urlencoded::Serializer::new(String::new());
    if !query.is_empty() {
        next.append_pair("q", &query);
    }
    next.append_pair("gespeichert", &changed.to_string());
    see_other(&format!("{SERIES_ORDER_PATH}?{}", next.finish()))
}

/// "Alle neu erkennen": see [`series_order::redetect_all`].
async fn redetect(state: &AppState, lang: Lang, root: &super::Root) -> Response {
    let series = match series_order::redetect_all(&state.db).await {
        Ok(n) => n,
        Err(e) => return internal(lang, e),
    };
    if let Err(e) = db::audit(
        &state.db,
        &root.actor,
        AUDIT_REDETECT,
        "series:*",
        json!({"series": series}),
    )
    .await
    {
        return internal(lang, e);
    }
    see_other(&format!("{SERIES_ORDER_PATH}?neu=1"))
}

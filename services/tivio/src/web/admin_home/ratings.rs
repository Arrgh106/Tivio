//! The tab "Ohne Freigabe" of Root's page "Startseite" ([`RATINGS_PATH`]):
//! age ratings set by Root, certifications of the server's country
//! ([`crate::certifications`]; a rating set for another country is shown
//! as such and does not count).
//!
//! A row or folder filtered by age rating leaves out every title no source
//! rates (TMDB, in Germany Wikidata, Root); those seen lately are listed here
//! ([`title_facts::unrated`], the latest [`title_facts::UNRATED_MAX`], kept
//! in memory: after a restart the list fills again as the filtered rows are
//! built). Root can rate them, rate any title found by a TMDB search, and
//! change or remove the ratings set before. Every title has a small form of
//! its own (works without script); saving drops the cached lists of all
//! age-filtered rows and folders ([`catalog::forget_age_filtered`]), so the
//! rating counts at once. Audit entries `title_rating.set` and
//! `title_rating.clear` (target `title:{kind}:tmdb:{id}`).
//! Root only ([`Admin`]): `404` for user sessions.

use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::json;

use super::filter_form::{RatingChoice, Ratings};
use super::{RATINGS_PATH, Tab, form_value};
use crate::AppState;
use crate::catalog;
use crate::certifications;
use crate::db;
use crate::i18n::{Lang, Texts};
use crate::title_facts::{self, ManualRating};
use crate::tmdb::Lane;
use crate::tmdb_discover::{self as discover, Kind};
use crate::web::admin::{Admin, internal};
use crate::web::layout::{self, Nav};
use crate::web::sources::see_other;

/// Root's ratings listed at most.
const MAX_MANUAL: i64 = 100;
/// How long the names of Root's ratings may take together.
const NAMES_WAIT: Duration = Duration::from_secs(4);
/// Longest search query (characters).
const MAX_QUERY_CHARS: usize = 100;
const AUDIT_SET: &str = "title_rating.set";
const AUDIT_CLEAR: &str = "title_rating.clear";

pub fn routes() -> Router<AppState> {
    Router::new().route(RATINGS_PATH, get(page).post(save))
}

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    /// What the request this page follows did: `set`, `cleared`.
    #[serde(default)]
    hinweis: String,
    /// A search for a title to rate, and its kind (`movie`, `series`).
    #[serde(default)]
    q: String,
    #[serde(default)]
    art: String,
}

/// One title with its rating form.
struct TitleView {
    kind: &'static str,
    tmdb: u64,
    name: String,
    /// "1999 · Film".
    detail: String,
    poster: Option<String>,
    /// The country's ladder for the title's kind (empty: not known now).
    fsks: Vec<RatingChoice>,
    /// One of `fsks` is chosen (else the select asks for a choice first).
    chosen: bool,
    /// Root's rating as shown (then "zurücksetzen" is offered); one of
    /// another country says that it does not count.
    manual: Option<String>,
    /// "gesetzt am 07.12.2026".
    set_info: String,
}

#[derive(Template)]
#[template(path = "admin_home_ratings.html")]
struct RatingsTemplate<'a> {
    t: &'static Texts,
    head: String,
    csrf: &'a str,
    action: &'static str,
    notice: Option<&'static str>,
    error: Option<&'static str>,
    unrated: Vec<TitleView>,
    manual: Vec<TitleView>,
    q: String,
    art: &'static str,
    /// The results of a search (`None`: no search).
    results: Option<Vec<TitleView>>,
    search_failed: bool,
    /// Root's ratings could not all be named in time.
    names_late: bool,
    /// A ladder of the server's country is not known now.
    ratings_unavailable: bool,
}

fn kind_of(value: &str) -> Option<Kind> {
    match value {
        "movie" => Some(Kind::Movie),
        "series" => Some(Kind::Series),
        _ => None,
    }
}

fn kind_label(t: &'static Texts, kind: Kind) -> &'static str {
    match kind {
        Kind::Movie => t.home_kind_one_movie,
        Kind::Series => t.home_kind_one_series,
    }
}

/// The ladder of `kind` with `current` chosen.
fn fsks(ratings: &Ratings, kind: Kind, current: Option<&str>) -> Vec<RatingChoice> {
    ratings
        .of(kind)
        .unwrap_or_default()
        .iter()
        .map(|c| RatingChoice {
            value: c.certification.clone(),
            label: certifications::label(&ratings.country, &c.certification),
            selected: Some(c.certification.as_str()) == current,
        })
        .collect()
}

/// Root's rating as shown: its label, or for another country the label
/// with the note that it does not count.
fn manual_label(t: &'static Texts, ratings: &Ratings, manual: &ManualRating) -> String {
    let label = certifications::label(&manual.country, &manual.certification);
    if manual.country == ratings.country {
        label
    } else {
        t.home_rating_foreign_manual
            .replace("{label}", &label)
            .replace("{country}", &manual.country)
    }
}

#[allow(clippy::too_many_arguments)]
fn title_view(
    t: &'static Texts,
    ratings: &Ratings,
    kind: Kind,
    tmdb: u64,
    name: String,
    year: Option<&str>,
    poster: Option<String>,
    manual: Option<&ManualRating>,
) -> TitleView {
    let mut detail = Vec::new();
    if let Some(year) = year.filter(|y| !y.is_empty()) {
        detail.push(year.to_owned());
    }
    detail.push(kind_label(t, kind).to_owned());
    let current = manual
        .filter(|m| m.country == ratings.country)
        .map(|m| m.certification.as_str());
    let fsks = fsks(ratings, kind, current);
    TitleView {
        kind: kind.as_stremio(),
        tmdb,
        name,
        detail: detail.join(" · "),
        poster,
        chosen: fsks.iter().any(|c| c.selected),
        fsks,
        manual: manual.map(|m| manual_label(t, ratings, m)),
        set_info: String::new(),
    }
}

async fn page(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Query(params): Query<PageQuery>,
) -> Response {
    let t = lang.texts();
    let notice = match params.hinweis.as_str() {
        "set" => Some(t.home_rating_set),
        "cleared" => Some(t.home_rating_cleared),
        _ => None,
    };
    render(&state, lang, &root, notice, None, &params).await
}

async fn render(
    state: &AppState,
    lang: Lang,
    root: &crate::web::Root,
    notice: Option<&'static str>,
    error: Option<&'static str>,
    params: &PageQuery,
) -> Response {
    let t = lang.texts();
    let manual_rows = match title_facts::manual_ratings(&state.db, MAX_MANUAL).await {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let tmdb_lang = discover::central_language(state).await;
    let ratings = Ratings::load(state).await;
    // The names of Root's ratings (cached details), all within NAMES_WAIT.
    let deadline = Instant::now() + NAMES_WAIT;
    let mut names_late = false;
    let mut manual = Vec::new();
    for (kind, tmdb, manual_rating, _by, at) in &manual_rows {
        let left = deadline.saturating_duration_since(Instant::now());
        let item = if left.is_zero() {
            None
        } else {
            let lookup = crate::catalog_list::item_of(
                state,
                *kind,
                format!("tmdb:{tmdb}"),
                &tmdb_lang,
                Instant::now(),
            );
            tokio::time::timeout(left, lookup).await.ok()
        };
        let item = match item {
            Some(Ok(item)) => item,
            Some(Err(_)) => None,
            None => {
                names_late = true;
                None
            }
        };
        let (name, year, poster) = match item {
            Some(item) => (item.name, item.year, item.poster),
            None => (format!("TMDB {tmdb}"), None, None),
        };
        let mut view = title_view(
            t,
            &ratings,
            *kind,
            *tmdb,
            name,
            year.as_deref(),
            poster,
            Some(manual_rating),
        );
        view.set_info = jiff::Timestamp::from_second(*at)
            .map(|ts| {
                let day = ts.to_zoned(jiff::tz::TimeZone::UTC).date();
                t.home_rating_set_on.replace(
                    "{date}",
                    &format!("{:02}.{:02}.{}", day.day(), day.month(), day.year()),
                )
            })
            .unwrap_or_default();
        manual.push(view);
    }
    let unrated = title_facts::unrated()
        .into_iter()
        .map(|u| {
            let mut view = title_view(
                t,
                &ratings,
                u.kind,
                u.tmdb,
                u.name,
                u.year.as_deref(),
                u.poster,
                None,
            );
            // A rating the country's ladder does not hold.
            if let Some(found) = &u.found {
                view.detail.push_str(" · ");
                view.detail.push_str(
                    &t.home_unrated_off_ladder
                        .replace("{label}", &certifications::label(&ratings.country, found)),
                );
            }
            view
        })
        .collect();
    let art = match kind_of(&params.art) {
        Some(Kind::Series) => "series",
        _ => "movie",
    };
    let q: String = params.q.trim().chars().take(MAX_QUERY_CHARS).collect();
    let (results, search_failed) = if q.is_empty() {
        (None, false)
    } else {
        let kind = kind_of(art).unwrap_or(Kind::Movie);
        let source = discover::Source::Search(q.clone());
        match discover::list_in(state, Lane::Interactive, kind, &source, 1, &tmdb_lang).await {
            Ok(items) => {
                let mut views = Vec::new();
                for item in items.into_iter().take(20) {
                    let current = title_facts::manual_rating(&state.db, kind, item.tmdb)
                        .await
                        .ok()
                        .flatten();
                    views.push(title_view(
                        t,
                        &ratings,
                        kind,
                        item.tmdb,
                        item.name,
                        item.year.as_deref(),
                        item.poster,
                        current.as_ref(),
                    ));
                }
                (Some(views), false)
            }
            Err(e) => {
                tracing::debug!(error = %e, "Ohne Freigabe: Suche ohne Ergebnis");
                (Some(Vec::new()), true)
            }
        }
    };
    let body = layout::render(&RatingsTemplate {
        t,
        head: super::head(t, Tab::Ratings),
        csrf: &root.csrf,
        action: RATINGS_PATH,
        notice,
        error,
        unrated,
        manual,
        q,
        art,
        results,
        search_failed,
        names_late,
        ratings_unavailable: ratings.movie.is_none() || ratings.series.is_none(),
    });
    (
        if error.is_some() {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        },
        layout::page(
            lang,
            t.nav_admin_home,
            Some(root.viewer(Nav::AdminHome)),
            body,
        ),
    )
        .into_response()
}

/// `set` (with `fsk`) or `clear` the rating of `kind`/`tmdb`; the rating
/// and its audit entry in one transaction. A refused request shows the page
/// again with the search it came from (`q`, `art`).
async fn save(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let t = lang.texts();
    let params = PageQuery {
        q: form_value(&form, "q").unwrap_or_default().to_owned(),
        art: form_value(&form, "art").unwrap_or_default().to_owned(),
        ..PageQuery::default()
    };
    let refuse = |error| render(&state, lang, &root, None, Some(error), &params);
    let kind = form_value(&form, "kind").and_then(kind_of);
    let tmdb = form_value(&form, "tmdb")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0);
    let (Some(kind), Some(tmdb)) = (kind, tmdb) else {
        return refuse(t.home_rating_err_bad).await;
    };
    let target = format!("title:{}:tmdb:{tmdb}", kind.as_stremio());
    let action = form_value(&form, "aktion");
    // A rating to set must be chosen: no default (never FSK 0 by mistake),
    // and on the ladder of the server's country.
    let fsk = match action {
        Some("set") => {
            let ratings = Ratings::load(&state).await;
            let value = form_value(&form, "fsk").map(str::trim).unwrap_or_default();
            let on_ladder = ratings
                .of(kind)
                .is_some_and(|l| certifications::order_of(l, value).is_some());
            if !on_ladder {
                return refuse(ratings.refusal(t)).await;
            }
            Some(ManualRating::new(&ratings.country, value))
        }
        Some("clear") => None,
        _ => return refuse(t.home_rating_err_bad).await,
    };
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    let hint = match &fsk {
        Some(rating) => {
            match title_facts::set_rating(&mut *tx, kind, tmdb, rating, db::ROOT_LABEL).await {
                Ok(()) => {}
                Err(title_facts::RatingError::Invalid) => {
                    return refuse(t.home_rating_err_bad).await;
                }
                Err(e) => return internal(lang, e),
            }
            if let Err(e) = db::audit(
                &mut *tx,
                &root.actor,
                AUDIT_SET,
                &target,
                json!({"country": rating.country, "certification": rating.certification}),
            )
            .await
            {
                return internal(lang, e);
            }
            "set"
        }
        None => {
            match title_facts::clear_rating(&mut *tx, kind, tmdb).await {
                Ok(true) => {
                    if let Err(e) =
                        db::audit(&mut *tx, &root.actor, AUDIT_CLEAR, &target, json!({})).await
                    {
                        return internal(lang, e);
                    }
                }
                Ok(false) => {}
                Err(e) => return internal(lang, e),
            }
            "cleared"
        }
    };
    if let Err(e) = tx.commit().await {
        return internal(lang, e);
    }
    if fsk.is_some() {
        title_facts::forget_unrated(kind, tmdb);
    }
    // The rating may move the title into or out of any age-filtered list.
    catalog::forget_age_filtered();
    see_other(&format!("{RATINGS_PATH}?hinweis={hint}"))
}

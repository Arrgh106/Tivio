//! Filters and filling up of the home-screen rows and collection folders:
//! unfiltered rows unchanged, TMDB discover rows with the filters as query
//! parameters, fixed lists and list sources filtered per title, the age
//! rating (titles without one never shown, Root's rating at once), filters
//! nothing passes (an empty row that ends), mixed rows (each entry with its
//! own `type`, `meta` for both) and folders (included titles unfiltered).
//!
//! The caches are process-wide and the switches global, so the tests run
//! one at a time ([`LOCK`]); every row and folder has an id of its own.

mod common;

use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tivio::AppState;
use tivio::catalog::{self, CatalogRow};
use tivio::central_collections::{self, Folder};
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tivio::title_facts::{self, ManualRating};
use tivio::tmdb_discover::Kind;
use tower::ServiceExt;
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, Request as MockRequest, ResponseTemplate};

const LANG: &str = "de-DE";

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A state with TMDB and Wikidata at the mocks (fallback TMDB key
/// `tmdb-key`).
async fn state(test: &str, tmdb: &MockServer, wikidata: &MockServer) -> Option<AppState> {
    let url = common::db_url(test)?;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state.wikidata = Arc::new(title_facts::Wikidata::new(
        format!("{}/sparql", wikidata.uri()).parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    // Wikidata knows nothing.
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"head": {"vars": []}, "results": {"bindings": []}})),
        )
        .mount(wikidata)
        .await;
    Some(state)
}

/// Forgets what the database knows of the titles `ids` (id mapping, facts,
/// Root's ratings).
async fn forget_titles(state: &AppState, ids: impl IntoIterator<Item = u64>) {
    for id in ids {
        for kind in [Kind::Movie, Kind::Series] {
            title_facts::forget(&state.db, kind, id).await.unwrap();
            title_facts::clear_rating(&state.db, kind, id)
                .await
                .unwrap();
        }
        sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb = $1")
            .bind(i64::try_from(id).unwrap())
            .execute(&state.db)
            .await
            .unwrap();
    }
}

/// A row id no other test (or run) uses.
fn row_id(name: &str) -> String {
    format!(
        "hf-{name}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

fn row(id: &str, kind: &str, template: &str, params: Value, filters: Value) -> CatalogRow {
    CatalogRow {
        id: id.to_owned(),
        kind: kind.to_owned(),
        template: template.to_owned(),
        params,
        name: "Reihe".to_owned(),
        position: 100,
        enabled: true,
        builtin: false,
        source: None,
        filters,
    }
}

async fn page(state: &AppState, row: &CatalogRow, skip: u32) -> Value {
    catalog::page_at(state, row, skip, None, LANG, Instant::now()).await
}

fn ids(page: &Value) -> Vec<String> {
    page["metas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_owned())
        .collect()
}

/// A title of a TMDB list answer.
fn listed(id: u64, rating: f64, extra: Value) -> Value {
    let mut title = json!({
        "id": id, "title": format!("Titel {id}"), "poster_path": "/p.jpg",
        "release_date": "2015-05-01", "vote_average": rating, "vote_count": 500,
        "genre_ids": [28], "original_language": "en",
    });
    for (k, v) in extra.as_object().unwrap() {
        title[k] = v.clone();
    }
    title
}

/// `/3/movie/{id}` (details and facts in one) and its external ids.
async fn mount_movie(tmdb: &MockServer, id: u64, imdb: Option<&str>, details: Value) {
    let mut body = json!({
        "id": id, "title": format!("Film {id}"), "poster_path": "/p.jpg",
        "release_date": "2015-05-01", "vote_average": 7.0, "vote_count": 500,
        "genres": [{"id": 28, "name": "Action"}], "original_language": "en",
        "release_dates": {"results": []},
    });
    for (k, v) in details.as_object().unwrap() {
        body[k] = v.clone();
    }
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}/external_ids")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"imdb_id": imdb})))
        .mount(tmdb)
        .await;
}

/// External ids of every movie and series: no IMDb id (ids stay `tmdb:`).
async fn mount_no_imdb(tmdb: &MockServer) {
    Mock::given(method("GET"))
        .and(path_regex(r"^/3/(movie|tv)/\d+/external_ids$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"imdb_id": null})))
        .mount(tmdb)
        .await;
}

/// German releases `(type, date, certification)`.
fn german(releases: &[(u8, &str, &str)]) -> Value {
    let dates: Vec<Value> = releases
        .iter()
        .map(|(kind, date, cert)| {
            json!({"type": kind, "release_date": format!("{date}T00:00:00.000Z"), "certification": cert})
        })
        .collect();
    json!({"release_dates": {"results": [{"iso_3166_1": "DE", "release_dates": dates}]}})
}

fn days_ago(state: &AppState, days: i64) -> String {
    central_collections::today(state)
        .checked_sub(jiff::Span::new().days(days))
        .unwrap()
        .to_string()
}

async fn requests_to(tmdb: &MockServer, p: &str) -> Vec<MockRequest> {
    tmdb.received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == p)
        .collect()
}

// --- Review focus 1: rows and folders without filters are unchanged --------------

/// A row and a folder without filters give exactly the page they gave
/// before the migration (stored here), whether their source is the stored
/// copy or derived, and TMDB is asked exactly as before (no filter
/// parameters).
#[tokio::test]
async fn unfiltered_rows_and_folders_are_unchanged() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state("unfiltered_rows_and_folders_are_unchanged", &tmdb, &wiki).await else {
        return;
    };
    let base = 6_100_000_u64;
    forget_titles(&s, base + 1..=base + 3).await;
    let results = json!({"results": [
        {"id": base + 1, "title": "Eins", "poster_path": "/1.jpg", "release_date": "2001-02-03",
         "overview": "Erster.", "vote_average": 7.5, "genre_ids": [28]},
        {"id": base + 2, "title": "Zwei", "release_date": "", "vote_average": 0},
        {"id": base + 3, "title": "Drei", "poster_path": "/3.jpg", "release_date": "2003-01-01"}
    ]});
    for p in ["/3/trending/movie/week", "/3/discover/movie"] {
        Mock::given(method("GET"))
            .and(path(p))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(results.clone()))
            .mount(&tmdb)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{}/external_ids", base + 1)))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"imdb_id": "tt6100001"})))
        .mount(&tmdb)
        .await;
    mount_no_imdb(&tmdb).await;
    // The page stored before the migration (same TMDB answers).
    let before = json!({"metas": [
        {"id": "tt6100001", "type": "movie", "name": "Eins",
         "poster": "https://image.tmdb.org/t/p/w500/1.jpg", "releaseInfo": "2001",
         "description": "Erster."},
        {"id": "tmdb:6100002", "type": "movie", "name": "Zwei"},
        {"id": "tmdb:6100003", "type": "movie", "name": "Drei",
         "poster": "https://image.tmdb.org/t/p/w500/3.jpg", "releaseInfo": "2003"}
    ]});

    // A builtin-like row: derived source, then the stored copy (migration).
    let derived = row(&row_id("plain"), "movie", "trending", json!({}), json!({}));
    let mut stored = row(&row_id("copy"), "movie", "trending", json!({}), json!({}));
    stored.source = Some(json!({"type": "tmdb", "template": "trending", "params": {}}));
    assert_eq!(page(&s, &derived, 0).await, before);
    assert_eq!(page(&s, &stored, 0).await, before);

    // A folder: its rule, derived and as the stored copy.
    let rule = json!({"genres": [28], "sort": "popularity.desc"});
    let mut folder = Folder {
        id: uuid::Uuid::new_v4(),
        collection_id: uuid::Uuid::new_v4(),
        title: "Ordner".to_owned(),
        kind: "movie".to_owned(),
        rule: rule.clone(),
        include: Vec::new(),
        exclude: Vec::new(),
        position: 1,
        source: None,
        filters: json!({}),
    };
    let folder_page = central_collections::page_at(&s, &folder, 0, LANG, Instant::now()).await;
    assert_eq!(folder_page, before);
    folder.id = uuid::Uuid::new_v4();
    folder.source = Some(json!({"type": "tmdb", "template": "discover", "params": rule}));
    let folder_page = central_collections::page_at(&s, &folder, 0, LANG, Instant::now()).await;
    assert_eq!(folder_page, before);

    // TMDB was asked as before: no filter parameters.
    for r in requests_to(&tmdb, "/3/trending/movie/week").await {
        let mut keys: Vec<String> = r.url.query_pairs().map(|(k, _)| k.into_owned()).collect();
        keys.sort();
        assert_eq!(keys, ["api_key", "language", "page"], "{}", r.url);
    }
    for r in requests_to(&tmdb, "/3/discover/movie").await {
        let mut pairs: Vec<(String, String)> = r
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .filter(|(k, _)| k != "page" && k != "api_key")
            .collect();
        pairs.sort();
        assert_eq!(
            pairs,
            [
                ("language".to_owned(), "de-DE".to_owned()),
                ("sort_by".to_owned(), "popularity.desc".to_owned()),
                ("with_genres".to_owned(), "28".to_owned()),
            ],
            "{}",
            r.url
        );
    }
}

// --- TMDB discover rows: the filters as query parameters ---------------------------

/// Releases `(country, type, date, certification)`.
fn releases(list: &[(&str, u8, &str, &str)]) -> Value {
    let mut countries: Vec<Value> = Vec::new();
    for (country, kind, date, cert) in list {
        let release = json!({"type": kind, "release_date": format!("{date}T00:00:00.000Z"),
                             "certification": cert});
        match countries.iter_mut().find(|c| c["iso_3166_1"] == *country) {
            Some(c) => c["release_dates"].as_array_mut().unwrap().push(release),
            None => countries.push(json!({"iso_3166_1": country, "release_dates": [release]})),
        }
    }
    json!({"release_dates": {"results": countries}})
}

/// The filters TMDB can apply go out as parameters; the release (by
/// Germany, else the USA, else any country) and the age rating are checked
/// per title, so a title with only Root's rating (no German rating at TMDB)
/// is shown, and one in German cinemas but out on disc in the USA counts as
/// released.
#[tokio::test]
async fn discover_row_sends_filters_and_checks_release_and_age_per_title() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "discover_row_sends_filters_and_checks_release_and_age_per_title",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_101_000_u64;
    let t: Vec<u64> = (1..=5).map(|i| base + i).collect();
    forget_titles(&s, t.clone()).await;
    let today = central_collections::today(&s).to_string();
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .and(query_param("page", "1"))
        .and(query_param("with_genres", "28|12"))
        .and(query_param("without_genres", "27"))
        .and(query_param("primary_release_date.gte", "2000-01-01"))
        .and(query_param("primary_release_date.lte", "2010-12-31"))
        .and(query_param("with_release_type", "2|3|4|5|6"))
        .and(query_param("release_date.lte", today.as_str()))
        .and(query_param("vote_average.gte", "7"))
        .and(query_param("vote_count.gte", "100"))
        .and(query_param("with_original_language", "en"))
        .and(query_param("sort_by", "popularity.desc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": t.iter().map(|id| listed(*id, 8.0, json!({}))).collect::<Vec<_>>()
        })))
        .expect(1)
        .mount(&tmdb)
        .await;
    mount_no_imdb(&tmdb).await;
    let old = days_ago(&s, 900);
    let recently = days_ago(&s, 20);
    // 0: out in Germany, no German rating at TMDB, Root's 12.
    mount_movie(&tmdb, t[0], None, releases(&[("DE", 4, &old, "")])).await;
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        t[0],
        &ManualRating::new("DE", "12"),
        "test",
    )
    .await
    .unwrap();
    // 1: out, Root's 16.
    mount_movie(&tmdb, t[1], None, releases(&[("DE", 4, &old, "12")])).await;
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        t[1],
        &ManualRating::new("DE", "16"),
        "test",
    )
    .await
    .unwrap();
    // 2: out, no rating anywhere.
    mount_movie(&tmdb, t[2], None, releases(&[("DE", 4, &old, "")])).await;
    // 3: in German cinemas, on disc in the USA: released.
    mount_movie(
        &tmdb,
        t[3],
        None,
        releases(&[("DE", 3, &recently, "12"), ("US", 5, &old, "PG")]),
    )
    .await;
    // 4: only in German cinemas: not released.
    mount_movie(&tmdb, t[4], None, releases(&[("DE", 3, &recently, "12")])).await;
    let filters = json!({
        "release": "released", "min_rating": 7.0, "min_votes": 100,
        "year_from": 2000, "year_to": 2010, "language": "en",
        "genres_in": [28, 12], "genres_out": [27], "max_fsk": 12, "sort": "popularity"
    });
    let r = row(&row_id("disc"), "movie", "genre", json!({}), filters);
    let got = page(&s, &r, 0).await;
    assert_eq!(
        ids(&got),
        [format!("tmdb:{}", t[0]), format!("tmdb:{}", t[3])],
        "{got}"
    );
    // Neither the region nor the age rating went to TMDB.
    for req in requests_to(&tmdb, "/3/discover/movie").await {
        let q = req.url.query().unwrap_or_default();
        assert!(!q.contains("region"), "{q}");
        assert!(!q.contains("certification"), "{q}");
    }
    forget_titles(&s, t).await;
}

/// "Only in the cinema": TMDB narrows to titles with a cinema start; each
/// title's dates decide (one already out on disc is left out).
#[tokio::test]
async fn cinema_only_asks_cinema_starts_and_checks_each_title() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "cinema_only_asks_cinema_starts_and_checks_each_title",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_102_000_u64;
    let (out, running) = (base + 1, base + 2);
    forget_titles(&s, [out, running]).await;
    let today = central_collections::today(&s).to_string();
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .and(query_param("page", "1"))
        .and(query_param("with_release_type", "2|3"))
        .and(query_param("release_date.lte", today.as_str()))
        .and(query_param("primary_release_date.lte", today.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            listed(out, 7.0, json!({})), listed(running, 7.0, json!({}))
        ]})))
        .expect(1)
        .mount(&tmdb)
        .await;
    mount_no_imdb(&tmdb).await;
    let started = days_ago(&s, 60);
    let on_disc = days_ago(&s, 5);
    mount_movie(
        &tmdb,
        out,
        None,
        german(&[(3, &started, "12"), (5, &on_disc, "12")]),
    )
    .await;
    mount_movie(&tmdb, running, None, german(&[(3, &started, "12")])).await;
    let r = row(
        &row_id("kino"),
        "movie",
        "genre",
        json!({}),
        json!({"release": "cinema_only"}),
    );
    assert_eq!(ids(&page(&s, &r, 0).await), [format!("tmdb:{running}")]);
}

// --- Time budget, failed checks and Root's ratings during a build ---------------------

/// Trending pages of 20 titles each, ids `base + 20 * (page - 1) + 1 ..`.
async fn mount_trending(tmdb: &MockServer, base: u64, pages: u64) {
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .respond_with(move |req: &MockRequest| {
            let page: u64 = req
                .url
                .query_pairs()
                .find(|(k, _)| k == "page")
                .unwrap()
                .1
                .parse()
                .unwrap();
            let titles: Vec<Value> = if page <= pages {
                (1..=20)
                    .map(|i| listed(base + 20 * (page - 1) + i, 7.0, json!({})))
                    .collect()
            } else {
                Vec::new()
            };
            ResponseTemplate::new(200).set_body_json(json!({"results": titles}))
        })
        .mount(tmdb)
        .await;
}

/// A build that runs out of time keeps what passed and goes on with the
/// next request (not frozen for hours).
#[tokio::test]
async fn build_out_of_time_resumes_with_the_next_request() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "build_out_of_time_resumes_with_the_next_request",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_109_000_u64;
    let t: Vec<u64> = (1..=20).map(|i| base + i).collect();
    forget_titles(&s, t.clone()).await;
    mount_trending(&tmdb, base, 1).await;
    mount_no_imdb(&tmdb).await;
    let old = days_ago(&s, 900);
    for id in &t {
        let body = {
            let mut b = json!({"id": id, "title": "Film"});
            b["release_dates"] = german(&[(4, &old, "12")])["release_dates"].clone();
            b
        };
        Mock::given(method("GET"))
            .and(path(format!("/3/movie/{id}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(body)
                    .set_delay(std::time::Duration::from_millis(400)),
            )
            .mount(&tmdb)
            .await;
    }
    catalog::set_build_budget(std::time::Duration::from_millis(300));
    let r = row(
        &row_id("slow"),
        "movie",
        "trending",
        json!({}),
        json!({"release": "released"}),
    );
    let first = ids(&page(&s, &r, 0).await);
    let second = ids(&page(&s, &r, 0).await);
    let third = ids(&page(&s, &r, 0).await);
    catalog::set_build_budget(std::time::Duration::from_secs(8));
    let want: Vec<String> = t.iter().map(|id| format!("tmdb:{id}")).collect();
    assert_eq!(first, want[..8]);
    assert_eq!(second, want[..16]);
    assert_eq!(third, want);
    forget_titles(&s, t).await;
}

/// An incomplete filtered list (out of time) is resumed, not built anew,
/// also after a minute: the titles delivered keep their places.
#[tokio::test]
async fn incomplete_list_resumes_after_a_minute_keeping_its_prefix() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "incomplete_list_resumes_after_a_minute_keeping_its_prefix",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_113_000_u64;
    let t: Vec<u64> = (1..=20).map(|i| base + i).collect();
    forget_titles(&s, t.clone()).await;
    mount_trending(&tmdb, base, 1).await;
    mount_no_imdb(&tmdb).await;
    let old = days_ago(&s, 900);
    for id in &t {
        let body = {
            let mut b = json!({"id": id, "title": "Film"});
            b["release_dates"] = german(&[(4, &old, "12")])["release_dates"].clone();
            b
        };
        Mock::given(method("GET"))
            .and(path(format!("/3/movie/{id}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(body)
                    .set_delay(std::time::Duration::from_millis(400)),
            )
            .mount(&tmdb)
            .await;
    }
    catalog::set_build_budget(std::time::Duration::from_millis(300));
    let r = row(
        &row_id("resume"),
        "movie",
        "trending",
        json!({}),
        json!({"release": "released"}),
    );
    let now = Instant::now();
    let at = |secs: u64| now + std::time::Duration::from_secs(secs);
    let first = ids(&catalog::page_at(&s, &r, 0, None, LANG, at(0)).await);
    let second = ids(&catalog::page_at(&s, &r, 0, None, LANG, at(61)).await);
    let third = ids(&catalog::page_at(&s, &r, 0, None, LANG, at(130)).await);
    catalog::set_build_budget(std::time::Duration::from_secs(8));
    let want: Vec<String> = t.iter().map(|id| format!("tmdb:{id}")).collect();
    assert_eq!(first, want[..8]);
    assert_eq!(second, want[..16]);
    assert_eq!(third, want);
    forget_titles(&s, t).await;
}

/// A list kept elsewhere (unfiltered) gets the request's time too: what was
/// looked up is served, the next request goes on from there.
#[tokio::test]
async fn list_row_out_of_time_resumes_with_the_next_request() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "list_row_out_of_time_resumes_with_the_next_request",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_114_000_u64;
    let t: Vec<u64> = (1..=20).map(|i| base + i).collect();
    forget_titles(&s, t.clone()).await;
    let list = list_id();
    let items: Vec<Value> = t
        .iter()
        .map(|id| json!({"id": id, "media_type": "movie"}))
        .collect();
    mount_list(&tmdb, &list, json!(items)).await;
    mount_no_imdb(&tmdb).await;
    for id in &t {
        Mock::given(method("GET"))
            .and(path(format!("/3/movie/{id}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": id, "title": "Film"}))
                    .set_delay(std::time::Duration::from_millis(400)),
            )
            .mount(&tmdb)
            .await;
    }
    catalog::set_build_budget(std::time::Duration::from_millis(300));
    let mut r = row(&row_id("slowlist"), "movie", "list", json!({}), json!({}));
    r.source = Some(list_source(&list));
    let now = Instant::now();
    let at = |secs: u64| now + std::time::Duration::from_secs(secs);
    let first = ids(&catalog::page_at(&s, &r, 0, None, LANG, at(0)).await);
    let second = ids(&catalog::page_at(&s, &r, 0, None, LANG, at(61)).await);
    let third = ids(&catalog::page_at(&s, &r, 0, None, LANG, at(62)).await);
    catalog::set_build_budget(std::time::Duration::from_secs(8));
    let want: Vec<String> = t.iter().map(|id| format!("tmdb:{id}")).collect();
    assert_eq!(first, want[..8]);
    assert_eq!(second, want[..16]);
    assert_eq!(third, want);
    forget_titles(&s, t).await;
}

/// A title whose check failed (TMDB down for it) is left out for now. The
/// filtered list is never built anew before its three hours (an app may
/// have paged through it): after the minute it stands, then the rebuild in
/// the background brings the title.
#[tokio::test]
async fn failed_check_marks_the_list_for_a_soon_rebuild() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "failed_check_marks_the_list_for_a_soon_rebuild",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_110_000_u64;
    let (ok, broken) = (base + 1, base + 2);
    forget_titles(&s, [ok, broken]).await;
    let mount = |broken_status: u16| {
        let tmdb = &tmdb;
        let old = days_ago(&s, 900);
        async move {
            Mock::given(method("GET"))
                .and(path("/3/trending/movie/week"))
                .and(query_param("page", "1"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
                    listed(ok, 7.0, json!({})), listed(broken, 7.0, json!({}))
                ]})))
                .mount(tmdb)
                .await;
            mount_no_imdb(tmdb).await;
            mount_movie(tmdb, ok, None, german(&[(4, &old, "12")])).await;
            if broken_status == 200 {
                mount_movie(tmdb, broken, None, german(&[(4, &old, "12")])).await;
            } else {
                Mock::given(method("GET"))
                    .and(path(format!("/3/movie/{broken}")))
                    .respond_with(ResponseTemplate::new(broken_status))
                    .mount(tmdb)
                    .await;
            }
        }
    };
    mount(500).await;
    let r = row(
        &row_id("broken"),
        "movie",
        "trending",
        json!({}),
        json!({"release": "released"}),
    );
    let now = Instant::now();
    let at = |later: u64| now + std::time::Duration::from_secs(later);
    let first = catalog::page_at(&s, &r, 0, None, LANG, at(0)).await;
    assert_eq!(ids(&first), [format!("tmdb:{ok}")]);
    tmdb.reset().await;
    mount(200).await;
    // Within the minute and after it the list stands (nothing shifts).
    let soon = catalog::page_at(&s, &r, 0, None, LANG, at(30)).await;
    assert_eq!(ids(&soon), [format!("tmdb:{ok}")]);
    let later = catalog::page_at(&s, &r, 0, None, LANG, at(61)).await;
    assert_eq!(ids(&later), [format!("tmdb:{ok}")]);
    // Past its three hours: served as it was, rebuilt in the background.
    let want = [format!("tmdb:{ok}"), format!("tmdb:{broken}")];
    let mut got = Vec::new();
    for _ in 0..50 {
        got = ids(&catalog::page_at(&s, &r, 0, None, LANG, at(3 * 3600 + 1)).await);
        if got == want {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(got, want);
    forget_titles(&s, [ok, broken]).await;
}

/// A Wikidata failure is not "no rating": the title is left out for now;
/// the list is not built anew before its time (Root's rating drops the
/// age-filtered lists, see `age_filter_hides_unrated_titles_...`).
#[tokio::test]
async fn wikidata_failure_is_not_taken_as_no_rating() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    let wiki = MockServer::start().await;
    let Some(url) = common::db_url("wikidata_failure_is_not_taken_as_no_rating") else {
        return;
    };
    let mut s = common::state(&url, "http://127.0.0.1:9").await;
    s.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    s.wikidata = Arc::new(title_facts::Wikidata::new(
        format!("{}/sparql", wiki.uri()).parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&wiki)
        .await;
    let id = 6_111_001_u64;
    forget_titles(&s, [id]).await;
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .and(query_param("page", "1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": [listed(id, 7.0, json!({}))]})),
        )
        .mount(&tmdb)
        .await;
    mount_movie(
        &tmdb,
        id,
        Some("tt6111001"),
        german(&[(3, "2000-01-01", "")]),
    )
    .await;
    assert_eq!(
        title_facts::rating_checked(&s, Kind::Movie, "tt6111001", id, "DE").await,
        Err(title_facts::RatingUnknown)
    );
    let r = row(
        &row_id("wiki"),
        "movie",
        "trending",
        json!({}),
        json!({"max_fsk": 12}),
    );
    let now = Instant::now();
    assert_eq!(
        catalog::page_at(&s, &r, 0, None, LANG, now).await,
        json!({"metas": []})
    );
    // Root rates it meanwhile (no cache dropped here): the list stands after
    // the minute (nothing shifts); the page drops the age-filtered lists,
    // then the next request shows the title.
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        id,
        &ManualRating::new("DE", "6"),
        "test",
    )
    .await
    .unwrap();
    let later = now + std::time::Duration::from_secs(61);
    let got = catalog::page_at(&s, &r, 0, None, LANG, later).await;
    assert_eq!(got, json!({"metas": []}));
    catalog::forget_age_filtered();
    let got = catalog::page_at(&s, &r, 0, None, LANG, later).await;
    assert_eq!(ids(&got), ["tt6111001"]);
    forget_titles(&s, [id]).await;
}

/// A build filtered by age rating that is under way when Root changes a
/// rating is not stored: the next request builds the list anew.
#[tokio::test]
async fn build_under_way_when_a_rating_changes_is_not_stored() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "build_under_way_when_a_rating_changes_is_not_stored",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let id = 6_112_001_u64;
    forget_titles(&s, [id]).await;
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .and(query_param("page", "1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": [listed(id, 7.0, json!({}))]}))
                .set_delay(std::time::Duration::from_millis(600)),
        )
        .mount(&tmdb)
        .await;
    mount_no_imdb(&tmdb).await;
    // No German rating at TMDB, none at Wikidata: hidden until Root rates.
    mount_movie(&tmdb, id, None, german(&[(3, "2000-01-01", "")])).await;
    let r = row(
        &row_id("race"),
        "movie",
        "trending",
        json!({}),
        json!({"max_fsk": 12}),
    );
    let build = {
        let (s, r) = (s.clone(), r.clone());
        tokio::spawn(async move { page(&s, &r, 0).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    // While TMDB answers the list slowly, Root rates the title.
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        id,
        &ManualRating::new("DE", "6"),
        "test",
    )
    .await
    .unwrap();
    catalog::forget_age_filtered();
    // The slow build decided before the rating was there (or after): either
    // way it is not kept, and the next request shows the title.
    let _ = build.await.unwrap();
    let asked = requests_to(&tmdb, "/3/trending/movie/week").await.len();
    assert_eq!(ids(&page(&s, &r, 0).await), [format!("tmdb:{id}")]);
    assert!(requests_to(&tmdb, "/3/trending/movie/week").await.len() > asked);
    forget_titles(&s, [id]).await;
}

// --- Fixed lists: filtered per title -----------------------------------------------

#[tokio::test]
async fn trending_is_filtered_per_title() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state("trending_is_filtered_per_title", &tmdb, &wiki).await else {
        return;
    };
    let base = 6_103_000_u64;
    let t: Vec<u64> = (1..=5).map(|i| base + i).collect();
    forget_titles(&s, t.clone()).await;
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .and(query_param("page", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            listed(t[0], 8.0, json!({})),
            listed(t[1], 6.0, json!({})),
            listed(t[2], 8.0, json!({"poster_path": null})),
            listed(t[3], 8.0, json!({"genre_ids": [27, 28]})),
            listed(t[4], 7.5, json!({})),
        ]})))
        .mount(&tmdb)
        .await;
    mount_no_imdb(&tmdb).await;
    let long_ago = days_ago(&s, 400);
    let recently = days_ago(&s, 10);
    mount_movie(&tmdb, t[0], None, german(&[(4, &long_ago, "12")])).await;
    mount_movie(&tmdb, t[4], None, german(&[(3, &recently, "12")])).await;
    let r = row(
        &row_id("trend"),
        "movie",
        "trending",
        json!({}),
        json!({"min_rating": 7.0, "hide_without_poster": true, "genres_out": [27], "release": "released"}),
    );
    assert_eq!(ids(&page(&s, &r, 0).await), [format!("tmdb:{}", t[0])]);
    // TMDB's list takes no filters; the release was asked only of the titles
    // the list answer did not already rule out.
    for req in requests_to(&tmdb, "/3/trending/movie/week").await {
        assert!(!req.url.as_str().contains("vote_average"), "{}", req.url);
    }
    for (i, asked) in [true, false, false, false, true].into_iter().enumerate() {
        let path_ = format!("/3/movie/{}", t[i]);
        assert_eq!(!requests_to(&tmdb, &path_).await.is_empty(), asked, "{i}");
    }
    // No id lookups for the titles left out.
    assert!(
        requests_to(&tmdb, &format!("/3/movie/{}/external_ids", t[1]))
            .await
            .is_empty()
    );
    // The cache key holds the filters: other filters, another list.
    let mut wider = r.clone();
    wider.filters = json!({"min_rating": 7.0});
    let wide: Vec<String> = [0, 2, 3, 4].map(|i| format!("tmdb:{}", t[i])).to_vec();
    assert_eq!(ids(&page(&s, &wider, 0).await), wide);
}

// --- Review focus 4: age rating -------------------------------------------------------

#[tokio::test]
async fn age_filter_hides_unrated_titles_and_roots_rating_applies_at_once() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "age_filter_hides_unrated_titles_and_roots_rating_applies_at_once",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_104_000_u64;
    let (twelve, unrated, sixteen, imdb_only) = (base + 1, base + 2, base + 3, base + 4);
    forget_titles(&s, [twelve, unrated, sixteen, imdb_only]).await;
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .and(query_param("page", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            listed(twelve, 7.0, json!({})), listed(unrated, 7.0, json!({})),
            listed(sixteen, 7.0, json!({})), listed(imdb_only, 7.0, json!({}))
        ]})))
        .mount(&tmdb)
        .await;
    let old = days_ago(&s, 900);
    mount_movie(&tmdb, twelve, None, german(&[(3, &old, "12")])).await;
    mount_movie(&tmdb, unrated, None, german(&[(3, &old, "")])).await;
    mount_movie(&tmdb, sixteen, None, german(&[(3, &old, "16")])).await;
    // An IMDb id, but Wikidata knows no rating either.
    mount_movie(&tmdb, imdb_only, Some("tt6104004"), json!({})).await;
    let r = row(
        &row_id("fsk"),
        "movie",
        "trending",
        json!({}),
        json!({"max_fsk": 12}),
    );
    let unfiltered = row(&row_id("all"), "movie", "trending", json!({}), json!({}));
    assert_eq!(ids(&page(&s, &r, 0).await), [format!("tmdb:{twelve}")]);
    assert_eq!(ids(&page(&s, &unfiltered, 0).await).len(), 4);
    // Wikidata was asked for the title with an IMDb id.
    assert!(!wiki.received_requests().await.unwrap().is_empty());

    // Root rates the unrated title 6: it shows once the filtered lists are
    // dropped (what Root's page does on saving).
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        unrated,
        &ManualRating::new("DE", "6"),
        "test",
    )
    .await
    .unwrap();
    catalog::forget_age_filtered();
    assert_eq!(
        ids(&page(&s, &r, 0).await),
        [format!("tmdb:{twelve}"), format!("tmdb:{unrated}")]
    );
    // Root's 18 hides a title TMDB rates 12.
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        twelve,
        &ManualRating::new("DE", "18"),
        "test",
    )
    .await
    .unwrap();
    catalog::forget_age_filtered();
    assert_eq!(ids(&page(&s, &r, 0).await), [format!("tmdb:{unrated}")]);
    // The unfiltered row was kept (not asked again).
    let before = requests_to(&tmdb, "/3/trending/movie/week").await.len();
    page(&s, &unfiltered, 0).await;
    assert_eq!(
        requests_to(&tmdb, "/3/trending/movie/week").await.len(),
        before
    );
    forget_titles(&s, [twelve, unrated]).await;
}

// --- Review focus 2: nothing passes -------------------------------------------------

#[tokio::test]
async fn nothing_passes_gives_an_empty_row_that_ends() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state("nothing_passes_gives_an_empty_row_that_ends", &tmdb, &wiki).await else {
        return;
    };
    let base = 6_105_000_u64;
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .respond_with(move |req: &MockRequest| {
            let page: u64 = req
                .url
                .query_pairs()
                .find(|(k, _)| k == "page")
                .unwrap()
                .1
                .parse()
                .unwrap();
            let titles: Vec<Value> = (0..20)
                .map(|i| listed(base + page * 20 + i, 5.0, json!({})))
                .collect();
            ResponseTemplate::new(200).set_body_json(json!({"results": titles}))
        })
        .mount(&tmdb)
        .await;
    let r = row(
        &row_id("none"),
        "movie",
        "trending",
        json!({}),
        json!({"min_rating": 9.9}),
    );
    let started = Instant::now();
    assert_eq!(page(&s, &r, 0).await, json!({"metas": []}));
    assert!(started.elapsed().as_secs() < 60);
    // At most 25 TMDB pages, and no id lookups.
    let asked = requests_to(&tmdb, "/3/trending/movie/week").await.len();
    assert_eq!(asked, 25);
    assert!(
        !tmdb
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|r| r.url.path().ends_with("external_ids"))
    );
    // The empty row is the whole list: no more asking, also further on.
    assert_eq!(page(&s, &r, 0).await, json!({"metas": []}));
    assert_eq!(page(&s, &r, 100).await, json!({"metas": []}));
    assert_eq!(
        requests_to(&tmdb, "/3/trending/movie/week").await.len(),
        asked
    );

    // Filters that contradict the template: empty, TMDB not asked.
    let years = row(
        &row_id("years"),
        "movie",
        "year",
        json!({"year_from": 1990, "year_to": 1999}),
        json!({"year_from": 2005}),
    );
    assert_eq!(page(&s, &years, 0).await, json!({"metas": []}));
    assert!(requests_to(&tmdb, "/3/discover/movie").await.is_empty());
}

// --- List sources ---------------------------------------------------------------------

fn list_id() -> String {
    (uuid::Uuid::new_v4().as_u128() % 9_000_000 + 1_000_000).to_string()
}

async fn mount_list(tmdb: &MockServer, id: &str, items: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/3/list/{id}")))
        .and(query_param("page", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Liste", "page": 1, "total_pages": 1, "items": items
        })))
        .mount(tmdb)
        .await;
}

fn list_source(id: &str) -> Value {
    json!({"type": "list", "provider": "tmdb", "id": id,
           "url": format!("https://www.themoviedb.org/list/{id}"), "name": "Liste"})
}

#[tokio::test]
async fn list_row_is_filtered_and_limited() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state("list_row_is_filtered_and_limited", &tmdb, &wiki).await else {
        return;
    };
    let base = 6_106_000_u64;
    let t: Vec<u64> = (1..=5).map(|i| base + i).collect();
    forget_titles(&s, t.clone()).await;
    let list = list_id();
    mount_list(
        &tmdb,
        &list,
        json!([
            {"id": t[0], "media_type": "movie"},
            {"id": t[1], "media_type": "movie"},
            {"id": t[2], "media_type": "tv"},
            {"id": t[3], "media_type": "movie"},
            {"id": t[4], "media_type": "movie"}
        ]),
    )
    .await;
    mount_no_imdb(&tmdb).await;
    for (id, votes) in [(t[0], 50), (t[1], 500), (t[3], 300), (t[4], 1000)] {
        mount_movie(&tmdb, id, None, json!({"vote_count": votes})).await;
    }
    let id = row_id("list");
    let mut r = row(
        &id,
        "movie",
        "list",
        json!({}),
        json!({"min_votes": 100, "limit": 2}),
    );
    r.source = Some(list_source(&list));
    // The series is left out of a movie row; the limit cuts the list.
    assert_eq!(
        ids(&page(&s, &r, 0).await),
        [format!("tmdb:{}", t[1]), format!("tmdb:{}", t[3])]
    );
    // Other filters on the same row: another list (the key holds them).
    r.filters = json!({"min_votes": 400});
    assert_eq!(
        ids(&page(&s, &r, 0).await),
        [format!("tmdb:{}", t[1]), format!("tmdb:{}", t[4])]
    );
    // No genre offered or taken.
    let genre = catalog::page_at(&s, &r, 0, Some("Action"), LANG, Instant::now()).await;
    assert_eq!(ids(&genre).len(), 2);
}

/// A list that is gone: the last good list stays, without one an empty row.
#[tokio::test]
async fn list_gone_serves_last_good_else_empty() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state("list_gone_serves_last_good_else_empty", &tmdb, &wiki).await else {
        return;
    };
    let gone = list_id();
    Mock::given(method("GET"))
        .and(path(format!("/3/list/{gone}")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&tmdb)
        .await;
    let mut r = row(&row_id("gone"), "movie", "list", json!({}), json!({}));
    r.source = Some(list_source(&gone));
    assert_eq!(page(&s, &r, 0).await, json!({"metas": []}));
}

// --- Review focus 5: mixed rows -------------------------------------------------------

struct App {
    app: Router,
    key: String,
}

/// The add-on with "Infos liefern" on and one profile's key.
async fn app(test: &str, s: &AppState, tmdb: &MockServer) -> App {
    let url = common::db_url(test).unwrap();
    let pool = s.db.clone();
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, true)
        .await
        .unwrap();
    drop(conn);
    sqlx::query("DELETE FROM tivio.integration_standards WHERE setting_id = 'tmdb_language'")
        .execute(&pool)
        .await
        .unwrap();
    let (owner, _) = common::create_user(&url).await;
    let profile = ProfileRef {
        user_id: owner,
        profile_index: 1,
    };
    let actor = Actor::User(owner);
    let key_bytes = common::SECRET_KEY;
    let source = db::create_source(
        &pool,
        &key_bytes,
        &actor,
        Some(owner),
        NewSource {
            kind: SourceType::Jellyfin,
            name: format!("quelle-{}", uuid::Uuid::new_v4()),
            internal_url: Some(tmdb.uri()),
            home_url: None,
            public_url: "https://media.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let credential = AccessCredential::Jellyfin {
        user_id: "u1".into(),
        token: "JT".into(),
    };
    let access = db::create_access(&pool, &key_bytes, &actor, source.id, "zugang", &credential)
        .await
        .unwrap();
    db::grant_access(&pool, &actor, access, owner)
        .await
        .unwrap();
    db::assign_profile(&pool, "https://tivio.example", &actor, profile, access)
        .await
        .unwrap();
    let key: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(profile.user_id)
    .bind(i32::from(profile.profile_index))
    .fetch_one(&pool)
    .await
    .unwrap();
    let key = key
        .strip_prefix("https://tivio.example/addon/")
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap()
        .to_owned();
    App {
        app: tivio::app(s.clone(), Router::new()),
        key,
    }
}

async fn get(app: &Router, uri: String) -> (StatusCode, Value) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn mixed_row_entries_carry_their_type_and_open_by_meta() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let test = "mixed_row_entries_carry_their_type_and_open_by_meta";
    let Some(s) = state(test, &tmdb, &wiki).await else {
        return;
    };
    let (movie, series) = (6_107_001_u64, 6_107_002_u64);
    forget_titles(&s, [movie, series]).await;
    tivio::movie_meta::forget_all();
    let (movie_imdb, series_imdb) = ("tt6107001", "tt6107002");
    let list = list_id();
    mount_list(
        &tmdb,
        &list,
        json!([
            {"id": movie, "media_type": "movie"},
            {"id": series, "media_type": "tv"}
        ]),
    )
    .await;
    mount_movie(&tmdb, movie, Some(movie_imdb), json!({"title": "Der Film"})).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{movie_imdb}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"movie_results": [{"id": movie, "title": "Der Film"}], "tv_results": []}),
        ))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{series}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": series, "name": "Die Serie", "first_air_date": "2020-01-05",
            "seasons": [{"season_number": 1}],
            "external_ids": {"imdb_id": series_imdb, "tvdb_id": null}
        })))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{series}/season/1")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"episodes": [
                {"id": 61070011, "season_number": 1, "episode_number": 1, "name": "Eins",
                 "air_date": "2020-01-05"}
            ]})),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{series}/external_ids")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"imdb_id": series_imdb, "tvdb_id": null})),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{series_imdb}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"movie_results": [], "tv_results": [{"id": series, "name": "Die Serie"}]}),
        ))
        .mount(&tmdb)
        .await;
    let a = app(test, &s, &tmdb).await;
    let id = row_id("mix");
    sqlx::query(
        "INSERT INTO tivio.catalog_rows
                (id, kind, template, params, name, position, builtin, source, filters)
         VALUES ($1, 'mixed', 'list', '{}', 'Gemischt', 900, false, $2, '{}')",
    )
    .bind(&id)
    .bind(list_source(&list))
    .execute(&s.db)
    .await
    .unwrap();
    let (_, manifest) = get(&a.app, format!("/addon/{}/manifest.json", a.key)).await;
    let entry = manifest["catalogs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == format!("tivio-row-{id}"))
        .cloned();
    let (_, as_movie) = get(
        &a.app,
        format!("/addon/{}/catalog/movie/tivio-row-{id}.json", a.key),
    )
    .await;
    let (_, as_series) = get(
        &a.app,
        format!("/addon/{}/catalog/series/tivio-row-{id}.json", a.key),
    )
    .await;
    let mut metas = Vec::new();
    for m in as_movie["metas"].as_array().unwrap() {
        let (kind, id) = (m["type"].as_str().unwrap(), m["id"].as_str().unwrap());
        let (status, meta) = get(&a.app, format!("/addon/{}/meta/{kind}/{id}.json", a.key)).await;
        metas.push((
            kind.to_owned(),
            id.to_owned(),
            status,
            meta["meta"]["type"].clone(),
        ));
    }
    sqlx::query("DELETE FROM tivio.catalog_rows WHERE id = $1")
        .bind(&id)
        .execute(&s.db)
        .await
        .unwrap();
    let entry = entry.expect("the mixed row is in the manifest");
    assert_eq!(entry["type"], "movie");
    assert_eq!(entry["extra"], json!([{"name": "skip"}]));
    let types: Vec<(&str, &str)> = as_movie["metas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["type"].as_str().unwrap(), m["id"].as_str().unwrap()))
        .collect();
    assert_eq!(types, [("movie", movie_imdb), ("series", series_imdb)]);
    assert_eq!(as_series, as_movie);
    assert_eq!(
        metas,
        [
            (
                "movie".to_owned(),
                movie_imdb.to_owned(),
                StatusCode::OK,
                json!("movie")
            ),
            (
                "series".to_owned(),
                series_imdb.to_owned(),
                StatusCode::OK,
                json!("series")
            ),
        ]
    );
}

// --- Folders: included titles are never filtered --------------------------------------

#[tokio::test]
async fn folder_filters_skip_included_titles_and_excludes_apply() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "folder_filters_skip_included_titles_and_excludes_apply",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_108_000_u64;
    let (low, high, excluded, included) = (base + 1, base + 2, base + 3, base + 4);
    forget_titles(&s, [low, high, excluded, included]).await;
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .and(query_param("page", "1"))
        .and(query_param("vote_average.gte", "8"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            listed(low, 5.0, json!({})), listed(high, 9.0, json!({})),
            listed(excluded, 9.0, json!({}))
        ]})))
        .mount(&tmdb)
        .await;
    mount_no_imdb(&tmdb).await;
    // Rated 3, but included by Root.
    mount_movie(&tmdb, included, None, json!({"vote_average": 3.0})).await;
    let folder = Folder {
        id: uuid::Uuid::new_v4(),
        collection_id: uuid::Uuid::new_v4(),
        title: "Ordner".to_owned(),
        kind: "movie".to_owned(),
        rule: json!({"genres": [28]}),
        include: vec![format!("tmdb:{included}")],
        exclude: vec![format!("tmdb:{excluded}")],
        position: 1,
        source: None,
        filters: json!({"min_rating": 8.0}),
    };
    let got = central_collections::page_at(&s, &folder, 0, LANG, Instant::now()).await;
    // The rating went to TMDB as a parameter (TMDB's answer is taken as
    // filtered, so the mock's `low` stays); the included title (rated 3)
    // comes first, unfiltered; the excluded one never shows.
    assert_eq!(
        ids(&got),
        [
            format!("tmdb:{included}"),
            format!("tmdb:{low}"),
            format!("tmdb:{high}")
        ]
    );
}

// --- Land und Sprache: age ratings of the server's country -------------------------

/// Stores the server's country (`None`: no row, Germany) and drops what
/// depends on it.
async fn set_country(state: &AppState, country: Option<&str>) {
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = 'country'")
        .execute(&state.db)
        .await
        .unwrap();
    if let Some(country) = country {
        sqlx::query("INSERT INTO tivio.tivio_settings (name, value) VALUES ('country', $1)")
            .bind(json!(country))
            .execute(&state.db)
            .await
            .unwrap();
    }
    tivio::locale::forget();
    catalog::forget_all_lists();
    tivio::certifications::forget();
}

/// TMDB's movie ladders: the USA (given out of order) and Germany.
async fn mount_movie_ladders(tmdb: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/3/certification/movie/list"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"certifications": {
                "US": [
                    {"certification": "NR", "meaning": "No rating information.", "order": 0},
                    {"certification": "R", "meaning": "Restricted", "order": 4},
                    {"certification": "G", "meaning": "All ages", "order": 1},
                    {"certification": "NC-17", "meaning": "Adults only", "order": 5},
                    {"certification": "PG-13", "meaning": "Parents strongly cautioned", "order": 3},
                    {"certification": "PG", "meaning": "Parental guidance", "order": 2}
                ],
                "DE": [{"certification": "12", "meaning": "", "order": 3}]
            }})),
        )
        .mount(tmdb)
        .await;
}

/// Releases `(country, certification)`, all on disc long ago.
fn rated(certs: &[(&str, &str)]) -> Value {
    let results: Vec<Value> = certs
        .iter()
        .map(|(country, cert)| {
            json!({"iso_3166_1": country, "release_dates": [
                {"type": 5, "release_date": "2001-01-01T00:00:00.000Z", "certification": cert}
            ]})
        })
        .collect();
    json!({"release_dates": {"results": results}})
}

/// A server in the USA compares on the US ladder: TMDB's US rating (the
/// highest over the releases), Root's US rating first; a rating not on
/// the ladder, a title without a US rating and Root's rating of another
/// country do not let a title through, and Wikidata is not asked. A limit
/// of another country (the German one of before) hides everything.
#[tokio::test]
async fn us_server_compares_on_the_us_ladder() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state("us_server_compares_on_the_us_ladder", &tmdb, &wiki).await else {
        return;
    };
    let base = 6_120_000_u64;
    let t: Vec<u64> = (1..=9).map(|i| base + i).collect();
    forget_titles(&s, t.clone()).await;
    set_country(&s, Some("US")).await;
    mount_movie_ladders(&tmdb).await;
    mount_no_imdb(&tmdb).await;
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": t.iter().map(|id| listed(*id, 7.0, json!({}))).collect::<Vec<_>>()
        })))
        .mount(&tmdb)
        .await;
    // 0: PG passes PG-13.
    mount_movie(
        &tmdb,
        t[0],
        Some("tt6120001"),
        rated(&[("US", "PG"), ("DE", "18")]),
    )
    .await;
    // 1: R does not.
    mount_movie(&tmdb, t[1], None, rated(&[("US", "R")])).await;
    // 2: PG and R over two releases: the highest, R.
    mount_movie(
        &tmdb,
        t[2],
        None,
        json!({"release_dates": {"results": [{"iso_3166_1": "US", "release_dates": [
            {"type": 3, "release_date": "2001-01-01T00:00:00.000Z", "certification": "PG"},
            {"type": 5, "release_date": "2001-06-01T00:00:00.000Z", "certification": "R"}
        ]}]}}),
    )
    .await;
    // 3: only a German rating (and an IMDb id): none in the USA, Wikidata
    // is not asked.
    mount_movie(&tmdb, t[3], Some("tt6120004"), rated(&[("DE", "6")])).await;
    // 4: a US rating not on the ladder (listed for Root with it).
    mount_movie(&tmdb, t[4], None, rated(&[("US", "M/PG")])).await;
    // 5: TMDB's R, Root's US PG-13 wins.
    mount_movie(&tmdb, t[5], None, rated(&[("US", "R")])).await;
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        t[5],
        &ManualRating::new("US", "PG-13"),
        "test",
    )
    .await
    .unwrap();
    // 7, 8: only "no rating" entries (NR sorts below G at TMDB): hidden
    // under any limit, listed for Root.
    mount_movie(&tmdb, t[7], None, rated(&[("US", "NR")])).await;
    mount_movie(&tmdb, t[8], None, rated(&[("US", "Not Rated"), ("US", "")])).await;
    // 6: TMDB's PG, Root's German 18 does not count in the USA.
    mount_movie(&tmdb, t[6], None, rated(&[("US", "PG")])).await;
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        t[6],
        &ManualRating::new("DE", "18"),
        "test",
    )
    .await
    .unwrap();

    let us = row(
        &row_id("us"),
        "movie",
        "trending",
        json!({}),
        json!({"max_rating": {"country": "US", "certification": "PG-13"}}),
    );
    assert_eq!(
        ids(&page(&s, &us, 0).await),
        [t[0], t[5], t[6]].map(|id| format!("tmdb:{id}"))
    );
    assert!(
        wiki.received_requests().await.unwrap().is_empty(),
        "Wikidata only in Germany"
    );
    let unrated = title_facts::unrated();
    for i in [3, 7, 8] {
        assert!(
            unrated.iter().any(|u| u.tmdb == t[i] && u.found.is_none()),
            "{i} listed for Root"
        );
    }
    assert!(
        unrated
            .iter()
            .any(|u| u.tmdb == t[4] && u.found.as_deref() == Some("M/PG")),
        "off the ladder: listed with its rating"
    );
    // Not even the highest limit lets "no rating" through.
    let any = row(
        &row_id("us-nc17"),
        "movie",
        "trending",
        json!({}),
        json!({"max_rating": {"country": "US", "certification": "NC-17"}}),
    );
    let shown = ids(&page(&s, &any, 0).await);
    for i in [3, 4, 7, 8] {
        assert!(!shown.contains(&format!("tmdb:{}", t[i])), "{i}: {shown:?}");
    }
    assert!(shown.contains(&format!("tmdb:{}", t[1])), "{shown:?}");

    // The German limit of before: nothing passes on a US server (not even
    // the title rated 6 in Germany).
    let german = row(
        &row_id("us-de"),
        "movie",
        "trending",
        json!({}),
        json!({"max_fsk": 18}),
    );
    assert_eq!(page(&s, &german, 0).await, json!({"metas": []}));

    // Back to Germany: the titles seen without a US rating are forgotten.
    set_country(&s, None).await;
    assert!(
        !title_facts::unrated().iter().any(|u| t.contains(&u.tmdb)),
        "the register was judged in the former country"
    );
    forget_titles(&s, t).await;
}

/// The US ladder cannot be fetched and none is known: a US limit hides
/// every title (never lets one through), also one with a single rating.
#[tokio::test]
async fn ladder_unavailable_hides_titles() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state("ladder_unavailable_hides_titles", &tmdb, &wiki).await else {
        return;
    };
    let id = 6_121_001_u64;
    forget_titles(&s, [id]).await;
    set_country(&s, Some("US")).await;
    Mock::given(method("GET"))
        .and(path("/3/certification/movie/list"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    mount_no_imdb(&tmdb).await;
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": [listed(id, 7.0, json!({}))]})),
        )
        .mount(&tmdb)
        .await;
    mount_movie(&tmdb, id, None, rated(&[("US", "G")])).await;
    let r = row(
        &row_id("us-down"),
        "movie",
        "trending",
        json!({}),
        json!({"max_rating": {"country": "US", "certification": "R"}}),
    );
    assert_eq!(page(&s, &r, 0).await, json!({"metas": []}));
    // The unfiltered row is not affected.
    let all = row(&row_id("us-all"), "movie", "trending", json!({}), json!({}));
    assert_eq!(ids(&page(&s, &all, 0).await), [format!("tmdb:{id}")]);
    set_country(&s, None).await;
    forget_titles(&s, [id]).await;
}

/// The country cannot be read (the database fails): the cinema list built
/// with the default region is served but not kept, so the next request
/// builds it again.
#[tokio::test]
async fn list_built_without_the_locale_is_not_kept() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state("list_built_without_the_locale_is_not_kept", &tmdb, &wiki).await else {
        return;
    };
    let id = 6_122_001_u64;
    forget_titles(&s, [id]).await;
    mount_no_imdb(&tmdb).await;
    Mock::given(method("GET"))
        .and(path("/3/movie/now_playing"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": [listed(id, 7.0, json!({}))]})),
        )
        .mount(&tmdb)
        .await;
    let r = row(
        &row_id("nolocale"),
        "movie",
        "now_playing",
        json!({}),
        json!({}),
    );
    let mut broken = s.clone();
    broken.db = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(300))
        .connect_lazy("postgres://nobody:x@127.0.0.1:1/none")
        .unwrap();
    tivio::locale::forget();
    let failures = tivio::locale::read_failures();
    page(&broken, &r, 0).await;
    assert!(tivio::locale::read_failures() > failures);
    let asked = requests_to(&tmdb, "/3/movie/now_playing").await.len();
    assert!(asked >= 1);
    // Not kept: built again (now with the stored country).
    assert_eq!(ids(&page(&s, &r, 0).await), [format!("tmdb:{id}")]);
    assert!(requests_to(&tmdb, "/3/movie/now_playing").await.len() > asked);
    forget_titles(&s, [id]).await;
}

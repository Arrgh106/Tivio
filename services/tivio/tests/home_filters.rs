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
use tivio::title_facts;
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
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"head": {"vars": []}, "results": {"bindings": []}}),
        ))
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
    format!("hf-{name}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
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

#[tokio::test]
async fn discover_row_sends_filters_and_still_checks_the_age_rating() {
    let _lock = LOCK.lock().await;
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let Some(s) = state(
        "discover_row_sends_filters_and_still_checks_the_age_rating",
        &tmdb,
        &wiki,
    )
    .await
    else {
        return;
    };
    let base = 6_101_000_u64;
    let (a, b, c) = (base + 1, base + 2, base + 3);
    forget_titles(&s, [a, b, c]).await;
    let today = central_collections::today(&s).to_string();
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .and(query_param("page", "1"))
        .and(query_param("with_genres", "28|12"))
        .and(query_param("without_genres", "27"))
        .and(query_param("primary_release_date.gte", "2000-01-01"))
        .and(query_param("primary_release_date.lte", "2010-12-31"))
        .and(query_param("with_release_type", "4|5|6"))
        .and(query_param("region", "DE"))
        .and(query_param("release_date.lte", today.as_str()))
        .and(query_param("vote_average.gte", "7"))
        .and(query_param("vote_count.gte", "100"))
        .and(query_param("with_original_language", "en"))
        .and(query_param("certification_country", "DE"))
        .and(query_param("certification.lte", "12"))
        .and(query_param("sort_by", "popularity.desc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            listed(a, 8.0, json!({})), listed(b, 8.0, json!({})), listed(c, 8.0, json!({}))
        ]})))
        .expect(1)
        .mount(&tmdb)
        .await;
    mount_no_imdb(&tmdb).await;
    // A: Root's 12; B: Root's 16 (TMDB's certification filter let it pass);
    // C: no rating anywhere.
    title_facts::set_rating(&s.db, Kind::Movie, a, 12, "test")
        .await
        .unwrap();
    title_facts::set_rating(&s.db, Kind::Movie, b, 16, "test")
        .await
        .unwrap();
    mount_movie(&tmdb, c, None, json!({})).await;
    let filters = json!({
        "release": "released", "min_rating": 7.0, "min_votes": 100,
        "year_from": 2000, "year_to": 2010, "language": "en",
        "genres_in": [28, 12], "genres_out": [27], "max_fsk": 12, "sort": "popularity"
    });
    let r = row(&row_id("disc"), "movie", "genre", json!({}), filters);
    let got = page(&s, &r, 0).await;
    assert_eq!(ids(&got), [format!("tmdb:{a}")], "{got}");
    // Released was asked of TMDB: no release facts were needed for A and B.
    assert!(requests_to(&tmdb, &format!("/3/movie/{a}")).await.is_empty());
    title_facts::clear_rating(&s.db, Kind::Movie, a).await.unwrap();
    title_facts::clear_rating(&s.db, Kind::Movie, b).await.unwrap();
}

/// "Only in the cinema": TMDB narrows to a recent cinema start, each title's
/// German dates decide (one already out on disc is left out).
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
        .and(query_param("region", "DE"))
        .and(query_param("release_date.lte", today.as_str()))
        .and(query_param("release_date.gte", days_ago(&s, 365).as_str()))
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
    title_facts::set_rating(&s.db, Kind::Movie, unrated, 6, "test")
        .await
        .unwrap();
    catalog::forget_age_filtered();
    assert_eq!(
        ids(&page(&s, &r, 0).await),
        [format!("tmdb:{twelve}"), format!("tmdb:{unrated}")]
    );
    // Root's 18 hides a title TMDB rates 12.
    title_facts::set_rating(&s.db, Kind::Movie, twelve, 18, "test")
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
    let mut r = row(&id, "movie", "list", json!({}), json!({"min_votes": 100, "limit": 2}));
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
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"episodes": [
            {"id": 61070011, "season_number": 1, "episode_number": 1, "name": "Eins",
             "air_date": "2020-01-05"}
        ]})))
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
        metas.push((kind.to_owned(), id.to_owned(), status, meta["meta"]["type"].clone()));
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

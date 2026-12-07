//! Lists of MDBList, Trakt and TMDB (`tivio::lists`) against wiremock hosts:
//! mixed lists, pages, errors, the deadline, the cache and the keys.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tivio::AppState;
use tivio::home_source::ListProvider;
use tivio::lists::{self, ListError, Lists};
use tivio::net::NetPolicy;
use tivio::tmdb::Tmdb;
use tivio::tmdb_discover::Kind;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "secret-key-0123";

fn state(mdblist: &MockServer, trakt: &MockServer, tmdb: &MockServer) -> AppState {
    let mut state = common::lazy_state("http://127.0.0.1:9");
    state.lists = Arc::new(Lists::new(
        mdblist.uri().parse().unwrap(),
        trakt.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.tmdb = Arc::new(Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state
}

async fn servers() -> (MockServer, MockServer, MockServer) {
    (
        MockServer::start().await,
        MockServer::start().await,
        MockServer::start().await,
    )
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn unique(name: &str) -> String {
    format!("{name}-{}", uuid::Uuid::new_v4().simple())
}

#[tokio::test]
async fn mdblist_mixed_list_in_rank_order() {
    let (m, t, d) = servers().await;
    let slug = unique("mix");
    Mock::given(method("GET"))
        .and(path(format!("/lists/anna/{slug}/items")))
        .and(query_param("apikey", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movies": [
                {"id": 603, "rank": 3, "title": "Matrix", "imdb_id": "tt0133093", "mediatype": "movie"},
                {"id": 604, "rank": 1, "title": "Reloaded", "imdb_id": "TT0234215", "tvdb_id": null},
                {"id": 0, "rank": 5, "imdb_id": "kaputt"}
            ],
            "shows": [
                {"id": 1396, "rank": 2, "title": "BB", "imdb_id": "tt0903747", "tvdb_id": 81189}
            ]
        })))
        .expect(1)
        .mount(&m)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/lists/anna/{slug}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!([{"name": "  Meine Liste\u{7} "}])),
        )
        .mount(&m)
        .await;
    let s = state(&m, &t, &d);
    let id = format!("anna/{slug}");
    let page = lists::fetch_with(&s, ListProvider::Mdblist, &id, Some(KEY), soon())
        .await
        .unwrap();
    assert_eq!(page.name, "Meine Liste");
    let got: Vec<_> = page
        .items
        .iter()
        .map(|i| (i.kind, i.tmdb, i.imdb.as_deref(), i.tvdb, i.rank))
        .collect();
    assert_eq!(
        got,
        vec![
            (Kind::Movie, Some(604), Some("tt0234215"), None, 1),
            (Kind::Series, Some(1396), Some("tt0903747"), Some(81189), 2),
            (Kind::Movie, Some(603), Some("tt0133093"), None, 3),
        ]
    );
    // Fresh from the cache now: no second request (`expect(1)`), and no key needed.
    let again = lists::fetch_with(&s, ListProvider::Mdblist, &id, None, soon())
        .await
        .unwrap();
    assert_eq!(again, page);
}

#[tokio::test]
async fn mdblist_pages_and_cap() {
    let (m, t, d) = servers().await;
    let slug = unique("big");
    let movies = |from: u64, count: u64| -> Value {
        Value::Array(
            (from..from + count)
                .map(|i| json!({"id": i, "rank": i, "imdb_id": format!("tt{:07}", i)}))
                .collect(),
        )
    };
    Mock::given(method("GET"))
        .and(path(format!("/lists/anna/{slug}/items")))
        .and(query_param("offset", "0"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Has-More", "true")
                .set_body_json(json!({"movies": movies(1, 300), "shows": []})),
        )
        .expect(1)
        .mount(&m)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/lists/anna/{slug}/items")))
        .and(query_param("offset", "300"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Has-More", "true")
                .set_body_json(json!({"movies": movies(301, 300), "shows": []})),
        )
        .expect(1)
        .mount(&m)
        .await;
    let s = state(&m, &t, &d);
    let page = lists::fetch_with(
        &s,
        ListProvider::Mdblist,
        &format!("anna/{slug}"),
        Some(KEY),
        soon(),
    )
    .await
    .unwrap();
    assert_eq!(page.items.len(), lists::MAX_ITEMS);
    assert_eq!(page.items[499].rank, 500);
    assert_eq!(page.items[499].tmdb, Some(500));
    assert_eq!(page.name, "");
}

#[tokio::test]
async fn mdblist_errors_carry_no_key() {
    let (m, t, d) = servers().await;
    let denied = unique("denied");
    let gone = unique("gone");
    let broken = unique("broken");
    for (slug, status) in [(&denied, 403), (&gone, 404), (&broken, 500)] {
        Mock::given(method("GET"))
            .and(path(format!("/lists/anna/{slug}/items")))
            .respond_with(ResponseTemplate::new(status).set_body_string(KEY))
            .mount(&m)
            .await;
    }
    let s = state(&m, &t, &d);
    let ask = |slug: String| {
        let s = s.clone();
        async move {
            lists::fetch_with(
                &s,
                ListProvider::Mdblist,
                &format!("anna/{slug}"),
                Some(KEY),
                soon(),
            )
            .await
        }
    };
    let e = ask(denied).await.unwrap_err();
    assert_eq!(e, ListError::NoAccess);
    assert!(!format!("{e} {e:?}").contains(KEY));
    assert_eq!(ask(gone).await.unwrap_err(), ListError::NotFound);
    assert_eq!(ask(broken).await.unwrap_err(), ListError::Unreachable);
}

#[tokio::test]
async fn no_key_is_no_access_and_asks_nobody() {
    let (m, t, d) = servers().await;
    let s = state(&m, &t, &d);
    for (provider, id) in [
        (ListProvider::Mdblist, "anna/nokey"),
        (ListProvider::Trakt, "anna/nokey"),
        (ListProvider::Tmdb, "1234567"),
    ] {
        for key in [None, Some("  ")] {
            let e = lists::fetch_with(&s, provider, id, key, soon())
                .await
                .unwrap_err();
            assert_eq!(e, ListError::NoAccess, "{provider:?}");
        }
    }
    assert!(m.received_requests().await.unwrap().is_empty());
    assert!(t.received_requests().await.unwrap().is_empty());
    assert!(d.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn ids_that_are_not_ids_ask_nobody() {
    let (m, t, d) = servers().await;
    let s = state(&m, &t, &d);
    for (provider, id) in [
        (ListProvider::Mdblist, "../admin/x"),
        (ListProvider::Mdblist, "anna/x/y"),
        (ListProvider::Mdblist, "anna"),
        (ListProvider::Trakt, "anna/x?apikey=1"),
        (ListProvider::Trakt, "http://evil.example/a/b"),
        (ListProvider::Tmdb, "0"),
        (ListProvider::Tmdb, "12x"),
        (ListProvider::Tmdb, "../3/account"),
    ] {
        let e = lists::fetch_with(&s, provider, id, Some(KEY), soon())
            .await
            .unwrap_err();
        assert_eq!(e, ListError::NotFound, "{provider:?} {id}");
    }
    assert!(m.received_requests().await.unwrap().is_empty());
    assert!(t.received_requests().await.unwrap().is_empty());
    assert!(d.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn trakt_mixed_list_with_pages() {
    let (m, t, d) = servers().await;
    let slug = unique("t");
    let items = format!("/users/bert/lists/{slug}/items");
    Mock::given(method("GET"))
        .and(path(items.clone()))
        .and(query_param("page", "1"))
        .and(header("trakt-api-key", KEY))
        .and(header("trakt-api-version", "2"))
        .and(header("content-type", "application/json"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Pagination-Page-Count", "2")
                .set_body_json(json!([
                    {"rank": 1, "type": "movie", "movie": {"title": "Matrix",
                        "ids": {"trakt": 1, "imdb": "tt0133093", "tmdb": 603}}},
                    {"rank": 2, "type": "season", "season": {"ids": {"tmdb": 5}}},
                    {"rank": 3, "type": "show", "show": {"title": "BB",
                        "ids": {"trakt": 2, "imdb": "tt0903747", "tmdb": 1396, "tvdb": 81189}}}
                ])),
        )
        .expect(1)
        .mount(&t)
        .await;
    Mock::given(method("GET"))
        .and(path(items))
        .and(query_param("page", "2"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Pagination-Page-Count", "2")
                .set_body_json(json!([
                    {"rank": 4, "type": "person", "person": {"ids": {"tmdb": 9}}},
                    {"rank": 5, "type": "movie", "movie": {"ids": {"imdb": "tt0234215"}}},
                    {"rank": 6, "type": "movie", "movie": {"ids": {"tmdb": 603}}}
                ])),
        )
        .expect(1)
        .mount(&t)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/users/bert/lists/{slug}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"name": "Trakt-Liste"})))
        .mount(&t)
        .await;
    let s = state(&m, &t, &d);
    let page = lists::fetch_with(
        &s,
        ListProvider::Trakt,
        &format!("bert/{slug}"),
        Some(KEY),
        soon(),
    )
    .await
    .unwrap();
    assert_eq!(page.name, "Trakt-Liste");
    let got: Vec<_> = page
        .items
        .iter()
        .map(|i| (i.kind, i.tmdb, i.imdb.as_deref(), i.tvdb, i.rank))
        .collect();
    // The season and the person are no titles; the repeated movie 603 is dropped.
    assert_eq!(
        got,
        vec![
            (Kind::Movie, Some(603), Some("tt0133093"), None, 1),
            (Kind::Series, Some(1396), Some("tt0903747"), Some(81189), 2),
            (Kind::Movie, None, Some("tt0234215"), None, 3),
        ]
    );
}

#[tokio::test]
async fn trakt_errors_carry_no_key() {
    let (m, t, d) = servers().await;
    let private = unique("private");
    let gone = unique("gone");
    let bad_key = unique("badkey");
    for (slug, status) in [(&private, 403), (&gone, 404), (&bad_key, 401)] {
        Mock::given(method("GET"))
            .and(path(format!("/users/bert/lists/{slug}/items")))
            .respond_with(ResponseTemplate::new(status).set_body_string(KEY))
            .mount(&t)
            .await;
    }
    let s = state(&m, &t, &d);
    for (slug, want) in [
        (private, ListError::NoAccess),
        (gone, ListError::NotFound),
        (bad_key, ListError::NoAccess),
    ] {
        let e = lists::fetch_with(
            &s,
            ListProvider::Trakt,
            &format!("bert/{slug}"),
            Some(KEY),
            soon(),
        )
        .await
        .unwrap_err();
        assert_eq!(e, want);
        assert!(!format!("{e} {e:?}").contains(KEY));
    }
}

#[tokio::test]
async fn tmdb_list_with_pages_and_media_types() {
    let (m, t, d) = servers().await;
    let id = (uuid::Uuid::new_v4().as_u128() % 9_000_000 + 1_000_000).to_string();
    Mock::given(method("GET"))
        .and(path(format!("/3/list/{id}")))
        .and(query_param("page", "1"))
        .and(query_param("api_key", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Meine TMDB-Liste", "page": 1, "total_pages": 2,
            "items": [
                {"id": 603, "media_type": "movie"},
                {"id": 1396, "media_type": "tv"},
                {"id": 7, "media_type": "person"}
            ]
        })))
        .expect(1)
        .mount(&d)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/list/{id}")))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Meine TMDB-Liste", "page": 2, "total_pages": 2,
            "items": [{"id": 27205, "media_type": "movie"}]
        })))
        .expect(1)
        .mount(&d)
        .await;
    let s = state(&m, &t, &d);
    let page = lists::fetch_with(&s, ListProvider::Tmdb, &id, Some(KEY), soon())
        .await
        .unwrap();
    assert_eq!(page.name, "Meine TMDB-Liste");
    let got: Vec<_> = page
        .items
        .iter()
        .map(|i| (i.kind, i.tmdb, i.rank))
        .collect();
    assert_eq!(
        got,
        vec![
            (Kind::Movie, Some(603), 1),
            (Kind::Series, Some(1396), 2),
            (Kind::Movie, Some(27205), 3),
        ]
    );
}

#[tokio::test]
async fn tmdb_errors() {
    let (m, t, d) = servers().await;
    let gone = (uuid::Uuid::new_v4().as_u128() % 9_000_000 + 1_000_000).to_string();
    let denied = (uuid::Uuid::new_v4().as_u128() % 9_000_000 + 1_000_000).to_string();
    let limited = (uuid::Uuid::new_v4().as_u128() % 9_000_000 + 1_000_000).to_string();
    for (id, status) in [(&gone, 404), (&denied, 401), (&limited, 429)] {
        Mock::given(method("GET"))
            .and(path(format!("/3/list/{id}")))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("Retry-After", "0")
                    .set_body_string(KEY),
            )
            .mount(&d)
            .await;
    }
    let s = state(&m, &t, &d);
    for (id, want) in [
        (gone, ListError::NotFound),
        (denied, ListError::NoAccess),
        (limited, ListError::Unreachable),
    ] {
        let e = lists::fetch_with(&s, ListProvider::Tmdb, &id, Some(KEY), soon())
            .await
            .unwrap_err();
        assert_eq!(e, want);
        assert!(!format!("{e} {e:?}").contains(KEY));
    }
}

#[tokio::test]
async fn deadline_gives_up() {
    let (m, t, d) = servers().await;
    let slug = unique("slow");
    Mock::given(method("GET"))
        .and(path(format!("/users/bert/lists/{slug}/items")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(3))
                .set_body_json(json!([])),
        )
        .mount(&t)
        .await;
    let s = state(&m, &t, &d);
    let started = Instant::now();
    let e = lists::fetch_with(
        &s,
        ListProvider::Trakt,
        &format!("bert/{slug}"),
        Some(KEY),
        Instant::now() + Duration::from_millis(200),
    )
    .await
    .unwrap_err();
    assert_eq!(e, ListError::Unreachable);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn failure_is_remembered_briefly_and_forget_clears_it() {
    let (m, t, d) = servers().await;
    let slug = unique("flaky");
    Mock::given(method("GET"))
        .and(path(format!("/users/bert/lists/{slug}/items")))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&t)
        .await;
    let s = state(&m, &t, &d);
    let id = format!("bert/{slug}");
    for _ in 0..3 {
        let e = lists::fetch_with(&s, ListProvider::Trakt, &id, Some(KEY), soon())
            .await
            .unwrap_err();
        assert_eq!(e, ListError::Unreachable);
    }
    // Only the first of the three asked (`expect(1)`); forgetting allows a new ask.
    lists::forget(ListProvider::Trakt, &id);
    t.reset().await;
    Mock::given(method("GET"))
        .and(path(format!("/users/bert/lists/{slug}/items")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"type": "movie", "movie": {"ids": {"tmdb": 603}}}
        ])))
        .mount(&t)
        .await;
    let page = lists::fetch_with(&s, ListProvider::Trakt, &id, Some(KEY), soon())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
}

#[tokio::test]
async fn tmdb_pages_without_total_pages() {
    let (m, t, d) = servers().await;
    let id = (uuid::Uuid::new_v4().as_u128() % 9_000_000 + 1_000_000).to_string();
    for (page, from, count) in [(1u64, 1u64, 20u64), (2, 21, 20), (3, 41, 5)] {
        let items: Vec<Value> = (from..from + count)
            .map(|i| json!({"id": i, "media_type": "movie"}))
            .collect();
        Mock::given(method("GET"))
            .and(path(format!("/3/list/{id}")))
            .and(query_param("page", page.to_string()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"name": "L", "items": items})),
            )
            .expect(1)
            .mount(&d)
            .await;
    }
    // The page after the last one is empty.
    Mock::given(method("GET"))
        .and(path(format!("/3/list/{id}")))
        .and(query_param("page", "4"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"name": "L", "items": []})))
        .expect(1)
        .mount(&d)
        .await;
    let s = state(&m, &t, &d);
    let page = lists::fetch_with(&s, ListProvider::Tmdb, &id, Some(KEY), soon())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 45);
}

#[tokio::test]
async fn tmdb_item_count_stops_paging() {
    let (m, t, d) = servers().await;
    let id = (uuid::Uuid::new_v4().as_u128() % 9_000_000 + 1_000_000).to_string();
    Mock::given(method("GET"))
        .and(path(format!("/3/list/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "L", "item_count": 2,
            "items": [{"id": 1, "media_type": "movie"}, {"id": 2, "media_type": "tv"}]
        })))
        .expect(1)
        .mount(&d)
        .await;
    let s = state(&m, &t, &d);
    let page = lists::fetch_with(&s, ListProvider::Tmdb, &id, Some(KEY), soon())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
}

#[tokio::test]
async fn forget_failures_allows_a_new_ask() {
    let (m, t, d) = servers().await;
    let slug = unique("denied-then-ok");
    let id = format!("anna/{slug}");
    Mock::given(method("GET"))
        .and(path(format!("/lists/anna/{slug}/items")))
        .respond_with(ResponseTemplate::new(403))
        .mount(&m)
        .await;
    let s = state(&m, &t, &d);
    let e = lists::fetch_with(&s, ListProvider::Mdblist, &id, Some(KEY), soon())
        .await
        .unwrap_err();
    assert_eq!(e, ListError::NoAccess);
    m.reset().await;
    Mock::given(method("GET"))
        .and(path(format!("/lists/anna/{slug}/items")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movies": [{"id": 1, "rank": 1}], "shows": []
        })))
        .mount(&m)
        .await;
    // Still remembered.
    assert!(
        lists::fetch_with(&s, ListProvider::Mdblist, &id, Some(KEY), soon())
            .await
            .is_err()
    );
    lists::forget_failures(ListProvider::Mdblist);
    let page = lists::fetch_with(&s, ListProvider::Mdblist, &id, Some(KEY), soon())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
}

//! The server's country and content language (`tivio::locale`): defaults
//! without a stored setting (TMDB is asked exactly as before), the region of
//! the cinema lists, the provider filter and the provider list, and the
//! language standard.
//!
//! The setting is one per database: the tests take turns ([`LOCK`]) and
//! leave it unset.

mod common;

use std::sync::Arc;

use serde_json::json;
use sqlx::PgPool;
use tivio::AppState;
use tivio::locale;
use tivio::net::NetPolicy;
use tivio::tmdb::Tmdb;
use tivio::tmdb_discover::{self as discover, DiscoverQuery, Kind, Source};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn state_with(db_url: &str, tmdb: &MockServer) -> AppState {
    let mut state = common::state(db_url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        Some("test-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state
}

/// Stores the country and language (`None`: no row).
async fn set_locale(pool: &PgPool, country: Option<&str>, language: Option<&str>) {
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name IN ('country', 'content_language')")
        .execute(pool)
        .await
        .unwrap();
    for (name, value) in [("country", country), ("content_language", language)] {
        if let Some(value) = value {
            sqlx::query("INSERT INTO tivio.tivio_settings (name, value) VALUES ($1, $2)")
                .bind(name)
                .bind(json!(value))
                .execute(pool)
                .await
                .unwrap();
        }
    }
    locale::forget();
}

/// Answers every list request with one title.
async fn mount_lists(tmdb: &MockServer) {
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 1, "title": "Film", "name": "Serie", "provider_id": 8,
             "provider_name": "Netflix", "display_priority": 1}
        ]})))
        .mount(tmdb)
        .await;
}

/// The path and query of a request, without the key (another test may have
/// stored a standard key in the shared database).
fn asked(request: &Request) -> String {
    let query: Vec<String> = request
        .url
        .query_pairs()
        .filter(|(k, _)| k != "api_key")
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    format!("{}?{}", request.url.path(), query.join("&"))
}

async fn last_asked(tmdb: &MockServer) -> String {
    asked(tmdb.received_requests().await.unwrap().last().unwrap())
}

fn discover_with_providers() -> Source {
    Source::Discover(DiscoverQuery {
        genres: vec![18],
        providers: vec![8, 9],
        sort: "popularity.desc".into(),
        ..Default::default()
    })
}

#[test]
fn release_countries_country_then_usa_once() {
    assert_eq!(locale::release_countries("DE"), ["DE", "US"]);
    assert_eq!(locale::release_countries("AT"), ["AT", "US"]);
    assert_eq!(locale::release_countries("US"), ["US"]);
}

#[test]
fn codes_are_checked() {
    for good in ["DE", "AT", "US"] {
        assert!(locale::valid_country(good), "{good}");
    }
    for bad in ["de", "D", "DEU", "D1", "", " DE"] {
        assert!(!locale::valid_country(bad), "{bad}");
    }
    for good in ["de-DE", "en-US", "pt-BR"] {
        assert!(locale::valid_language(good), "{good}");
    }
    for bad in [
        "de", "de-de", "DE-DE", "de_DE", "deu-DE", "de-DEU", "es-419", "",
    ] {
        assert!(!locale::valid_language(bad), "{bad}");
    }
}

#[test]
fn fallback_choices_hold_the_short_list() {
    let choices = locale::fallback_choices(tivio::i18n::Lang::De);
    assert!(!choices.from_tmdb);
    for country in ["DE", "AT", "CH", "US", "GB", "FR", "ES", "IT", "NL"] {
        assert!(choices.has_country(country), "{country}");
    }
    assert!(!choices.has_country("JP"));
    assert!(choices.has_language("de-DE") && choices.has_language("en-US"));
    let at = choices
        .languages
        .iter()
        .find(|(c, _)| c == "de-AT")
        .unwrap();
    assert_eq!(at.1, "Deutsch (Österreich) – de-AT");
    // Sorted by name, umlauts next to their letters.
    let names: Vec<&str> = choices.countries.iter().map(|(_, n)| n.as_str()).collect();
    let at = names.iter().position(|n| *n == "Österreich").unwrap();
    let nl = names.iter().position(|n| *n == "Niederlande").unwrap();
    let ch = names.iter().position(|n| *n == "Schweiz").unwrap();
    assert!(nl < at && at < ch, "{names:?}");
}

/// Without a stored setting: `DE` / `de-DE`, and TMDB is asked exactly what
/// it was asked before the setting existed (stored expectations).
#[tokio::test]
async fn default_is_germany_and_tmdb_is_asked_as_before() {
    let Some(url) = common::db_url("locale_default") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    set_locale(&pool, None, None).await;
    let tmdb = MockServer::start().await;
    mount_lists(&tmdb).await;
    let state = state_with(&url, &tmdb).await;
    assert_eq!(locale::country(&state).await, "DE");
    assert_eq!(locale::content_language(&state).await, "de-DE");
    assert_eq!(locale::current(&state).await, locale::Locale::default());

    discover::list(&state, Kind::Movie, &Source::NowPlaying, 1, "de-DE")
        .await
        .unwrap();
    assert_eq!(
        last_asked(&tmdb).await,
        "/3/movie/now_playing?language=de-DE&page=1&region=DE"
    );
    discover::list(&state, Kind::Movie, &Source::Upcoming, 2, "de-DE")
        .await
        .unwrap();
    assert_eq!(
        last_asked(&tmdb).await,
        "/3/movie/upcoming?language=de-DE&page=2&region=DE"
    );
    discover::list(&state, Kind::Series, &discover_with_providers(), 1, "de-DE")
        .await
        .unwrap();
    assert_eq!(
        last_asked(&tmdb).await,
        "/3/discover/tv?language=de-DE&page=1&with_genres=18\
         &with_watch_providers=8|9&watch_region=DE&sort_by=popularity.desc"
    );
    discover::list(&state, Kind::Movie, &Source::Popular, 1, "de-DE")
        .await
        .unwrap();
    assert_eq!(
        last_asked(&tmdb).await,
        "/3/movie/popular?language=de-DE&page=1"
    );
    discover::expire_list_caches();
    discover::providers(&state, Kind::Movie).await.unwrap();
    assert_eq!(
        last_asked(&tmdb).await,
        "/3/watch/providers/movie?watch_region=DE"
    );
    discover::expire_list_caches();
}

/// A stored value that is no valid code counts as not set.
#[tokio::test]
async fn invalid_stored_values_are_the_defaults() {
    let Some(url) = common::db_url("locale_invalid_stored") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    set_locale(&pool, Some("at"), Some("deutsch")).await;
    let tmdb = MockServer::start().await;
    let state = state_with(&url, &tmdb).await;
    assert_eq!(locale::current(&state).await, locale::Locale::default());
    set_locale(&pool, None, None).await;
}

/// Country `AT`: the cinema lists, the provider filter and the provider
/// list ask for Austria (the provider list of Germany is not reused).
#[tokio::test]
async fn country_at_is_the_tmdb_region() {
    let Some(url) = common::db_url("locale_country_at") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    set_locale(&pool, None, None).await;
    let tmdb = MockServer::start().await;
    mount_lists(&tmdb).await;
    let state = state_with(&url, &tmdb).await;
    discover::expire_list_caches();
    discover::providers(&state, Kind::Series).await.unwrap();
    assert_eq!(
        last_asked(&tmdb).await,
        "/3/watch/providers/tv?watch_region=DE"
    );

    set_locale(&pool, Some("AT"), Some("de-AT")).await;
    assert_eq!(locale::country(&state).await, "AT");
    assert_eq!(locale::content_language(&state).await, "de-AT");
    discover::list(&state, Kind::Movie, &Source::NowPlaying, 1, "de-DE")
        .await
        .unwrap();
    assert_eq!(
        last_asked(&tmdb).await,
        "/3/movie/now_playing?language=de-DE&page=1&region=AT"
    );
    discover::list(&state, Kind::Series, &discover_with_providers(), 1, "de-DE")
        .await
        .unwrap();
    assert!(
        last_asked(&tmdb).await.contains("&watch_region=AT&"),
        "{}",
        last_asked(&tmdb).await
    );
    let before = tmdb.received_requests().await.unwrap().len();
    let list = discover::providers(&state, Kind::Series).await.unwrap();
    assert_eq!(list, vec![(8, "Netflix".to_owned())]);
    assert_eq!(tmdb.received_requests().await.unwrap().len(), before + 1);
    assert_eq!(
        last_asked(&tmdb).await,
        "/3/watch/providers/tv?watch_region=AT"
    );
    discover::expire_list_caches();
    set_locale(&pool, None, None).await;
}

/// Without Root's TMDB language standard the content language is the
/// central TMDB language; a standard still comes first.
#[tokio::test]
async fn content_language_is_the_central_language_without_a_standard() {
    let Some(url) = common::db_url("locale_central_language") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    let tmdb = MockServer::start().await;
    let state = state_with(&url, &tmdb).await;
    let admin = common::admin_pool(&url).await;
    let before: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT value FROM tivio.integration_standards WHERE setting_id = 'tmdb_language'",
    )
    .fetch_optional(&admin)
    .await
    .unwrap();
    async fn set(state: &AppState, value: Option<serde_json::Value>) {
        let changes = [("tmdb_language".to_owned(), value)];
        tivio::integrations::store::save_values(&state.db, &changes)
            .await
            .unwrap();
    }
    set(&state, None).await;
    set_locale(&pool, None, None).await;
    assert_eq!(discover::central_language(&state).await, "de-DE");
    set_locale(&pool, Some("US"), Some("en-US")).await;
    assert_eq!(discover::central_language(&state).await, "en-US");
    set(&state, Some(json!("fr-FR"))).await;
    assert_eq!(discover::central_language(&state).await, "fr-FR");
    set(&state, before).await;
    set_locale(&pool, None, None).await;
}

/// The page's choice lists come from TMDB, named in the page's language.
#[tokio::test]
async fn choices_come_from_tmdb() {
    let Some(url) = common::db_url("locale_choices") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/configuration/countries"))
        .and(wiremock::matchers::query_param("language", "de-DE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"iso_3166_1": "JP", "english_name": "Japan", "native_name": "Japan"},
            {"iso_3166_1": "AT", "english_name": "Austria", "native_name": "Österreich"},
            {"iso_3166_1": "xx", "english_name": "Bad"}
        ])))
        .expect(1)
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/configuration/primary_translations"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(["ja-JP", "de-AT", "es-419"])))
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    locale::forget_choices();
    let choices = locale::choices(&state, tivio::i18n::Lang::De).await;
    assert!(choices.from_tmdb);
    assert_eq!(
        choices.countries,
        [
            ("JP".to_owned(), "Japan".to_owned()),
            ("AT".to_owned(), "Österreich".to_owned())
        ]
    );
    assert_eq!(
        choices.languages,
        [
            (
                "de-AT".to_owned(),
                "Deutsch (Österreich) – de-AT".to_owned()
            ),
            ("ja-JP".to_owned(), "日本語 (Japan) – ja-JP".to_owned())
        ]
    );
    // Cached: asked once.
    assert_eq!(
        locale::choices(&state, tivio::i18n::Lang::De).await,
        choices
    );
    locale::forget_choices();
}

//! The tile logos (`tivio::network_logos`): TMDB's network export (today,
//! else yesterday, last good list), the network details and the search
//! (A–Z, networks first, the same logo once, no hits without a logo, at
//! most 40 details per search), against wiremock.

mod common;

use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::civil::date;
use serde_json::json;
use tivio::AppState;
use tivio::net::NetPolicy;
use tivio::network_logos::{LogoChoice, LogoOrigin, NetworkLogos, search_logos};
use tivio::tmdb::Tmdb;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn gz(lines: &[serde_json::Value]) -> Vec<u8> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    for line in lines {
        writeln!(enc, "{line}").unwrap();
    }
    enc.finish().unwrap()
}

fn export_name(day: jiff::civil::Date) -> String {
    format!(
        "/tv_network_ids_{:02}_{:02}_{:04}.json.gz",
        day.month(),
        day.day(),
        day.year()
    )
}

#[tokio::test]
async fn export_today_else_yesterday_then_last_good() {
    let server = MockServer::start().await;
    let logos = NetworkLogos::new(server.uri().parse().unwrap(), NetPolicy::AllowPrivate);
    let today = date(2026, 12, 8);
    Mock::given(method("GET"))
        .and(path(export_name(today)))
        .respond_with(ResponseTemplate::new(404))
        // Today, and as yesterday's file on the next day (twice).
        .expect(3)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(export_name(date(2026, 12, 7))))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(gz(&[
            json!({"id": 213, "name": "Netflix"}),
            json!({"id": 49, "name": "HBO"}),
        ])))
        .expect(1)
        .mount(&server)
        .await;
    let now = Instant::now();
    let list = logos.networks_at(today, now).await;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name, "Netflix");
    // Loaded once a day.
    assert_eq!(logos.networks_at(today, now).await, list);

    // The next day nothing is reachable: the last good list stays, and the
    // next try waits.
    let tomorrow = date(2026, 12, 9);
    let before = server.received_requests().await.unwrap().len();
    assert_eq!(logos.networks_at(tomorrow, now).await, list);
    let tried = server.received_requests().await.unwrap().len();
    assert_eq!(tried, before + 2, "today's and yesterday's file");
    assert_eq!(logos.networks_at(tomorrow, now).await, list);
    assert_eq!(server.received_requests().await.unwrap().len(), tried);
    // After the pause it tries again.
    let later = now + Duration::from_secs(11 * 60);
    assert_eq!(logos.networks_at(tomorrow, later).await, list);
    assert_eq!(server.received_requests().await.unwrap().len(), tried + 2);
}

#[tokio::test]
async fn export_without_any_good_list_is_empty() {
    let server = MockServer::start().await;
    let logos = NetworkLogos::new(server.uri().parse().unwrap(), NetPolicy::AllowPrivate);
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"kaputt".to_vec()))
        .mount(&server)
        .await;
    assert!(
        logos
            .networks_at(date(2026, 12, 8), Instant::now())
            .await
            .is_empty()
    );
}

/// State with TMDB and the export at `server`: the export of today (UTC)
/// holds `networks`; the providers of both kinds are Netflix, Netflix basic
/// with Ads and Disney Plus (the same in every test: the provider lists are
/// cached per process).
async fn state_with(db_url: &str, server: &MockServer, networks: &[serde_json::Value]) -> AppState {
    let mut state = common::state(db_url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        Some("test-key".to_owned()),
        server.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.network_logos = Arc::new(NetworkLogos::new(
        format!("{}/exports/", server.uri()).parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    let today = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date();
    Mock::given(method("GET"))
        .and(path(format!("/exports{}", export_name(today))))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(gz(networks)))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex("^/3/watch/providers/(movie|tv)$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"provider_id": 8, "provider_name": "Netflix", "logo_path": "/pnet.jpg", "display_priority": 1},
            {"provider_id": 1796, "provider_name": "Netflix basic with Ads", "logo_path": "/ads.jpg", "display_priority": 9},
            {"provider_id": 337, "provider_name": "Disney Plus", "logo_path": "/dis.jpg", "display_priority": 2},
            {"provider_id": 999, "provider_name": "Ohne Logo"}
        ]})))
        .mount(server)
        .await;
    state
}

async fn network(server: &MockServer, id: u64, name: &str, logo: Option<&str>, country: &str) {
    Mock::given(method("GET"))
        .and(path(format!("/3/network/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": id, "name": name, "logo_path": logo, "origin_country": country
        })))
        .mount(server)
        .await;
}

fn short(choices: &[LogoChoice]) -> Vec<(&str, &str, LogoOrigin, Option<&str>)> {
    choices
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.url
                    .trim_start_matches("https://image.tmdb.org/t/p/original"),
                c.origin,
                c.country.as_deref(),
            )
        })
        .collect()
}

async fn netflix_networks(server: &MockServer) {
    network(server, 213, "Netflix", Some("/net.png"), "US").await;
    network(server, 1001, "Netflix", Some("/net.png"), "DE").await;
    network(server, 1002, "Netflix Japan", Some("/njp.svg"), "JP").await;
    network(server, 1003, "Netflix Originals", None, "US").await;
    network(server, 49, "HBO", Some("/hbo.png"), "US").await;
}

const EXPORT: fn() -> Vec<serde_json::Value> = || {
    vec![
        json!({"id": 1002, "name": "Netflix Japan"}),
        json!({"id": 213, "name": "Netflix"}),
        json!({"id": 1003, "name": "Netflix Originals"}),
        json!({"id": 49, "name": "HBO"}),
        json!({"id": 1001, "name": "Netflix"}),
    ]
};

#[tokio::test]
async fn search_networks_first_az_merged_without_logoless() {
    let Some(url) = common::db_url("search_networks_first_az_merged_without_logoless") else {
        return;
    };
    let server = MockServer::start().await;
    let state = state_with(&url, &server, &EXPORT()).await;
    netflix_networks(&server).await;
    let got = search_logos(&state, Some(" NETFLIX ")).await.unwrap();
    assert_eq!(
        short(&got),
        vec![
            ("Netflix", "/net.png", LogoOrigin::Network, None),
            ("Netflix Japan", "/njp.svg", LogoOrigin::Network, Some("JP")),
            ("Netflix", "/pnet.jpg", LogoOrigin::Provider, None),
            (
                "Netflix basic with Ads",
                "/ads.jpg",
                LogoOrigin::Provider,
                None
            ),
        ]
    );
    assert_eq!(got[0].suggested_color.as_deref(), Some("#000000"));
    assert_eq!(got[1].suggested_color, None);
    // HBO was not asked.
    let asked: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.url.path().to_owned())
        .filter(|p| p.starts_with("/3/network/"))
        .collect();
    assert!(!asked.contains(&"/3/network/49".to_owned()), "{asked:?}");
    // Details are kept: a second search asks nothing again.
    search_logos(&state, Some("netflix")).await.unwrap();
    let again = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().starts_with("/3/network/"))
        .count();
    assert_eq!(again, asked.len());
}

#[tokio::test]
async fn overview_lists_providers_az_with_their_network() {
    let Some(url) = common::db_url("overview_lists_providers_az_with_their_network") else {
        return;
    };
    let server = MockServer::start().await;
    let state = state_with(&url, &server, &EXPORT()).await;
    netflix_networks(&server).await;
    let country = tivio::locale::country(&state).await;
    let got = search_logos(&state, None).await.unwrap();
    let netflix_country = if country == "US" { "US" } else { "DE" };
    assert_eq!(
        short(&got),
        vec![
            ("Disney Plus", "/dis.jpg", LogoOrigin::Provider, None),
            (
                "Netflix",
                "/net.png",
                LogoOrigin::Network,
                Some(netflix_country)
            ),
            ("Netflix", "/pnet.jpg", LogoOrigin::Provider, None),
            (
                "Netflix basic with Ads",
                "/ads.jpg",
                LogoOrigin::Provider,
                None
            ),
        ]
    );
    assert_eq!(got[0].suggested_color.as_deref(), Some("#0E0B4D"));
}

#[tokio::test]
async fn search_asks_at_most_40_details() {
    let Some(url) = common::db_url("search_asks_at_most_40_details") else {
        return;
    };
    let server = MockServer::start().await;
    let export: Vec<serde_json::Value> = (1..=60)
        .map(|i| json!({"id": 5000 + i, "name": format!("Sender {i}")}))
        .collect();
    let state = state_with(&url, &server, &export).await;
    Mock::given(method("GET"))
        .and(path_regex("^/3/network/5[0-9]+$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1, "name": "Sender", "logo_path": "/s.png", "origin_country": "DE"
        })))
        .mount(&server)
        .await;
    let got = search_logos(&state, Some("sender")).await.unwrap();
    let asked = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().starts_with("/3/network/"))
        .count();
    assert_eq!(asked, 40);
    // All answers have the same name and logo: merged into one.
    assert_eq!(
        got.iter()
            .filter(|c| c.origin == LogoOrigin::Network)
            .count(),
        1
    );
}

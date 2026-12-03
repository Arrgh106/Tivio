use serde_json::json;
use tivio::providers::Probe;
use tivio::requests::arr::{Arr, ArrError, ServiceKind};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn arr(kind: ServiceKind, uri: &str) -> Arr {
    Arr::new(kind, uri.parse().unwrap(), "k".into())
}

async fn mount(server: &MockServer, m: &str, p: &str, resp: ResponseTemplate) {
    Mock::given(method(m))
        .and(path(p))
        .and(header("X-Api-Key", "k"))
        .respond_with(resp)
        .mount(server)
        .await;
}

#[tokio::test]
async fn probe_connected_for_matching_app() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/api/v3/system/status",
        ResponseTemplate::new(200).set_body_json(json!({"appName":"Radarr","version":"7.0.3"})),
    )
    .await;
    assert_eq!(
        arr(ServiceKind::Radarr, &server.uri()).probe().await,
        Probe::Connected
    );
    assert_eq!(
        arr(ServiceKind::Sonarr, &server.uri()).probe().await,
        Probe::Unexpected
    );
}

#[tokio::test]
async fn probe_auth_failed_and_redirect() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/api/v3/system/status",
        ResponseTemplate::new(401),
    )
    .await;
    assert_eq!(
        arr(ServiceKind::Radarr, &server.uri()).probe().await,
        Probe::AuthFailed
    );

    let redirect = MockServer::start().await;
    mount(
        &redirect,
        "GET",
        "/api/v3/system/status",
        ResponseTemplate::new(302).insert_header("Location", "http://example.invalid/"),
    )
    .await;
    assert_eq!(
        arr(ServiceKind::Radarr, &redirect.uri()).probe().await,
        Probe::Unreachable
    );
    assert_eq!(
        arr(ServiceKind::Radarr, "http://127.0.0.1:9").probe().await,
        Probe::Unreachable
    );
}

#[tokio::test]
async fn lists_quality_profiles_and_root_folders() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/api/v3/qualityprofile",
        ResponseTemplate::new(200).set_body_json(json!([{"id":4,"name":"1080p eigen"}])),
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/v3/rootfolder",
        ResponseTemplate::new(200).set_body_json(json!([{"path":"/movies","freeSpace":1}])),
    )
    .await;
    let a = arr(ServiceKind::Radarr, &server.uri());
    let profiles = a.quality_profiles().await.unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].id, 4);
    assert_eq!(profiles[0].name, "1080p eigen");
    let folders = a.root_folders().await.unwrap();
    assert_eq!(
        folders.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["/movies"]
    );
}

#[tokio::test]
async fn secrets_never_in_debug_or_errors() {
    let server = MockServer::start().await;
    let addr = server.uri();
    let host = addr.trim_start_matches("http://").to_string();
    let a = Arr::new(
        ServiceKind::Radarr,
        addr.parse().unwrap(),
        "geheim-123".into(),
    );
    let mut texts = vec![format!("{a:?}")];
    let errors = [
        ArrError::Unreachable,
        ArrError::Timeout,
        ArrError::AuthFailed,
        ArrError::Blocked,
        ArrError::Unexpected,
        ArrError::Validation(vec![]),
    ];
    for err in &errors {
        texts.push(format!("{err} {err:?}"));
    }
    // Real failures from the client too.
    Mock::given(method("GET"))
        .and(path("/api/v3/qualityprofile"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let real = a.quality_profiles().await.unwrap_err();
    texts.push(format!("{real} {real:?}"));
    let dead = Arr::new(
        ServiceKind::Radarr,
        "http://127.0.0.1:9".parse().unwrap(),
        "geheim-123".into(),
    );
    let real = dead.quality_profiles().await.unwrap_err();
    texts.push(format!("{real} {real:?}"));
    for t in texts {
        assert!(!t.contains("geheim-123"), "{t}");
        assert!(!t.contains(&host), "{t}");
        assert!(!t.contains("127.0.0.1"), "{t}");
    }
}

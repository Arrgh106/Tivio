//! Add-ons and plugins pages: Nuvio sync data through the gateway (PostgREST) with
//! the signed-in user's own access token. wiremock plays gateway and the add-on
//! servers whose manifests are fetched.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{body_json, header as has_header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MANAGED_URL: &str = "https://tivio.example/addon/GEHEIMERSCHLUESSEL123/manifest.json";
const MANAGED_ID: &str = "22222222-2222-2222-2222-222222222222";
const FIXED_TEXT: &str =
    "Liefert die Streams aus deinen Quellen. Kann nicht entfernt oder verschoben werden.";

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

/// A signed-in browser: session cookie, its CSRF token and the access token.
struct Browser {
    cookie: String,
    csrf: String,
    token: String,
}

fn browser(user: UserId) -> Browser {
    browser_with(user, 3600)
}

/// A browser whose access token expires in `exp_in` seconds (refresh token `rt`).
fn browser_with(user: UserId, exp_in: i64) -> Browser {
    let token = common::access_token(user, exp_in);
    let session = SessionData::new(Tokens {
        access_token: token.clone(),
        refresh_token: "rt".to_owned(),
        expires_at: 0,
    });
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &session);
    Browser {
        cookie: set_cookie.split(';').next().unwrap().to_owned(),
        csrf: session::csrf_token(&common::SECRET_KEY, &session.session_id),
        token,
    }
}

impl Browser {
    fn get(&self, uri: &str) -> Request<Body> {
        Request::get(uri)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap()
    }

    fn post(&self, uri: &str, fields: &[(&str, &str)]) -> Request<Body> {
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("csrf", &self.csrf);
        for (name, value) in fields {
            form.append_pair(name, value);
        }
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
            .unwrap()
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

/// The session cookie a response sets, as a `Cookie` header value.
fn set_cookie(response: &Response) -> Option<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .find(|c| c.starts_with("tivio_session="))
        .map(|c| c.split(';').next().unwrap().to_owned())
}

struct Setup {
    app: Router,
    gateway: MockServer,
    gotrue: MockServer,
    user: UserId,
    b: Browser,
}

async fn setup(test: &str) -> Option<Setup> {
    setup_with(test, true).await
}

/// `allow_private`: TIVIO_ALLOW_PRIVATE_SOURCES (the SSRF tests turn it off).
async fn setup_with(test: &str, allow_private: bool) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let gateway = MockServer::start().await;
    let gotrue = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    config.allow_private_sources = allow_private;
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let (user, _) = common::create_user(&db_url).await;
    let b = browser(user);
    Some(Setup {
        app: tivio::app(state, web::routes()),
        gateway,
        gotrue,
        user,
        b,
    })
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

impl Setup {
    /// `sync_pull_profiles`: profile 1 without a row, 2 and 3 named; 3 uses
    /// profile 1's add-ons and plugins.
    async fn profiles(&self) {
        self.profiles_for(&self.b.token).await;
    }

    async fn profiles_for(&self, token: &str) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_profiles"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", bearer(token).as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"profile_index": 2, "name": "Kinder", "uses_primary_addons": false,
                 "uses_primary_plugins": false, "avatar_color_hex": "#FF8800"},
                {"profile_index": 3, "name": "Gast", "uses_primary_addons": true,
                 "uses_primary_plugins": true, "avatar_color_hex": "#1E88E5"}
            ])))
            .mount(&self.gateway)
            .await;
    }

    /// The table read the Nuvio dashboard makes, for `table` and profile `n`.
    async fn rows(&self, table: &str, n: u8, rows: Value) {
        self.rows_for(table, n, rows, &self.b.token).await;
    }

    async fn rows_for(&self, table: &str, n: u8, rows: Value, token: &str) {
        Mock::given(method("GET"))
            .and(path(format!("/rest/v1/{table}")))
            .and(query_param("user_id", format!("eq.{}", self.user)))
            .and(query_param("profile_id", format!("eq.{n}")))
            .and(query_param("order", "sort_order.asc,created_at.asc"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", bearer(token).as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .mount(&self.gateway)
            .await;
    }

    /// Expects exactly one `sync_push_{table}` call with `items` for profile `n`.
    async fn expect_push(&self, table: &str, n: u8, items: Value) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/sync_push_{table}")))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(
                json!({ format!("p_{table}"): items, "p_profile_id": n }),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&self.gateway)
            .await;
    }

    /// Expects `times` identical pushes.
    async fn expect_push_n(&self, table: &str, n: u8, items: Value, times: u64) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/sync_push_{table}")))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(
                json!({ format!("p_{table}"): items, "p_profile_id": n }),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(times)
            .mount(&self.gateway)
            .await;
    }

    /// Any push to `table` is a failure.
    async fn forbid_push(&self, table: &str) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/sync_push_{table}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&self.gateway)
            .await;
    }

    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }
}

fn addon_rows() -> Value {
    json!([
        {"id": "11111111-1111-1111-1111-111111111111", "url": "https://cinemeta.example/manifest.json",
         "name": "Cinemeta", "enabled": true, "sort_order": 0, "managed_by": null, "profile_id": 1},
        {"id": "22222222-2222-2222-2222-222222222222", "url": MANAGED_URL,
         "name": "Tivio", "enabled": true, "sort_order": 1, "managed_by": "tivio", "profile_id": 1},
        {"id": "33333333-3333-3333-3333-333333333333", "url": "https://subs.example/manifest.json",
         "name": null, "enabled": false, "sort_order": 2, "managed_by": null, "profile_id": 1}
    ])
}

fn pushed(url: &str, name: Value, enabled: bool, order: i64) -> Value {
    json!({"url": url, "name": name, "enabled": enabled, "sort_order": order})
}

/// An add-on server answering `/manifest.json` with `body`.
async fn addon_server(status: u16, body: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/manifest.json"))
        .respond_with(
            ResponseTemplate::new(status)
                .insert_header("content-type", "application/json")
                .set_body_string(body),
        )
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn addon_list_shows_tivio_fixed_on_top() {
    let Some(s) = setup("addon_list_shows_tivio_fixed_on_top").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, addon_rows()).await;

    let response = s.send(s.b.get("/manage/addons")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Cinemeta"), "{html}");
    assert!(html.contains("https://cinemeta.example/manifest.json"));
    // Without a stored name the host stands in.
    assert!(html.contains("subs.example"));
    // The managed Tivio row is a fixed card on top: without URL, id or
    // actions, and not counted.
    assert!(html.contains("Standard"), "{html}");
    assert!(html.contains(FIXED_TEXT), "{html}");
    let fixed = html.find("data-fixed-addon").expect("fixed card");
    assert!(fixed < html.find("Cinemeta").unwrap(), "{html}");
    assert!(html.contains("2 Add-ons installiert"), "{html}");
    assert!(!html.contains("Von Tivio verwaltet"));
    assert!(!html.contains("tivio.example"), "{html}");
    assert!(!html.contains("GEHEIMERSCHLUESSEL123"), "{html}");
    let managed = "22222222-2222-2222-2222-222222222222";
    assert!(!html.contains(managed), "{html}");
    assert!(!html.contains(&format!("addon-delete-{managed}")));
    assert!(!html.contains(&format!("addon-edit-{managed}")));
    assert!(!html.contains(&format!("/manage/addons/{managed}/")));
    let other = "11111111-1111-1111-1111-111111111111";
    assert!(html.contains(&format!("addon-delete-{other}")));
    // No profile selector on the page: the account menu names the profile.
    assert!(!html.contains("profile-chip"), "{html}");
    assert!(
        html.contains(r#"<span class="nav-profile-name">Profil 1</span>"#),
        "{html}"
    );
    // Sidebar groups as in the Nuvio dashboard.
    for group in ["sync", "system", "account"] {
        assert!(
            html.contains(&format!(r#"data-nav-group="{group}""#)),
            "{group}"
        );
    }
    // Floating menu button (below 1280px) opens the same drawer.
    let at = html.find("data-menu-fab").expect("menu fab");
    let tag = &html[html[..at].rfind('<').unwrap()..at + html[at..].find('>').unwrap()];
    assert!(tag.contains(r#"popovertarget="sidebar""#), "{tag}");
    // It is the only opener: no second menu button next to the page title.
    assert!(!html.contains(r#"class="menu-button""#), "{html}");
    // The page's own heading is the only title: no second one above it.
    assert!(!html.contains("content-head"), "{html}");
}

#[tokio::test]
async fn add_pushes_extended_list_with_user_token() {
    let Some(s) = setup("add_pushes_extended_list_with_user_token").await else {
        return;
    };
    let server = addon_server(
        200,
        r#"{"id":"org.neu","version":"1.0.0","name":"Neues Add-on"}"#,
    )
    .await;
    let url = format!("{}/manifest.json", server.uri());
    s.profiles().await;
    s.rows("addons", 2, addon_rows()).await;
    s.expect_push(
        "addons",
        2,
        json!([
            pushed(MANAGED_URL, json!("Tivio"), true, 0),
            pushed(
                "https://cinemeta.example/manifest.json",
                json!("Cinemeta"),
                true,
                1
            ),
            pushed("https://subs.example/manifest.json", Value::Null, false, 2),
            pushed(&url, json!("Neues Add-on"), true, 3),
        ]),
    )
    .await;

    let response = s
        .send(s.b.post(
            "/manage/addons/hinzufuegen?profil=2",
            &[("url", &url), ("name", ""), ("enabled", "on")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/addons?profil=2");
}

#[tokio::test]
async fn add_without_manifest_path_appends_it() {
    let Some(s) = setup("add_without_manifest_path_appends_it").await else {
        return;
    };
    let server = addon_server(200, r#"{"id":"x","name":"Basis"}"#).await;
    s.profiles().await;
    s.rows("addons", 1, json!([])).await;
    s.expect_push(
        "addons",
        1,
        json!([pushed(
            &format!("{}/manifest.json", server.uri()),
            json!("Eigener Name"),
            false,
            0
        )]),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/addons/hinzufuegen?profil=1",
            &[
                ("url", &format!("{}/", server.uri())),
                ("name", "Eigener Name"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn manifest_failure_shows_message_without_push() {
    let Some(s) = setup("manifest_failure_shows_message_without_push").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, addon_rows()).await;
    s.forbid_push("addons").await;

    for (status, body) in [
        (404, "<h1>UPSTREAM-FEHLERTEXT</h1>"),
        (200, "UPSTREAM-FEHLERTEXT kein json"),
        (200, r#"["UPSTREAM-FEHLERTEXT"]"#),
    ] {
        let server = addon_server(status, body).await;
        let url = format!("{}/manifest.json", server.uri());
        let response = s
            .send(s.b.post("/manage/addons/hinzufuegen", &[("url", &url)]))
            .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{status} {body}"
        );
        let html = body_text(response).await;
        assert!(
            html.contains("Das Manifest konnte nicht geladen werden"),
            "{html}"
        );
        assert!(!html.contains("UPSTREAM-FEHLERTEXT"), "{html}");
        // The list is still shown.
        assert!(html.contains("Cinemeta"));
    }

    // Too large.
    let server = addon_server(200, &format!(r#"{{"name":"{}"}}"#, "x".repeat(600 * 1024))).await;
    let url = format!("{}/manifest.json", server.uri());
    let response = s
        .send(s.b.post("/manage/addons/hinzufuegen", &[("url", &url)]))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn invalid_urls_are_rejected_before_fetching() {
    let Some(s) = setup("invalid_urls_are_rejected_before_fetching").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, json!([])).await;
    s.forbid_push("addons").await;
    for url in [
        "ftp://addon.example/manifest.json",
        "https://nutzer:pw@addon.example/manifest.json",
        "keine-url",
        "",
        "javascript:alert(1)",
    ] {
        let response = s
            .send(s.b.post("/manage/addons/hinzufuegen", &[("url", url)]))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{url}");
        let html = body_text(response).await;
        assert!(
            html.contains("Bitte eine gültige http(s)-Adresse"),
            "{url}: {html}"
        );
    }
}

#[tokio::test]
async fn delete_keeps_others_and_managed_row_is_protected() {
    let Some(s) = setup("delete_keeps_others_and_managed_row_is_protected").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, addon_rows()).await;
    s.expect_push(
        "addons",
        1,
        json!([
            pushed(MANAGED_URL, json!("Tivio"), true, 0),
            pushed("https://subs.example/manifest.json", Value::Null, false, 1),
        ]),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/addons/11111111-1111-1111-1111-111111111111/loeschen?profil=1",
            &[],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/addons?profil=1");

    // The managed row cannot be deleted, edited or moved.
    let managed = "22222222-2222-2222-2222-222222222222";
    for (action, fields) in [
        ("loeschen", vec![]),
        ("hoch", vec![]),
        ("runter", vec![]),
        (
            "bearbeiten",
            vec![("url", "https://x.example/manifest.json"), ("name", "X")],
        ),
    ] {
        let response = s
            .send(s.b.post(&format!("/manage/addons/{managed}/{action}"), &fields))
            .await;
        assert_eq!(response.status(), StatusCode::CONFLICT, "{action}");
        let html = body_text(response).await;
        assert!(
            html.contains("wird von Tivio verwaltet"),
            "{action}: {html}"
        );
    }

    // Unknown entry.
    let response = s
        .send(s.b.post(
            "/manage/addons/99999999-9999-9999-9999-999999999999/loeschen",
            &[],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let html = body_text(response).await;
    assert!(html.contains("Dieser Eintrag existiert nicht"), "{html}");
    assert!(html.contains(r#"data-nav-group="sync""#), "framed: {html}");
    // Unknown action.
    let response = s
        .send(s.b.post(
            "/manage/addons/11111111-1111-1111-1111-111111111111/umdrehen",
            &[],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        body_text(response)
            .await
            .contains(r#"data-nav-group="sync""#)
    );
}

#[tokio::test]
async fn move_up_and_down_swap_neighbours() {
    let Some(s) = setup("move_up_and_down_swap_neighbours").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, addon_rows()).await;
    // The managed row is always first; "up" on the last row swaps it with
    // Cinemeta, "down" on Cinemeta does the same.
    s.expect_push_n(
        "addons",
        1,
        json!([
            pushed(MANAGED_URL, json!("Tivio"), true, 0),
            pushed("https://subs.example/manifest.json", Value::Null, false, 1),
            pushed(
                "https://cinemeta.example/manifest.json",
                json!("Cinemeta"),
                true,
                2
            ),
        ]),
        2,
    )
    .await;
    for (id, action) in [
        ("33333333-3333-3333-3333-333333333333", "hoch"),
        ("11111111-1111-1111-1111-111111111111", "runter"),
    ] {
        let response = s
            .send(s.b.post(&format!("/manage/addons/{id}/{action}"), &[]))
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{action}");
    }
    // The buttons: the first movable row has "up" disabled, the last
    // "down"; the fixed card carries no id (and no buttons).
    let html = body_text(s.send(s.b.get("/manage/addons")).await).await;
    assert!(html.contains("data-fixed-addon"), "{html}");
    assert!(!html.contains(MANAGED_ID), "{html}");
    let up_first = "/manage/addons/11111111-1111-1111-1111-111111111111/hoch?profil=1";
    let after = &html[html.find(up_first).expect("up form of the first row")..];
    let button = &after[..after.find("</button>").unwrap()];
    assert!(button.contains("disabled"), "{button}");
    let down_last = "/manage/addons/33333333-3333-3333-3333-333333333333/runter?profil=1";
    let after = &html[html.find(down_last).expect("down form of the last row")..];
    let button = &after[..after.find("</button>").unwrap()];
    assert!(button.contains("disabled"), "{button}");
    // Arrow icons as a joined pair; the names stay as label and tooltip.
    let pair = &html[html.find(r#"<div class="move-pair">"#).expect("pair")..];
    let pair = &pair[..pair.find("</div>").unwrap()];
    assert!(
        pair.contains(r#"class="btn btn-sm move-btn move-btn-up" aria-label="Hoch" title="Hoch""#),
        "{pair}"
    );
    assert!(
        pair.contains(
            r#"class="btn btn-sm move-btn move-btn-down" aria-label="Runter" title="Runter""#
        ),
        "{pair}"
    );
    assert_eq!(pair.matches("<svg ").count(), 2, "{pair}");
    assert!(!html.contains(">Hoch</button>"), "{html}");
    assert!(!html.contains(">Runter</button>"), "{html}");
    // The last row still moves up.
    let up_last = "/manage/addons/33333333-3333-3333-3333-333333333333/hoch?profil=1";
    let after = &html[html.find(up_last).expect("up form of the last row")..];
    let button = &after[..after.find("</button>").unwrap()];
    assert!(!button.contains("disabled"), "{button}");

    // "Up" on the first and "down" on the last row change nothing.
    for (id, action) in [
        ("11111111-1111-1111-1111-111111111111", "hoch"),
        ("33333333-3333-3333-3333-333333333333", "runter"),
    ] {
        let response = s
            .send(s.b.post(&format!("/manage/addons/{id}/{action}"), &[]))
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{action}");
    }
}

#[tokio::test]
async fn edit_changes_name_and_enabled() {
    let Some(s) = setup("edit_changes_name_and_enabled").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, addon_rows()).await;
    s.expect_push(
        "addons",
        1,
        json!([
            pushed(MANAGED_URL, json!("Tivio"), true, 0),
            pushed(
                "https://cinemeta.example/manifest.json",
                json!("Filme"),
                false,
                1
            ),
            pushed("https://subs.example/manifest.json", Value::Null, false, 2),
        ]),
    )
    .await;
    // Same URL: no manifest fetch needed (the host is not reachable).
    let response = s
        .send(s.b.post(
            "/manage/addons/11111111-1111-1111-1111-111111111111/bearbeiten",
            &[
                ("url", "https://cinemeta.example/manifest.json"),
                ("name", "Filme"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

/// The managed row is pushed first and enabled, whatever the stored list
/// says (an app may have pushed it switched off and further down).
#[tokio::test]
async fn managed_row_switched_off_is_pushed_on() {
    let Some(s) = setup("managed_row_switched_off_is_pushed_on").await else {
        return;
    };
    s.profiles().await;
    s.rows(
        "addons",
        1,
        json!([
            {"id": "11111111-1111-1111-1111-111111111111", "url": "https://cinemeta.example/manifest.json",
             "name": "Cinemeta", "enabled": true, "sort_order": 0, "managed_by": null, "profile_id": 1},
            {"id": MANAGED_ID, "url": MANAGED_URL,
             "name": "Tivio", "enabled": false, "sort_order": 1, "managed_by": "tivio", "profile_id": 1}
        ]),
    )
    .await;
    s.expect_push(
        "addons",
        1,
        json!([
            pushed(MANAGED_URL, json!("Tivio"), true, 0),
            pushed(
                "https://cinemeta.example/manifest.json",
                json!("C"),
                true,
                1
            ),
        ]),
    )
    .await;
    // Cinemeta is the last movable row: "down" changes nothing.
    let id = "11111111-1111-1111-1111-111111111111";
    let response = s
        .send(s.b.post(&format!("/manage/addons/{id}/runter"), &[]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = s
        .send(s.b.post(
            &format!("/manage/addons/{id}/bearbeiten"),
            &[
                ("url", "https://cinemeta.example/manifest.json"),
                ("name", "C"),
                ("enabled", "on"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn delete_all_keeps_managed_row() {
    let Some(s) = setup("delete_all_keeps_managed_row").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 2, addon_rows()).await;
    s.expect_push(
        "addons",
        2,
        json!([pushed(MANAGED_URL, json!("Tivio"), true, 0)]),
    )
    .await;
    let response = s
        .send(s.b.post("/manage/addons/alle-loeschen?profil=2", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/addons?profil=2");
}

#[tokio::test]
async fn only_managed_row_shows_the_empty_state() {
    let Some(s) = setup("only_managed_row_shows_the_empty_state").await else {
        return;
    };
    s.profiles().await;
    s.rows(
        "addons",
        1,
        json!([{"id": "22222222-2222-2222-2222-222222222222", "url": MANAGED_URL,
                "name": "Tivio", "enabled": true, "sort_order": 0,
                "managed_by": "tivio", "profile_id": 1}]),
    )
    .await;
    let html = body_text(s.send(s.b.get("/manage/addons")).await).await;
    assert!(html.contains("0 Add-ons installiert"), "{html}");
    assert!(html.contains("data-fixed-addon"), "{html}");
    assert!(html.contains("empty-state"), "{html}");
    assert!(html.contains("Noch keine Add-ons installiert."), "{html}");
    assert!(!html.contains("GEHEIMERSCHLUESSEL123"), "{html}");
    assert!(!html.contains("data-entry="), "{html}");
    // Nothing the user could delete: no "Alle löschen".
    assert!(!html.contains("/manage/addons/alle-loeschen"), "{html}");
}

#[tokio::test]
async fn profile_outside_range_is_400_and_unknown_profile_404() {
    let Some(s) = setup("profile_outside_range_is_400_and_unknown_profile_404").await else {
        return;
    };
    s.profiles().await;
    s.forbid_push("addons").await;
    for profil in ["0", "7", "-1", "abc", "1.5"] {
        for request in [
            s.b.get(&format!("/manage/addons?profil={profil}")),
            s.b.get(&format!("/manage/plugins?profil={profil}")),
            s.b.post(
                &format!("/manage/addons/alle-loeschen?profil={profil}"),
                &[],
            ),
        ] {
            let response = s.send(request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{profil}");
            let html = body_text(response).await;
            assert!(html.contains("Ungültiges Profil"), "{html}");
            assert!(html.contains(r#"data-nav-group="sync""#), "framed: {html}");
        }
    }
    // In range, but the account has no profile 5.
    let response = s.send(s.b.get("/manage/addons?profil=5")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let html = body_text(response).await;
    assert!(
        html.contains("Dieses Profil gibt es in deinem Konto nicht"),
        "{html}"
    );
    assert!(html.contains(r#"data-nav-group="sync""#), "framed: {html}");
}

#[tokio::test]
async fn profile_using_primary_addons_is_read_only() {
    let Some(s) = setup("profile_using_primary_addons_is_read_only").await else {
        return;
    };
    s.profiles().await;
    // Profile 3 shows profile 1's list.
    s.rows("addons", 1, addon_rows()).await;
    s.forbid_push("addons").await;
    let response = s.send(s.b.get("/manage/addons?profil=3")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Cinemeta"));
    assert!(html.contains("nutzt die Add-ons von Profil 1"), "{html}");
    assert!(html.contains("data-fixed-addon"), "{html}");
    assert!(html.contains(FIXED_TEXT), "{html}");
    assert!(!html.contains("GEHEIMERSCHLUESSEL123"), "{html}");
    assert!(!html.contains(MANAGED_ID), "{html}");
    assert!(!html.contains("popovertarget=\"addon-new\""), "{html}");
    assert!(!html.contains("addon-delete-"));

    let response = s
        .send(s.b.post("/manage/addons/alle-loeschen?profil=3", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn gateway_errors_are_friendly() {
    let Some(s) = setup("gateway_errors_are_friendly").await else {
        return;
    };
    s.profiles().await;
    Mock::given(method("GET"))
        .and(path("/rest/v1/addons"))
        .respond_with(
            ResponseTemplate::new(500).set_body_string(r#"{"message":"UPSTREAM-DETAILS"}"#),
        )
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get("/manage/addons")).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let html = body_text(response).await;
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar"),
        "{html}"
    );
    assert!(!html.contains("UPSTREAM-DETAILS"));
    assert!(!html.contains(&s.b.token));

    // 403 from PostgREST.
    Mock::given(method("GET"))
        .and(path("/rest/v1/plugins"))
        .respond_with(ResponseTemplate::new(403).set_body_string("UPSTREAM-DETAILS"))
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get("/manage/plugins")).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let html = body_text(response).await;
    assert!(
        html.contains("Zugriff auf die Synchronisationsdaten wurde verweigert"),
        "{html}"
    );
    assert!(!html.contains("UPSTREAM-DETAILS"));
}

#[tokio::test]
async fn gateway_401_ends_the_session() {
    let Some(s) = setup("gateway_401_ends_the_session").await else {
        return;
    };
    // The refresh is refused too: only then does the session end.
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "refresh_token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(401).set_body_string(r#"{"message":"JWT expired"}"#))
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get("/manage/addons")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
    let cookies: Vec<&str> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert!(
        cookies
            .iter()
            .any(|c| c.starts_with("tivio_session=;") && c.contains("Max-Age=0")),
        "{cookies:?}"
    );
}

#[tokio::test]
async fn without_session_redirects_to_login() {
    let Some(s) = setup("without_session_redirects_to_login").await else {
        return;
    };
    let response = s
        .send(Request::get("/manage/plugins").body(Body::empty()).unwrap())
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
}

fn plugin_rows() -> Value {
    json!([
        {"id": "44444444-4444-4444-4444-444444444444", "url": "https://repo.example/plugins.json",
         "name": "Repo A", "enabled": true, "sort_order": 0, "repo_type": "nuvio", "profile_id": 2},
        {"id": "55555555-5555-5555-5555-555555555555", "url": "https://repo-b.example/plugins.json",
         "name": null, "enabled": true, "sort_order": 1, "repo_type": null, "profile_id": 2}
    ])
}

fn pushed_plugin(url: &str, name: Value, enabled: bool, order: i64, repo_type: Value) -> Value {
    json!({"url": url, "name": name, "enabled": enabled, "sort_order": order, "repo_type": repo_type})
}

#[tokio::test]
async fn plugin_list_renders() {
    let Some(s) = setup("plugin_list_renders").await else {
        return;
    };
    s.profiles().await;
    s.rows("plugins", 2, plugin_rows()).await;
    let response = s.send(s.b.get("/manage/plugins?profil=2")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Repo A"));
    assert!(html.contains("https://repo-b.example/plugins.json"));
    assert!(html.contains("2 Plugins eingerichtet"), "{html}");
    assert!(html.contains(r#"aria-current="page">Plugins"#), "{html}");
}

#[tokio::test]
async fn plugin_add_edit_and_delete_all_push_full_list() {
    let Some(s) = setup("plugin_add_edit_and_delete_all_push_full_list").await else {
        return;
    };
    s.profiles().await;
    s.rows("plugins", 2, plugin_rows()).await;
    // Plugins take the name from the form, no manifest fetch.
    s.expect_push(
        "plugins",
        2,
        json!([
            pushed_plugin(
                "https://repo.example/plugins.json",
                json!("Repo A"),
                true,
                0,
                json!("nuvio")
            ),
            pushed_plugin(
                "https://repo-b.example/plugins.json",
                Value::Null,
                true,
                1,
                Value::Null
            ),
            pushed_plugin(
                "https://repo-c.example/plugins.json",
                json!("Repo C"),
                true,
                2,
                Value::Null
            ),
        ]),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/plugins/hinzufuegen?profil=2",
            &[
                ("url", "https://repo-c.example/plugins.json"),
                ("name", "Repo C"),
                ("enabled", "on"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/plugins?profil=2");

    // Duplicate URL.
    let response = s
        .send(s.b.post(
            "/manage/plugins/hinzufuegen?profil=2",
            &[("url", "https://repo.example/plugins.json")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body_text(response).await.contains("bereits in der Liste"));
}

#[tokio::test]
async fn plugin_delete_all_pushes_empty_list() {
    let Some(s) = setup("plugin_delete_all_pushes_empty_list").await else {
        return;
    };
    s.profiles().await;
    s.rows("plugins", 1, plugin_rows()).await;
    s.expect_push("plugins", 1, json!([])).await;
    let response = s.send(s.b.post("/manage/plugins/alle-loeschen", &[])).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/plugins?profil=1");
}

// ---------------------------------------------------------------------------
// Fix round 1
// ---------------------------------------------------------------------------

/// GoTrue answers the refresh of `rt` with `fresh`, exactly `times` times.
async fn mount_refresh(gotrue: &MockServer, user: UserId, fresh: &str, times: u64) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "refresh_token"))
        .and(body_json(json!({ "refresh_token": "rt" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": fresh,
            "refresh_token": "rt-neu",
            "expires_in": 3600,
            "expires_at": common::now() + 3600,
            "user": { "id": user },
        })))
        .expect(times)
        .mount(gotrue)
        .await;
}

/// R38 (b): gateway refuses the token, the handler renews the session once,
/// repeats the call and hands the new cookie to the browser.
#[tokio::test]
async fn gateway_401_refreshes_and_retries() {
    let Some(s) = setup("gateway_401_refreshes_and_retries").await else {
        return;
    };
    // A token issued later than the browser's (different `exp`).
    let fresh = common::access_token(s.user, 3700);
    assert_ne!(fresh, s.b.token);
    mount_refresh(&s.gotrue, s.user, &fresh, 1).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .and(has_header("authorization", s.b.bearer().as_str()))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"message": "JWT expired"})))
        .expect(1)
        .mount(&s.gateway)
        .await;
    s.profiles_for(&fresh).await;
    s.rows_for("addons", 1, addon_rows(), &fresh).await;

    let response = s.send(s.b.get("/manage/addons")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = set_cookie(&response).expect("renewed session cookie");
    assert_ne!(cookie, "tivio_session=", "not a logout");
    assert!(body_text(response).await.contains("Cinemeta"));

    // The renewed cookie carries the new token: gateway accepts it directly
    // (GoTrue allows only the one refresh above).
    let response = s
        .send(
            Request::get("/manage/addons")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

/// A second 401 after a successful refresh is gateway's problem, not the
/// session's (R38): one refresh only (no loop), the friendly sync error and
/// the renewed session, no logout.
#[tokio::test]
async fn gateway_401_after_refresh_keeps_the_session() {
    let Some(s) = setup("gateway_401_after_refresh_keeps_the_session").await else {
        return;
    };
    let fresh = common::access_token(s.user, 3700);
    mount_refresh(&s.gotrue, s.user, &fresh, 1).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get("/manage/addons")).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let cookie = set_cookie(&response).expect("renewed session cookie");
    assert_ne!(cookie, "tivio_session=", "not a logout");
    let html = body_text(response).await;
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar"),
        "{html}"
    );
}

/// The same for a write: the push meets a gateway 401 after a successful
/// refresh. The list shows the friendly error, the session stays.
#[tokio::test]
async fn push_gateway_401_after_refresh_keeps_the_session() {
    let Some(s) = setup("push_gateway_401_after_refresh_keeps_the_session").await else {
        return;
    };
    let fresh = common::access_token(s.user, 3700);
    mount_refresh(&s.gotrue, s.user, &fresh, 1).await;
    s.profiles().await;
    s.profiles_for(&fresh).await;
    s.rows("addons", 2, addon_rows()).await;
    s.rows_for("addons", 2, addon_rows(), &fresh).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_push_addons"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&s.gateway)
        .await;
    let response = s
        .send(s.b.post("/manage/addons/alle-loeschen?profil=2", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let cookie = set_cookie(&response).expect("renewed session cookie");
    assert_ne!(cookie, "tivio_session=", "not a logout");
    let html = body_text(response).await;
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar"),
        "{html}"
    );
    assert!(html.contains("Cinemeta"), "{html}");
}

/// A refused refresh after a gateway 401 on a write ends the session.
#[tokio::test]
async fn push_refused_refresh_ends_the_session() {
    let Some(s) = setup("push_refused_refresh_ends_the_session").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    s.profiles().await;
    s.rows("addons", 2, addon_rows()).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_push_addons"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&s.gateway)
        .await;
    let response = s
        .send(s.b.post("/manage/addons/alle-loeschen?profil=2", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
    assert_eq!(set_cookie(&response).as_deref(), Some("tivio_session="));
}

/// R38 (a): a token that expires within 60 s is renewed by the middleware
/// before the handler calls gateway.
#[tokio::test]
async fn near_expiry_token_is_refreshed_before_gateway() {
    let Some(mut s) = setup("near_expiry_token_is_refreshed_before_gateway").await else {
        return;
    };
    s.b = browser_with(s.user, 30);
    let fresh = common::access_token(s.user, 3600);
    mount_refresh(&s.gotrue, s.user, &fresh, 1).await;
    // The gateway knows only the new token; the old one would get wiremock's 404.
    s.profiles_for(&fresh).await;
    s.rows_for("addons", 1, addon_rows(), &fresh).await;
    let response = s.send(s.b.get("/manage/addons")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = set_cookie(&response).expect("renewed session cookie");
    assert_ne!(cookie, "tivio_session=");
    let requests = s.gateway.received_requests().await.unwrap();
    let old = s.b.bearer();
    assert!(
        requests
            .iter()
            .all(|r| r.headers.get("authorization").unwrap().to_str().unwrap() != old),
        "the near-expiry token reached gateway"
    );
}

/// SSRF guard: without TIVIO_ALLOW_PRIVATE_SOURCES no account (also none
/// that was a super-admin before the Root account) can make the server fetch
/// a loopback address; nothing is requested or pushed.
#[tokio::test]
async fn manifest_on_private_address_blocked_for_accounts() {
    let Some(s) = setup_with("manifest_on_private_address_blocked_for_accounts", false).await
    else {
        return;
    };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"Intern"}"#))
        .expect(0)
        .mount(&server)
        .await;
    s.profiles().await;
    s.rows("addons", 1, json!([])).await;
    s.forbid_push("addons").await;
    for url in [
        format!("{}/manifest.json", server.uri()),
        format!("http://localhost:{}/manifest.json", server.address().port()),
    ] {
        let response = s
            .send(s.b.post("/manage/addons/hinzufuegen", &[("url", &url)]))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{url}");
        let html = body_text(response).await;
        assert!(
            html.contains("nicht erreichbar oder nicht erlaubt"),
            "{url}: {html}"
        );
    }
}

/// Add-ons on private addresses (the LAN) only with
/// TIVIO_ALLOW_PRIVATE_SOURCES: no account is privileged here.
#[tokio::test]
async fn manifest_on_private_address_allowed_with_the_instance_setting() {
    let Some(s) = setup_with(
        "manifest_on_private_address_allowed_with_the_instance_setting",
        true,
    )
    .await
    else {
        return;
    };
    let server = addon_server(200, r#"{"id":"lan","name":"LAN-Katalog"}"#).await;
    let url = format!("{}/manifest.json", server.uri());
    s.profiles().await;
    s.rows("addons", 1, json!([])).await;
    s.expect_push(
        "addons",
        1,
        json!([pushed(&url, json!("LAN-Katalog"), true, 0)]),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/addons/hinzufuegen",
            &[("url", &url), ("enabled", "on")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

/// Lost update: the list changed between loading and pushing → 409,
/// nothing written, the fresh list is shown.
#[tokio::test]
async fn list_changed_in_between_is_not_overwritten() {
    let Some(s) = setup("list_changed_in_between_is_not_overwritten").await else {
        return;
    };
    s.profiles().await;
    // First read: the known list; every later read: an app added a row.
    Mock::given(method("GET"))
        .and(path("/rest/v1/addons"))
        .respond_with(ResponseTemplate::new(200).set_body_json(addon_rows()))
        .up_to_n_times(1)
        .mount(&s.gateway)
        .await;
    let mut changed = addon_rows();
    changed.as_array_mut().unwrap().push(json!({
        "id": "66666666-6666-6666-6666-666666666666", "url": "https://neu-vom-tv.example/manifest.json",
        "name": "Vom Fernseher", "enabled": true, "sort_order": 3, "managed_by": null
    }));
    s.rows("addons", 1, changed).await;
    s.forbid_push("addons").await;

    let response = s
        .send(s.b.post(
            "/manage/addons/11111111-1111-1111-1111-111111111111/loeschen",
            &[],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(html.contains("zwischenzeitlich geändert"), "{html}");
    assert!(html.contains("Vom Fernseher"), "fresh list shown: {html}");
}

/// A failed edit keeps what was entered in the edit dialog.
#[tokio::test]
async fn failed_edit_keeps_entered_values() {
    let Some(s) = setup("failed_edit_keeps_entered_values").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, addon_rows()).await;
    s.forbid_push("addons").await;
    let response = s
        .send(s.b.post(
            "/manage/addons/11111111-1111-1111-1111-111111111111/bearbeiten",
            &[("url", "ftp://falsch.example/x"), ("name", "Mein Name")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(
        html.contains("Bitte eine gültige http(s)-Adresse"),
        "{html}"
    );
    let dialog = &html[html
        .find(r#"id="addon-edit-11111111-1111-1111-1111-111111111111""#)
        .unwrap()..];
    let dialog = &dialog[..dialog.find("</form>").unwrap()];
    assert!(
        dialog.contains(r#"value="ftp://falsch.example/x""#),
        "{dialog}"
    );
    assert!(dialog.contains(r#"value="Mein Name""#), "{dialog}");
    // The unticked checkbox stays unticked.
    assert!(!dialog.contains("checked"), "{dialog}");
}

// ---------------------------------------------------------------------------
// Add-on count in the sidebar
// ---------------------------------------------------------------------------

impl Setup {
    /// The count of the visible add-ons of profile `n` (gateway answers
    /// `status`, with `total` in `Content-Range`), called exactly `times`
    /// times when given.
    async fn addon_count(&self, n: u8, status: u16, total: u64, times: Option<u64>) {
        let mut mock = Mock::given(method("GET"))
            .and(path("/rest/v1/addons"))
            .and(query_param("select", "id"))
            .and(query_param("user_id", format!("eq.{}", self.user)))
            .and(query_param("profile_id", format!("eq.{n}")))
            .and(query_param("managed_by", "is.null"))
            .and(has_header("prefer", "count=exact"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("content-range", format!("0-0/{total}").as_str())
                    .set_body_json(json!([])),
            );
        if let Some(times) = times {
            mock = mock.expect(times);
        }
        mock.mount(&self.gateway).await;
    }

    /// Any count request is a failure.
    async fn forbid_addon_count(&self) {
        Mock::given(method("GET"))
            .and(path("/rest/v1/addons"))
            .and(query_param("managed_by", "is.null"))
            .respond_with(ResponseTemplate::new(206))
            .expect(0)
            .mount(&self.gateway)
            .await;
    }
}

/// The value of the sidebar's add-on badge, if any.
fn addon_badge(html: &str) -> Option<u64> {
    assert!(
        !html.contains("tivio:addon-count"),
        "placeholder left: {html}"
    );
    let start = html.find(r#"data-addon-badge=""#)? + r#"data-addon-badge=""#.len();
    let end = start + html[start..].find('"').unwrap();
    Some(html[start..end].parse().unwrap())
}

#[tokio::test]
async fn sidebar_addon_count_uses_main_profile_on_other_pages() {
    let Some(s) = setup("sidebar_addon_count_uses_main_profile_on_other_pages").await else {
        return;
    };
    s.addon_count(1, 206, 3, Some(1)).await;
    s.addon_count(2, 206, 7, Some(0)).await;
    // `?profil=2` means nothing on the sources page.
    let response = s.send(s.b.get("/manage/quellen?profil=2")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert_eq!(addon_badge(&html), Some(3), "{html}");
    // Next to "Add-ons", readable for screen readers.
    assert!(
        html.contains(r#"Add-ons <span class="side-badge" data-addon-badge="3"><span class="sr-only">(</span>3<span class="sr-only"> installiert)</span></span></a>"#),
        "{html}"
    );
}

#[tokio::test]
async fn sidebar_addon_count_zero_shows_nothing() {
    let Some(s) = setup("sidebar_addon_count_zero_shows_nothing").await else {
        return;
    };
    s.addon_count(1, 206, 0, Some(1)).await;
    let html = body_text(s.send(s.b.get("/manage/quellen")).await).await;
    assert_eq!(addon_badge(&html), None, "{html}");
    assert!(html.contains(r#"class="side-link">Add-ons</a>"#), "{html}");
}

#[tokio::test]
async fn sidebar_addon_count_follows_the_selected_profile() {
    let Some(s) = setup("sidebar_addon_count_follows_the_selected_profile").await else {
        return;
    };
    s.profiles().await;
    s.rows("plugins", 2, plugin_rows()).await;
    s.rows("plugins", 1, plugin_rows()).await;
    s.addon_count(1, 206, 9, Some(1)).await;
    s.addon_count(2, 206, 5, Some(1)).await;
    let html = body_text(s.send(s.b.get("/manage/plugins?profil=2")).await).await;
    assert_eq!(addon_badge(&html), Some(5), "{html}");
    // Profile 3 uses profile 1's add-ons.
    let html = body_text(s.send(s.b.get("/manage/plugins?profil=3")).await).await;
    assert_eq!(addon_badge(&html), Some(9), "{html}");
}

#[tokio::test]
async fn addons_page_passes_its_own_count_to_the_sidebar() {
    let Some(s) = setup("addons_page_passes_its_own_count_to_the_sidebar").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, addon_rows()).await;
    s.forbid_addon_count().await;
    let html = body_text(s.send(s.b.get("/manage/addons")).await).await;
    // Two visible add-ons; the managed one is not counted.
    assert_eq!(addon_badge(&html), Some(2), "{html}");
}

#[tokio::test]
async fn sidebar_addon_count_failure_keeps_the_page() {
    let Some(s) = setup("sidebar_addon_count_failure_keeps_the_page").await else {
        return;
    };
    s.addon_count(1, 500, 3, Some(1)).await;
    let response = s.send(s.b.get("/manage/quellen")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert_eq!(addon_badge(&html), None, "{html}");
    assert!(html.contains(r#"href="/manage/addons""#), "{html}");
}

#[tokio::test]
async fn sidebar_addon_count_timeout_keeps_the_page() {
    let Some(s) = setup("sidebar_addon_count_timeout_keeps_the_page").await else {
        return;
    };
    Mock::given(method("GET"))
        .and(path("/rest/v1/addons"))
        .and(query_param("managed_by", "is.null"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", "0-0/3")
                .set_delay(std::time::Duration::from_secs(5)),
        )
        .mount(&s.gateway)
        .await;
    let started = std::time::Instant::now();
    let response = s.send(s.b.get("/manage/quellen")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert_eq!(addon_badge(&html), None, "{html}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
}

#[tokio::test]
async fn htmx_requests_get_no_addon_count() {
    let Some(s) = setup("htmx_requests_get_no_addon_count").await else {
        return;
    };
    s.forbid_addon_count().await;
    let mut request = s.b.get("/manage/quellen");
    request
        .headers_mut()
        .insert("hx-request", "true".parse().unwrap());
    let html = body_text(s.send(request).await).await;
    assert_eq!(addon_badge(&html), None, "{html}");
}

//! Add-ons and plugins pages: Nuvio sync data through Kong (PostgREST) with
//! the signed-in user's own access token. wiremock plays Kong and the add-on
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
    let token = common::access_token(user, 3600);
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

struct Setup {
    app: Router,
    kong: MockServer,
    user: UserId,
    b: Browser,
}

async fn setup(test: &str) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let kong = MockServer::start().await;
    let mut config = common::config(&db_url, "http://127.0.0.1:9");
    config.kong_url = kong.uri();
    let state = tivio::AppState::new(config, common::pool(&db_url).await);
    let (user, _) = common::create_user(&db_url).await;
    let b = browser(user);
    Some(Setup {
        app: tivio::app(state, web::routes()),
        kong,
        user,
        b,
    })
}

impl Setup {
    /// `sync_pull_profiles`: profile 1 without a row, 2 and 3 named; 3 uses
    /// profile 1's add-ons and plugins.
    async fn profiles(&self) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_profiles"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"profile_index": 2, "name": "Kinder", "uses_primary_addons": false,
                 "uses_primary_plugins": false, "avatar_color_hex": "#FF8800"},
                {"profile_index": 3, "name": "Gast", "uses_primary_addons": true,
                 "uses_primary_plugins": true, "avatar_color_hex": "#1E88E5"}
            ])))
            .mount(&self.kong)
            .await;
    }

    /// The table read the Nuvio dashboard makes, for `table` and profile `n`.
    async fn rows(&self, table: &str, n: u8, rows: Value) {
        Mock::given(method("GET"))
            .and(path(format!("/rest/v1/{table}")))
            .and(query_param("user_id", format!("eq.{}", self.user)))
            .and(query_param("profile_id", format!("eq.{n}")))
            .and(query_param("order", "sort_order.asc,created_at.asc"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .mount(&self.kong)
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
            .mount(&self.kong)
            .await;
    }

    /// Any push to `table` is a failure.
    async fn forbid_push(&self, table: &str) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/sync_push_{table}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&self.kong)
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
async fn addon_list_renders_with_managed_row() {
    let Some(s) = setup("addon_list_renders_with_managed_row").await else {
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
    assert!(html.contains("3 Add-ons installiert"), "{html}");
    assert!(html.contains("Von Tivio verwaltet"));
    // The managed row's key never reaches the page, nor do its actions.
    assert!(!html.contains("GEHEIMERSCHLUESSEL123"), "{html}");
    let managed = "22222222-2222-2222-2222-222222222222";
    assert!(!html.contains(&format!("addon-delete-{managed}")));
    assert!(!html.contains(&format!("addon-edit-{managed}")));
    assert!(!html.contains(&format!("/manage/addons/{managed}/")));
    let other = "11111111-1111-1111-1111-111111111111";
    assert!(html.contains(&format!("addon-delete-{other}")));
    // Profile selector with all profiles; profile 1 is selected.
    assert!(html.contains(r#"href="/manage/addons?profil=2""#), "{html}");
    assert!(html.contains("Kinder"));
    assert!(html.contains(r#"href="/manage/addons?profil=1" class="profile-chip profile-chip-active" aria-current="page""#), "{html}");
    // Sidebar groups as in the Nuvio dashboard.
    for group in ["sync", "system", "account"] {
        assert!(
            html.contains(&format!(r#"data-nav-group="{group}""#)),
            "{group}"
        );
    }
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
            pushed(
                "https://cinemeta.example/manifest.json",
                json!("Cinemeta"),
                true,
                0
            ),
            pushed(MANAGED_URL, json!("Tivio"), true, 1),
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
}

#[tokio::test]
async fn move_up_and_down_swap_neighbours() {
    let Some(s) = setup("move_up_and_down_swap_neighbours").await else {
        return;
    };
    s.profiles().await;
    s.rows("addons", 1, addon_rows()).await;
    // "Up" on the third row swaps it with the managed row.
    s.expect_push(
        "addons",
        1,
        json!([
            pushed(
                "https://cinemeta.example/manifest.json",
                json!("Cinemeta"),
                true,
                0
            ),
            pushed("https://subs.example/manifest.json", Value::Null, false, 1),
            pushed(MANAGED_URL, json!("Tivio"), true, 2),
        ]),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/addons/33333333-3333-3333-3333-333333333333/hoch",
            &[],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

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
            pushed(
                "https://cinemeta.example/manifest.json",
                json!("Filme"),
                false,
                0
            ),
            pushed(MANAGED_URL, json!("Tivio"), true, 1),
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
        }
    }
    // In range, but the account has no profile 5.
    let response = s.send(s.b.get("/manage/addons?profil=5")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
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
    assert!(!html.contains("popovertarget=\"addon-new\""), "{html}");
    assert!(!html.contains("addon-delete-"));

    let response = s
        .send(s.b.post("/manage/addons/alle-loeschen?profil=3", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn kong_errors_are_friendly() {
    let Some(s) = setup("kong_errors_are_friendly").await else {
        return;
    };
    s.profiles().await;
    Mock::given(method("GET"))
        .and(path("/rest/v1/addons"))
        .respond_with(
            ResponseTemplate::new(500).set_body_string(r#"{"message":"UPSTREAM-DETAILS"}"#),
        )
        .mount(&s.kong)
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
        .mount(&s.kong)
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
async fn kong_401_ends_the_session() {
    let Some(s) = setup("kong_401_ends_the_session").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(401).set_body_string(r#"{"message":"JWT expired"}"#))
        .mount(&s.kong)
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

//! The "Tracking" page under the sync data: Trakt's options for TV and
//! mobile at once. Integrations and their keys are Root's business
//! (`web_admin_integrations.rs`); the old Services page only redirects
//! here. wiremock plays the gateway with both settings snapshots and checks
//! the token and the exact payloads.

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
use wiremock::matchers::{body_json, body_partial_json, header as has_header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TV_STAND: &str = "2026-11-27T19:17:38.512345+00:00";
const MOBILE_STAND: &str = "2026-11-28T07:01:02.000001+00:00";
const NEW_MOBILE_STAND: &str = "2026-11-29T08:00:00+00:00";
const TRACKING: &str = "/manage/tracking";
const PUSH_BLOB: &str = "sync_push_profile_settings_blob_guarded";
const PUSH_CREDENTIALS: &str = "sync_push_provider_credentials";
const DELETE_CREDENTIALS: &str = "sync_delete_provider_credentials";
const SEED_CREDENTIALS: &str = "sync_seed_provider_credentials";

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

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

    fn post_raw(&self, uri: &str, csrf: Option<&str>, fields: &[(&str, &str)]) -> Request<Body> {
        let mut form = form_urlencoded::Serializer::new(String::new());
        if let Some(csrf) = csrf {
            form.append_pair("csrf", csrf);
        }
        for (name, value) in fields {
            form.append_pair(name, value);
        }
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
            .unwrap()
    }

    fn post(&self, uri: &str, fields: &[(&str, &str)]) -> Request<Body> {
        self.post_raw(uri, Some(&self.csrf), fields)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

struct Setup {
    app: Router,
    gateway: MockServer,
    b: Browser,
}

async fn setup(test: &str) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let gateway = MockServer::start().await;
    let gotrue = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let (user, _) = common::create_user(&db_url).await;
    Some(Setup {
        app: tivio::app(state, web::routes()),
        gateway,
        b: browser(user),
    })
}

/// A TV snapshot: Trakt library from Trakt, 30 days of "continue
/// watching", and settings that are not Tracking's business.
fn tv_blob() -> Value {
    json!({
        "version": 1,
        "features": {
            "tmdb_settings": {
                "tmdb_enabled": {"type": "boolean", "value": false}
            },
            "trakt_settings": {
                "library_source_mode": {"type": "string", "value": "TRAKT"},
                "continue_watching_days_cap": {"type": "int", "value": 30},
                "show_unaired_next_up": {"type": "boolean", "value": false}
            },
            "theme_settings": {"amoled_mode": {"type": "boolean", "value": false}},
            "unknown_feature": {"x": {"type": "int", "value": 5}}
        }
    })
}

/// A mobile snapshot: Trakt as payload JSON text (60 days) with a key Tivio
/// does not know.
fn mobile_blob() -> Value {
    json!({
        "version": 4,
        "features": {
            "tmdb_settings": {
                "tmdb_enabled": {"type": "boolean", "value": false}
            },
            "trakt_settings_payload":
                "{\"librarySourceMode\":\"TRAKT\",\"continueWatchingDaysCap\":60,\"futureTraktKey\":\"bleibt\"}",
            "theme_settings": {"amoled_enabled": {"type": "boolean", "value": true}}
        }
    })
}

/// [`mobile_blob`] after a save that switched the library to local.
fn mobile_blob_local() -> Value {
    let mut blob = mobile_blob();
    blob["features"]["trakt_settings_payload"] = json!(
        "{\"librarySourceMode\":\"LOCAL\",\"continueWatchingDaysCap\":60,\"futureTraktKey\":\"bleibt\"}"
    );
    blob
}

/// [`tv_blob`] with the library from Tivio ("NUVIO", TV's name for local).
fn tv_blob_local() -> Value {
    let mut blob = tv_blob();
    blob["features"]["trakt_settings"]["library_source_mode"]["value"] = json!("NUVIO");
    blob
}

/// The library switched from Trakt to local in a form rendered from
/// [`TV_STAND`] and `stand_mobile`.
fn library_local(stand_mobile: &'static str) -> Vec<(&'static str, &'static str)> {
    vec![
        ("stand_tv", TV_STAND),
        ("stand_mobile", stand_mobile),
        ("feld", "trakt_library_source"),
        ("o:trakt_library_source", "TRAKT"),
        ("f:trakt_library_source", "LOCAL"),
    ]
}

impl Setup {
    async fn profiles(&self) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_profiles"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"profile_index": 2, "name": "Kinder"}
            ])))
            .mount(&self.gateway)
            .await;
    }

    /// `sync_pull_profile_settings_blob` of `platform` and `profile`
    /// answers `blob` with `stand` (no row when `None`).
    async fn blob(&self, platform: &str, profile: i16, blob: Option<Value>, stand: &str) {
        let answer = match blob {
            Some(b) => json!([{"profile_id": profile, "settings_json": b, "updated_at": stand}]),
            None => json!([]),
        };
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_profile_settings_blob"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(
                json!({"p_platform": platform, "p_profile_id": profile}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&self.gateway)
            .await;
    }

    /// Both snapshots of profile 1 as in [`tv_blob`] and [`mobile_blob`].
    async fn both(&self) {
        self.blob("tv", 1, Some(tv_blob()), TV_STAND).await;
        self.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND)
            .await;
    }

    /// Every guarded push of `platform` answers `status`.
    async fn push_answers(&self, platform: &str, status: u16) {
        let template = if status == 409 {
            ResponseTemplate::new(409).set_body_json(json!({
                "code": "PT409",
                "message": "Settings changed on another device. Reload and try again."
            }))
        } else {
            ResponseTemplate::new(status).set_body_json(json!(NEW_MOBILE_STAND))
        };
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{PUSH_BLOB}")))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_partial_json(json!({"p_platform": platform})))
            .respond_with(template)
            .mount(&self.gateway)
            .await;
    }

    /// No call of the RPC `name` at all.
    async fn forbid_rpc(&self, name: &str) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&self.gateway)
            .await;
    }

    /// The bodies of the guarded pushes, in the order they were sent.
    async fn pushes(&self) -> Vec<Value> {
        self.gateway
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path() == format!("/rest/v1/rpc/{PUSH_BLOB}"))
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect()
    }

    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }
}

/// The text after `needle` (up to `len` bytes), to look at one row.
fn after<'a>(html: &'a str, needle: &str, len: usize) -> &'a str {
    let start = html
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} missing: {html}"));
    let end = (start + len).min(html.len());
    let end = (end..html.len())
        .find(|i| html.is_char_boundary(*i))
        .unwrap_or(html.len());
    &html[start..end]
}

/// The row of the setting `id`, up to the next setting.
fn setting_row<'a>(html: &'a str, id: &str) -> &'a str {
    let row = after(html, &format!(r#"name="feld" value="{id}""#), html.len());
    let end = row[1..].find(r#"name="feld""#).map_or(row.len(), |i| i + 1);
    &row[..end]
}

/// The sidebar group `id`, up to the next group.
fn nav_group<'a>(html: &'a str, id: &str) -> &'a str {
    let group = after(html, &format!(r#"data-nav-group="{id}""#), 4000);
    &group[..group[1..]
        .find("data-nav-group=")
        .map_or(group.len(), |i| i + 1)]
}

/// The links of a sidebar group: (href, label) in order.
fn nav_links(group: &str) -> Vec<(String, String)> {
    group
        .split(r#"<a href=""#)
        .skip(1)
        .map(|a| {
            let href = &a[..a.find('"').unwrap()];
            let label = &a[a.find('>').unwrap() + 1..];
            let label = &label[..label.find('<').unwrap()];
            (href.to_owned(), label.to_owned())
        })
        .collect()
}

/// The Trakt payload of a mobile push, parsed.
fn trakt_payload(push: &Value) -> Value {
    serde_json::from_str(
        push["p_settings_json"]["features"]["trakt_settings_payload"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
}

// ---------------------------------------------------------------------------
// Menü
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sync_menu_order() {
    let Some(s) = setup("tracking_sync_menu_order").await else {
        return;
    };
    s.profiles().await;
    s.both().await;

    let response = s.send(s.b.get(&format!("{TRACKING}?profil=1"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    let sync = nav_group(&html, "sync");
    let links = nav_links(sync);
    let links: Vec<(&str, &str)> = links
        .iter()
        .map(|(h, l)| (h.as_str(), l.as_str()))
        .collect();
    assert_eq!(
        links,
        [
            ("/manage/addons", "Add-ons"),
            ("/manage/fortschritt", "Fortschritt"),
            ("/manage/gesehen", "Gesehen"),
            ("/manage/bibliothek", "Bibliothek"),
            ("/manage/sammlungen", "Sammlungen"),
            ("/manage/tracking", "Tracking"),
        ],
        "{sync}"
    );
    // The page itself is the highlighted entry.
    assert!(
        sync.contains(
            r#"href="/manage/tracking" class="side-link side-link-active" aria-current="page">Tracking</a>"#
        ),
        "{sync}"
    );

    // English: the same name.
    let mut request = s.b.get(&format!("{TRACKING}?profil=1"));
    request
        .headers_mut()
        .insert(header::ACCEPT_LANGUAGE, "en".parse().unwrap());
    let html = body_text(s.send(request).await).await;
    let links = nav_links(nav_group(&html, "sync"));
    assert_eq!(
        links.last().map(|(h, l)| (h.as_str(), l.as_str())),
        Some(("/manage/tracking", "Tracking")),
        "{links:?}"
    );
}

#[tokio::test]
async fn no_services_in_menu() {
    let Some(s) = setup("tracking_no_services_in_menu").await else {
        return;
    };
    s.profiles().await;
    s.both().await;

    for page in [
        "/manage/tv-einstellungen?profil=1",
        "/manage/mobil-einstellungen?profil=1",
        "/manage/tracking?profil=1",
    ] {
        let response = s.send(s.b.get(page)).await;
        assert_eq!(response.status(), StatusCode::OK, "{page}");
        let html = body_text(response).await;
        assert!(!html.contains("/manage/services"), "{page}: {html}");
        assert!(!html.contains(">Services</a>"), "{page}: {html}");
        // The system group keeps only the two device pages.
        let system: Vec<String> = nav_links(nav_group(&html, "system"))
            .into_iter()
            .map(|(href, _)| href)
            .collect();
        assert_eq!(
            system,
            ["/manage/tv-einstellungen", "/manage/mobil-einstellungen"],
            "{page}"
        );
    }
}

#[tokio::test]
async fn services_redirects_to_tracking() {
    let Some(s) = setup("tracking_services_redirects_to_tracking").await else {
        return;
    };
    s.forbid_rpc(PUSH_BLOB).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;

    for (from, to) in [
        ("/manage/services", "/manage/tracking"),
        ("/manage/services?profil=2", "/manage/tracking?profil=2"),
        (
            "/manage/services?profil=1&kategorie=integrationen&gespeichert=1",
            "/manage/tracking?profil=1",
        ),
        ("/manage/services?kategorie=tracking", "/manage/tracking"),
    ] {
        let response = s.send(s.b.get(from)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{from}");
        assert_eq!(location(&response), to, "{from}");
    }
    // An old form posted there writes nothing.
    let response = s
        .send(s.b.post(
            "/manage/services?profil=2",
            &[("feld", "tmdb"), ("k:tmdb", "tmdb-neu-2")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/tracking?profil=2");
    // An unreadable profile is not carried along.
    let response = s.send(s.b.get("/manage/services?profil=abc")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/tracking");
    s.gateway.verify().await;
}

#[tokio::test]
async fn services_sends_root_to_its_start_page() {
    let Some(db_url) = common::db_url("tracking_services_sends_root_to_its_start_page") else {
        return;
    };
    // Root has no account: /manage/tracking is not its page.
    let gateway = MockServer::start().await;
    let gotrue = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let root = common::root_browser(&state.db).await;
    let app = tivio::app(state, web::routes());
    for request in [
        Request::get("/manage/services?profil=2")
            .header(header::COOKIE, &root.cookie)
            .body(Body::empty())
            .unwrap(),
        Request::post("/manage/services")
            .header(header::COOKIE, &root.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("csrf={}", root.csrf)))
            .unwrap(),
    ] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), web::ROOT_HOME);
    }
}

// ---------------------------------------------------------------------------
// Anzeige
// ---------------------------------------------------------------------------

/// No save/discard buttons or badge in the page head; the bar saves and
/// resets; without script one save button sits in a `<noscript>` in the form.
fn assert_saving_only_through_the_bar(html: &str) {
    let start = html.find(r#"<div class="page-head">"#).expect("page head");
    let actions = start
        + html[start..]
            .find(r#"id="settings-actions""#)
            .expect("actions");
    let end = actions + html[actions..].find("</div>").expect("head end");
    let head = &html[start..end];
    assert!(!head.contains("<button"), "{head}");
    assert!(!head.contains("Verwerfen"), "{head}");
    assert!(!head.contains("data-unsaved-badge"), "{head}");
    assert!(!html.contains("data-unsaved-discard"), "{html}");
    let bar = &html[html.find("data-unsaved-bar").expect("bar")..];
    assert!(
        bar.contains(r#"<button type="submit" form="settings-form""#),
        "{bar}"
    );
    assert!(bar.contains("data-unsaved-reset"), "{bar}");
    let form = &html[html.find(r#"<form id="settings-form""#).unwrap()..];
    let form = &form[..form.find("</form>").unwrap()];
    let noscript = &form[form.find("<noscript>").expect("noscript save")..];
    let noscript = &noscript[..noscript.find("</noscript>").unwrap()];
    assert!(
        noscript.contains(r#"<button type="submit" class="btn-primary">Speichern</button>"#),
        "{noscript}"
    );
    let outside = form.replace(noscript, "");
    assert!(!outside.contains(r#"type="submit""#), "{outside}");
}

#[tokio::test]
async fn tracking_page() {
    let Some(s) = setup("tracking_page").await else {
        return;
    };
    s.profiles().await;
    s.both().await;

    let response = s.send(s.b.get(&format!("{TRACKING}?profil=1"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains(r#"<h1 class="page-title">Tracking</h1>"#),
        "{html}"
    );
    assert_saving_only_through_the_bar(&html);
    for id in [
        "trakt_library_source",
        "trakt_days_cap",
        "trakt_show_unaired_next_up",
    ] {
        let feld = format!(r#"name="feld" value="{id}""#);
        assert_eq!(html.matches(&feld).count(), 1, "{id}: {html}");
    }
    // Trakt's official logo in the text colour, the name for screen readers.
    let head = &html[html.find(r#"<h3 class="settings-group-title settings-group-brand"><span class="sr-only">Trakt</span><svg"#).expect(&html)..];
    let logo = &head[..head.find("</h3>").unwrap()];
    assert!(
        logo.contains(r#"class="service-logo" aria-hidden="true""#),
        "{logo}"
    );
    assert!(logo.contains(r#"stroke="currentColor""#), "{logo}");
    assert!(
        !logo.contains("<script") && !logo.contains("href"),
        "{logo}"
    );
    // The only card stands in the first column; the second stays empty, so
    // the page shows one column at full width (the rule in app.css).
    let columns = &html[html.find(r#"<div class="settings-columns">"#).unwrap()..];
    let second = columns
        .match_indices(r#"<div class="settings-column">"#)
        .nth(1)
        .unwrap()
        .0;
    assert!(columns[..second].contains(r#"<div class="settings-group""#));
    let second = &columns[second..columns.find("</form>").unwrap()];
    assert!(!second.contains("settings-group"), "{second}");
    let css = include_str!("../assets/app.css");
    assert!(
        css.contains(".settings-columns:not(:has(>.settings-column:first-child>.settings-group:not([hidden]))),.settings-columns:not(:has(>.settings-column:last-child>.settings-group:not([hidden]))){grid-template-columns:repeat(1,minmax(0,1fr))}"),
        "rule for an empty column missing"
    );
    // :has() cannot be nested: a browser drops such a rule entirely.
    for (i, _) in css.match_indices(":has(") {
        let inner = &css[i + 5..];
        let end = inner.find('{').unwrap();
        let close = inner[..end].find(')').unwrap();
        assert!(
            !inner[..close].contains(":has("),
            "{}",
            &css[i..i + 5 + end]
        );
    }
    // Mobile "TRAKT" is shown, TV agrees.
    let row = setting_row(&html, "trakt_library_source");
    assert!(row.contains(r#"value="TRAKT" checked"#), "{row}");
    assert!(!row.contains("TV weicht ab"), "{row}");
    // The days: mobile's 60 shown, TV stores 30.
    let row = setting_row(&html, "trakt_days_cap");
    assert!(row.contains("TV weicht ab"), "{row}");
    assert!(row.contains(r#"value="60""#), "{row}");
    // Only TV knows this one.
    let row = setting_row(&html, "trakt_show_unaired_next_up");
    assert!(row.contains("nur TV"), "{row}");
    let action = format!(r#"action="{TRACKING}?profil=1""#);
    assert!(html.contains(&action), "{html}");
    assert!(
        html.contains(&format!(r#"name="stand_tv" value="{TV_STAND}""#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"name="stand_mobile" value="{MOBILE_STAND}""#)),
        "{html}"
    );
    assert!(
        !html.contains("Für TV wurde noch nichts synchronisiert"),
        "{html}"
    );

    // English labels.
    let mut request = s.b.get(&format!("{TRACKING}?profil=1"));
    request
        .headers_mut()
        .insert(header::ACCEPT_LANGUAGE, "en".parse().unwrap());
    let html = body_text(s.send(request).await).await;
    assert!(html.contains("TV differs"), "{html}");
    assert!(html.contains("TV only"), "{html}");
    assert!(
        html.contains(r#"<h1 class="page-title">Tracking</h1>"#),
        "{html}"
    );
}

#[tokio::test]
async fn tracking_has_no_integrations() {
    let Some(s) = setup("tracking_has_no_integrations").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.forbid_rpc(PUSH_BLOB).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(DELETE_CREDENTIALS).await;
    s.forbid_rpc(SEED_CREDENTIALS).await;
    // Keys are not even read.
    s.forbid_rpc("sync_pull_provider_credentials").await;

    // An old link to the integrations category shows Tracking.
    let html = body_text(
        s.send(s.b.get(&format!("{TRACKING}?profil=1&kategorie=integrationen")))
            .await,
    )
    .await;
    assert!(
        html.contains(r#"name="feld" value="trakt_library_source""#),
        "{html}"
    );
    for gone in [
        "tmdb",
        "mdblist",
        "animeskip",
        "introdb",
        "Integrationen",
        r#"name="k:"#,
        r#"name="entfernen""#,
        r#"name="alle""#,
        "Für alle Profile übernehmen",
        "Zugangsschlüssel",
        "settings-tabs",
    ] {
        assert!(!html.contains(gone), "{gone}: {html}");
    }

    // Integration fields and keys posted here change nothing.
    let response = s
        .send(s.b.post(
            &format!("{TRACKING}?profil=1"),
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("o:tmdb_enabled", ""),
                ("f:tmdb_enabled", "1"),
                ("feld", "tmdb"),
                ("k:tmdb", "tmdb-neu-2"),
                ("feld", "mdblist"),
                ("k:mdblist", ""),
                ("entfernen", "mdblist"),
                ("alle", "tmdb"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/tracking?profil=1");
    s.gateway.verify().await;
}

// ---------------------------------------------------------------------------
// Speichern
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tracking_saves_trakt_options_to_both_devices() {
    let Some(s) = setup("tracking_saves_trakt_options_to_both_devices").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 200).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(SEED_CREDENTIALS).await;

    let response = s
        .send(s.b.post(
            &format!("{TRACKING}?profil=1"),
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "trakt_library_source"),
                ("o:trakt_library_source", "TRAKT"),
                ("f:trakt_library_source", "LOCAL"),
                ("feld", "trakt_days_cap"),
                ("o:trakt_days_cap", "60"),
                ("f:trakt_days_cap", "90"),
                ("feld", "trakt_show_unaired_next_up"),
                ("o:trakt_show_unaired_next_up", ""),
                ("f:trakt_show_unaired_next_up", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/tracking?profil=1&gespeichert=1"
    );

    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    // Mobile first, then TV, each with its own state.
    let mobile = &pushes[0];
    let tv = &pushes[1];
    assert_eq!(mobile["p_platform"], "mobile");
    assert_eq!(mobile["p_profile_id"], 1);
    assert_eq!(mobile["p_expected_updated_at"], MOBILE_STAND);
    assert_eq!(tv["p_platform"], "tv");
    assert_eq!(tv["p_profile_id"], 1);
    assert_eq!(tv["p_expected_updated_at"], TV_STAND);

    let mut expected_tv = tv_blob_local();
    let trakt = &mut expected_tv["features"]["trakt_settings"];
    trakt["continue_watching_days_cap"]["value"] = json!(90);
    trakt["show_unaired_next_up"]["value"] = json!(true);
    assert_eq!(tv["p_settings_json"], expected_tv);

    let payload = trakt_payload(mobile);
    assert_eq!(payload["librarySourceMode"], "LOCAL");
    assert_eq!(payload["continueWatchingDaysCap"], 90);
    assert_eq!(payload["futureTraktKey"], "bleibt");
    let mut rest = mobile["p_settings_json"].clone();
    rest["features"]
        .as_object_mut()
        .unwrap()
        .remove("trakt_settings_payload");
    let mut expected_mobile = mobile_blob();
    expected_mobile["features"]
        .as_object_mut()
        .unwrap()
        .remove("trakt_settings_payload");
    assert_eq!(rest, expected_mobile);

    // Afterwards the page says so.
    let html = body_text(
        s.send(s.b.get("/manage/tracking?profil=1&gespeichert=1"))
            .await,
    )
    .await;
    assert!(
        html.contains(r#"<p role="status" class="alert-ok">"#),
        "{html}"
    );
}

#[tokio::test]
async fn device_without_snapshot_is_skipped() {
    let Some(s) = setup("tracking_device_without_snapshot_is_skipped").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, None, "").await;
    s.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND).await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 200).await;

    let html = body_text(s.send(s.b.get(&format!("{TRACKING}?profil=1"))).await).await;
    assert!(
        html.contains("Für TV wurde noch nichts synchronisiert; die Einstellungen gelten dort erst, wenn die TV-App einmal angemeldet war."),
        "{html}"
    );
    assert!(!html.contains("Für Handy wurde noch nichts"), "{html}");
    // No state, no comparison.
    assert!(!html.contains("TV weicht ab"), "{html}");

    let response = s
        .send(s.b.post(
            TRACKING,
            &[
                ("stand_tv", ""),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "trakt_library_source"),
                ("f:trakt_library_source", "LOCAL"),
                // TV only: nowhere to write it.
                ("feld", "trakt_show_unaired_next_up"),
                ("f:trakt_show_unaired_next_up", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(
        location(&response).ends_with("&gespeichert=1"),
        "{}",
        location(&response)
    );
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "mobile");
    assert_eq!(trakt_payload(&pushes[0])["librarySourceMode"], "LOCAL");
}

#[tokio::test]
async fn repeated_conflict_on_tv_keeps_input() {
    let Some(s) = setup("tracking_repeated_conflict_on_tv_keeps_input").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 409).await;

    let response = s
        .send(s.b.post(TRACKING, &library_local(MOBILE_STAND)))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(html.contains("Für TV nicht gespeichert"), "{html}");
    assert!(!html.contains("Für Handy nicht gespeichert"), "{html}");
    assert!(!html.contains("Für Handy und TV"), "{html}");
    // No keys on this page, so none to enter again.
    assert!(!html.contains("Zugangsschlüssel"), "{html}");
    let row = setting_row(&html, "trakt_library_source");
    assert!(row.contains(r#"value="LOCAL" checked"#), "{row}");
    assert!(
        html.contains(r#"name="aktion" value="uebernehmen""#),
        "{html}"
    );
    assert!(
        html.contains("Meine Änderungen auf den neuen Stand anwenden"),
        "{html}"
    );
    assert!(
        !html.contains("Settings changed on another device"),
        "{html}"
    );
    // An app saves TV again before every try: three tries, then the
    // message.
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 4, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "mobile");
    for push in &pushes[1..] {
        assert_eq!(push["p_platform"], "tv");
    }
}

/// Review Focus 5: an app changed the mobile days while the page was open,
/// the user switched the library to local: the library is saved on both
/// devices, the app's days stay, no error.
#[tokio::test]
async fn app_change_is_kept_when_the_user_saves_a_stale_form() {
    let Some(s) = setup("tracking_app_change_is_kept_when_the_user_saves_a_stale_form").await
    else {
        return;
    };
    s.profiles().await;
    let mut mobile = mobile_blob();
    mobile["features"]["trakt_settings_payload"] = json!(
        "{\"librarySourceMode\":\"TRAKT\",\"continueWatchingDaysCap\":45,\"futureTraktKey\":\"bleibt\"}"
    );
    s.blob("tv", 1, Some(tv_blob()), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile), MOBILE_STAND).await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 200).await;

    let response = s
        .send(s.b.post(
            TRACKING,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", "2026-11-01T00:00:00+00:00"),
                ("feld", "trakt_library_source"),
                ("o:trakt_library_source", "TRAKT"),
                ("f:trakt_library_source", "LOCAL"),
                // Unchanged by the user: the form still shows the old days.
                ("feld", "trakt_days_cap"),
                ("o:trakt_days_cap", "60"),
                ("f:trakt_days_cap", "60"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let to = location(&response).to_owned();
    assert_eq!(to, "/manage/tracking?profil=1&gespeichert=1&beibehalten=1");

    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "mobile");
    assert_eq!(pushes[0]["p_expected_updated_at"], MOBILE_STAND);
    let payload = trakt_payload(&pushes[0]);
    assert_eq!(payload["librarySourceMode"], "LOCAL");
    assert_eq!(payload["continueWatchingDaysCap"], 45);
    assert_eq!(pushes[1]["p_platform"], "tv");
    assert_eq!(pushes[1]["p_settings_json"], tv_blob_local());

    let html = body_text(s.send(s.b.get(&to)).await).await;
    assert!(
        html.contains("Gespeichert. Zwischenzeitliche Änderungen aus der App wurden beibehalten."),
        "{html}"
    );
    assert!(!html.contains("nicht gespeichert"), "{html}");
}

#[tokio::test]
async fn refused_push_is_tried_again_on_the_new_state() {
    let Some(s) = setup("tracking_refused_push_is_tried_again_on_the_new_state").await else {
        return;
    };
    const NEWER_TV: &str = "2026-11-29T09:00:00+00:00";
    s.profiles().await;
    // The page reads TV as the form showed it; an app saves 7 days before
    // the push arrives.
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profile_settings_blob"))
        .and(body_json(json!({"p_platform": "tv", "p_profile_id": 1})))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!([{"profile_id": 1, "settings_json": tv_blob(), "updated_at": TV_STAND}]),
        ))
        .up_to_n_times(1)
        .mount(&s.gateway)
        .await;
    let mut fresh_tv = tv_blob();
    fresh_tv["features"]["trakt_settings"]["continue_watching_days_cap"]["value"] = json!(7);
    s.blob("tv", 1, Some(fresh_tv.clone()), NEWER_TV).await;
    s.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND).await;
    s.push_answers("mobile", 200).await;
    Mock::given(method("POST"))
        .and(path(format!("/rest/v1/rpc/{PUSH_BLOB}")))
        .and(body_partial_json(
            json!({"p_platform": "tv", "p_expected_updated_at": TV_STAND}),
        ))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({"code": "PT409"})))
        .expect(1)
        .mount(&s.gateway)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/rest/v1/rpc/{PUSH_BLOB}")))
        .and(body_partial_json(
            json!({"p_platform": "tv", "p_expected_updated_at": NEWER_TV}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(NEWER_TV)))
        .expect(1)
        .mount(&s.gateway)
        .await;

    let response = s
        .send(s.b.post(TRACKING, &library_local(MOBILE_STAND)))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/tracking?profil=1&gespeichert=1&beibehalten=1"
    );
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 3, "{pushes:?}");
    let mut expected_tv = fresh_tv;
    expected_tv["features"]["trakt_settings"]["library_source_mode"]["value"] = json!("NUVIO");
    assert_eq!(pushes[2]["p_settings_json"], expected_tv);
    s.gateway.verify().await;
}

#[tokio::test]
async fn reapply_puts_changes_on_the_new_states() {
    let Some(s) = setup("tracking_reapply_puts_changes_on_the_new_states").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            TRACKING,
            &[
                ("aktion", "uebernehmen"),
                ("stand_tv", "2026-11-01T00:00:00+00:00"),
                ("stand_mobile", "2026-11-01T00:00:00+00:00"),
                ("feld", "trakt_library_source"),
                ("o:trakt_library_source", "TRAKT"),
                ("f:trakt_library_source", "LOCAL"),
                // Unchanged by the user: shows the current value.
                ("feld", "trakt_days_cap"),
                ("o:trakt_days_cap", "14"),
                ("f:trakt_days_cap", "14"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains(&format!(r#"name="stand_tv" value="{TV_STAND}""#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"name="stand_mobile" value="{MOBILE_STAND}""#)),
        "{html}"
    );
    let row = setting_row(&html, "trakt_library_source");
    assert!(row.contains(r#"value="LOCAL" checked"#), "{row}");
    let row = setting_row(&html, "trakt_days_cap");
    assert!(row.contains(r#"value="60""#), "{row}");
}

#[tokio::test]
async fn nothing_changed_pushes_nothing() {
    let Some(s) = setup("tracking_nothing_changed_pushes_nothing").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.forbid_rpc(PUSH_BLOB).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(SEED_CREDENTIALS).await;

    // The shown (mobile) days are unchanged: TV keeps its own value.
    let response = s
        .send(s.b.post(
            TRACKING,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "trakt_library_source"),
                ("f:trakt_library_source", "TRAKT"),
                ("feld", "trakt_days_cap"),
                ("f:trakt_days_cap", "60"),
                ("feld", "trakt_show_unaired_next_up"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/tracking?profil=1");
    s.gateway.verify().await;
}

#[tokio::test]
async fn profile_switch_and_csrf() {
    let Some(s) = setup("tracking_profile_switch_and_csrf").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 2, Some(tv_blob()), TV_STAND).await;
    s.blob("mobile", 2, Some(mobile_blob()), MOBILE_STAND).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s.send(s.b.get(&format!("{TRACKING}?profil=2"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Kinder"), "{html}");
    assert!(
        html.contains(&format!(r#"action="{TRACKING}?profil=2""#)),
        "{html}"
    );

    let response = s.send(s.b.get(&format!("{TRACKING}?profil=3"))).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = s.send(s.b.get(&format!("{TRACKING}?profil=abc"))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = s
        .send(s.b.post_raw(
            &format!("{TRACKING}?profil=2"),
            None,
            &library_local(MOBILE_STAND),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn partial_write_is_completed_after_reapply() {
    let Some(s) = setup("tracking_partial_write_is_completed_after_reapply").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 409).await;
    let response = s
        .send(s.b.post(TRACKING, &library_local(MOBILE_STAND)))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);

    // Mobile now holds the change; TV does not.
    s.gateway.reset().await;
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob()), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile_blob_local()), NEW_MOBILE_STAND)
        .await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 200).await;

    let mut reapply = library_local(MOBILE_STAND);
    reapply.push(("aktion", "uebernehmen"));
    let response = s.send(s.b.post(TRACKING, &reapply)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    // The old form's value travels on, so the change still counts.
    assert!(
        html.contains(r#"name="o:trakt_library_source" value="TRAKT""#),
        "{html}"
    );
    let row = setting_row(&html, "trakt_library_source");
    assert!(row.contains(r#"value="LOCAL" checked"#), "{row}");
    assert!(
        html.contains(&format!(
            r#"name="stand_mobile" value="{NEW_MOBILE_STAND}""#
        )),
        "{html}"
    );
    assert!(s.pushes().await.is_empty());

    let response = s
        .send(s.b.post(TRACKING, &library_local(NEW_MOBILE_STAND)))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(
        location(&response).ends_with("&gespeichert=1"),
        "{}",
        location(&response)
    );
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "tv");
    assert_eq!(pushes[0]["p_expected_updated_at"], TV_STAND);
    assert_eq!(pushes[0]["p_settings_json"], tv_blob_local());
}

#[tokio::test]
async fn change_every_device_holds_is_reported_saved() {
    let Some(s) = setup("tracking_change_every_device_holds_is_reported_saved").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob_local()), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile_blob_local()), MOBILE_STAND)
        .await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(TRACKING, &library_local(MOBILE_STAND)))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/tracking?profil=1&gespeichert=1"
    );
}

#[tokio::test]
async fn failure_after_one_device_names_the_missing_one() {
    let Some(s) = setup("tracking_failure_after_one_device_names_the_missing_one").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 503).await;

    let response = s
        .send(s.b.post(TRACKING, &library_local(MOBILE_STAND)))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let html = body_text(response).await;
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar."),
        "{html}"
    );
    assert!(
        html.contains("Für TV nicht gespeichert, für Handy schon."),
        "{html}"
    );
    assert!(!html.contains("Zugangsschlüssel"), "{html}");
    let row = setting_row(&html, "trakt_library_source");
    assert!(row.contains(r#"value="LOCAL" checked"#), "{row}");
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "mobile");
    assert_eq!(pushes[1]["p_platform"], "tv");
}

#[tokio::test]
async fn failure_on_the_first_device_names_none() {
    let Some(s) = setup("tracking_failure_on_the_first_device_names_none").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.push_answers("mobile", 503).await;
    s.push_answers("tv", 200).await;

    let response = s
        .send(s.b.post(TRACKING, &library_local(MOBILE_STAND)))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let html = body_text(response).await;
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar."),
        "{html}"
    );
    assert!(!html.contains("nicht gespeichert, für"), "{html}");
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "mobile");
}

#[tokio::test]
async fn nothing_written_is_not_reported_saved() {
    let Some(s) = setup("tracking_nothing_written_is_not_reported_saved").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, None, "").await;
    s.blob("mobile", 1, None, "").await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            TRACKING,
            &[
                ("stand_tv", ""),
                ("stand_mobile", ""),
                ("feld", "trakt_library_source"),
                ("o:trakt_library_source", "LOCAL"),
                ("f:trakt_library_source", "TRAKT"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("Nichts gespeichert"), "{html}");
    assert!(
        html.contains("Für TV wurde noch nichts synchronisiert"),
        "{html}"
    );
    assert!(
        html.contains("Für Handy wurde noch nichts synchronisiert"),
        "{html}"
    );
    assert!(!html.contains("Gespeichert."), "{html}");
    let row = setting_row(&html, "trakt_library_source");
    assert!(row.contains(r#"value="TRAKT" checked"#), "{row}");
    // The refused values are unsaved: the bar shows from the start.
    assert!(html.contains("data-unsaved-initial=\"1\""), "{html}");
    assert_saving_only_through_the_bar(&html);
    s.gateway.verify().await;
}

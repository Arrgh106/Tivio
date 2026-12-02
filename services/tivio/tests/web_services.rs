//! The "Services" page: integrations and tracking for TV and mobile at once,
//! and the profile's access keys (write-only). wiremock plays the gateway
//! with both settings snapshots and the provider credentials, and checks the
//! token and the exact payloads.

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
const SERVICES: &str = "/manage/services";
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

/// A TV snapshot: TMDB off in German, Trakt library from Trakt, and
/// settings that are not Services' business.
fn tv_blob() -> Value {
    json!({
        "version": 1,
        "features": {
            "tmdb_settings": {
                "tmdb_enabled": {"type": "boolean", "value": false},
                "tmdb_language": {"type": "string", "value": "de"},
                "tmdb_modern_home_enabled": {"type": "boolean", "value": true}
            },
            "trakt_settings": {
                "library_source_mode": {"type": "string", "value": "TRAKT"}
            },
            "theme_settings": {"amoled_mode": {"type": "boolean", "value": false}},
            "unknown_feature": {"x": {"type": "int", "value": 5}}
        }
    })
}

/// A mobile snapshot: TMDB off in English; Trakt as payload JSON text with a
/// key Tivio does not know.
fn mobile_blob() -> Value {
    json!({
        "version": 4,
        "features": {
            "tmdb_settings": {
                "tmdb_enabled": {"type": "boolean", "value": false},
                "tmdb_language": {"type": "string", "value": "en"}
            },
            "trakt_settings_payload":
                "{\"librarySourceMode\":\"TRAKT\",\"futureTraktKey\":\"bleibt\"}",
            "theme_settings": {"amoled_enabled": {"type": "boolean", "value": true}}
        }
    })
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
            ResponseTemplate::new(status).set_body_json(json!("2026-11-29T08:00:00+00:00"))
        };
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{PUSH_BLOB}")))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_partial_json(json!({"p_platform": platform})))
            .respond_with(template)
            .mount(&self.gateway)
            .await;
    }

    /// `sync_pull_provider_credentials` of profile 1 answers `rows`.
    async fn credentials(&self, rows: Value) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_provider_credentials"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(json!({"p_profile_id": 1})))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .mount(&self.gateway)
            .await;
    }

    /// Exactly `times` calls of the RPC `name` with `args`.
    async fn expect_rpc(&self, name: &str, args: Value, times: u64) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(args))
            .respond_with(ResponseTemplate::new(204))
            .expect(times)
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

// ---------------------------------------------------------------------------
// Anzeige
// ---------------------------------------------------------------------------

#[tokio::test]
async fn menu_has_services() {
    let Some(s) = setup("services_menu_has_services").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;

    for page in [
        "/manage/tv-einstellungen?profil=1",
        "/manage/mobil-einstellungen?profil=1",
        "/manage/services?profil=1",
    ] {
        let response = s.send(s.b.get(page)).await;
        assert_eq!(response.status(), StatusCode::OK, "{page}");
        let html = body_text(response).await;
        let system = after(&html, r#"data-nav-group="system""#, 2000);
        let system = &system[..system[1..]
            .find("data-nav-group=")
            .map_or(system.len(), |i| i + 1)];
        assert!(system.contains(r#"href="/manage/services""#), "{system}");
        assert!(system.contains(">Services</a>"), "{system}");
        let tv = system.find("/manage/tv-einstellungen").unwrap();
        let mobile = system.find("/manage/mobil-einstellungen").unwrap();
        let services = system.find("/manage/services").unwrap();
        assert!(tv < mobile && mobile < services, "{system}");
    }
    let html = body_text(s.send(s.b.get("/manage/services?profil=1")).await).await;
    assert!(
        html.contains(
            r#"href="/manage/services" class="side-link side-link-active" aria-current="page""#
        ),
        "{html}"
    );
}

#[tokio::test]
async fn shows_each_setting_once_with_device_hints() {
    let Some(s) = setup("services_shows_each_setting_once").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;

    let response = s.send(s.b.get(&format!("{SERVICES}?profil=1"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    // The service cards in the columns of wide screens (one or two, as
    // balanced; see column_split), all four, TMDB first.
    let columns = &html[html.find(r#"<div class="settings-columns">"#).unwrap()..];
    let second = columns
        .match_indices(r#"<div class="settings-column">"#)
        .nth(1)
        .unwrap()
        .0;
    assert!(columns[..second].contains(r#"name="feld" value="tmdb_enabled""#));
    assert_eq!(columns.matches(r#"<div class="settings-group""#).count(), 4);
    // Each card is headed by the provider: TMDB's official logo (inline,
    // hidden from screen readers, which read the name instead), the others
    // a neutral monogram before the visible name.
    assert!(
        html.contains(r#"<h3 class="settings-group-title settings-group-brand"><span class="sr-only">TMDB</span><svg xmlns="http://www.w3.org/2000/svg" class="service-logo" aria-hidden="true" focusable="false" viewBox="0 0 273.42 35.52">"#),
        "{html}"
    );
    // MDBList: the Simple Icons symbol in the text colour, the name visible.
    let mdblist = &html[html.find(r#"<h3 class="settings-group-title settings-group-brand"><svg xmlns="http://www.w3.org/2000/svg" class="service-icon" aria-hidden="true""#).expect(&html)..];
    let mdblist = &mdblist[..mdblist.find("</h3>").unwrap()];
    assert!(mdblist.ends_with("</svg>MDBList"), "{mdblist}");
    assert!(mdblist.contains(r#"fill="currentColor""#), "{mdblist}");
    // Anime Skip: its logo file (served here, unchanged)
    // before the visible name, decorative for screen readers.
    for (file, name) in [("animeskip.svg", "Anime Skip")] {
        let head = format!(
            r#"<h3 class="settings-group-title settings-group-brand"><img src="/manage/static/{}/logos/{file}?v="#,
            env!("CARGO_PKG_VERSION")
        );
        let at = html.find(&head).unwrap_or_else(|| panic!("{head}: {html}"));
        let head = &html[at..at + html[at..].find("</h3>").unwrap()];
        assert!(
            head.ends_with(&format!(r#"" alt="" class="service-image">{name}"#)),
            "{head}"
        );
        let src = &head[head.find("src=\"").unwrap() + 5..head.find("\" alt").unwrap()];
        let response = s.send(Request::get(src).body(Body::empty()).unwrap()).await;
        assert_eq!(response.status(), StatusCode::OK, "{src}");
    }
    // IntroDB: a neutral monogram before the visible name.
    assert!(
        html.contains(r#"<h3 class="settings-group-title settings-group-brand"><span class="service-monogram" aria-hidden="true">ID</span>IntroDB</h3>"#),
        "{html}"
    );
    assert!(
        !html.contains(r#"<h3 class="settings-group-title">"#),
        "{html}"
    );
    // Nothing is loaded from the providers.
    assert!(!html.contains("themoviedb.org/assets"), "{html}");
    // TMDB's attribution is in the README and NOTICE, not on the page;
    // neither are the logos' origins.
    assert!(!html.contains("nicht von TMDB unterstützt"), "{html}");
    assert!(!html.contains("settings-group-help"), "{html}");
    for id in [
        "tmdb_enabled",
        "tmdb_language",
        "mdblist_imdb",
        "animeskip_enabled",
    ] {
        let feld = format!(r#"name="feld" value="{id}""#);
        assert_eq!(html.matches(&feld).count(), 1, "{id}: {html}");
    }
    // Tabs: Integrationen (active) and Tracking.
    assert!(html.contains(">Integrationen</a>"), "{html}");
    assert!(html.contains(">Tracking</a>"), "{html}");
    // The mobile value wins; TV is marked as different.
    let language = after(&html, r#"value="tmdb_language""#, 30000);
    assert!(
        language.contains(r#"<option value="en" selected>"#),
        "{language}"
    );
    assert!(
        !language.contains(r#"<option value="de" selected>"#),
        "{language}"
    );
    let row = after(&html, r#"value="tmdb_language""#, 800);
    assert!(row.contains("TV weicht ab"), "{row}");
    // TMDB enabled is the same on both: no hint.
    let row = after(&html, r#"value="tmdb_enabled""#, 800);
    assert!(!row.contains("TV weicht ab"), "{row}");
    assert!(!row.contains("nur TV"), "{row}");
    // Only one device knows these.
    let row = after(&html, "Auf der modernen Startseite", 300);
    assert!(row.contains("nur TV"), "{row}");
    assert!(
        html.contains(r#"name="f:tmdb_modern_home" value="1" checked"#),
        "{html}"
    );
    let row = after(&html, "Staffelposter", 300);
    assert!(row.contains("nur Handy"), "{row}");
    // No Trakt on this tab, and nothing Debrid anywhere.
    assert!(!html.contains("trakt_library_source"), "{html}");
    assert!(!html.to_lowercase().contains("debrid"), "{html}");
    assert!(
        !html.contains("Für TV wurde noch nichts synchronisiert"),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"name="stand_tv" value="{TV_STAND}""#)),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"name="stand_mobile" value="{MOBILE_STAND}""#)),
        "{html}"
    );

    // English labels.
    let mut request = s.b.get(&format!("{SERVICES}?profil=1"));
    request
        .headers_mut()
        .insert(header::ACCEPT_LANGUAGE, "en".parse().unwrap());
    let html = body_text(s.send(request).await).await;
    assert!(html.contains("TV differs"), "{html}");
    assert!(html.contains("TV only"), "{html}");
    assert!(html.contains("Phone only"), "{html}");
    assert!(
        html.contains("Applies to all devices and to Tivio."),
        "{html}"
    );
    assert!(html.contains(">Integrations</a>"), "{html}");
}

/// The eleven "what TMDB provides" settings, in page order.
const TMDB_USE: [&str; 11] = [
    "tmdb_use_trailers",
    "tmdb_use_artwork",
    "tmdb_use_basic_info",
    "tmdb_use_details",
    "tmdb_use_credits",
    "tmdb_use_productions",
    "tmdb_use_networks",
    "tmdb_use_episodes",
    "tmdb_use_more_like_this",
    "tmdb_use_collections",
    "tmdb_use_release_dates",
];

/// The heading of a subsection.
fn part(title: &str) -> String {
    format!(r#"<h4 class="settings-part-title">{title}</h4>"#)
}

/// TMDB in subsections; what TMDB provides as tick tiles (same form fields
/// as the switches), shown only while TMDB is on.
#[tokio::test]
async fn tmdb_is_divided_and_its_tiles_follow_the_switch() {
    let Some(s) = setup("services_tmdb_is_divided").await else {
        return;
    };
    s.profiles().await;
    // TMDB off on both; TV without trailers.
    let mut tv = tv_blob();
    tv["features"]["tmdb_settings"]["tmdb_use_trailers"] =
        json!({"type": "boolean", "value": false});
    s.blob("tv", 1, Some(tv.clone()), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND).await;
    s.credentials(json!([])).await;

    let html = body_text(
        s.send(s.b.get(&format!("{SERVICES}?profil=1&kategorie=integrationen")))
            .await,
    )
    .await;
    let at = |needle: &str| {
        html.find(needle)
            .unwrap_or_else(|| panic!("{needle} missing: {html}"))
    };
    let access = at(&part("Zugang"));
    let general = at(&part("Allgemein"));
    let provided = at(&part("Was TMDB liefert"));
    let one_device = at(&part("Nur auf einem Gerät"));
    assert!(access < general && general < provided && provided < one_device);
    let key = at(r#"name="feld" value="tmdb">"#);
    assert!(access < key && key < general, "key under Zugang");
    for id in ["tmdb_enabled", "tmdb_language"] {
        let row = at(&format!(r#"name="feld" value="{id}">"#));
        assert!(general < row && row < provided, "{id} under Allgemein");
    }
    for id in [
        "tmdb_modern_home",
        "tmdb_enrich_continue_watching",
        "tmdb_use_season_posters",
    ] {
        let row = at(&format!(r#"name="feld" value="{id}">"#));
        assert!(one_device < row, "{id} under Nur auf einem Gerät");
        // Rows (with their marks), shown only while TMDB is on.
        let tag = common::row_of(&html, id);
        assert!(tag.starts_with(r#"<div class="setting-row"#), "{tag}");
        assert!(tag.contains(" hidden>"), "{tag}");
        assert!(
            tag.contains("&#34;name&#34;:&#34;tmdb_enabled&#34;"),
            "{tag}"
        );
    }
    // Eleven tiles in a grid, hidden with TMDB off, each its own field
    // (and eight more for MDBList, see `mdblist_ratings_are_tiles`).
    assert_eq!(
        html.matches(r#"<label class="setting-tile tile""#).count(),
        19,
        "{html}"
    );
    let grid = at(r#"<div class="settings-tiles">"#);
    assert!(provided < grid && grid < one_device);
    for id in TMDB_USE {
        let row = at(&format!(r#"name="feld" value="{id}">"#));
        assert!(provided < row && row < one_device, "{id}");
        let tag = common::row_of(&html, id);
        assert!(
            tag.starts_with(r#"<label class="setting-tile tile" for="s-"#),
            "{tag}"
        );
        assert!(tag.contains(" hidden>"), "{tag}");
        assert!(
            tag.contains(
                r#"data-show-if="[[{&#34;name&#34;:&#34;tmdb_enabled&#34;,&#34;op&#34;:&#34;truthy&#34;,&#34;value&#34;:null}]]""#
            ),
            "{tag}"
        );
        assert!(
            html.contains(&format!(
                r#"<input type="checkbox" class="tile-input" id="s-{}" name="f:{id}" value="1" checked"#,
                id.replace('_', "-")
            )),
            "{id}: {html}"
        );
    }
    // The subsection itself is hidden too.
    let head = &html[..provided];
    let open = head.rfind(r#"<div class="settings-part""#).unwrap();
    assert!(
        head[open..].starts_with(r#"<div class="settings-part" data-hide-empty hidden>"#),
        "{}",
        &head[open..]
    );
    // Marks stay visible in a tile.
    let trailers = after(&html, r#"value="tmdb_use_trailers">"#, 2000);
    let trailers = &trailers[..trailers.find("</label>").unwrap()];
    assert!(trailers.contains("TV weicht ab"), "{trailers}");
    // The switch itself and the language are always shown.
    for id in ["tmdb_enabled", "tmdb_language"] {
        let tag = common::row_of(&html, id);
        assert!(!tag.contains("hidden"), "{tag}");
        assert!(!tag.contains("data-show-if"), "{tag}");
    }

    // English.
    let mut request =
        s.b.get(&format!("{SERVICES}?profil=1&kategorie=integrationen"));
    request
        .headers_mut()
        .insert(header::ACCEPT_LANGUAGE, "en".parse().unwrap());
    let html = body_text(s.send(request).await).await;
    for title in [
        "Access",
        "General",
        "Provided by TMDB",
        "Only on one device",
    ] {
        assert!(html.contains(&part(title)), "{title}: {html}");
    }
    assert!(html.contains("TV differs"), "{html}");

    // TMDB on (mobile, the shown device): the tiles are shown.
    s.gateway.reset().await;
    s.profiles().await;
    let mut mobile = mobile_blob();
    mobile["features"]["tmdb_settings"]["tmdb_enabled"]["value"] = json!(true);
    s.blob("tv", 1, Some(tv), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile), MOBILE_STAND).await;
    s.credentials(json!([])).await;
    let html = body_text(
        s.send(s.b.get(&format!("{SERVICES}?profil=1&kategorie=integrationen")))
            .await,
    )
    .await;
    for id in TMDB_USE.into_iter().chain([
        "tmdb_modern_home",
        "tmdb_enrich_continue_watching",
        "tmdb_use_season_posters",
    ]) {
        let tag = common::row_of(&html, id);
        assert!(!tag.contains(" hidden>"), "{tag}");
        assert!(tag.contains("data-show-if"), "{tag}");
    }
    assert!(
        html.contains(&format!(
            r#"<div class="settings-part" data-hide-empty>
    {}"#,
            part("Was TMDB liefert")
        )),
        "{html}"
    );
}

/// MDBList like TMDB: access, general, then the rating sources as tick
/// tiles, shown only while MDBList ratings are on.
#[tokio::test]
async fn mdblist_ratings_are_tiles() {
    let Some(s) = setup("services_mdblist_ratings_are_tiles").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    let url = format!("{SERVICES}?profil=1&kategorie=integrationen");
    let html = body_text(s.send(s.b.get(&url)).await).await;
    let mdblist = &html[html.find(">MDBList</h3>").expect("MDBList group")..];
    let mdblist = &mdblist[..mdblist.find(r#"<div class="settings-group""#).unwrap()];
    let at = |needle: &str| {
        mdblist
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} missing: {mdblist}"))
    };
    let access = at(&part("Zugang"));
    let key = at(r#"name="feld" value="mdblist">"#);
    let general = at(&part("Allgemein"));
    let switch = at(r#"name="feld" value="mdblist_enabled">"#);
    let ratings = at(&part("Welche Bewertungen"));
    assert!(access < key && key < general && general < switch && switch < ratings);
    let sources = [
        "mdblist_trakt",
        "mdblist_imdb",
        "mdblist_tmdb",
        "mdblist_letterboxd",
        "mdblist_tomatoes",
        "mdblist_audience",
        "mdblist_metacritic",
        "mdblist_mal",
    ];
    assert_eq!(
        mdblist
            .matches(r#"<label class="setting-tile tile""#)
            .count(),
        8,
        "{mdblist}"
    );
    for id in sources {
        assert!(
            ratings < at(&format!(r#"name="feld" value="{id}">"#)),
            "{id}"
        );
        let tag = common::row_of(mdblist, id);
        assert!(
            tag.starts_with(r#"<label class="setting-tile tile""#),
            "{tag}"
        );
        // MDBList ratings are off (not stored).
        assert!(tag.contains(" hidden>"), "{tag}");
        assert!(
            tag.contains("&#34;name&#34;:&#34;mdblist_enabled&#34;"),
            "{tag}"
        );
    }
    let switch_row = common::row_of(mdblist, "mdblist_enabled");
    assert!(!switch_row.contains("hidden"), "{switch_row}");

    // English headings; with MDBList on, the tiles are shown.
    s.gateway.reset().await;
    s.profiles().await;
    let mut mobile = mobile_blob();
    mobile["features"]["mdblist_settings"] =
        json!({"mdblist_enabled": {"type": "boolean", "value": true}});
    s.blob("tv", 1, Some(tv_blob()), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile), MOBILE_STAND).await;
    s.credentials(json!([])).await;
    let mut request = s.b.get(&url);
    request
        .headers_mut()
        .insert(header::ACCEPT_LANGUAGE, "en".parse().unwrap());
    let html = body_text(s.send(request).await).await;
    assert!(html.contains(&part("Which ratings")), "{html}");
    for id in sources {
        let tag = common::row_of(&html, id);
        assert!(!tag.contains(" hidden>"), "{tag}");
    }
}

/// Turning TMDB on in the form as rendered (the hidden tiles go along
/// unchanged) writes only `tmdb_enabled`, on both devices.
#[tokio::test]
async fn hidden_tiles_are_submitted_but_change_nothing() {
    let Some(s) = setup("services_hidden_tiles_change_nothing").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 200).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(SEED_CREDENTIALS).await;

    let url = format!("{SERVICES}?profil=1&kategorie=integrationen");
    let html = body_text(s.send(s.b.get(&url)).await).await;
    let mut form = common::browser_form(&html);
    for id in TMDB_USE {
        assert!(
            form.contains(&(format!("f:{id}"), "1".to_owned())),
            "{id}: {form:?}"
        );
    }
    form.push(("f:tmdb_enabled".to_owned(), "1".to_owned()));
    let fields: Vec<(&str, &str)> = form
        .iter()
        .filter(|(k, _)| k != "csrf")
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let response = s.send(s.b.post(&url, &fields)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/services?profil=1&kategorie=integrationen&gespeichert=1"
    );

    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    let mut expected_mobile = mobile_blob();
    expected_mobile["features"]["tmdb_settings"]["tmdb_enabled"]["value"] = json!(true);
    assert_eq!(pushes[0]["p_settings_json"], expected_mobile);
    let mut expected_tv = tv_blob();
    expected_tv["features"]["tmdb_settings"]["tmdb_enabled"]["value"] = json!(true);
    assert_eq!(pushes[1]["p_settings_json"], expected_tv);
}

#[tokio::test]
async fn tracking_tab() {
    let Some(s) = setup("services_tracking_tab").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;

    let response = s
        .send(s.b.get(&format!("{SERVICES}?profil=1&kategorie=tracking")))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains(r#"name="feld" value="trakt_library_source""#),
        "{html}"
    );
    assert!(
        html.contains(r#"name="feld" value="trakt_days_cap""#),
        "{html}"
    );
    assert!(!html.contains(r#"value="tmdb_enabled""#), "{html}");
    assert!(!html.contains(r#"name="k:"#), "{html}");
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
    assert!(
        html.contains(r#"aria-current="page">Tracking</a>"#),
        "{html}"
    );
    // Mobile "TRAKT" is shown, TV agrees.
    let row = after(&html, r#"value="trakt_library_source""#, 3000);
    assert!(row.contains(r#"value="TRAKT" checked"#), "{row}");
    assert!(!row.contains("TV weicht ab"), "{row}");
    let action = format!(r#"action="{SERVICES}?profil=1&#38;kategorie=tracking""#);
    assert!(html.contains(&action), "{html}");
}

#[tokio::test]
async fn keys_are_write_only_and_shared() {
    let Some(s) = setup("services_keys_are_write_only_and_shared").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([
        {"provider": "tmdb", "credential_json": {"api_key": "tmdb-geheim-1"}},
        {"provider": "mdblist", "credential_json": {"api_key": "md-geheim-9"}}
    ]))
    .await;
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 1,
            "p_credentials": [
                {"provider": "tmdb", "credential_json": {"api_key": "tmdb-neu-2"}}
            ],
            "p_origin_client_id": "tivio"
        }),
        1,
    )
    .await;
    s.forbid_rpc(PUSH_BLOB).await;
    s.forbid_rpc(DELETE_CREDENTIALS).await;

    let html = body_text(s.send(s.b.get(&format!("{SERVICES}?profil=1"))).await).await;
    assert!(!html.contains("tmdb-geheim-1"), "{html}");
    assert!(!html.contains("md-geheim-9"), "{html}");
    let tmdb = after(&html, r#"name="feld" value="tmdb""#, 2500);
    assert!(tmdb.contains("hinterlegt"), "{tmdb}");
    assert!(
        tmdb.contains("Gilt für alle Geräte und für Tivio."),
        "{tmdb}"
    );
    assert!(tmdb.contains(r#"name="k:tmdb" value="""#), "{tmdb}");
    assert!(tmdb.contains(r#"name="entfernen" value="tmdb""#), "{tmdb}");
    // IntroDB has no key yet; only mobile uses it.
    let introdb = after(&html, r#"name="feld" value="introdb""#, 2500);
    assert!(introdb.contains("Nicht gesetzt"), "{introdb}");
    assert!(!introdb.contains(r#"name="entfernen""#), "{introdb}");
    // Only the phone uses IntroDB; TMDB's key has its note instead of a mark.
    assert!(introdb.contains("nur Handy"), "{introdb}");
    let tmdb_label = after(&html, r#"name="feld" value="tmdb""#, 900);
    assert!(!tmdb_label.contains("nur Handy"), "{tmdb_label}");
    assert_eq!(
        html.matches("Gilt für alle Geräte und für Tivio.").count(),
        1,
        "{html}"
    );

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb"),
                ("k:tmdb", "  tmdb-neu-2 "),
                ("feld", "mdblist"),
                ("k:mdblist", ""),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/services?profil=1&kategorie=integrationen&gespeichert=1"
    );
}

#[tokio::test]
async fn removing_a_key_pushes_an_empty_value() {
    let Some(s) = setup("services_removing_a_key_pushes_an_empty_value").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([
        {"provider": "mdblist", "credential_json": {"api_key": "md-geheim-9"}}
    ]))
    .await;
    // Exactly as the dashboard clears a key; never the delete RPC.
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 1,
            "p_credentials": [{"provider": "mdblist", "credential_json": {"api_key": ""}}],
            "p_origin_client_id": "tivio"
        }),
        1,
    )
    .await;
    s.forbid_rpc(DELETE_CREDENTIALS).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "mdblist"),
                ("k:mdblist", ""),
                ("entfernen", "mdblist"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn refused_keys_are_not_echoed() {
    let Some(s) = setup("services_refused_keys_are_not_echoed").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb"),
                ("k:tmdb", "geheim\u{7}wert"),
                ("feld", "tmdb_enabled"),
                ("f:tmdb_enabled", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("Steuerzeichen sind nicht erlaubt."), "{html}");
    assert!(!html.contains("geheim"), "{html}");
    assert!(!html.contains("wert\""), "{html}");
    // The other input is kept.
    assert!(
        html.contains(r#"name="f:tmdb_enabled" value="1" checked"#),
        "{html}"
    );
}

// ---------------------------------------------------------------------------
// Speichern
// ---------------------------------------------------------------------------

#[tokio::test]
async fn save_writes_both_devices() {
    let Some(s) = setup("services_save_writes_both_devices").await else {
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
            &format!("{SERVICES}?profil=1&kategorie=integrationen"),
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("f:tmdb_enabled", "1"),
                ("feld", "trakt_library_source"),
                ("f:trakt_library_source", "LOCAL"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/services?profil=1&kategorie=integrationen&gespeichert=1"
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

    let mut expected_tv = tv_blob();
    expected_tv["features"]["tmdb_settings"]["tmdb_enabled"]["value"] = json!(true);
    expected_tv["features"]["trakt_settings"]["library_source_mode"]["value"] = json!("NUVIO");
    assert_eq!(tv["p_settings_json"], expected_tv);

    let pushed = &mobile["p_settings_json"];
    let payload: Value = serde_json::from_str(
        pushed["features"]["trakt_settings_payload"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(payload["librarySourceMode"], "LOCAL");
    assert_eq!(payload["futureTraktKey"], "bleibt");
    let mut rest = pushed.clone();
    rest["features"]
        .as_object_mut()
        .unwrap()
        .remove("trakt_settings_payload");
    let mut expected_mobile = mobile_blob();
    expected_mobile["features"]
        .as_object_mut()
        .unwrap()
        .remove("trakt_settings_payload");
    expected_mobile["features"]["tmdb_settings"]["tmdb_enabled"]["value"] = json!(true);
    assert_eq!(rest, expected_mobile);
}

#[tokio::test]
async fn device_without_snapshot_is_skipped() {
    let Some(s) = setup("services_device_without_snapshot_is_skipped").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, None, "").await;
    s.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND).await;
    s.credentials(json!([])).await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 200).await;

    let html = body_text(s.send(s.b.get(&format!("{SERVICES}?profil=1"))).await).await;
    assert!(
        html.contains("Für TV wurde noch nichts synchronisiert; die Einstellungen gelten dort erst, wenn die TV-App einmal angemeldet war."),
        "{html}"
    );
    assert!(!html.contains("Für Handy wurde noch nichts"), "{html}");
    // No state, no comparison.
    assert!(!html.contains("TV weicht ab"), "{html}");

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", ""),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("f:tmdb_enabled", "1"),
                // TV only: nowhere to write it.
                ("feld", "tmdb_modern_home"),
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
    assert_eq!(
        pushes[0]["p_settings_json"]["features"]["tmdb_settings"]["tmdb_enabled"]["value"],
        true
    );
}

#[tokio::test]
async fn conflict_on_tv_keeps_input() {
    let Some(s) = setup("services_conflict_on_tv_keeps_input").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 409).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("o:tmdb_enabled", ""),
                ("f:tmdb_enabled", "1"),
                ("feld", "tmdb"),
                ("k:tmdb", "tmdb-neu-2"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(html.contains("Für TV nicht gespeichert"), "{html}");
    assert!(!html.contains("Für Handy nicht gespeichert"), "{html}");
    assert!(!html.contains("Für Handy und TV"), "{html}");
    assert!(
        html.contains(r#"name="f:tmdb_enabled" value="1" checked"#),
        "{html}"
    );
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
    assert!(!html.contains("tmdb-neu-2"), "{html}");
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "mobile");
    assert_eq!(pushes[1]["p_platform"], "tv");
}

#[tokio::test]
async fn reapply_puts_changes_on_the_new_states() {
    let Some(s) = setup("services_reapply_puts_changes_on_the_new_states").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("aktion", "uebernehmen"),
                ("stand_tv", "2026-11-01T00:00:00+00:00"),
                ("stand_mobile", "2026-11-01T00:00:00+00:00"),
                ("feld", "tmdb_enabled"),
                ("o:tmdb_enabled", ""),
                ("f:tmdb_enabled", "1"),
                // Unchanged by the user: shows the current value.
                ("feld", "tmdb_language"),
                ("o:tmdb_language", "fr"),
                ("f:tmdb_language", "fr"),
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
    assert!(
        html.contains(r#"name="f:tmdb_enabled" value="1" checked"#),
        "{html}"
    );
    let language = after(&html, r#"value="tmdb_language""#, 30000);
    assert!(
        language.contains(r#"<option value="en" selected>"#),
        "{language}"
    );
}

#[tokio::test]
async fn language_unknown_to_tv_leaves_tv() {
    let Some(s) = setup("services_language_unknown_to_tv_leaves_tv").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 200).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_language"),
                ("f:tmdb_language", "none"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "mobile");
    assert_eq!(
        pushes[0]["p_settings_json"]["features"]["tmdb_settings"]["tmdb_language"]["value"],
        "none"
    );

    // en-GB: TV takes it as is, mobile as "en" (unchanged there).
    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_language"),
                ("f:tmdb_language", "en-GB"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    assert_eq!(pushes[1]["p_platform"], "tv");
    assert_eq!(
        pushes[1]["p_settings_json"]["features"]["tmdb_settings"]["tmdb_language"]["value"],
        "en-GB"
    );
}

#[tokio::test]
async fn nothing_changed_pushes_nothing() {
    let Some(s) = setup("services_nothing_changed_pushes_nothing").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.forbid_rpc(PUSH_BLOB).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(SEED_CREDENTIALS).await;

    // The shown (mobile) language is unchanged: TV keeps its own value.
    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("feld", "tmdb_language"),
                ("f:tmdb_language", "en"),
                ("feld", "tmdb_modern_home"),
                ("f:tmdb_modern_home", "1"),
                ("feld", "tmdb"),
                ("k:tmdb", "   "),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/services?profil=1&kategorie=integrationen"
    );
}

#[tokio::test]
async fn profile_switch_and_csrf() {
    let Some(s) = setup("services_profile_switch_and_csrf").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 2, Some(tv_blob()), TV_STAND).await;
    s.blob("mobile", 2, Some(mobile_blob()), MOBILE_STAND).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_provider_credentials"))
        .and(body_json(json!({"p_profile_id": 2})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&s.gateway)
        .await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s.send(s.b.get(&format!("{SERVICES}?profil=2"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Kinder"), "{html}");
    assert!(
        html.contains(&format!(
            r#"href="{SERVICES}?profil=2&#38;kategorie=tracking""#
        )),
        "{html}"
    );

    let response = s.send(s.b.get(&format!("{SERVICES}?profil=3"))).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = s.send(s.b.get(&format!("{SERVICES}?profil=abc"))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = s
        .send(s.b.post_raw(
            &format!("{SERVICES}?profil=2"),
            None,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("f:tmdb_enabled", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

// ---------------------------------------------------------------------------
// Fix-Runde 1: Teilerfolg nachschreiben, gespiegelte Schlüssel
// ---------------------------------------------------------------------------

const NEW_MOBILE_STAND: &str = "2026-11-29T08:00:00+00:00";

/// [`mobile_blob`] after a save that turned TMDB on.
fn mobile_blob_enabled() -> Value {
    let mut blob = mobile_blob();
    blob["features"]["tmdb_settings"]["tmdb_enabled"]["value"] = json!(true);
    blob
}

#[tokio::test]
async fn partial_write_is_completed_after_reapply() {
    let Some(s) = setup("services_partial_write_is_completed_after_reapply").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 409).await;
    let form = |aktion: Option<&'static str>, stand_mobile: &'static str| {
        let mut fields = vec![
            ("stand_tv", TV_STAND),
            ("stand_mobile", stand_mobile),
            ("feld", "tmdb_enabled"),
            ("o:tmdb_enabled", ""),
            ("f:tmdb_enabled", "1"),
        ];
        if let Some(aktion) = aktion {
            fields.push(("aktion", aktion));
        }
        fields
    };
    let response = s.send(s.b.post(SERVICES, &form(None, MOBILE_STAND))).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);

    // Mobile now holds the change; TV does not.
    s.gateway.reset().await;
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob()), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile_blob_enabled()), NEW_MOBILE_STAND)
        .await;
    s.credentials(json!([])).await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 200).await;

    let response = s
        .send(s.b.post(SERVICES, &form(Some("uebernehmen"), MOBILE_STAND)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    // The old form's value travels on, so the change still counts.
    assert!(html.contains(r#"name="o:tmdb_enabled" value="""#), "{html}");
    assert!(
        html.contains(r#"name="f:tmdb_enabled" value="1" checked"#),
        "{html}"
    );
    assert!(
        html.contains(&format!(
            r#"name="stand_mobile" value="{NEW_MOBILE_STAND}""#
        )),
        "{html}"
    );
    assert!(s.pushes().await.is_empty());

    let response = s
        .send(s.b.post(SERVICES, &form(None, NEW_MOBILE_STAND)))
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
    let mut expected = tv_blob();
    expected["features"]["tmdb_settings"]["tmdb_enabled"]["value"] = json!(true);
    assert_eq!(pushes[0]["p_settings_json"], expected);
}

#[tokio::test]
async fn change_every_device_holds_is_reported_saved() {
    let Some(s) = setup("services_change_every_device_holds_is_reported_saved").await else {
        return;
    };
    s.profiles().await;
    let mut tv = tv_blob();
    tv["features"]["tmdb_settings"]["tmdb_enabled"]["value"] = json!(true);
    s.blob("tv", 1, Some(tv), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile_blob_enabled()), MOBILE_STAND)
        .await;
    s.forbid_rpc(PUSH_BLOB).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("o:tmdb_enabled", ""),
                ("f:tmdb_enabled", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/services?profil=1&kategorie=integrationen&gespeichert=1"
    );
}

#[tokio::test]
async fn removing_a_mirrored_key_cleans_the_snapshot() {
    let Some(s) = setup("services_removing_a_mirrored_key_cleans_the_snapshot").await else {
        return;
    };
    // An older TV app still mirrors the MDBList key in the snapshot.
    let mut tv = tv_blob();
    tv["features"]["mdblist_settings"] =
        json!({"mdblist_api_key": {"type": "string", "value": "md-alt-1"}});
    s.profiles().await;
    s.blob("tv", 1, Some(tv), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND).await;
    s.credentials(json!([])).await;

    let html = body_text(s.send(s.b.get(&format!("{SERVICES}?profil=1"))).await).await;
    let row = after(&html, r#"name="feld" value="mdblist""#, 2500);
    assert!(row.contains("Schlüssel hinterlegt"), "{row}");
    assert!(!html.contains("md-alt-1"), "{html}");

    // The key being removed is not seeded; the snapshot is written without
    // it (guarded, nothing else changed); mobile mirrors nothing.
    let mut stripped = tv_blob();
    stripped["features"]["mdblist_settings"] = json!({});
    Mock::given(method("POST"))
        .and(path(format!("/rest/v1/rpc/{PUSH_BLOB}")))
        .and(body_json(json!({
            "p_profile_id": 1,
            "p_settings_json": stripped,
            "p_platform": "tv",
            "p_expected_updated_at": TV_STAND
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(TV_STAND)))
        .expect(1)
        .mount(&s.gateway)
        .await;
    s.forbid_rpc(SEED_CREDENTIALS).await;
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 1,
            "p_credentials": [{"provider": "mdblist", "credential_json": {"api_key": ""}}],
            "p_origin_client_id": "tivio"
        }),
        1,
    )
    .await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "mdblist"),
                ("k:mdblist", ""),
                ("entfernen", "mdblist"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    s.gateway.verify().await;

    // As stored now: no row, no mirror.
    s.gateway.reset().await;
    s.profiles().await;
    s.blob(
        "tv",
        1,
        Some(pushes[0]["p_settings_json"].clone()),
        TV_STAND,
    )
    .await;
    s.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND).await;
    s.credentials(json!([
        {"provider": "mdblist", "credential_json": {"api_key": ""}}
    ]))
    .await;
    let html = body_text(s.send(s.b.get(&format!("{SERVICES}?profil=1"))).await).await;
    let row = after(&html, r#"name="feld" value="mdblist""#, 2500);
    assert!(row.contains("Nicht gesetzt"), "{row}");
    assert!(!row.contains(r#"name="entfernen""#), "{row}");
}

// ---------------------------------------------------------------------------
// Nacharbeiten aus der Gesamtprüfung
// ---------------------------------------------------------------------------

#[tokio::test]
async fn refused_mirror_cleanup_does_not_block_keys() {
    let Some(s) = setup("services_refused_mirror_cleanup_does_not_block_keys").await else {
        return;
    };
    // An older TV app still mirrors the MDBList key; meanwhile the TV app
    // wrote its snapshot, so the cleanup push is refused.
    let mut tv = tv_blob();
    tv["features"]["mdblist_settings"] =
        json!({"mdblist_api_key": {"type": "string", "value": "md-alt-1"}});
    s.profiles().await;
    s.blob("tv", 1, Some(tv), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND).await;
    s.credentials(json!([])).await;
    s.push_answers("tv", 409).await;
    s.forbid_rpc(SEED_CREDENTIALS).await;
    // The key itself is saved anyway.
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 1,
            "p_credentials": [{"provider": "mdblist", "credential_json": {"api_key": "md-neu-3"}}],
            "p_origin_client_id": "tivio"
        }),
        1,
    )
    .await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "mdblist"),
                ("k:mdblist", "md-neu-3"),
            ],
        ))
        .await;
    // Not reported as a settings conflict: no TV setting was changed.
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/services?profil=1&kategorie=integrationen&gespeichert=1"
    );
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "tv");
    s.gateway.verify().await;
}

#[tokio::test]
async fn failure_after_one_device_names_the_missing_one() {
    let Some(s) = setup("services_failure_after_one_device_names_the_missing_one").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.push_answers("mobile", 200).await;
    s.push_answers("tv", 503).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("o:tmdb_enabled", ""),
                ("f:tmdb_enabled", "1"),
            ],
        ))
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
    assert!(
        html.contains(r#"name="f:tmdb_enabled" value="1" checked"#),
        "{html}"
    );
    let pushes = s.pushes().await;
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    assert_eq!(pushes[0]["p_platform"], "mobile");
    assert_eq!(pushes[1]["p_platform"], "tv");
}

#[tokio::test]
async fn failure_on_the_first_device_names_none() {
    let Some(s) = setup("services_failure_on_the_first_device_names_none").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.push_answers("mobile", 503).await;
    s.push_answers("tv", 200).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb_enabled"),
                ("o:tmdb_enabled", ""),
                ("f:tmdb_enabled", "1"),
            ],
        ))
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
    let Some(s) = setup("services_nothing_written_is_not_reported_saved").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, None, "").await;
    s.blob("mobile", 1, None, "").await;
    s.credentials(json!([])).await;
    s.forbid_rpc(PUSH_BLOB).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", ""),
                ("stand_mobile", ""),
                ("feld", "tmdb_enabled"),
                ("o:tmdb_enabled", ""),
                ("f:tmdb_enabled", "1"),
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
    assert!(
        html.contains(r#"name="f:tmdb_enabled" value="1" checked"#),
        "{html}"
    );
    s.gateway.verify().await;
}

/// The credential push of `profile` setting the TMDB key to `value`.
fn tmdb_push(profile: i16, value: &str) -> Value {
    json!({
        "p_profile_id": profile,
        "p_credentials": [{"provider": "tmdb", "credential_json": {"api_key": value}}],
        "p_origin_client_id": "tivio"
    })
}

#[tokio::test]
async fn key_applies_to_all_profiles() {
    let Some(s) = setup("services_key_applies_to_all_profiles").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.expect_rpc(PUSH_CREDENTIALS, tmdb_push(1, "tmdb-neu-2"), 1)
        .await;
    s.expect_rpc(PUSH_CREDENTIALS, tmdb_push(2, "tmdb-neu-2"), 1)
        .await;
    s.forbid_rpc(PUSH_BLOB).await;

    // Offered under every key, since the account has two profiles.
    let html = body_text(s.send(s.b.get(&format!("{SERVICES}?profil=1"))).await).await;
    let tmdb = after(&html, r#"name="feld" value="tmdb""#, 3500);
    assert!(tmdb.contains(r#"name="alle" value="tmdb""#), "{tmdb}");
    assert!(tmdb.contains("Für alle Profile übernehmen"), "{tmdb}");
    assert!(html.contains(r#"name="alle" value="mdblist""#), "{html}");

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb"),
                ("k:tmdb", "tmdb-neu-2"),
                ("alle", "tmdb"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(location(&response).ends_with("gespeichert=1"));
    s.gateway.verify().await;
}

#[tokio::test]
async fn stored_key_is_copied_to_all_profiles() {
    let Some(s) = setup("services_stored_key_is_copied").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([
        {"provider": "tmdb", "credential_json": {"api_key": "tmdb-geheim-1"}}
    ]))
    .await;
    // Nothing changes in profile 1; profile 2 gets the stored key.
    s.expect_rpc(PUSH_CREDENTIALS, tmdb_push(1, "tmdb-geheim-1"), 0)
        .await;
    s.expect_rpc(PUSH_CREDENTIALS, tmdb_push(2, "tmdb-geheim-1"), 1)
        .await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb"),
                ("k:tmdb", ""),
                ("alle", "tmdb"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(location(&response).ends_with("gespeichert=1"));
}

#[tokio::test]
async fn removing_applies_to_all_profiles() {
    let Some(s) = setup("services_removing_applies_to_all").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([
        {"provider": "tmdb", "credential_json": {"api_key": "tmdb-geheim-1"}}
    ]))
    .await;
    s.expect_rpc(PUSH_CREDENTIALS, tmdb_push(1, ""), 1).await;
    s.expect_rpc(PUSH_CREDENTIALS, tmdb_push(2, ""), 1).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb"),
                ("k:tmdb", ""),
                ("entfernen", "tmdb"),
                ("alle", "tmdb"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(location(&response).ends_with("gespeichert=1"));
    s.gateway.verify().await;
}

#[tokio::test]
async fn other_profile_failing_is_named() {
    let Some(s) = setup("services_other_profile_failing").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.expect_rpc(PUSH_CREDENTIALS, tmdb_push(1, "tmdb-neu-2"), 1)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/rest/v1/rpc/{PUSH_CREDENTIALS}")))
        .and(body_partial_json(json!({"p_profile_id": 2})))
        .respond_with(ResponseTemplate::new(500).set_body_json(json!({"message": "kaputt"})))
        .expect(1)
        .mount(&s.gateway)
        .await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb"),
                ("k:tmdb", "tmdb-neu-2"),
                ("alle", "tmdb"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let html = body_text(response).await;
    assert!(
        html.contains("In diesem Profil gespeichert, aber nicht übernommen für: Kinder. Bitte dort unter Services nachholen."),
        "{html}"
    );
    assert!(!html.contains("tmdb-neu-2"), "{html}");
}

#[tokio::test]
async fn single_profile_has_no_all_option() {
    let Some(s) = setup("services_single_profile_no_all").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&s.gateway)
        .await;
    s.both().await;
    s.credentials(json!([])).await;
    let html = body_text(s.send(s.b.get(&format!("{SERVICES}?profil=1"))).await).await;
    assert!(html.contains(r#"name="k:tmdb""#), "{html}");
    assert!(!html.contains(r#"name="alle""#), "{html}");
}

#[tokio::test]
async fn copying_without_a_stored_key_is_refused() {
    let Some(s) = setup("services_copy_without_stored_key").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb"),
                ("k:tmdb", ""),
                ("alle", "tmdb"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    let row = after(&html, r#"name="feld" value="tmdb""#, 3500);
    assert!(
        row.contains("In diesem Profil ist kein Schlüssel hinterlegt"),
        "{row}"
    );
    // The box stays ticked for the next try.
    assert!(row.contains(r#"name="alle" value="tmdb" checked"#), "{row}");
    s.gateway.verify().await;
}

#[tokio::test]
async fn mirrored_key_is_copied_to_all_profiles() {
    let Some(s) = setup("services_mirrored_key_is_copied").await else {
        return;
    };
    // Only an older TV app still holds the MDBList key, in its snapshot.
    let mut tv = tv_blob();
    tv["features"]["mdblist_settings"] =
        json!({"mdblist_api_key": {"type": "string", "value": "md-alt-1"}});
    s.profiles().await;
    s.blob("tv", 1, Some(tv), TV_STAND).await;
    s.blob("mobile", 1, Some(mobile_blob()), MOBILE_STAND).await;
    s.credentials(json!([])).await;
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 2,
            "p_credentials": [{"provider": "mdblist", "credential_json": {"api_key": "md-alt-1"}}],
            "p_origin_client_id": "tivio"
        }),
        1,
    )
    .await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "mdblist"),
                ("k:mdblist", ""),
                ("alle", "mdblist"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(location(&response).ends_with("gespeichert=1"));
    s.gateway.verify().await;
}

#[tokio::test]
async fn only_ticked_keys_go_to_other_profiles() {
    let Some(s) = setup("services_only_ticked_keys").await else {
        return;
    };
    s.profiles().await;
    s.both().await;
    s.credentials(json!([])).await;
    // Profile 1 gets both keys, profile 2 only the ticked TMDB key.
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 1,
            "p_credentials": [
                {"provider": "tmdb", "credential_json": {"api_key": "tmdb-neu-2"}},
                {"provider": "mdblist", "credential_json": {"api_key": "md-neu-3"}}
            ],
            "p_origin_client_id": "tivio"
        }),
        1,
    )
    .await;
    s.expect_rpc(PUSH_CREDENTIALS, tmdb_push(2, "tmdb-neu-2"), 1)
        .await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            SERVICES,
            &[
                ("stand_tv", TV_STAND),
                ("stand_mobile", MOBILE_STAND),
                ("feld", "tmdb"),
                ("k:tmdb", "tmdb-neu-2"),
                ("alle", "tmdb"),
                ("feld", "mdblist"),
                ("k:mdblist", "md-neu-3"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    s.gateway.verify().await;
}

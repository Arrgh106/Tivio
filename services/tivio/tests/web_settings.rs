//! TV and mobile settings (Nuvio dashboard sections "TV Settings" and
//! "Mobile Settings"): the profile's settings snapshot through
//! `sync_pull_profile_settings_blob` / `sync_push_profile_settings_blob_guarded`
//! with the signed-in user's own access token. wiremock plays gateway and checks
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
use wiremock::matchers::{
    body_json, body_partial_json, header as has_header, method, path, query_param,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

const UPDATED: &str = "2026-11-27T19:17:38.512345+00:00";
const TV: &str = "/manage/tv-einstellungen";
const MOBILE: &str = "/manage/mobil-einstellungen";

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
    gateway: MockServer,
    user: UserId,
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
        user,
        b: browser(user),
    })
}

/// A TV snapshot as the Android TV app stores it, with settings Tivio does
/// not know (an unknown key in a known feature, an unknown feature).
fn tv_blob() -> Value {
    json!({
        "version": 1,
        "features": {
            "theme_settings": {
                "selected_theme": {"type": "string", "value": "OCEAN"},
                "amoled_mode": {"type": "boolean", "value": false},
                "future_theme_key": {"type": "string", "value": "bleibt"}
            },
            "player_settings": {
                "subtitle_size": {"type": "int", "value": 120},
                "stream_auto_play_mode": {"type": "string", "value": "FIRST_STREAM"}
            },
            "debrid_settings": {
                "stream_max_results": {"type": "int", "value": 50}
            },
            "unknown_feature": {"x": {"type": "int", "value": 5}}
        }
    })
}

/// [`tv_blob`] with a Torbox key mirrored in the snapshot (older apps keep
/// access keys there; the dashboard moves them to the provider credentials).
fn tv_blob_with_key() -> Value {
    let mut blob = tv_blob();
    blob["features"]["debrid_settings"]["torbox_api_key"] =
        json!({"type": "string", "value": "tb-geheim-123"});
    blob
}

/// A mobile snapshot as the iOS/Android apps store it (payload features are
/// JSON text).
fn mobile_blob() -> Value {
    json!({
        "version": 4,
        "features": {
            "theme_settings": {"amoled_enabled": {"type": "boolean", "value": true}},
            "poster_card_style_settings_payload":
                "{\"widthDp\":126,\"heightDp\":189,\"cornerRadiusDp\":12,\"futurePosterKey\":\"bleibt\"}",
            "notifications_settings": {"episode_release_alerts_enabled": false},
            "custom_poster_url_pattern": ""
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
    /// answers `blob` (no row when `None`).
    async fn blob(&self, platform: &str, profile: i16, blob: Option<Value>) {
        let answer = match blob {
            Some(b) => json!([{"profile_id": profile, "settings_json": b, "updated_at": UPDATED}]),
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

    /// Exactly one guarded push of `args`.
    async fn expect_push(&self, args: Value) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_push_profile_settings_blob_guarded"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(args))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!("2026-11-28T08:00:00+00:00")),
            )
            .expect(1)
            .mount(&self.gateway)
            .await;
    }

    /// The next pull of the TV snapshot of profile 1 answers `blob` with
    /// `stand` (once; mount before [`Self::blob`] for later pulls).
    async fn blob_once(&self, blob: Value, stand: &str) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_profile_settings_blob"))
            .and(body_json(json!({"p_platform": "tv", "p_profile_id": 1})))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!([{"profile_id": 1, "settings_json": blob, "updated_at": stand}]),
            ))
            .up_to_n_times(1)
            .mount(&self.gateway)
            .await;
    }

    /// Every guarded push answers the gateway's conflict, exactly `times`
    /// times.
    async fn conflicting_pushes(&self, times: u64) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_push_profile_settings_blob_guarded"))
            .respond_with(ResponseTemplate::new(409).set_body_json(json!({
                "code": "PT409",
                "message": "Settings changed on another device. Reload and try again."
            })))
            .expect(times)
            .mount(&self.gateway)
            .await;
    }

    /// How often the settings snapshot was read.
    async fn pulls(&self) -> usize {
        self.gateway
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == "/rest/v1/rpc/sync_pull_profile_settings_blob")
            .count()
    }

    async fn forbid_push(&self) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_push_profile_settings_blob_guarded"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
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

    /// An empty add-on list (the Wiedergabe tab reads it).
    async fn no_lists(&self) {
        Mock::given(method("GET"))
            .and(path("/rest/v1/addons"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&self.gateway)
            .await;
        self.forbid_plugins().await;
    }

    /// Plugins were removed (migration 26): their table is never read.
    async fn forbid_plugins(&self) {
        Mock::given(path("/rest/v1/plugins"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&self.gateway)
            .await;
    }

    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }
}

/// The form fields of the Darstellung tab with the stored TV values,
/// `amoled` as chosen.
fn appearance_form(stand: &str, amoled: bool) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("stand", stand.to_owned()),
        ("feld", "theme_settings.selected_theme".to_owned()),
        ("f:theme_settings.selected_theme", "OCEAN".to_owned()),
        ("feld", "theme_settings.amoled_mode".to_owned()),
        ("feld", "theme_settings.selected_font".to_owned()),
        ("f:theme_settings.selected_font", "INTER".to_owned()),
        ("feld", "theme_settings.settings_ui_style".to_owned()),
        ("f:theme_settings.settings_ui_style", "CLASSIC".to_owned()),
    ];
    if amoled {
        fields.push(("f:theme_settings.amoled_mode", "1".to_owned()));
    }
    fields
}

/// [`appearance_form`] with the values the form was rendered with (the
/// stored TV values: OCEAN, AMOLED off).
fn appearance_form_with_originals(stand: &str, amoled: bool) -> Vec<(&'static str, String)> {
    let mut form = appearance_form(stand, amoled);
    form.push(("o:theme_settings.selected_theme", "OCEAN".to_owned()));
    form.push(("o:theme_settings.amoled_mode", String::new()));
    form.push(("o:theme_settings.selected_font", "INTER".to_owned()));
    form.push(("o:theme_settings.settings_ui_style", "CLASSIC".to_owned()));
    form
}

fn pairs<'a>(fields: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    fields.iter().map(|(k, v)| (*k, v.as_str())).collect()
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
async fn mobile_page_saves_only_through_the_bar() {
    let Some(s) = setup("mobile_page_saves_only_through_the_bar").await else {
        return;
    };
    s.profiles().await;
    s.blob("mobile", 2, Some(mobile_blob())).await;
    let html = body_text(s.send(s.b.get(&format!("{MOBILE}?profil=2"))).await).await;
    assert_saving_only_through_the_bar(&html);
}

#[tokio::test]
async fn tv_page_shows_categories_and_stored_values() {
    let Some(s) = setup("tv_page_shows_categories_and_stored_values").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;

    let response = s.send(s.b.get(TV)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("TV-Einstellungen"), "{html}");
    assert!(
        html.contains("Profil 1 – TV-Einstellungen, synchronisiert mit der Android-TV-App."),
        "{html}"
    );
    // 19:17 UTC is 20:17 in Berlin (R40).
    assert!(html.contains("Aktualisiert: 27.11.2026, 20:17"), "{html}");
    for (id, label) in [
        ("darstellung", "Darstellung"),
        ("erlebnis", "Erlebnis"),
        ("layout", "Layout"),
        ("wiedergabe", "Wiedergabe"),
        ("erweitert", "Erweitert"),
    ] {
        let tab = format!(r#"href="{TV}?profil=1&#38;kategorie={id}""#);
        assert!(html.contains(&tab), "{tab}: {html}");
        assert!(html.contains(label), "{label}");
    }
    // Darstellung is the first tab: tiles (radio inputs) and toggles.
    assert!(
        html.contains(r#"name="f:theme_settings.selected_theme" value="OCEAN" checked"#),
        "{html}"
    );
    assert!(html.contains("Ozean"), "{html}");
    assert!(
        html.contains(r#"name="f:theme_settings.amoled_mode" value="1">"#),
        "{html}"
    );
    // Not stored: the default is shown.
    assert!(
        html.contains(r#"name="f:theme_settings.selected_font""#)
            && html.contains(r#"<option value="INTER" selected>"#),
        "{html}"
    );
    // Only while AMOLED is on (as on the dashboard): in the form, hidden,
    // with the condition for the script.
    let surfaces = common::row_of(&html, "theme_settings.amoled_surfaces_mode");
    assert!(surfaces.contains(" hidden>"), "{surfaces}");
    assert!(
        surfaces.contains(
            r#"data-show-if="[[{&#34;name&#34;:&#34;theme_settings.amoled_mode&#34;,&#34;op&#34;:&#34;truthy&#34;,&#34;value&#34;:null}]]""#
        ),
        "{surfaces}"
    );
    // Settings without conditions carry none.
    let theme = common::row_of(&html, "theme_settings.selected_theme");
    assert!(!theme.contains("data-show-if"), "{theme}");
    assert!(!theme.contains(" hidden>"), "{theme}");
    assert!(html.contains(r#"name="stand" value="2026-11-27T19:17:38.512345+00:00""#));
    assert!(html.contains("Neu laden"), "{html}");
    assert_saving_only_through_the_bar(&html);
    assert!(!html.contains("profile-chip"), "{html}");
    // The cards in two columns (side by side on wide screens), in order:
    // every card in one of them, the first column not empty.
    let form = &html[html.find(r#"<form id="settings-form""#).unwrap()..];
    let form = &form[..form.find("</form>").unwrap()];
    assert!(!form.contains("max-w-"), "{form}");
    let columns = &form[form.find(r#"<div class="settings-columns">"#).unwrap()..];
    let second = columns
        .match_indices(r#"<div class="settings-column">"#)
        .nth(1)
        .unwrap()
        .0;
    let (first, second) = columns.split_at(second);
    assert!(first.contains(r#"<div class="settings-group""#), "{first}");
    assert_eq!(
        form.matches(r#"<div class="settings-group""#).count(),
        first.matches(r#"<div class="settings-group""#).count()
            + second.matches(r#"<div class="settings-group""#).count()
    );
}

#[tokio::test]
async fn mobile_page_reads_the_mobile_snapshot() {
    let Some(s) = setup("mobile_page_reads_the_mobile_snapshot").await else {
        return;
    };
    s.profiles().await;
    s.blob("mobile", 2, Some(mobile_blob())).await;

    let response = s.send(s.b.get(&format!("{MOBILE}?profil=2"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains(
            "Kinder – Mobile-Einstellungen, synchronisiert mit den Apps für iOS und Android."
        ),
        "{html}"
    );
    for id in [
        "layout",
        "wiedergabe",
        "streams",
        "inhalte",
        "benachrichtigungen",
    ] {
        let tab = format!(r#"href="{MOBILE}?profil=2&#38;kategorie={id}""#);
        assert!(html.contains(&tab), "{tab}");
    }
    assert!(
        html.contains(r#"name="f:theme_settings.amoled_enabled" value="1" checked"#),
        "{html}"
    );
    // Payload values: width tiles from the JSON text.
    assert!(
        html.contains(r#"name="f:poster_card_style_settings_payload.widthDp" value="126" checked"#),
        "{html}"
    );
    assert!(html.contains("Ausgewogen"), "{html}");
}

#[tokio::test]
async fn without_a_snapshot_defaults_and_never_are_shown() {
    let Some(s) = setup("without_a_snapshot_defaults_and_never_are_shown").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, None).await;

    let html = body_text(s.send(s.b.get(TV)).await).await;
    assert!(html.contains("Aktualisiert: Nie"), "{html}");
    assert!(
        html.contains(r#"name="f:theme_settings.selected_theme" value="WHITE" checked"#),
        "{html}"
    );
    assert!(html.contains(r#"name="stand" value="""#), "{html}");
}

/// All access keys are under Services now (or Debrid, which Tivio no longer
/// offers): neither page shows a key, a key input or a stored key.
#[tokio::test]
async fn access_keys_are_never_shown() {
    let Some(s) = setup("access_keys_are_never_shown").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob_with_key())).await;
    s.blob("mobile", 1, Some(mobile_blob())).await;
    s.credentials(json!([
        {"provider": "mdblist", "credential_json": {"api_key": "md-geheim-9"},
         "updated_at": UPDATED}
    ]))
    .await;
    s.no_lists().await;

    for base in [TV, MOBILE] {
        for q in ["", "&q=api", "&q=Torbox", "&q=Schl%C3%BCssel"] {
            let html = body_text(s.send(s.b.get(&format!("{base}?profil=1{q}"))).await).await;
            assert!(!html.contains("tb-geheim-123"), "{html}");
            assert!(!html.contains("md-geheim-9"), "{html}");
            assert!(!html.contains(r#"type="password""#), "{html}");
            assert!(!html.contains(r#"name="k:"#), "{html}");
            assert!(!html.contains(r#"name="entfernen""#), "{html}");
        }
    }
}

#[tokio::test]
async fn values_outside_the_schema_are_shown_as_unknown() {
    let Some(s) = setup("values_outside_the_schema_are_shown_as_unknown").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob();
    blob["features"]["theme_settings"]["selected_theme"]["value"] = json!("NEON");
    s.blob("tv", 1, Some(blob)).await;

    let html = body_text(s.send(s.b.get(TV)).await).await;
    assert!(html.contains("Unbekannter Wert (NEON)"), "{html}");
    assert!(
        html.contains(r#"name="f:theme_settings.selected_theme" value="NEON" checked"#),
        "{html}"
    );
}

/// `html` without the sync diagnosis section.
fn without_diagnosis(html: &str) -> String {
    match html.find(r#"<details class="sync-diag""#) {
        Some(start) => {
            let end = start + html[start..].find("</details>").unwrap() + "</details>".len();
            format!("{}{}", &html[..start], &html[end..])
        }
        None => html.to_owned(),
    }
}

/// The sync diagnosis section of `html`.
fn diagnosis(html: &str) -> &str {
    let start = html
        .find(r#"<details class="sync-diag""#)
        .unwrap_or_else(|| panic!("no diagnosis: {html}"));
    let end = start + html[start..].find("</details>").unwrap();
    &html[start..end]
}

/// The diagnosis row of `path`.
fn diag_row<'a>(section: &'a str, path: &str) -> &'a str {
    let marker = format!(r#"<code class="sync-diag-path">{path}</code>"#);
    let at = section
        .find(&marker)
        .unwrap_or_else(|| panic!("{path} missing: {section}"));
    let start = section[..at].rfind("<li").unwrap();
    let end = at + section[at..].find("</li>").unwrap();
    &section[start..end]
}

#[tokio::test]
async fn tv_diagnosis_lists_values_outside_the_editor() {
    let Some(s) = setup("tv_diagnosis_lists_values_outside_the_editor").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob_with_key();
    blob["features"]["mdblist_settings"] = json!({"mdblist_api_key": {"type": "string", "value": "md-geheim-9"},
               "mdblist_enabled": {"type": "boolean", "value": true}});
    blob["features"]["theme_settings"]["future_access_token"] =
        json!({"type": "string", "value": "zugang-geheim"});
    s.blob("tv", 1, Some(blob)).await;
    s.no_lists().await;

    for q in ["", "&kategorie=wiedergabe", "&q=Thema"] {
        let html = body_text(s.send(s.b.get(&format!("{TV}?profil=1{q}"))).await).await;
        let section = diagnosis(&html);
        // Closed by default, outside the results the live search swaps.
        assert!(
            section.starts_with(r#"<details class="sync-diag" data-sync-diag>"#),
            "{section}"
        );
        let results_end = html.find(r#"<details class="sync-diag""#).unwrap();
        assert!(html[..results_end].contains(r#"<div id="settings-results""#));
        assert!(section.contains("Sync-Diagnose"), "{section}");
        assert!(
            section.contains(
                "5 synchronisierte Einstellungen bleiben außerhalb dieses Editors erhalten."
            ),
            "{section}"
        );
        // Unknown keys with path and value.
        let unknown = diag_row(section, "theme_settings.future_theme_key");
        assert!(unknown.contains("Future theme key"), "{unknown}");
        // A name that looks like a key is masked.
        assert!(unknown.contains(">hinterlegt<"), "{unknown}");
        let x = diag_row(section, "unknown_feature.x");
        assert!(
            x.contains(r#"<span class="sync-diag-value">5</span>"#),
            "{x}"
        );
        // Debrid: hidden, but kept – the setting and the mirrored key.
        let debrid = diag_row(section, "debrid_settings.stream_max_results");
        assert!(debrid.contains(">50<"), "{debrid}");
        let key = diag_row(section, "debrid_settings.torbox_api_key");
        assert!(key.contains(">hinterlegt<"), "{key}");
        assert!(diag_row(section, "theme_settings.future_access_token").contains(">hinterlegt<"));
        // Edited here or on Services: not listed.
        for gone in [
            "theme_settings.selected_theme",
            "theme_settings.amoled_mode",
            "player_settings.subtitle_size",
            "mdblist_settings",
            ">version<",
        ] {
            assert!(!section.contains(gone), "{gone}: {section}");
        }
        assert!(!html.contains("tb-geheim-123"), "{html}");
        assert!(!html.contains("md-geheim-9"), "{html}");
        assert!(!html.contains("zugang-geheim"), "{html}");
    }
}

#[tokio::test]
async fn mobile_diagnosis_reads_payloads() {
    let Some(s) = setup("mobile_diagnosis_reads_payloads").await else {
        return;
    };
    s.profiles().await;
    let mut blob = mobile_blob();
    blob["features"]["player_settings"] = json!({
        "introdb_api_key": {"type": "string", "value": "intro-geheim"},
        "future_player_mode": {"type": "string", "value": "WHITE"}
    });
    s.blob("mobile", 1, Some(blob)).await;

    let html = body_text(s.send(s.b.get(MOBILE)).await).await;
    let section = diagnosis(&html);
    assert!(
        section.contains("3 synchronisierte Einstellungen bleiben"),
        "{section}"
    );
    assert!(
        diag_row(
            section,
            "poster_card_style_settings_payload.futurePosterKey"
        )
        .contains(">hinterlegt<")
    );
    let mode = diag_row(section, "player_settings.future_player_mode");
    assert!(
        mode.contains("Future player mode") && mode.contains(">WHITE<"),
        "{mode}"
    );
    diag_row(section, "custom_poster_url_pattern");
    for gone in [
        "widthDp",
        "heightDp",
        "cornerRadiusDp",
        "amoled_enabled",
        "episode_release_alerts_enabled",
        "introdb",
    ] {
        assert!(!section.contains(gone), "{gone}: {section}");
    }
    assert!(!html.contains("intro-geheim"), "{html}");

    // English.
    let request = Request::get(MOBILE)
        .header(header::COOKIE, &s.b.cookie)
        .header(header::ACCEPT_LANGUAGE, "en")
        .body(Body::empty())
        .unwrap();
    let html = body_text(s.send(request).await).await;
    let section = diagnosis(&html);
    assert!(section.contains("Sync diagnostics"), "{section}");
    assert!(
        section.contains("3 synced settings are preserved outside this editor."),
        "{section}"
    );
    assert!(section.contains(">stored<"), "{section}");
}

/// The live search (htmx) swaps only the results: no diagnosis is
/// computed for it; a history restore gets the whole page.
#[tokio::test]
async fn live_search_skips_the_diagnosis() {
    let Some(s) = setup("live_search_skips_the_diagnosis").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;

    let get = |headers: &[(&str, &str)]| {
        let mut request =
            Request::get(format!("{TV}?profil=1&q=Thema")).header(header::COOKIE, &s.b.cookie);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.body(Body::empty()).unwrap()
    };
    let html = body_text(s.send(get(&[("hx-request", "true")])).await).await;
    assert!(html.contains(r#"<div id="settings-results""#), "{html}");
    assert!(!html.contains("sync-diag"), "{html}");
    let html = body_text(
        s.send(get(&[
            ("hx-request", "true"),
            ("hx-history-restore-request", "true"),
        ]))
        .await,
    )
    .await;
    diagnosis(&html);
    let html = body_text(s.send(get(&[])).await).await;
    diagnosis(&html);
}

/// The badge counts every value outside the editor, also those beyond the
/// listed ones; URLs used as keys are not shown. The pages vary by the
/// htmx headers and are not stored.
#[tokio::test]
async fn diagnosis_badge_counts_all_and_pages_vary() {
    let Some(s) = setup("diagnosis_badge_counts_all_and_pages_vary").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob();
    let mut many = serde_json::Map::new();
    for i in 0..503 {
        many.insert(format!("k{i:04}"), json!(i));
    }
    many.insert(
        "https://addon.example/geheim-schluessel-1234567890/manifest.json".to_owned(),
        json!({"enabled": true}),
    );
    blob["features"]["unknown_feature"] = Value::Object(many);
    s.blob("tv", 1, Some(blob)).await;
    s.no_lists().await;

    let response = s.send(s.b.get(&format!("{TV}?profil=1"))).await;
    let vary: Vec<String> = response
        .headers()
        .get_all(header::VARY)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    assert!(
        vary.iter()
            .any(|v| v.contains("HX-Request") && v.contains("HX-History-Restore-Request")),
        "{vary:?}"
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let html = body_text(response).await;
    let section = diagnosis(&html);
    assert!(
        section.contains(r#"<span class="sync-diag-count">506</span>"#),
        "{section}"
    );
    assert!(section.contains("und 6 weitere"), "{section}");
    assert!(!html.contains("addon.example"), "{html}");
    assert!(!html.contains("geheim-schluessel"), "{html}");
}

#[tokio::test]
async fn without_values_outside_the_editor_no_diagnosis() {
    let Some(s) = setup("without_values_outside_the_editor_no_diagnosis").await else {
        return;
    };
    s.profiles().await;
    s.blob(
        "tv",
        1,
        Some(json!({"version": 1, "features": {"theme_settings": {
            "selected_theme": {"type": "string", "value": "OCEAN"}}}})),
    )
    .await;
    s.blob("mobile", 1, None).await;

    for base in [TV, MOBILE] {
        let html = body_text(s.send(s.b.get(base)).await).await;
        assert!(!html.contains("sync-diag"), "{html}");
        assert!(!html.contains("Sync-Diagnose"), "{html}");
    }
}

#[tokio::test]
async fn playback_offers_the_profiles_addons() {
    let Some(s) = setup("playback_offers_the_profiles_addons").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    Mock::given(method("GET"))
        .and(path("/rest/v1/addons"))
        .and(query_param("profile_id", "eq.1"))
        .and(query_param("user_id", format!("eq.{}", s.user)))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "a1", "url": "https://demo.example/manifest.json", "name": "Demo",
             "enabled": true, "sort_order": 0},
            {"id": "a2", "url": "https://aus.example/manifest.json", "name": "Aus",
             "enabled": false, "sort_order": 1}
        ])))
        .mount(&s.gateway)
        .await;
    s.forbid_plugins().await;

    let html = body_text(s.send(s.b.get(&format!("{TV}?kategorie=wiedergabe"))).await).await;
    assert!(
        html.contains(r#"name="f:player_settings.stream_auto_play_selected_addons" value="Demo""#),
        "{html}"
    );
    assert!(!html.contains(r#"value="Aus""#), "{html}");
    assert!(
        html.contains(r#"name="f:player_settings.subtitle_size" value="120""#),
        "{html}"
    );
    // Plugins were removed: no plugin choice, no plugin option.
    let html = without_diagnosis(&html);
    assert!(
        !html.contains("stream_auto_play_selected_plugins"),
        "{html}"
    );
    assert!(!html.contains("ENABLED_PLUGINS_ONLY"), "{html}");
    assert!(!html.contains("Plugin"), "{html}");
}

/// A profile whose app still chose "enabled plugins only" (and allowed
/// plugins) before plugins were removed: the page works, shows the stored
/// value as unknown and keeps it, and a save of another setting leaves it
/// and the stored plugin selection as they are.
#[tokio::test]
async fn stored_plugins_only_source_is_kept() {
    let Some(s) = setup("stored_plugins_only_source_is_kept").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob();
    blob["features"]["player_settings"]["stream_auto_play_source"] =
        json!({"type": "string", "value": "ENABLED_PLUGINS_ONLY"});
    blob["features"]["player_settings"]["stream_auto_play_selected_plugins"] =
        json!({"type": "string_set", "value": ["Repo A"]});
    s.blob("tv", 1, Some(blob.clone())).await;
    s.no_lists().await;

    let response = s.send(s.b.get(&format!("{TV}?kategorie=wiedergabe"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    let html = without_diagnosis(&html);
    // The select of the setting, from its form name to its end.
    let start = html
        .find(r#"name="f:player_settings.stream_auto_play_source""#)
        .expect("source setting shown");
    let source = &html[start..start + html[start..].find("</select>").unwrap()];
    assert!(
        source.contains(
            r#"<option value="ENABLED_PLUGINS_ONLY" selected>Unbekannter Wert (ENABLED_PLUGINS_ONLY)</option>"#
        ),
        "{source}"
    );
    assert!(source.contains(r#"value="ALL_SOURCES""#), "{source}");
    assert!(
        !html.contains("stream_auto_play_selected_plugins"),
        "{html}"
    );
    // The add-on choice is offered whatever the source says.
    assert!(
        html.contains("player_settings.stream_auto_play_selected_addons"),
        "{html}"
    );

    let mut expected = blob;
    expected["features"]["player_settings"]["subtitle_size"]["value"] = json!(130);
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": UPDATED
    }))
    .await;
    let response = s
        .send(s.b.post(
            &format!("{TV}?kategorie=wiedergabe"),
            &[
                ("stand", UPDATED),
                ("feld", "player_settings.subtitle_size"),
                ("f:player_settings.subtitle_size", "130"),
                ("feld", "player_settings.stream_auto_play_source"),
                (
                    "f:player_settings.stream_auto_play_source",
                    "ENABLED_PLUGINS_ONLY",
                ),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

// ---------------------------------------------------------------------------
// Services: Integrationen und Tracking sind umgezogen
// ---------------------------------------------------------------------------

/// The former hint at the top of the page, removed.
const MOVED_HINT: &str = "Integrationen und Tracking findest du unter Services.";

#[tokio::test]
async fn tv_page_has_no_integrations() {
    let Some(s) = setup("tv_page_has_no_integrations").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob_with_key())).await;
    s.no_lists().await;

    for category in [
        "darstellung",
        "erlebnis",
        "layout",
        "wiedergabe",
        "erweitert",
    ] {
        let html = body_text(s.send(s.b.get(&format!("{TV}?kategorie={category}"))).await).await;
        // The sync diagnosis lists Debrid values (read-only, keys masked).
        let html = without_diagnosis(&html);
        assert!(!html.contains("kategorie=integrationen"), "{html}");
        assert!(!html.contains(">Integrationen</a>"), "{html}");
        for gone in [
            "tmdb_settings",
            "debrid",
            "trakt_settings",
            "mdblist",
            "animeskip",
        ] {
            assert!(!html.contains(gone), "{category}: {gone}");
        }
        assert!(!html.contains(MOVED_HINT), "{html}");
        assert!(
            !html.contains(r#"href="/manage/tracking?profil=1" class="text-link"#),
            "{html}"
        );
    }
}

#[tokio::test]
async fn mobile_page_has_no_trakt_and_no_animeskip() {
    let Some(s) = setup("mobile_page_has_no_trakt_and_no_animeskip").await else {
        return;
    };
    s.profiles().await;
    s.blob("mobile", 1, Some(mobile_blob())).await;
    s.no_lists().await;

    let html = body_text(s.send(s.b.get(MOBILE)).await).await;
    assert!(!html.contains("kategorie=integrationen"), "{html}");
    assert!(!html.contains("kategorie=trakt"), "{html}");
    assert!(!html.contains(MOVED_HINT), "{html}");

    let html = body_text(
        s.send(s.b.get(&format!("{MOBILE}?kategorie=wiedergabe")))
            .await,
    )
    .await;
    assert!(!html.contains("animeskip"), "{html}");
    assert!(!html.contains("introdb"), "{html}");
    assert!(
        html.contains("f:player_settings.skip_intro_enabled"),
        "{html}"
    );
    assert!(!html.contains(MOVED_HINT), "{html}");
}

#[tokio::test]
async fn old_category_link_shows_first_category_with_hint() {
    let Some(s) = setup("old_category_link_shows_first_category_with_hint").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.blob("mobile", 1, Some(mobile_blob())).await;

    for (base, id, first, field) in [
        (
            TV,
            "integrationen",
            "darstellung",
            "f:theme_settings.selected_theme",
        ),
        (
            MOBILE,
            "integrationen",
            "layout",
            "f:theme_settings.amoled_enabled",
        ),
        (MOBILE, "trakt", "layout", "f:theme_settings.amoled_enabled"),
        (
            TV,
            "gibtesnicht",
            "darstellung",
            "f:theme_settings.selected_theme",
        ),
    ] {
        let response = s.send(s.b.get(&format!("{base}?kategorie={id}"))).await;
        assert_eq!(response.status(), StatusCode::OK, "{base} {id}");
        let html = body_text(response).await;
        assert!(html.contains(field), "{html}");
        assert!(
            html.contains(&format!(
                r#"kategorie={first}" class="settings-tab settings-tab-active""#
            )),
            "{html}"
        );
        assert!(!html.contains(MOVED_HINT), "{html}");
        // The form and the search stay on the first category, not the
        // hidden one.
        assert!(
            html.contains(&format!(
                r#"action="{base}?profil=1&#38;kategorie={first}""#
            )),
            "{html}"
        );
        assert!(
            html.contains(&format!(r#"name="kategorie" value="{first}""#)),
            "{html}"
        );
        assert!(!html.contains(&format!("&#38;kategorie={id}")), "{html}");
    }
}

#[tokio::test]
async fn search_does_not_find_moved_settings() {
    let Some(s) = setup("search_does_not_find_moved_settings").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.blob("mobile", 1, Some(mobile_blob())).await;
    s.no_lists().await;

    for base in [TV, MOBILE] {
        for q in ["tmdb", "mdblist", "debrid", "anime skip"] {
            let url = format!("{base}?q={}", q.replace(' ', "+"));
            let html = body_text(s.send(s.b.get(&url)).await).await;
            assert!(
                html.contains("Keine Einstellung passt zur Suche."),
                "{base} {q}: {html}"
            );
            assert!(!html.contains(r#"name="feld""#), "{base} {q}");
        }
    }
}

#[tokio::test]
async fn moved_settings_cannot_be_saved_here() {
    let Some(s) = setup("moved_settings_cannot_be_saved_here").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.blob("mobile", 1, Some(mobile_blob())).await;
    // Only the AMOLED change is written, not the moved settings.
    let mut expected = tv_blob();
    expected["features"]["theme_settings"]["amoled_mode"]["value"] = json!(true);
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": UPDATED
    }))
    .await;

    let mut form = appearance_form(UPDATED, true);
    for (name, value) in [
        ("feld", "tmdb_settings.tmdb_enabled"),
        ("f:tmdb_settings.tmdb_enabled", "1"),
        ("feld", "trakt_settings.library_source_mode"),
        ("f:trakt_settings.library_source_mode", "NUVIO"),
        ("feld", "debrid_settings.stream_max_results"),
        ("f:debrid_settings.stream_max_results", "abc"),
    ] {
        form.push((name, value.to_owned()));
    }
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    // Only moved settings: nothing to write.
    let response = s
        .send(s.b.post(
            MOBILE,
            &[
                ("stand", UPDATED),
                ("feld", "tmdb_settings.tmdb_enabled"),
                ("f:tmdb_settings.tmdb_enabled", "1"),
                ("feld", "player_settings.animeskip_enabled"),
                ("f:player_settings.animeskip_enabled", "1"),
                ("feld", "trakt_settings_payload.librarySourceMode"),
                ("f:trakt_settings_payload.librarySourceMode", "LOCAL"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pushes = s
        .gateway
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/rest/v1/rpc/sync_push_profile_settings_blob_guarded")
        .count();
    assert_eq!(pushes, 1);
}

// ---------------------------------------------------------------------------
// Suche
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_filters_fields_across_categories() {
    let Some(s) = setup("search_filters_fields_across_categories").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;

    let html = body_text(s.send(s.b.get(&format!("{TV}?q=Trailer"))).await).await;
    // Trailer settings of the other categories; the TMDB one is under
    // Services now.
    assert!(
        html.contains("f:trailer_settings.trailer_enabled"),
        "{html}"
    );
    assert!(
        !html.contains("f:tmdb_settings.tmdb_use_trailers"),
        "{html}"
    );
    assert!(!html.contains("f:theme_settings.amoled_mode"), "{html}");
    assert!(html.contains(r#"value="Trailer""#), "{html}");

    let html = body_text(s.send(s.b.get(&format!("{TV}?q=gibtesnicht"))).await).await;
    assert!(
        html.contains("Keine Einstellung passt zur Suche."),
        "{html}"
    );
}

/// Live search (htmx swaps results, tabs and header buttons; Enter still
/// submits the form), the unsaved-changes badge and bar, and "An"/"Aus"
/// next to the switches.
#[tokio::test]
async fn search_is_live_and_unsaved_changes_are_marked() {
    let Some(s) = setup("search_is_live_and_unsaved_changes_are_marked").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;

    let html = body_text(s.send(s.b.get(&format!("{TV}?kategorie=wiedergabe"))).await).await;
    let search = &html[html.find(r#"role="search""#).unwrap()..];
    let search = &search[..search.find("</form>").unwrap()];
    assert!(!search.contains("<button"), "{search}");
    assert!(!html.contains(">Suchen<"), "{html}");
    // Short placeholder, the full text stays the label.
    assert!(search.contains(r#"placeholder="Suchen…""#), "{search}");
    assert!(
        search.contains(
            r#"<label for="settings-q" class="sr-only">TV-Einstellungen durchsuchen</label>"#
        ),
        "{search}"
    );
    assert!(
        html.contains("Erst speichern oder zurücksetzen, dann suchen."),
        "{html}"
    );
    // No snapshots (CSRF token, form state) in the htmx history cache.
    assert!(html.contains(r#""historyCacheSize": 0"#), "{html}");
    for attr in [
        r#"data-settings-search"#,
        r##"hx-trigger="submit, input changed delay:200ms from:#settings-q""##,
        r##"hx-select="#settings-results""##,
        r##"hx-target="#settings-results""##,
        r##"hx-select-oob="#settings-actions,#settings-tabs""##,
        r#"hx-push-url="true""#,
        r#"name="kategorie" value="wiedergabe""#,
    ] {
        assert!(search.contains(attr), "{attr}: {search}");
    }
    for id in [
        r#"id="settings-results""#,
        r#"id="settings-actions""#,
        r#"id="settings-tabs""#,
    ] {
        assert!(html.contains(id), "{id}");
    }
    assert!(!html.contains("data-unsaved-badge"), "{html}");
    let bar = &html[html.find("data-unsaved-bar").unwrap()..];
    assert!(bar.contains("Ungespeicherte Einstellungen"), "{bar}");
    assert!(
        bar.contains(r#"data-one="1 Änderung" data-many="{n} Änderungen""#),
        "{bar}"
    );
    assert!(bar.contains(">Zurücksetzen</button>"), "{bar}");
    assert!(
        bar.contains(r#"<button type="submit" form="settings-form" class="btn-primary unsaved-bar-save">Änderungen speichern</button>"#),
        "{bar}"
    );
    assert!(html.contains("/settings-form.js?v="), "{html}");
    assert!(
        html.contains(r#"<span class="switch-state switch-state-on" aria-hidden="true">An</span><span class="switch-state switch-state-off" aria-hidden="true">Aus</span><input type="checkbox" class="switch""#),
        "{html}"
    );

    // Clearing the search goes back to the category it started from.
    let html = body_text(
        s.send(s.b.get(&format!("{TV}?kategorie=wiedergabe&q=")))
            .await,
    )
    .await;
    assert!(
        html.contains(r#"kategorie=wiedergabe" class="settings-tab settings-tab-active""#),
        "{html}"
    );
    // "Suche beenden" keeps the category too.
    let html = body_text(
        s.send(s.b.get(&format!("{TV}?kategorie=wiedergabe&q=Trailer")))
            .await,
    )
    .await;
    assert!(
        html.contains(&format!(
            r#"href="{TV}?profil=1&kategorie=wiedergabe" class="text-link underline">Suche beenden"#
        )),
        "{html}"
    );
    // Nothing found: no form, so no badge and no bar.
    let html = body_text(s.send(s.b.get(&format!("{TV}?q=gibtesnicht"))).await).await;
    assert!(!html.contains("data-unsaved-badge"), "{html}");
    assert!(!html.contains("data-unsaved-bar"), "{html}");
}

// ---------------------------------------------------------------------------
// Speichern
// ---------------------------------------------------------------------------

/// A dependent setting (`visible_when`) whose condition does not hold is
/// part of the form, hidden; the browser submits it as rendered, and that
/// changes nothing: only what the user changed is written.
#[tokio::test]
async fn hidden_dependent_setting_is_submitted_but_changes_nothing() {
    let Some(s) = setup("hidden_dependent_setting_is_submitted_but_changes_nothing").await else {
        return;
    };
    s.profiles().await;
    // AMOLED off, but "Reinschwarze Flächen" stored as on.
    let mut blob = tv_blob();
    blob["features"]["theme_settings"]["amoled_surfaces_mode"] =
        json!({"type": "boolean", "value": true});
    s.blob("tv", 1, Some(blob.clone())).await;
    let mut expected = blob;
    expected["features"]["player_settings"]["subtitle_size"]["value"] = json!(130);
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": UPDATED
    }))
    .await;

    let html = body_text(
        s.send(s.b.get(&format!("{TV}?kategorie=darstellung")))
            .await,
    )
    .await;
    let surfaces = common::row_of(&html, "theme_settings.amoled_surfaces_mode");
    assert!(surfaces.contains(" hidden>"), "{surfaces}");
    assert!(
        html.contains(r#"name="f:theme_settings.amoled_surfaces_mode" value="1" checked"#),
        "{html}"
    );
    let form = common::browser_form(&html);
    assert!(
        form.contains(&(
            "f:theme_settings.amoled_surfaces_mode".to_owned(),
            "1".to_owned()
        )),
        "{form:?}"
    );
    // Submitted unchanged: nothing to save, no push.
    let fields: Vec<(&str, &str)> = form
        .iter()
        .filter(|(k, _)| k != "csrf")
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let response = s
        .send(s.b.post(&format!("{TV}?profil=1&kategorie=darstellung"), &fields))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(!location(&response).contains("gespeichert"));

    // Wiedergabe: the threshold in minutes is hidden (mode: percentage) and
    // stored outside its range; submitted as rendered it is neither refused
    // nor changed, only the subtitle size is written.
    s.no_lists().await;
    let html = body_text(s.send(s.b.get(&format!("{TV}?kategorie=wiedergabe"))).await).await;
    let minutes = common::row_of(
        &html,
        "player_settings.next_episode_threshold_minutes_before_end_v2",
    );
    assert!(minutes.contains(" hidden>"), "{minutes}");
    assert!(
        minutes.contains("&#34;op&#34;:&#34;eq&#34;,&#34;value&#34;:&#34;MINUTES_BEFORE_END&#34;"),
        "{minutes}"
    );
    let mut form = common::browser_form(&html);
    for (k, v) in &mut form {
        if k == "f:player_settings.subtitle_size" {
            *v = "130".to_owned();
        }
    }
    let fields: Vec<(&str, &str)> = form
        .iter()
        .filter(|(k, _)| k != "csrf")
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert!(
        fields.contains(&(
            "feld",
            "player_settings.next_episode_threshold_minutes_before_end_v2"
        )),
        "{fields:?}"
    );
    let response = s
        .send(s.b.post(&format!("{TV}?profil=1&kategorie=wiedergabe"), &fields))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/tv-einstellungen?profil=1&kategorie=wiedergabe&gespeichert=1"
    );
}

/// A refused input in a setting the user then hid (minutes "abc", then the
/// mode back to percentage) stays in sight with its message: it blocks
/// saving and must be correctable.
#[tokio::test]
async fn refused_input_in_a_hidden_setting_stays_shown() {
    let Some(s) = setup("refused_input_in_a_hidden_setting_stays_shown").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob();
    blob["features"]["player_settings"]["next_episode_threshold_mode"] =
        json!({"type": "string", "value": "MINUTES_BEFORE_END"});
    s.blob("tv", 1, Some(blob)).await;
    s.no_lists().await;
    s.forbid_push().await;

    let html = body_text(s.send(s.b.get(&format!("{TV}?kategorie=wiedergabe"))).await).await;
    let minutes = "player_settings.next_episode_threshold_minutes_before_end_v2";
    let row = common::row_of(&html, minutes);
    assert!(!row.contains(" hidden>"), "{row}");
    let mut form = common::browser_form(&html);
    for (k, v) in &mut form {
        if k == &format!("f:{minutes}") {
            *v = "abc".to_owned();
        }
        if k == "f:player_settings.next_episode_threshold_mode" {
            *v = "PERCENTAGE".to_owned();
        }
    }
    let fields: Vec<(&str, &str)> = form
        .iter()
        .filter(|(k, _)| k != "csrf")
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let response = s
        .send(s.b.post(&format!("{TV}?profil=1&kategorie=wiedergabe"), &fields))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    let row = common::row_of(&html, minutes);
    assert!(row.contains("setting-row-error"), "{row}");
    assert!(!row.contains(" hidden>"), "{row}");
    // Not hidden by the script either.
    assert!(!row.contains("data-show-if"), "{row}");
    assert!(
        html.contains(r#"value="abc" autocomplete="off" aria-invalid="true""#),
        "{html}"
    );
    // The percentage, now chosen, is shown as usual.
    let percent = common::row_of(&html, "player_settings.next_episode_threshold_percent_v2");
    assert!(!percent.contains(" hidden>"), "{percent}");
}

/// A search that finds only hidden settings finds nothing.
#[tokio::test]
async fn search_finding_only_hidden_settings_finds_nothing() {
    let Some(s) = setup("search_finding_only_hidden_settings_finds_nothing").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;

    let html = body_text(s.send(s.b.get(&format!("{TV}?q=Kantenabdeckung"))).await).await;
    assert!(
        html.contains("Keine Einstellung passt zur Suche."),
        "{html}"
    );
    // Found together with AMOLED, the dependent setting is in the form and
    // follows it live.
    let html = body_text(s.send(s.b.get(&format!("{TV}?q=reinschwarz"))).await).await;
    assert!(html.contains("f:theme_settings.amoled_mode"), "{html}");
    let surfaces = common::row_of(&html, "theme_settings.amoled_surfaces_mode");
    assert!(surfaces.contains("data-show-if"), "{surfaces}");
    assert!(surfaces.contains(" hidden>"), "{surfaces}");
}

#[tokio::test]
async fn save_sends_the_whole_snapshot_with_only_the_change() {
    let Some(s) = setup("save_sends_the_whole_snapshot_with_only_the_change").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    let mut expected = tv_blob();
    expected["features"]["theme_settings"]["amoled_mode"]["value"] = json!(true);
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": UPDATED
    }))
    .await;

    let form = appearance_form(UPDATED, true);
    let response = s
        .send(s.b.post(
            &format!("{TV}?profil=1&kategorie=darstellung"),
            &pairs(&form),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/tv-einstellungen?profil=1&kategorie=darstellung&gespeichert=1"
    );
}

#[tokio::test]
async fn unknown_values_are_kept_unless_changed() {
    let Some(s) = setup("unknown_values_are_kept_unless_changed").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob();
    blob["features"]["theme_settings"]["selected_theme"]["value"] = json!("NEON");
    s.blob("tv", 1, Some(blob.clone())).await;
    let mut expected = blob;
    expected["features"]["theme_settings"]["amoled_mode"]["value"] = json!(true);
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": UPDATED
    }))
    .await;

    let mut form = appearance_form(UPDATED, true);
    form[2].1 = "NEON".to_owned();
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn mobile_save_changes_one_payload_key() {
    let Some(s) = setup("mobile_save_changes_one_payload_key").await else {
        return;
    };
    s.profiles().await;
    s.blob("mobile", 1, Some(mobile_blob())).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_push_profile_settings_blob_guarded"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(UPDATED)))
        .mount(&s.gateway)
        .await;

    let response = s
        .send(s.b.post(
            &format!("{MOBILE}?kategorie=layout"),
            &[
                ("stand", UPDATED),
                ("feld", "poster_card_style_settings_payload.cornerRadiusDp"),
                ("f:poster_card_style_settings_payload.cornerRadiusDp", "16"),
                ("feld", "theme_settings.amoled_enabled"),
                ("f:theme_settings.amoled_enabled", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let pushes: Vec<Value> = s
        .gateway
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/rest/v1/rpc/sync_push_profile_settings_blob_guarded")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0]["p_platform"], "mobile");
    let pushed = &pushes[0]["p_settings_json"];
    assert_eq!(pushed["version"], 4);
    assert_eq!(
        pushed["features"]["theme_settings"],
        mobile_blob()["features"]["theme_settings"]
    );
    assert_eq!(
        pushed["features"]["notifications_settings"],
        json!({"episode_release_alerts_enabled": false})
    );
    assert_eq!(pushed["features"]["custom_poster_url_pattern"], "");
    let payload: Value = serde_json::from_str(
        pushed["features"]["poster_card_style_settings_payload"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(payload["cornerRadiusDp"], 16);
    assert_eq!(payload["widthDp"], 126);
    assert_eq!(payload["futurePosterKey"], "bleibt");
}

#[tokio::test]
async fn first_save_without_snapshot_expects_none() {
    let Some(s) = setup("first_save_without_snapshot_expects_none").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, None).await;
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": {
            "version": 1,
            "features": {"theme_settings": {"amoled_mode": {"type": "boolean", "value": true}}}
        },
        "p_platform": "tv",
        "p_expected_updated_at": null
    }))
    .await;

    let mut form = appearance_form("", true);
    form[2].1 = "WHITE".to_owned();
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn nothing_changed_pushes_nothing() {
    let Some(s) = setup("nothing_changed_pushes_nothing").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.forbid_push().await;

    let form = appearance_form(UPDATED, false);
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn out_of_range_values_are_refused_and_kept() {
    let Some(s) = setup("out_of_range_values_are_refused_and_kept").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.forbid_push().await;
    Mock::given(method("GET"))
        .and(path("/rest/v1/addons"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&s.gateway)
        .await;
    s.forbid_plugins().await;

    let response = s
        .send(s.b.post(
            &format!("{TV}?kategorie=wiedergabe"),
            &[
                ("stand", UPDATED),
                ("feld", "player_settings.subtitle_size"),
                ("f:player_settings.subtitle_size", "300"),
                ("feld", "player_settings.subtitle_vertical_offset"),
                ("f:player_settings.subtitle_vertical_offset", "zehn"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(
        html.contains("Bitte die markierten Einstellungen prüfen."),
        "{html}"
    );
    assert!(
        html.contains("Erlaubt sind Werte von 50 bis 200."),
        "{html}"
    );
    assert!(html.contains("Bitte eine ganze Zahl angeben."), "{html}");
    assert!(
        html.contains(r#"name="f:player_settings.subtitle_size" value="300""#),
        "{html}"
    );
    assert!(
        html.contains(r#"name="f:player_settings.subtitle_vertical_offset" value="zehn""#),
        "{html}"
    );
}

#[tokio::test]
async fn repeated_conflict_keeps_the_edits() {
    let Some(s) = setup("repeated_conflict_keeps_the_edits").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    // An app saves again before every try: three tries, then the message.
    s.conflicting_pushes(3).await;

    let form = appearance_form_with_originals(UPDATED, true);
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(
        html.contains("Inzwischen geändert, bitte neu laden."),
        "{html}"
    );
    assert!(
        html.contains(r#"name="f:theme_settings.amoled_mode" value="1" checked"#),
        "{html}"
    );
    assert!(
        !html.contains("Settings changed on another device"),
        "{html}"
    );
    assert!(!html.contains("Gespeichert."), "{html}");
    // The refused values are still unsaved: the script counts them.
    assert!(
        html.contains(r#"class="settings-form" data-unsaved-initial="1">"#),
        "{html}"
    );
    assert!(html.contains("data-unsaved-reset data-reload="), "{html}");
    assert_saving_only_through_the_bar(&html);
    // Read for the page, then again after each refused try but the last.
    assert_eq!(s.pulls().await, 3);
    s.gateway.verify().await;
}

#[tokio::test]
async fn conflict_without_originals_is_not_resolved() {
    let Some(s) = setup("conflict_without_originals_is_not_resolved").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    // Without the values the form showed the user's changes are unknown:
    // no second try.
    s.conflicting_pushes(1).await;

    let form = appearance_form(UPDATED, true);
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(
        html.contains("Inzwischen geändert, bitte neu laden."),
        "{html}"
    );
    s.gateway.verify().await;
}

/// Review Focus 5: an app changed the theme while the page was open, the
/// user switched AMOLED on: AMOLED is saved, the app's theme stays, no
/// error.
#[tokio::test]
async fn app_change_is_kept_when_the_user_saves_a_stale_form() {
    let Some(s) = setup("app_change_is_kept_when_the_user_saves_a_stale_form").await else {
        return;
    };
    s.profiles().await;
    let mut fresh = tv_blob();
    fresh["features"]["theme_settings"]["selected_theme"]["value"] = json!("ROSE");
    s.blob("tv", 1, Some(fresh.clone())).await;
    let mut expected = fresh;
    expected["features"]["theme_settings"]["amoled_mode"]["value"] = json!(true);
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": UPDATED
    }))
    .await;

    let form = appearance_form_with_originals("2026-11-20T10:00:00+00:00", true);
    let response = s
        .send(s.b.post(
            &format!("{TV}?profil=1&kategorie=darstellung"),
            &pairs(&form),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let to = location(&response).to_owned();
    assert_eq!(
        to,
        "/manage/tv-einstellungen?profil=1&kategorie=darstellung&gespeichert=1&beibehalten=1"
    );
    s.gateway.verify().await;

    let html = body_text(s.send(s.b.get(&to)).await).await;
    assert!(
        html.contains("Gespeichert. Zwischenzeitliche Änderungen aus der App wurden beibehalten."),
        "{html}"
    );
    assert!(!html.contains("Inzwischen geändert"), "{html}");
}

#[tokio::test]
async fn refused_push_is_tried_again_on_the_new_state() {
    let Some(s) = setup("refused_push_is_tried_again_on_the_new_state").await else {
        return;
    };
    const NEWER: &str = "2026-11-28T09:00:00+00:00";
    s.profiles().await;
    // The page reads the state the form was rendered from; the app saves
    // ROSE before the push arrives.
    s.blob_once(tv_blob(), UPDATED).await;
    let mut fresh = tv_blob();
    fresh["features"]["theme_settings"]["selected_theme"]["value"] = json!("ROSE");
    s.blob_once(fresh.clone(), NEWER).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_push_profile_settings_blob_guarded"))
        .and(body_partial_json(json!({"p_expected_updated_at": UPDATED})))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({"code": "PT409"})))
        .expect(1)
        .mount(&s.gateway)
        .await;
    let mut expected = fresh;
    expected["features"]["theme_settings"]["amoled_mode"]["value"] = json!(true);
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": NEWER
    }))
    .await;

    let form = appearance_form_with_originals(UPDATED, true);
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(
        location(&response).ends_with("&gespeichert=1&beibehalten=1"),
        "{}",
        location(&response)
    );
    s.gateway.verify().await;
}

#[tokio::test]
async fn stale_form_is_refused_without_push() {
    let Some(s) = setup("stale_form_is_refused_without_push").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.forbid_push().await;

    let form = appearance_form("2026-11-20T10:00:00+00:00", true);
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    // Without the values the form was rendered with (`o:`), the user's
    // changes cannot be told from old values of settings the app changed:
    // nothing is saved on the new state, and saving these inputs again must
    // conflict again, so the old state stays in the form.
    assert!(
        html.contains(r#"name="stand" value="2026-11-20T10:00:00+00:00""#),
        "{html}"
    );
    assert!(
        html.contains("Inzwischen geändert, bitte neu laden."),
        "{html}"
    );
    assert!(
        html.contains(r#"name="f:theme_settings.amoled_mode" value="1" checked"#),
        "{html}"
    );
}

#[tokio::test]
async fn invalid_profile_and_unknown_fields() {
    let Some(s) = setup("invalid_profile_and_unknown_fields").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.forbid_push().await;

    let response = s.send(s.b.get(&format!("{TV}?profil=9"))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Paths outside the schema and access keys are never written.
    let response = s
        .send(s.b.post(
            TV,
            &[
                ("stand", UPDATED),
                ("feld", "unknown_feature.x"),
                ("f:unknown_feature.x", "9"),
                ("feld", "debrid_settings.torbox_api_key"),
                ("f:debrid_settings.torbox_api_key", "neu"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn gateway_failures_are_not_echoed() {
    let Some(s) = setup("gateway_failures_are_not_echoed").await else {
        return;
    };
    s.profiles().await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profile_settings_blob"))
        .respond_with(ResponseTemplate::new(500).set_body_string("interner Fehler xyz"))
        .mount(&s.gateway)
        .await;

    let response = s.send(s.b.get(TV)).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let html = body_text(response).await;
    assert!(!html.contains("interner Fehler xyz"), "{html}");
    assert!(html.contains("nicht erreichbar"), "{html}");
}

// ---------------------------------------------------------------------------
// Zugangsschlüssel (R42)
// ---------------------------------------------------------------------------

const PUSH_CREDENTIALS: &str = "sync_push_provider_credentials";
const DELETE_CREDENTIALS: &str = "sync_delete_provider_credentials";
const SEED_CREDENTIALS: &str = "sync_seed_provider_credentials";
const PUSH_BLOB: &str = "sync_push_profile_settings_blob_guarded";

/// Keys are set under Services: a submitted key (even one for a provider
/// the page once offered) is ignored here.
#[tokio::test]
async fn credentials_cannot_be_set_here() {
    let Some(s) = setup("credentials_cannot_be_set_here").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.blob("mobile", 1, Some(mobile_blob())).await;
    s.credentials(json!([])).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(PUSH_BLOB).await;
    s.forbid_rpc(DELETE_CREDENTIALS).await;

    let response = s
        .send(s.b.post(
            &format!("{TV}?kategorie=integrationen"),
            &[
                ("stand", UPDATED),
                ("feld", "debrid_settings.premiumize_api_key"),
                ("k:debrid_settings.premiumize_api_key", "pm-neu-1"),
                ("feld", "mdblist_settings.mdblist_api_key"),
                ("k:mdblist_settings.mdblist_api_key", "md-neu-1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = s
        .send(s.b.post(
            MOBILE,
            &[
                ("stand", UPDATED),
                ("feld", "tmdb_settings.tmdb_api_key"),
                ("k:tmdb_settings.tmdb_api_key", "tmdb-neu-1"),
                ("feld", "player_settings.introdb_api_key"),
                ("k:player_settings.introdb_api_key", "intro-neu-1"),
                ("feld", "player_settings.animeskip_client_id"),
                ("k:player_settings.animeskip_client_id", "as-neu-1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn empty_credential_inputs_change_nothing() {
    let Some(s) = setup("empty_credential_inputs_change_nothing").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob_with_key())).await;
    s.credentials(json!([])).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(DELETE_CREDENTIALS).await;
    s.forbid_rpc(SEED_CREDENTIALS).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            TV,
            &[
                ("stand", UPDATED),
                ("feld", "debrid_settings.torbox_api_key"),
                ("k:debrid_settings.torbox_api_key", ""),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn credentials_cannot_be_removed_here() {
    let Some(s) = setup("credentials_cannot_be_removed_here").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.credentials(json!([
        {"provider": "mdblist", "credential_json": {"api_key": "md-geheim-9"}}
    ]))
    .await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(DELETE_CREDENTIALS).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.b.post(
            TV,
            &[
                ("stand", UPDATED),
                ("feld", "mdblist_settings.mdblist_api_key"),
                ("k:mdblist_settings.mdblist_api_key", ""),
                ("entfernen", "mdblist_settings.mdblist_api_key"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn saving_moves_mirrored_keys_out_of_the_snapshot() {
    let Some(s) = setup("saving_moves_mirrored_keys_out_of_the_snapshot").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob_with_key())).await;
    s.credentials(json!([])).await;
    // Like the dashboard: first the key becomes a credential row (seeding
    // only adds missing rows), then the snapshot is written without it.
    s.expect_rpc(
        SEED_CREDENTIALS,
        json!({
            "p_profile_id": 1,
            "p_credentials": [
                {"provider": "debrid:torbox", "credential_json": {"api_key": "tb-geheim-123"}}
            ],
            "p_origin_client_id": "tivio"
        }),
        1,
    )
    .await;
    let mut expected = tv_blob();
    expected["features"]["theme_settings"]["amoled_mode"]["value"] = json!(true);
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": UPDATED
    }))
    .await;

    let form = appearance_form(UPDATED, true);
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn submitted_credentials_are_not_echoed() {
    let Some(s) = setup("submitted_credentials_are_not_echoed").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    s.credentials(json!([])).await;
    s.no_lists().await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(PUSH_BLOB).await;

    // A refused setting shows the form again; the key is not in it.
    let response = s
        .send(s.b.post(
            &format!("{TV}?kategorie=wiedergabe"),
            &[
                ("stand", UPDATED),
                ("feld", "player_settings.subtitle_size"),
                ("f:player_settings.subtitle_size", "300"),
                ("feld", "debrid_settings.premiumize_api_key"),
                ("k:debrid_settings.premiumize_api_key", "geheim\u{7}wert"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(
        html.contains("Erlaubt sind Werte von 50 bis 200."),
        "{html}"
    );
    assert!(!html.contains("geheim"), "{html}");
    assert!(!html.contains("Steuerzeichen"), "{html}");
}

// ---------------------------------------------------------------------------
// Fix-Runde 1: Konflikt übernehmen, Typen, Leerraum, Dezimalkomma
// ---------------------------------------------------------------------------

#[tokio::test]
async fn conflict_offers_to_reapply_and_carries_the_originals() {
    let Some(s) = setup("conflict_offers_to_reapply_and_carries_the_originals").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    // Offered only when saving on the new state failed three times.
    s.conflicting_pushes(3).await;

    let html = body_text(s.send(s.b.get(TV)).await).await;
    assert!(
        html.contains(r#"name="o:theme_settings.selected_theme" value="OCEAN""#),
        "{html}"
    );

    let form = appearance_form_with_originals("2026-11-20T10:00:00+00:00", true);
    let html = body_text(s.send(s.b.post(TV, &pairs(&form))).await).await;
    assert!(
        html.contains(r#"name="aktion" value="uebernehmen""#),
        "{html}"
    );
    assert!(
        html.contains("Meine Änderungen auf den neuen Stand anwenden"),
        "{html}"
    );
    // The originals of the first form stay (not the new state).
    assert!(
        html.contains(r#"name="o:theme_settings.amoled_mode" value="""#),
        "{html}"
    );
    s.gateway.verify().await;
}

#[tokio::test]
async fn reapply_puts_only_the_users_changes_on_the_new_state() {
    let Some(s) = setup("reapply_puts_only_the_users_changes_on_the_new_state").await else {
        return;
    };
    s.profiles().await;
    // An app changed the theme to ROSE in the meantime.
    let mut fresh = tv_blob();
    fresh["features"]["theme_settings"]["selected_theme"]["value"] = json!("ROSE");
    s.blob("tv", 1, Some(fresh)).await;
    s.forbid_push().await;

    // The user saw OCEAN and only switched AMOLED on.
    let mut form = appearance_form("2026-11-20T10:00:00+00:00", true);
    form.push(("o:theme_settings.selected_theme", "OCEAN".to_owned()));
    form.push(("o:theme_settings.amoled_mode", String::new()));
    form.push(("o:theme_settings.selected_font", "INTER".to_owned()));
    form.push(("o:theme_settings.settings_ui_style", "CLASSIC".to_owned()));
    form.push(("aktion", "uebernehmen".to_owned()));
    let response = s.send(s.b.post(TV, &pairs(&form))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Bitte prüfen und speichern."), "{html}");
    assert!(
        html.contains(r#"name="stand" value="2026-11-27T19:17:38.512345+00:00""#),
        "{html}"
    );
    assert!(
        html.contains(r#"name="f:theme_settings.selected_theme" value="ROSE" checked"#),
        "{html}"
    );
    assert!(
        html.contains(r#"name="f:theme_settings.amoled_mode" value="1" checked"#),
        "{html}"
    );
}

#[tokio::test]
async fn typed_writes_keep_the_stored_type() {
    let Some(s) = setup("typed_writes_keep_the_stored_type").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob();
    blob["features"]["player_settings"]["subtitle_size"] = json!({"type": "long", "value": 120});
    s.blob("tv", 1, Some(blob.clone())).await;
    s.no_lists().await;
    let mut expected = blob;
    expected["features"]["player_settings"]["subtitle_size"] =
        json!({"type": "long", "value": 130});
    s.expect_push(json!({
        "p_profile_id": 1,
        "p_settings_json": expected,
        "p_platform": "tv",
        "p_expected_updated_at": UPDATED
    }))
    .await;

    let response = s
        .send(s.b.post(
            TV,
            &[
                ("stand", UPDATED),
                ("feld", "player_settings.subtitle_size"),
                ("f:player_settings.subtitle_size", "130"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn floats_use_the_decimal_comma_and_round_trip() {
    let Some(s) = setup("floats_use_the_decimal_comma_and_round_trip").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob();
    blob["features"]["player_settings"]["next_episode_threshold_percent_v2"] =
        json!({"type": "float", "value": 97.5});
    s.blob("tv", 1, Some(blob)).await;
    s.no_lists().await;
    s.forbid_push().await;

    let html = body_text(s.send(s.b.get(&format!("{TV}?kategorie=wiedergabe"))).await).await;
    assert!(
        html.contains(r#"name="f:player_settings.next_episode_threshold_percent_v2" value="97,5""#),
        "{html}"
    );
    assert!(html.contains("Von 97 bis 100"), "{html}");

    let response = s
        .send(s.b.post(
            TV,
            &[
                ("stand", UPDATED),
                ("feld", "player_settings.next_episode_threshold_percent_v2"),
                (
                    "f:player_settings.next_episode_threshold_percent_v2",
                    "97,5",
                ),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn whitespace_normalised_by_browsers_is_no_change() {
    let Some(s) = setup("whitespace_normalised_by_browsers_is_no_change").await else {
        return;
    };
    s.profiles().await;
    let mut blob = tv_blob();
    blob["features"]["player_settings"]["stream_auto_play_mode"]["value"] = json!("REGEX_MATCH");
    blob["features"]["player_settings"]["stream_auto_play_regex"] =
        json!({"type": "string", "value": "4K\n"});
    blob["features"]["stream_badge_settings"] =
        json!({"stream_badge_rules": {"type": "string", "value": "\n[]"}});
    s.blob("tv", 1, Some(blob)).await;
    s.no_lists().await;
    s.forbid_push().await;

    // The textarea keeps a leading line break (a newline right after the tag).
    let html = body_text(s.send(s.b.get(&format!("{TV}?kategorie=layout"))).await).await;
    assert!(html.contains(">\n\n[]</textarea>"), "{html}");

    // A single-line input drops line breaks; that is no change.
    let response = s
        .send(s.b.post(
            TV,
            &[
                ("stand", UPDATED),
                ("feld", "player_settings.stream_auto_play_regex"),
                ("f:player_settings.stream_auto_play_regex", "4K"),
                ("feld", "stream_badge_settings.stream_badge_rules"),
                ("f:stream_badge_settings.stream_badge_rules", "\r\n[]"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

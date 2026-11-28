//! TV and mobile settings (Nuvio dashboard sections "TV Settings" and
//! "Mobile Settings"): the profile's settings snapshot through
//! `sync_pull_profile_settings_blob` / `sync_push_profile_settings_blob_guarded`
//! with the signed-in user's own access token. wiremock plays Kong and checks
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
use wiremock::matchers::{body_json, header as has_header, method, path, query_param};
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
    kong: MockServer,
    user: UserId,
    b: Browser,
}

async fn setup(test: &str) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let kong = MockServer::start().await;
    let gotrue = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.kong_url = kong.uri();
    let state = tivio::AppState::new(config, common::pool(&db_url).await);
    let (user, _) = common::create_user(&db_url).await;
    Some(Setup {
        app: tivio::app(state, web::routes()),
        kong,
        user,
        b: browser(user),
    })
}

/// A TV snapshot as the Android TV app stores it, with settings Tivio does
/// not know (an unknown key in a known feature, an unknown feature) and an
/// access key that must never be shown.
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
                "torbox_api_key": {"type": "string", "value": "tb-geheim-123"}
            },
            "unknown_feature": {"x": {"type": "int", "value": 5}}
        }
    })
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
            .mount(&self.kong)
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
            .mount(&self.kong)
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
            .mount(&self.kong)
            .await;
    }

    async fn forbid_push(&self) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_push_profile_settings_blob_guarded"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&self.kong)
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

fn pairs<'a>(fields: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    fields.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

// ---------------------------------------------------------------------------
// Anzeige
// ---------------------------------------------------------------------------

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
        ("integrationen", "Integrationen"),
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
    // Only while AMOLED is on (as on the dashboard).
    assert!(
        !html.contains("theme_settings.amoled_surfaces_mode"),
        "{html}"
    );
    assert!(html.contains(r#"name="stand" value="2026-11-27T19:17:38.512345+00:00""#));
    assert!(
        html.contains("Neu laden") && html.contains("Verwerfen"),
        "{html}"
    );
    assert!(html.contains(">Speichern<"), "{html}");
    assert!(
        html.contains(r#"href="/manage/tv-einstellungen?profil=2""#),
        "{html}"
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
        "integrationen",
        "trakt",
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

#[tokio::test]
async fn access_keys_are_never_shown() {
    let Some(s) = setup("access_keys_are_never_shown").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;

    let html = body_text(
        s.send(s.b.get(&format!("{TV}?kategorie=integrationen")))
            .await,
    )
    .await;
    assert!(html.contains("Torbox"), "{html}");
    assert!(html.contains("Gespeichert"), "{html}");
    assert!(!html.contains("tb-geheim-123"), "{html}");
    assert!(
        !html.contains(r#"name="f:debrid_settings.torbox_api_key""#),
        "{html}"
    );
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
        .mount(&s.kong)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/v1/plugins"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&s.kong)
        .await;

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
    // Layout and Integrationen both have trailer settings.
    assert!(
        html.contains("f:trailer_settings.trailer_enabled"),
        "{html}"
    );
    assert!(html.contains("f:tmdb_settings.tmdb_use_trailers"), "{html}");
    assert!(!html.contains("f:theme_settings.amoled_mode"), "{html}");
    assert!(html.contains(r#"value="Trailer""#), "{html}");

    let html = body_text(s.send(s.b.get(&format!("{TV}?q=gibtesnicht"))).await).await;
    assert!(
        html.contains("Keine Einstellung passt zur Suche."),
        "{html}"
    );
}

// ---------------------------------------------------------------------------
// Speichern
// ---------------------------------------------------------------------------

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
        .mount(&s.kong)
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
        .kong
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
        .mount(&s.kong)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/v1/plugins"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&s.kong)
        .await;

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
async fn conflict_keeps_the_edits() {
    let Some(s) = setup("conflict_keeps_the_edits").await else {
        return;
    };
    s.profiles().await;
    s.blob("tv", 1, Some(tv_blob())).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_push_profile_settings_blob_guarded"))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({
            "code": "PT409",
            "message": "Settings changed on another device. Reload and try again."
        })))
        .expect(1)
        .mount(&s.kong)
        .await;

    let form = appearance_form(UPDATED, true);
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
    // Saving these inputs again must conflict again (they may hold old
    // values of settings the app changed): the old state stays in the form.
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
async fn kong_failures_are_not_echoed() {
    let Some(s) = setup("kong_failures_are_not_echoed").await else {
        return;
    };
    s.profiles().await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profile_settings_blob"))
        .respond_with(ResponseTemplate::new(500).set_body_string("interner Fehler xyz"))
        .mount(&s.kong)
        .await;

    let response = s.send(s.b.get(TV)).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let html = body_text(response).await;
    assert!(!html.contains("interner Fehler xyz"), "{html}");
    assert!(html.contains("nicht erreichbar"), "{html}");
}

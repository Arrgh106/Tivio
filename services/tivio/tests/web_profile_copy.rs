//! "Einstellungen kopieren" on the profile page. wiremock plays the gateway
//! with the settings snapshots and credential rows of both profiles and
//! checks the exact writes; the profiles themselves are in the test
//! database.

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

const PROFILES: &str = "/manage/profile";
const COPY: &str = "/manage/profile/2/kopieren";
const TARGET_TV_STAND: &str = "2026-12-01T10:00:00.000001+00:00";
const PUSH_BLOB: &str = "sync_push_profile_settings_blob_guarded";
const PUSH_CREDENTIALS: &str = "sync_push_provider_credentials";
const SEED_CREDENTIALS: &str = "sync_seed_provider_credentials";

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> String {
    response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned()
}

struct Setup {
    app: Router,
    gateway: MockServer,
    gotrue: MockServer,
    cookie: String,
    csrf: String,
    token: String,
}

async fn setup(test: &str, names: &[(i32, &str)]) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let gateway = MockServer::start().await;
    let gotrue = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let (user, _) = common::create_user(&db_url).await;
    for (index, name) in names {
        insert_profile(&state.db, user, *index, name).await;
    }
    let token = common::access_token(user, 3600);
    let session = SessionData::new(Tokens {
        access_token: token.clone(),
        refresh_token: "rt".to_owned(),
        expires_at: 0,
    });
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &session);
    Some(Setup {
        app: tivio::app(state, web::routes()),
        gateway,
        gotrue,
        cookie: set_cookie.split(';').next().unwrap().to_owned(),
        csrf: session::csrf_token(&common::SECRET_KEY, &session.session_id),
        token,
    })
}

async fn insert_profile(pool: &sqlx::PgPool, user: UserId, index: i32, name: &str) {
    sqlx::query(
        "INSERT INTO public.profiles (user_id, profile_index, profile_id, name)
         VALUES ($1, $2, $2, $3)",
    )
    .bind(user)
    .bind(index)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
}

/// The usual account: Niklas (profile 1) and Lea (profile 2).
async fn family(test: &str) -> Option<Setup> {
    setup(test, &[(1, "Niklas"), (2, "Lea")]).await
}

/// A TV snapshot with a setting and an MDBList key an older app mirrors.
fn source_tv() -> Value {
    json!({
        "version": 1,
        "features": {
            "theme_settings": {"amoled_mode": {"type": "boolean", "value": true}},
            "mdblist_settings": {
                "mdblist_enabled": {"type": "boolean", "value": true},
                "mdblist_api_key": {"type": "string", "value": "mdb-quelle"}
            },
            "debrid_settings": {
                "torbox_api_key": {"type": "string", "value": "torbox-quelle"}
            }
        }
    })
}

/// [`source_tv`] without mirrored keys.
fn source_tv_clean() -> Value {
    json!({
        "version": 1,
        "features": {
            "theme_settings": {"amoled_mode": {"type": "boolean", "value": true}},
            "mdblist_settings": {
                "mdblist_enabled": {"type": "boolean", "value": true}
            },
            "debrid_settings": {}
        }
    })
}

fn source_mobile() -> Value {
    json!({
        "version": 4,
        "features": {
            "theme_settings": {"amoled_enabled": {"type": "boolean", "value": false}}
        }
    })
}

/// Lea's TV snapshot: other settings, and an Anime Skip key mirrored.
fn target_tv() -> Value {
    json!({
        "version": 1,
        "features": {
            "theme_settings": {"amoled_mode": {"type": "boolean", "value": false}},
            "animeskip_settings": {
                "animeskip_client_id": {"type": "string", "value": "as-ziel"}
            }
        }
    })
}

impl Setup {
    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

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

    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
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
            .and(has_header("authorization", self.bearer().as_str()))
            .and(body_json(
                json!({"p_platform": platform, "p_profile_id": profile}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&self.gateway)
            .await;
    }

    /// Niklas has both snapshots ([`source_tv`], [`source_mobile`]); Lea a
    /// TV one ([`target_tv`]) and no mobile one.
    async fn snapshots(&self) {
        self.blob("tv", 1, Some(source_tv()), "2026-11-30T08:00:00+00:00")
            .await;
        self.blob(
            "mobile",
            1,
            Some(source_mobile()),
            "2026-11-30T09:00:00+00:00",
        )
        .await;
        self.blob("tv", 2, Some(target_tv()), TARGET_TV_STAND).await;
        self.blob("mobile", 2, None, "").await;
    }

    /// Neither profile has a snapshot of `platform`.
    async fn none(&self, platform: &str) {
        self.blob(platform, 1, None, "").await;
        self.blob(platform, 2, None, "").await;
    }

    /// `sync_pull_provider_credentials` of `profile` answers `rows`.
    async fn credentials(&self, profile: i16, rows: Value) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_provider_credentials"))
            .and(has_header("authorization", self.bearer().as_str()))
            .and(body_json(json!({"p_profile_id": profile})))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .mount(&self.gateway)
            .await;
    }

    /// Every guarded push answers `status`.
    async fn push_answers(&self, status: u16) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{PUSH_BLOB}")))
            .and(has_header("authorization", self.bearer().as_str()))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!("2026-12-02T08:00:00+00:00")),
            )
            .mount(&self.gateway)
            .await;
    }

    /// Exactly `times` calls of the RPC `name` with `args`.
    async fn expect_rpc(&self, name: &str, args: Value, times: u64) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .and(has_header("authorization", self.bearer().as_str()))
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

    /// The bodies of the calls of `name`, in order.
    async fn calls(&self, name: &str) -> Vec<Value> {
        self.gateway
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path() == format!("/rest/v1/rpc/{name}"))
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect()
    }

    /// The paths of all `sync_*` RPCs called (the page itself may ask for
    /// the avatar catalog).
    async fn sync_calls(&self) -> Vec<String> {
        self.gateway
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.url.path().to_owned())
            .filter(|p| p.starts_with("/rest/v1/rpc/sync_"))
            .collect()
    }

    /// The profile page a copy redirected to, with its one-time message:
    /// the cookie is sent along once and removed by that page.
    async fn shown(&self, response: Response) -> String {
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), PROFILES);
        let flash = flash_cookie(&response).expect("one-time message");
        let request = Request::get(PROFILES)
            .header(header::COOKIE, format!("{}; {flash}", self.cookie))
            .body(Body::empty())
            .unwrap();
        let page = self.send(request).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert!(
            set_cookies(&page)
                .iter()
                .any(|c| c.starts_with("tivio_kopie=;") && c.contains("Max-Age=0")),
            "message not removed"
        );
        body_text(page).await
    }

    /// The profile page after a redirect to `location`.
    async fn page(&self, location: &str) -> String {
        let response = self.send(self.get(location)).await;
        assert_eq!(response.status(), StatusCode::OK);
        body_text(response).await
    }
}

fn set_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

/// `name=value` of the one-time message cookie a response sets.
fn flash_cookie(response: &Response) -> Option<String> {
    set_cookies(response)
        .into_iter()
        .find(|c| c.starts_with("tivio_kopie=") && !c.starts_with("tivio_kopie=;"))
        .map(|c| c.split(';').next().unwrap().to_owned())
}

fn notice(html: &str) -> &str {
    let start = html
        .find("data-copy-notice>")
        .unwrap_or_else(|| panic!("no notice: {html}"))
        + "data-copy-notice>".len();
    let end = start + html[start..].find("</p>").unwrap();
    &html[start..end]
}

fn alert(html: &str) -> &str {
    let start = html
        .find(r#"role="alert" class="alert-danger mt-6">"#)
        .unwrap_or_else(|| panic!("no alert: {html}"))
        + r#"role="alert" class="alert-danger mt-6">"#.len();
    let end = start + html[start..].find("</p>").unwrap();
    &html[start..end]
}

// ---------------------------------------------------------------------------
// Dialog
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dialog_only_with_more_than_one_profile() {
    let Some(s) = setup(
        "copy_dialog_only_with_more_than_one_profile",
        &[(1, "Niklas")],
    )
    .await
    else {
        return;
    };
    let html = s.page(PROFILES).await;
    assert!(!html.contains("profile-copy-"), "{html}");
    assert!(!html.contains("Einstellungen kopieren"), "{html}");
}

#[tokio::test]
async fn dialog_preselects_the_primary_profile() {
    let Some(s) = setup(
        "copy_dialog_preselects_the_primary_profile",
        &[(1, "Niklas"), (2, "Lea"), (3, "Thea")],
    )
    .await
    else {
        return;
    };
    let html = s.page(PROFILES).await;
    assert_eq!(html.matches(">Einstellungen kopieren</button>").count(), 3);
    let dialog = |index: i16| {
        let start = html
            .find(&format!(r#"<div id="profile-copy-{index}" popover"#))
            .unwrap();
        let end = start + html[start..].find("</form>").unwrap();
        html[start..end].to_owned()
    };
    let lea = dialog(2);
    assert!(lea.contains("Einstellungen nach Lea kopieren"), "{lea}");
    assert!(
        lea.contains(r#"action="/manage/profile/2/kopieren""#),
        "{lea}"
    );
    assert!(
        lea.contains(r#"<option value="1" selected>Niklas</option>"#),
        "{lea}"
    );
    assert!(lea.contains(r#"<option value="3">Thea</option>"#), "{lea}");
    assert!(!lea.contains(r#"<option value="2""#), "{lea}");
    assert!(lea.contains(r#"name="tv" value="1" checked"#), "{lea}");
    assert!(lea.contains(r#"name="handy" value="1" checked"#), "{lea}");
    assert!(
        lea.contains(r#"name="schluessel" value="1" data-copy-part"#),
        "{lea}"
    );
    assert!(
        lea.contains("Vorhandene Schlüssel in Lea überschreiben"),
        "{lea}"
    );
    assert!(
        lea.contains("Gewählte Einstellungen in Lea werden ersetzt."),
        "{lea}"
    );
    assert!(lea.contains("Auswahl kopieren"), "{lea}");
    // Profile 1 as the target: the first other one.
    let niklas = dialog(1);
    assert!(
        niklas.contains(r#"<option value="2" selected>Lea</option>"#),
        "{niklas}"
    );
}

// ---------------------------------------------------------------------------
// Kopieren
// ---------------------------------------------------------------------------

/// TV and mobile: the source's snapshots as a whole, without mirrored keys;
/// the key Lea mirrors becomes her credential row first.
#[tokio::test]
async fn copies_tv_and_mobile() {
    let Some(s) = family("copy_copies_tv_and_mobile").await else {
        return;
    };
    s.snapshots().await;
    s.credentials(2, json!([])).await;
    s.push_answers(200).await;
    s.expect_rpc(
        SEED_CREDENTIALS,
        json!({
            "p_profile_id": 2,
            "p_credentials": [{"provider": "animeskip", "credential_json": {"client_id": "as-ziel"}}],
            "p_origin_client_id": "tivio",
        }),
        1,
    )
    .await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;

    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("tv", "1"), ("handy", "1")]))
        .await;
    let to = s.shown(response).await;
    assert_eq!(
        s.calls(PUSH_BLOB).await,
        [
            json!({
                "p_profile_id": 2,
                "p_settings_json": source_tv_clean(),
                "p_platform": "tv",
                "p_expected_updated_at": TARGET_TV_STAND,
            }),
            json!({
                "p_profile_id": 2,
                "p_settings_json": source_mobile(),
                "p_platform": "mobile",
                "p_expected_updated_at": null,
            }),
        ]
    );
    assert_eq!(
        notice(&to),
        "TV- und Handy-Einstellungen von Niklas nach Lea kopiert."
    );
}

#[tokio::test]
async fn copies_only_tv() {
    let Some(s) = family("copy_copies_only_tv").await else {
        return;
    };
    s.blob("tv", 1, Some(source_mobile()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, None, "").await;
    s.push_answers(200).await;
    s.forbid_rpc(SEED_CREDENTIALS).await;

    let response = s.send(s.post(COPY, &[("quelle", "1"), ("tv", "1")])).await;
    let to = s.shown(response).await;
    let pushes = s.calls(PUSH_BLOB).await;
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0]["p_platform"], "tv");
    assert_eq!(pushes[0]["p_settings_json"], source_mobile());
    // Mobile was not even read.
    let pulls = s.calls("sync_pull_profile_settings_blob").await;
    assert!(pulls.iter().all(|p| p["p_platform"] == "tv"), "{pulls:?}");
    assert_eq!(notice(&to), "TV-Einstellungen von Niklas nach Lea kopiert.");
}

/// Keys without "überschreiben": only where Lea has none; hers stay.
#[tokio::test]
async fn keys_without_overwrite_keep_the_targets() {
    let Some(s) = family("copy_keys_without_overwrite").await else {
        return;
    };
    s.none("tv").await;
    s.none("mobile").await;
    s.credentials(
        1,
        json!([
            {"provider": "tmdb", "credential_json": {"api_key": "tmdb-quelle"}},
            {"provider": "mdblist", "credential_json": {"api_key": "mdb-quelle"}},
            {"provider": "trakt", "credential_json": {"access_token": "geheim"}},
            {"provider": "debrid:torbox", "credential_json": {"api_key": "tb"}}
        ]),
    )
    .await;
    s.credentials(
        2,
        json!([
            {"provider": "tmdb", "credential_json": {"api_key": "tmdb-ziel"}},
            {"provider": "introdb", "credential_json": {"api_key": "intro-ziel"}}
        ]),
    )
    .await;
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 2,
            "p_credentials": [{"provider": "mdblist", "credential_json": {"api_key": "mdb-quelle"}}],
            "p_origin_client_id": "tivio",
        }),
        1,
    )
    .await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("schluessel", "1")]))
        .await;
    let to = s.shown(response).await;
    assert_eq!(
        notice(&to),
        "Schlüssel (MDBList) von Niklas nach Lea kopiert. In Lea schon vorhanden und behalten: TMDB."
    );
}

/// With "überschreiben" every key of the source goes over; one only Lea has
/// stays. With keys chosen, a key the source mirrors stays in the copied
/// snapshot.
#[tokio::test]
async fn keys_with_overwrite_replace_the_targets() {
    let Some(s) = family("copy_keys_with_overwrite").await else {
        return;
    };
    s.none("mobile").await;
    s.blob("tv", 1, Some(source_tv()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, Some(target_tv()), TARGET_TV_STAND).await;
    s.credentials(
        1,
        json!([{"provider": "tmdb", "credential_json": {"api_key": "tmdb-quelle"}}]),
    )
    .await;
    s.credentials(
        2,
        json!([
            {"provider": "tmdb", "credential_json": {"api_key": "tmdb-ziel"}},
            {"provider": "mdblist", "credential_json": {"api_key": "mdb-ziel"}}
        ]),
    )
    .await;
    s.push_answers(200).await;
    // Lea's mirrored Anime Skip key becomes her row first.
    s.expect_rpc(
        SEED_CREDENTIALS,
        json!({
            "p_profile_id": 2,
            "p_credentials": [{"provider": "animeskip", "credential_json": {"client_id": "as-ziel"}}],
            "p_origin_client_id": "tivio",
        }),
        1,
    )
    .await;
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 2,
            "p_credentials": [
                {"provider": "tmdb", "credential_json": {"api_key": "tmdb-quelle"}},
                {"provider": "mdblist", "credential_json": {"api_key": "mdb-quelle"}}
            ],
            "p_origin_client_id": "tivio",
        }),
        1,
    )
    .await;

    let response = s
        .send(s.post(
            COPY,
            &[
                ("quelle", "1"),
                ("tv", "1"),
                ("schluessel", "1"),
                ("ueberschreiben", "1"),
            ],
        ))
        .await;
    let to = s.shown(response).await;
    let pushes = s.calls(PUSH_BLOB).await;
    assert_eq!(pushes.len(), 1);
    // The MDBList mirror holds the pushed key, Lea's Anime Skip mirror her
    // own (the source has none); Debrid goes.
    let mut expected = source_tv();
    expected["features"]["debrid_settings"] = json!({});
    expected["features"]["animeskip_settings"] =
        target_tv()["features"]["animeskip_settings"].clone();
    assert_eq!(pushes[0]["p_settings_json"], expected);
    assert_eq!(
        notice(&to),
        "TV-Einstellungen sowie Schlüssel (TMDB, MDBList) von Niklas nach Lea kopiert."
    );
}

/// Keys chosen without "überschreiben": where Lea has a key, the copied
/// snapshot keeps her mirror instead of the source's.
#[tokio::test]
async fn keys_without_overwrite_keep_the_targets_mirror() {
    let Some(s) = family("copy_keys_keep_the_targets_mirror").await else {
        return;
    };
    s.none("mobile").await;
    let mut target = target_tv();
    target["features"]["mdblist_settings"] =
        json!({"mdblist_api_key": {"type": "string", "value": "mdb-ziel"}});
    s.blob("tv", 1, Some(source_tv()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, Some(target), TARGET_TV_STAND).await;
    s.credentials(1, json!([])).await;
    s.credentials(2, json!([])).await;
    s.push_answers(200).await;
    s.expect_rpc(
        SEED_CREDENTIALS,
        json!({
            "p_profile_id": 2,
            "p_credentials": [
                {"provider": "mdblist", "credential_json": {"api_key": "mdb-ziel"}},
                {"provider": "animeskip", "credential_json": {"client_id": "as-ziel"}}
            ],
            "p_origin_client_id": "tivio",
        }),
        1,
    )
    .await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;

    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("tv", "1"), ("schluessel", "1")]))
        .await;
    let to = s.shown(response).await;
    let pushes = s.calls(PUSH_BLOB).await;
    let mut expected = source_tv();
    expected["features"]["debrid_settings"] = json!({});
    expected["features"]["mdblist_settings"]["mdblist_api_key"]["value"] = json!("mdb-ziel");
    // Lea keeps her Anime Skip mirror too (the source has no such key).
    expected["features"]["animeskip_settings"] =
        target_tv()["features"]["animeskip_settings"].clone();
    assert_eq!(pushes[0]["p_settings_json"], expected);
    assert_eq!(
        notice(&to),
        "TV-Einstellungen von Niklas nach Lea kopiert. In Lea schon vorhanden und behalten: MDBList."
    );
}

#[tokio::test]
async fn source_without_snapshot_is_named() {
    let Some(s) = family("copy_source_without_snapshot").await else {
        return;
    };
    s.blob("tv", 1, None, "").await;
    s.blob(
        "mobile",
        1,
        Some(source_mobile()),
        "2026-11-30T09:00:00+00:00",
    )
    .await;
    s.blob("tv", 2, Some(target_tv()), TARGET_TV_STAND).await;
    s.blob("mobile", 2, None, "").await;
    s.push_answers(200).await;
    s.credentials(1, json!([])).await;
    s.credentials(2, json!([])).await;

    let response = s
        .send(s.post(
            COPY,
            &[
                ("quelle", "1"),
                ("tv", "1"),
                ("handy", "1"),
                ("schluessel", "1"),
            ],
        ))
        .await;
    let to = s.shown(response).await;
    let pushes = s.calls(PUSH_BLOB).await;
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0]["p_platform"], "mobile");
    assert_eq!(
        notice(&to),
        "Handy-Einstellungen von Niklas nach Lea kopiert. TV übersprungen: Niklas hat noch keine TV-Einstellungen synchronisiert. Schlüssel: Niklas hat keine hinterlegt."
    );
}

// ---------------------------------------------------------------------------
// Abgelehnt
// ---------------------------------------------------------------------------

#[tokio::test]
async fn nothing_selected_does_nothing() {
    let Some(s) = family("copy_nothing_selected").await else {
        return;
    };
    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("ueberschreiben", "1")]))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert_eq!(
        alert(&html),
        "Bitte mindestens einen Bereich zum Kopieren wählen."
    );
    assert!(s.sync_calls().await.is_empty());
}

#[tokio::test]
async fn source_must_be_another_profile_of_the_account() {
    let Some(s) = family("copy_source_must_be_another_profile").await else {
        return;
    };
    let response = s.send(s.post(COPY, &[("quelle", "2"), ("tv", "1")])).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        alert(&body_text(response).await),
        "Quelle und Ziel sind dasselbe Profil. Bitte ein anderes Profil als Quelle wählen."
    );
    for unknown in ["3", "0", "x", ""] {
        let response = s
            .send(s.post(COPY, &[("quelle", unknown), ("tv", "1")]))
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{unknown}");
    }
    // A target that does not exist.
    let response = s
        .send(s.post(
            "/manage/profile/4/kopieren",
            &[("quelle", "1"), ("tv", "1")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(s.sync_calls().await.is_empty());
}

#[tokio::test]
async fn expired_session_goes_to_login() {
    let Some(s) = family("copy_expired_session").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "refresh_token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
        .mount(&s.gotrue)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string(r#"{"message":"JWT expired"}"#))
        .mount(&s.gateway)
        .await;
    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("tv", "1"), ("handy", "1")]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
    assert!(s.calls(PUSH_BLOB).await.is_empty());
}

/// The keys are refused, the snapshot is copied: both are named. The
/// source's mirror does not reach Lea's snapshot: it holds her own key.
#[tokio::test]
async fn failed_key_push_is_named() {
    let Some(s) = family("copy_failed_key_push").await else {
        return;
    };
    s.blob("tv", 1, Some(source_tv()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, None, "").await;
    s.none("mobile").await;
    s.credentials(
        1,
        json!([{"provider": "tmdb", "credential_json": {"api_key": "tmdb-quelle"}}]),
    )
    .await;
    s.credentials(
        2,
        json!([{"provider": "mdblist", "credential_json": {"api_key": "mdb-ziel"}}]),
    )
    .await;
    s.push_answers(200).await;
    Mock::given(method("POST"))
        .and(path(format!("/rest/v1/rpc/{PUSH_CREDENTIALS}")))
        .and(body_partial_json(json!({"p_profile_id": 2})))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&s.gateway)
        .await;

    let response = s
        .send(s.post(
            COPY,
            &[
                ("quelle", "1"),
                ("tv", "1"),
                ("schluessel", "1"),
                ("ueberschreiben", "1"),
            ],
        ))
        .await;
    let html = s.shown(response).await;
    assert_eq!(
        alert(&html),
        "TV-Einstellungen von Niklas nach Lea kopiert. Nicht kopiert – Schlüssel: Die Synchronisationsdaten sind gerade nicht erreichbar. Bitte später erneut versuchen."
    );
    // Keys first, then the snapshot.
    let paths: Vec<String> = s
        .gateway
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.url.path().to_owned())
        .filter(|p| p.ends_with(PUSH_CREDENTIALS) || p.ends_with(PUSH_BLOB))
        .collect();
    assert_eq!(
        paths,
        [
            format!("/rest/v1/rpc/{PUSH_CREDENTIALS}"),
            format!("/rest/v1/rpc/{PUSH_BLOB}")
        ]
    );
    let pushes = s.calls(PUSH_BLOB).await;
    let mut expected = source_tv();
    expected["features"]["debrid_settings"] = json!({});
    expected["features"]["mdblist_settings"]["mdblist_api_key"]["value"] = json!("mdb-ziel");
    assert_eq!(pushes[0]["p_settings_json"], expected);
}

/// A mirror left in the copied snapshot holds the key pushed as Lea's row,
/// not a different one the source still mirrors.
#[tokio::test]
async fn mirror_matches_the_pushed_key() {
    let Some(s) = family("copy_mirror_matches_the_pushed_key").await else {
        return;
    };
    s.blob("tv", 1, Some(source_tv()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, None, "").await;
    s.none("mobile").await;
    s.credentials(
        1,
        json!([{"provider": "mdblist", "credential_json": {"api_key": "mdb-zeile"}}]),
    )
    .await;
    s.credentials(2, json!([])).await;
    s.push_answers(200).await;
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 2,
            "p_credentials": [{"provider": "mdblist", "credential_json": {"api_key": "mdb-zeile"}}],
            "p_origin_client_id": "tivio",
        }),
        1,
    )
    .await;

    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("tv", "1"), ("schluessel", "1")]))
        .await;
    let html = s.shown(response).await;
    let mut expected = source_tv();
    expected["features"]["debrid_settings"] = json!({});
    expected["features"]["mdblist_settings"]["mdblist_api_key"]["value"] = json!("mdb-zeile");
    assert_eq!(s.calls(PUSH_BLOB).await[0]["p_settings_json"], expected);
    assert_eq!(
        notice(&html),
        "TV-Einstellungen sowie Schlüssel (MDBList) von Niklas nach Lea kopiert."
    );
}

/// Only keys: a key Lea only mirrors in her phone snapshot counts as hers.
#[tokio::test]
async fn key_mirrored_in_the_other_device_is_kept() {
    let Some(s) = family("copy_key_mirrored_in_the_other_device").await else {
        return;
    };
    s.none("tv").await;
    s.blob("mobile", 1, None, "").await;
    s.blob(
        "mobile",
        2,
        Some(json!({
            "version": 4,
            "features": {"tmdb_settings": {"tmdb_api_key": {"type": "string", "value": "tmdb-ziel"}}}
        })),
        "2026-12-01T11:00:00+00:00",
    )
    .await;
    s.credentials(
        1,
        json!([{"provider": "tmdb", "credential_json": {"api_key": "tmdb-quelle"}}]),
    )
    .await;
    s.credentials(2, json!([])).await;
    s.forbid_rpc(PUSH_CREDENTIALS).await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("schluessel", "1")]))
        .await;
    let html = s.shown(response).await;
    assert_eq!(
        notice(&html),
        "Nichts kopiert. In Lea schon vorhanden und behalten: TMDB."
    );
}

/// Only keys: a key the source only mirrors in a snapshot is copied.
#[tokio::test]
async fn key_only_mirrored_in_the_source_is_copied() {
    let Some(s) = family("copy_key_only_mirrored_in_the_source").await else {
        return;
    };
    s.blob("tv", 1, Some(source_tv()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, None, "").await;
    s.none("mobile").await;
    s.credentials(1, json!([])).await;
    s.credentials(2, json!([])).await;
    s.expect_rpc(
        PUSH_CREDENTIALS,
        json!({
            "p_profile_id": 2,
            "p_credentials": [{"provider": "mdblist", "credential_json": {"api_key": "mdb-quelle"}}],
            "p_origin_client_id": "tivio",
        }),
        1,
    )
    .await;
    s.forbid_rpc(PUSH_BLOB).await;

    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("schluessel", "1")]))
        .await;
    let html = s.shown(response).await;
    assert_eq!(
        notice(&html),
        "Schlüssel (MDBList) von Niklas nach Lea kopiert."
    );
}

/// Every failed part is named with its own reason.
#[tokio::test]
async fn each_failure_has_its_reason() {
    let Some(s) = family("copy_each_failure_has_its_reason").await else {
        return;
    };
    s.blob("tv", 1, Some(source_mobile()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, None, "").await;
    s.none("mobile").await;
    s.credentials(
        1,
        json!([{"provider": "tmdb", "credential_json": {"api_key": "tmdb-quelle"}}]),
    )
    .await;
    s.credentials(2, json!([])).await;
    s.push_answers(409).await;
    Mock::given(method("POST"))
        .and(path(format!("/rest/v1/rpc/{PUSH_CREDENTIALS}")))
        .respond_with(ResponseTemplate::new(503))
        .mount(&s.gateway)
        .await;

    let response = s
        .send(s.post(COPY, &[("quelle", "1"), ("tv", "1"), ("schluessel", "1")]))
        .await;
    assert_eq!(
        alert(&s.shown(response).await),
        "Nicht kopiert – Schlüssel: Die Synchronisationsdaten sind gerade nicht erreichbar. Bitte später erneut versuchen. TV-Einstellungen: Eine App hat die Einstellungen dort gerade geändert. Bitte noch einmal kopieren."
    );
}

/// The target changed meanwhile: the guarded push refuses, the page says so.
#[tokio::test]
async fn conflict_is_named() {
    let Some(s) = family("copy_conflict_is_named").await else {
        return;
    };
    s.blob("tv", 1, Some(source_mobile()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, None, "").await;
    s.push_answers(409).await;

    let response = s.send(s.post(COPY, &[("quelle", "1"), ("tv", "1")])).await;
    assert_eq!(
        alert(&s.shown(response).await),
        "Nicht kopiert – TV-Einstellungen: Eine App hat die Einstellungen dort gerade geändert. Bitte noch einmal kopieren."
    );
}

/// The message is shown once: a reload shows none and copies nothing; a
/// link or a forged cookie shows none either.
#[tokio::test]
async fn message_is_shown_once_and_cannot_be_forged() {
    let Some(s) = family("copy_message_is_shown_once").await else {
        return;
    };
    s.blob("tv", 1, Some(source_mobile()), "2026-11-30T08:00:00+00:00")
        .await;
    s.blob("tv", 2, None, "").await;
    s.push_answers(200).await;
    let response = s.send(s.post(COPY, &[("quelle", "1"), ("tv", "1")])).await;
    let html = s.shown(response).await;
    assert!(html.contains("data-copy-notice"), "{html}");
    // Reload (the browser has dropped the cookie): nothing shown or copied.
    let html = s.page(PROFILES).await;
    assert!(!html.contains("data-copy-notice"), "{html}");
    assert_eq!(s.calls(PUSH_BLOB).await.len(), 1);
    // The old query link shows nothing.
    let html = s
        .page("/manage/profile?von=1&nach=2&kopiert=tv%2Chandy")
        .await;
    assert!(!html.contains("data-copy-notice"), "{html}");
    // A forged cookie is ignored and removed.
    let request = Request::get(PROFILES)
        .header(
            header::COOKIE,
            format!(
                "{}; tivio_kopie=eyJhcnQiOiJvayIsInRleHQiOiJ4In0.00",
                s.cookie
            ),
        )
        .body(Body::empty())
        .unwrap();
    let response = s.send(request).await;
    assert!(
        set_cookies(&response)
            .iter()
            .any(|c| c.starts_with("tivio_kopie=;"))
    );
    let html = body_text(response).await;
    assert!(!html.contains("data-copy-notice"), "{html}");
    assert!(!html.contains("alert-danger"), "{html}");
}

#[tokio::test]
async fn copy_needs_csrf() {
    let Some(s) = family("copy_needs_csrf").await else {
        return;
    };
    let wrong = Setup {
        csrf: "falsch".to_owned(),
        ..s
    };
    let response = wrong
        .send(wrong.post(COPY, &[("quelle", "1"), ("tv", "1")]))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(wrong.sync_calls().await.is_empty());
}

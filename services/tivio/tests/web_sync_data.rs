//! Watch progress, library, watched history and the overview counters:
//! Nuvio sync data through the same RPCs the Nuvio dashboard calls, with the
//! signed-in user's own access token. wiremock plays gateway and checks the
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
use wiremock::matchers::{body_json, header as has_header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn now_ms() -> i64 {
    common::now() * 1000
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
    gateway: MockServer,
    gotrue: MockServer,
    /// TMDB; only asked when the setup has an API key ([`setup_with_tmdb`]).
    tmdb: MockServer,
    db_url: String,
    user: UserId,
    b: Browser,
    /// The state behind `app` (TVDB points nowhere).
    state: tivio::AppState,
}

async fn setup(test: &str) -> Option<Setup> {
    setup_with(test, None).await
}

/// Like [`setup`], with the TMDB API key `k` and wiremock as TMDB.
async fn setup_with_tmdb(test: &str) -> Option<Setup> {
    setup_with(test, Some("k")).await
}

async fn setup_with(test: &str, tmdb_key: Option<&str>) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let gateway = MockServer::start().await;
    let gotrue = MockServer::start().await;
    let tmdb = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    let mut state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    state.tmdb = std::sync::Arc::new(tivio::tmdb::Tmdb::with_base_url(
        tmdb_key.map(str::to_owned),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    let (user, _) = common::create_user(&db_url).await;
    Some(Setup {
        app: tivio::app(state.clone(), web::routes()),
        state,
        gateway,
        gotrue,
        tmdb,
        db_url,
        user,
        b: browser(user),
    })
}

impl Setup {
    /// `sync_pull_profiles`: profile 1 without a row, 2 "Kinder", 3 "Gast"
    /// (uses profile 1's add-ons). The rows carry `uses_primary_plugins`
    /// as the RPC still returns it; Tivio ignores it.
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
            .mount(&self.gateway)
            .await;
    }

    /// The RPC `name` called with exactly `args` and the user's token answers `answer`.
    async fn rpc(&self, name: &str, args: Value, answer: Value) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(args))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&self.gateway)
            .await;
    }

    /// Like [`Setup::rpc`], but only for the first call (later calls fall
    /// through to the next matching mock).
    async fn rpc_once(&self, name: &str, args: Value, answer: Value) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(args))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&self.gateway)
            .await;
    }

    /// Exactly `times` calls of `name` with `args` and the user's token.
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

    /// Accepts any call of `name` with the user's token (the body is
    /// checked afterwards with [`Setup::bodies`]).
    async fn accept_rpc(&self, name: &str) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(204))
            .mount(&self.gateway)
            .await;
    }

    /// Any call of `name` is a failure.
    async fn forbid_rpc(&self, name: &str) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&self.gateway)
            .await;
    }

    /// The JSON bodies gateway received for the RPC `name`.
    async fn bodies(&self, name: &str) -> Vec<Value> {
        let wanted = format!("/rest/v1/rpc/{name}");
        self.gateway
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path() == wanted)
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect()
    }

    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }
}

// ---------------------------------------------------------------------------
// Fortschritt
// ---------------------------------------------------------------------------

fn progress_rows() -> Value {
    json!([
        {"id": "a", "progress_key": "tt0133093", "content_id": "tt0133093", "content_type": "movie",
         "video_id": "tt0133093", "season": null, "episode": null,
         "position": 2_520_000, "duration": 8_160_000, "last_watched": 1_795_000_000_000_i64, "profile_id": 1},
        {"id": "b", "progress_key": "tt0903747_s1e2", "content_id": "tt0903747", "content_type": "series",
         "video_id": "tt0903747:1:2", "season": 1, "episode": 2,
         "position": 2_700_000, "duration": 2_900_000, "last_watched": 1_794_000_000_000_i64, "profile_id": 1}
    ])
}

#[tokio::test]
async fn progress_list_pulls_latest_entries_and_hides_completed() {
    let Some(s) = setup("progress_list_pulls_latest_entries_and_hides_completed").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        progress_rows(),
    )
    .await;

    // Completed entries are hidden by default (Nuvio: checked); 93 % counts
    // as completed (Nuvio: ≥ 85 %).
    let response = s.send(s.b.get("/manage/fortschritt")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("tt0133093"), "{html}");
    assert!(!html.contains("tt0903747"), "{html}");
    assert!(
        html.contains("1 Eintrag sichtbar · 1 abgeschlossene ausgeblendet"),
        "{html}"
    );
    assert!(html.contains("Abgeschlossene ausblenden"));
    assert!(html.contains(r#"aria-checked="true""#), "{html}");
    assert!(
        html.contains(
            r#"href="/manage/fortschritt?profil=1&ausblenden=0" class="btn check-toggle""#
        ),
        "{html}"
    );
    assert!(!html.contains("profile-chip"), "{html}");
    assert!(
        html.contains(r#"<input type="hidden" name="ausblenden" value="1">"#),
        "{html}"
    );
    // The same with ?ausblenden=1 (older links).
    let html = body_text(s.send(s.b.get("/manage/fortschritt?ausblenden=1")).await).await;
    assert!(!html.contains("tt0903747"), "{html}");

    // ?ausblenden=0 shows everything.
    let html = body_text(s.send(s.b.get("/manage/fortschritt?ausblenden=0")).await).await;
    assert!(html.contains("2 Einträge"), "{html}");
    assert!(!html.contains("sichtbar"), "{html}");
    assert!(html.contains("tt0133093"), "{html}");
    assert!(html.contains("tt0903747"), "{html}");
    assert!(html.contains("S01E02"), "{html}");
    // 42 of 136 minutes; positions as h:mm:ss like the Nuvio dashboard.
    assert!(html.contains("42:00 / 2:16:00 (31 %)"), "{html}");
    // Nuvio's card: the poster at its top left edge.
    assert!(
        html.contains(r#"<li class="media-card media-card-lg">"#),
        "{html}"
    );
    assert!(html.contains(r#"value="31""#), "{html}");
    assert!(html.contains(r#"aria-checked="false""#), "{html}");
    assert!(
        html.contains(r#"href="/manage/fortschritt?profil=1" class="btn check-toggle""#),
        "{html}"
    );
    assert!(
        html.contains(r#"<input type="hidden" name="ausblenden" value="0">"#),
        "{html}"
    );
}

/// `/find` of `imdb` answers one result of `kind` (`movie_results` or
/// `tv_results`), expected exactly once (later loads use the cache).
async fn tmdb_find(s: &Setup, imdb: &str, kind: &str, result: Value) {
    let mut body = json!({"movie_results": [], "tv_results": []});
    body[kind] = json!([result]);
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{imdb}")))
        .and(query_param("external_source", "imdb_id"))
        .and(query_param("language", "de-DE"))
        .and(query_param("api_key", "k"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(1)
        .mount(&s.tmdb)
        .await;
}

#[tokio::test]
async fn progress_shows_tmdb_titles_posters_and_overviews() {
    let Some(s) = setup_with_tmdb("progress_shows_tmdb_titles_posters_and_overviews").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        progress_rows(),
    )
    .await;
    tmdb_find(
        &s,
        "tt0133093",
        "movie_results",
        json!({"id": 603, "title": "Matrix", "poster_path": "/matrix.jpg",
               "overview": "Neo <b>erwacht</b>."}),
    )
    .await;
    tmdb_find(
        &s,
        "tt0903747",
        "tv_results",
        json!({"id": 1396, "name": "Breaking Bad", "poster_path": null, "overview": ""}),
    )
    .await;

    // The second load comes from the cache (each mock expects one request).
    for _ in 0..2 {
        let response = s.send(s.b.get("/manage/fortschritt?ausblenden=0")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(
            html.contains(r#"class="media-title">Matrix</h2>"#),
            "{html}"
        );
        assert!(
            html.contains(r#"src="https://image.tmdb.org/t/p/w185/matrix.jpg" alt="""#),
            "{html}"
        );
        assert!(html.contains(r#"loading="lazy""#), "{html}");
        // The overview is text, escaped.
        assert!(!html.contains("<b>erwacht"), "{html}");
        assert!(html.contains("erwacht"), "{html}");
        assert!(
            html.contains(r#"class="media-title">Breaking Bad</h2>"#),
            "{html}"
        );
        // Type, episode and id under the title; numbers above the bar.
        assert!(html.contains("tt0903747</span>"), "{html}");
        assert!(html.contains("S01E02"), "{html}");
        assert!(html.contains(">42:00 / 2:16:00 (31 %)</span>"), "{html}");
        // The buttons name their entry for screen readers.
        assert!(
            html.contains(r#"popovertarget="progress-edit-1" aria-describedby="progress-title-1""#),
            "{html}"
        );
        assert!(
            html.contains(r#"<h2 id="progress-title-1" class="media-title">Matrix</h2>"#),
            "{html}"
        );
        assert!(html.contains("Ab 90 % gilt der Titel"), "{html}");
        assert!(html.contains("Zuletzt gesehen: "), "{html}");
        // The edit dialog with the stored values.
        assert!(
            html.contains(r#"action="/manage/fortschritt/bearbeiten?profil=1""#),
            "{html}"
        );
        assert!(
            html.contains(r#"name="video_id" value="tt0903747:1:2""#),
            "{html}"
        );
        assert!(
            html.contains(
                r#"id="position-edit-1" name="position" type="text" maxlength="12" value="42:00""#
            ),
            "{html}"
        );
        assert!(html.contains(">Bearbeiten</button>"), "{html}");
    }
}

#[tokio::test]
async fn progress_shows_ids_when_tmdb_fails_or_is_slow() {
    let Some(s) = setup_with_tmdb("progress_shows_ids_when_tmdb_fails_or_is_slow").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        progress_rows(),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&s.tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0903747"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"movie_results": [],
                                      "tv_results": [{"id": 1396, "name": "Breaking Bad"}]}))
                .set_delay(std::time::Duration::from_secs(4)),
        )
        .mount(&s.tmdb)
        .await;

    let started = std::time::Instant::now();
    let response = s.send(s.b.get("/manage/fortschritt?ausblenden=0")).await;
    assert!(started.elapsed() < std::time::Duration::from_millis(3000));
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains(r#"class="media-title">tt0133093</h2>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"class="media-title">tt0903747</h2>"#),
        "{html}"
    );
    assert!(!html.contains("<img"), "{html}");
    assert!(html.contains("42:00 / 2:16:00 (31 %)"), "{html}");
    // Nuvio's card: the poster at its top left edge.
    assert!(
        html.contains(r#"<li class="media-card media-card-lg">"#),
        "{html}"
    );
    // The failure is remembered: the next load does not ask TMDB again
    // (the mock expects exactly one request).
    let html = body_text(s.send(s.b.get("/manage/fortschritt")).await).await;
    assert!(
        html.contains(r#"class="media-title">tt0133093</h2>"#),
        "{html}"
    );
}

#[tokio::test]
async fn progress_without_tmdb_key_shows_ids_and_asks_nobody() {
    let Some(s) = setup("progress_without_tmdb_key_shows_ids_and_asks_nobody").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        progress_rows(),
    )
    .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&s.tmdb)
        .await;
    let html = body_text(s.send(s.b.get("/manage/fortschritt")).await).await;
    assert!(
        html.contains(r#"class="media-title">tt0133093</h2>"#),
        "{html}"
    );
    assert!(!html.contains("<img"), "{html}");
}

/// Without `TMDB_API_KEY`, profile 2 uses the TMDB key stored in profile 1.
#[tokio::test]
async fn progress_uses_the_profiles_tmdb_key() {
    let Some(s) = setup("progress_uses_the_profiles_tmdb_key").await else {
        return;
    };
    common::set_tmdb_key(&s.db_url, s.user, 1, "profil-1-key").await;
    s.profiles().await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 2, "p_limit": 50}),
        progress_rows(),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .and(query_param("api_key", "profil-1-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": 603, "title": "Matrix", "poster_path": "/matrix.jpg"}]
        })))
        .expect(1)
        .mount(&s.tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0903747"))
        .and(query_param("api_key", "profil-1-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tv_results": [{"id": 1396, "name": "Breaking Bad"}]
        })))
        .expect(1)
        .mount(&s.tmdb)
        .await;
    let html = body_text(
        s.send(s.b.get("/manage/fortschritt?profil=2&ausblenden=0"))
            .await,
    )
    .await;
    assert!(
        html.contains(r#"class="media-title">Matrix</h2>"#),
        "{html}"
    );
    assert!(
        html.contains("https://image.tmdb.org/t/p/w185/matrix.jpg"),
        "{html}"
    );
    assert!(
        html.contains(r#"class="media-title">Breaking Bad</h2>"#),
        "{html}"
    );
    assert!(!html.contains("profil-1-key"), "{html}");
}

#[tokio::test]
async fn progress_edit_pushes_the_stored_key_with_new_times() {
    let Some(s) = setup("progress_edit_pushes_the_stored_key_with_new_times").await else {
        return;
    };
    s.profiles().await;
    s.accept_rpc("sync_push_watch_progress").await;
    let later = now_ms() + 3_600_000;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 2, "p_limit": 50}),
        json!([
            {"progress_key": " tt0903747_s1e2", "content_id": "tt0903747", "content_type": "series",
             "video_id": "tt0903747:1:2", "season": 1, "episode": 2,
             "position": 2_700_000, "duration": 2_900_000, "last_watched": later}
        ]),
    )
    .await;

    let before = now_ms();
    let fields = [
        ("progress_key", " tt0903747_s1e2"),
        ("content_id", "tt0903747"),
        ("content_type", "series"),
        ("video_id", "tt0903747:1:2"),
        ("season", "1"),
        ("episode", "2"),
        ("position", "45:00"),
        ("duration", "48:20"),
        ("ausblenden", "1"),
    ];
    let response = s
        .send(s.b.post("/manage/fortschritt/bearbeiten?profil=2", &fields))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // 93 %: completed, so the hiding list says where the entry went.
    assert_eq!(
        location(&response),
        "/manage/fortschritt?profil=2&hinweis=abgeschlossen"
    );
    let html = body_text(
        s.send(s.b.get("/manage/fortschritt?profil=2&hinweis=abgeschlossen"))
            .await,
    )
    .await;
    assert!(html.contains("gilt damit als abgeschlossen"), "{html}");
    assert!(
        html.contains(
            r#"href="/manage/fortschritt?profil=2&ausblenden=0" class="font-semibold underline""#
        ),
        "{html}"
    );
    // With completed entries shown: no notice, the view state is kept.
    let mut shown = fields;
    shown[8] = ("ausblenden", "0");
    let response = s
        .send(s.b.post("/manage/fortschritt/bearbeiten?profil=2", &shown))
        .await;
    assert_eq!(
        location(&response),
        "/manage/fortschritt?profil=2&ausblenden=0"
    );
    let bodies = s.bodies("sync_push_watch_progress").await;
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["p_profile_id"], 2);
    let entry = &bodies[0]["p_entries"][0];
    let last_watched = entry["last_watched"].as_i64().unwrap();
    assert!(last_watched >= before && last_watched <= now_ms() + 1000);
    let mut expected = json!({
        "progress_key": " tt0903747_s1e2",
        "content_id": "tt0903747",
        "content_type": "series",
        "video_id": "tt0903747:1:2",
        "season": 1,
        "episode": 2,
        "position": 2_700_000,
        "duration": 2_900_000,
    });
    expected["last_watched"] = json!(last_watched);
    assert_eq!(entry, &expected);

    // Position after the duration: refused like an add, nothing pushed.
    let mut bad = fields;
    bad[6] = ("position", "50:00");
    let response = s
        .send(s.b.post("/manage/fortschritt/bearbeiten?profil=2", &bad))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("Position und Dauer"), "{html}");
    // Without a key: refused.
    let mut bad = fields;
    bad[0] = ("progress_key", " ");
    let response = s
        .send(s.b.post("/manage/fortschritt/bearbeiten?profil=2", &bad))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(s.bodies("sync_push_watch_progress").await.len(), 2);

    // Without the CSRF token nothing happens.
    let mut form = form_urlencoded::Serializer::new(String::new());
    for (name, value) in fields {
        form.append_pair(name, value);
    }
    let request = Request::post("/manage/fortschritt/bearbeiten?profil=2")
        .header(header::COOKIE, &s.b.cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form.finish()))
        .unwrap();
    let response = s.send(request).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(s.bodies("sync_push_watch_progress").await.len(), 2);
}

#[tokio::test]
async fn progress_add_pushes_entry_with_user_token() {
    let Some(s) = setup("progress_add_pushes_entry_with_user_token").await else {
        return;
    };
    s.profiles().await;
    s.accept_rpc("sync_push_watch_progress").await;
    // The re-read after the push finds both entries (later than "now").
    let later = now_ms() + 3_600_000;
    let applied = json!([
        {"progress_key": "tt0903747_s1e3", "content_id": "tt0903747", "content_type": "series",
         "season": 1, "episode": 3, "position": 750_000, "duration": 2_820_000, "last_watched": later},
        {"progress_key": "tmdb:603", "content_id": "tmdb:603", "content_type": "movie",
         "position": 3_600_000, "duration": 8_160_000, "last_watched": later}
    ]);
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 2, "p_limit": 50}),
        applied.clone(),
    )
    .await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        applied,
    )
    .await;

    let before = now_ms();
    let response = s
        .send(s.b.post(
            "/manage/fortschritt/hinzufuegen?profil=2",
            &[
                ("content_id", " tt0903747 "),
                ("content_type", "series"),
                ("season", "1"),
                ("episode", "3"),
                ("position", "12:30"),
                ("duration", "47"),
                ("ausblenden", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // Hiding is the default: no parameter needed; the entry (27 %) is visible.
    assert_eq!(location(&response), "/manage/fortschritt?profil=2");
    let bodies = s.bodies("sync_push_watch_progress").await;
    assert_eq!(bodies.len(), 1);
    let body = &bodies[0];
    assert_eq!(body["p_profile_id"], 2);
    let entries = body["p_entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    let last_watched = entry["last_watched"].as_i64().unwrap();
    assert!(last_watched >= before && last_watched <= now_ms() + 1000);
    let mut expected = json!({
        "progress_key": "tt0903747_s1e3",
        "content_id": "tt0903747",
        "content_type": "series",
        "video_id": "tt0903747:1:3",
        "season": 1,
        "episode": 3,
        "position": 750_000,
        "duration": 2_820_000,
    });
    expected["last_watched"] = json!(last_watched);
    assert_eq!(entry, &expected);

    // A film: no season, no episode, the id is the key.
    s.send(s.b.post(
        "/manage/fortschritt/hinzufuegen?profil=1",
        &[
            ("content_id", "tmdb:603"),
            ("content_type", "movie"),
            ("season", "4"),
            ("position", "1:00:00"),
            ("duration", "136"),
        ],
    ))
    .await;
    let bodies = s.bodies("sync_push_watch_progress").await;
    assert_eq!(bodies.len(), 2);
    let entry = &bodies[1]["p_entries"][0];
    assert_eq!(entry["progress_key"], "tmdb:603");
    assert_eq!(entry["video_id"], "tmdb:603");
    assert_eq!(entry["season"], Value::Null);
    assert_eq!(entry["episode"], Value::Null);
    assert_eq!(entry["position"], 3_600_000);
    assert_eq!(bodies[1]["p_profile_id"], 1);
}

#[tokio::test]
async fn progress_add_rejects_invalid_input_and_keeps_it() {
    let Some(s) = setup("progress_add_rejects_invalid_input_and_keeps_it").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        progress_rows(),
    )
    .await;
    s.forbid_rpc("sync_push_watch_progress").await;

    let cases: &[(&[(&str, &str)], &str)] = &[
        (
            &[
                ("content_id", "kein id"),
                ("content_type", "movie"),
                ("position", "1"),
                ("duration", "2"),
            ],
            "IMDb-ID",
        ),
        (
            &[
                ("content_id", "tt1"),
                ("content_type", "anime"),
                ("position", "1"),
                ("duration", "2"),
            ],
            "Film oder Serie",
        ),
        (
            &[
                ("content_id", "tt1"),
                ("content_type", "series"),
                ("position", "1"),
                ("duration", "2"),
            ],
            "Staffel und Folge",
        ),
        (
            &[
                ("content_id", "tt1"),
                ("content_type", "movie"),
                ("position", "90"),
                ("duration", "60"),
            ],
            "Position und Dauer",
        ),
        (
            &[
                ("content_id", "tt1"),
                ("content_type", "movie"),
                ("position", "x"),
                ("duration", "60"),
            ],
            "Position und Dauer",
        ),
    ];
    for (fields, message) in cases {
        let response = s
            .send(s.b.post("/manage/fortschritt/hinzufuegen?profil=1", fields))
            .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{fields:?}"
        );
        let html = body_text(response).await;
        assert!(html.contains(message), "{message}: {html}");
        // The list is still there, the entered id is kept in the dialog.
        assert!(html.contains("tt0133093"), "{html}");
        let id = fields[0].1;
        assert!(html.contains(&format!(r#"value="{id}""#)), "{id}: {html}");
    }
}

#[tokio::test]
async fn progress_upstream_error_is_not_echoed() {
    let Some(s) = setup("progress_upstream_error_is_not_echoed").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        progress_rows(),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_push_watch_progress"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(json!({"message": "GEHEIMES_UPSTREAM_DETAIL"})),
        )
        .mount(&s.gateway)
        .await;

    let response = s
        .send(s.b.post(
            "/manage/fortschritt/hinzufuegen?profil=1",
            &[
                ("content_id", "tt1"),
                ("content_type", "movie"),
                ("position", "1"),
                ("duration", "2"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(!html.contains("GEHEIMES_UPSTREAM_DETAIL"), "{html}");
    assert!(html.contains("nicht übernommen"), "{html}");
}

#[tokio::test]
async fn progress_delete_sends_the_dashboard_keys() {
    let Some(s) = setup("progress_delete_sends_the_dashboard_keys").await else {
        return;
    };
    s.profiles().await;
    // Series: the stored key and the series id (as the Nuvio dashboard does).
    s.expect_rpc(
        "sync_delete_watch_progress",
        json!({"p_keys": ["tt0903747_s1e2", "tt0903747"], "p_profile_id": 2}),
        1,
    )
    .await;
    // Film: the key equals the id.
    s.expect_rpc(
        "sync_delete_watch_progress",
        json!({"p_keys": ["tt0133093"], "p_profile_id": 2}),
        1,
    )
    .await;

    let response = s
        .send(s.b.post(
            "/manage/fortschritt/loeschen?profil=2",
            &[
                ("progress_key", "tt0903747_s1e2"),
                ("content_id", "tt0903747"),
                ("content_type", "series"),
                ("season", "1"),
                ("episode", "2"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/fortschritt?profil=2");
    let response = s
        .send(s.b.post(
            "/manage/fortschritt/loeschen?profil=2",
            &[
                ("progress_key", "tt0133093"),
                ("content_id", "tt0133093"),
                ("content_type", "movie"),
                ("season", ""),
                ("episode", ""),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn progress_delete_all_pulls_everything_and_deletes_all_keys() {
    let Some(s) = setup("progress_delete_all_pulls_everything_and_deletes_all_keys").await else {
        return;
    };
    s.profiles().await;
    // Without a limit, like the dashboard's "Delete all"; afterwards empty.
    s.rpc_once(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1}),
        progress_rows(),
    )
    .await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1}),
        json!([]),
    )
    .await;
    s.expect_rpc(
        "sync_delete_watch_progress",
        json!({"p_keys": ["tt0133093", "tt0903747_s1e2", "tt0903747"], "p_profile_id": 1}),
        1,
    )
    .await;

    let response = s
        .send(s.b.post("/manage/fortschritt/alle-loeschen?profil=1", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/fortschritt?profil=1");
}

#[tokio::test]
async fn progress_rejects_invalid_profile() {
    let Some(s) = setup("progress_rejects_invalid_profile").await else {
        return;
    };
    s.forbid_rpc("sync_pull_watch_progress").await;
    let response = s.send(s.b.get("/manage/fortschritt?profil=9")).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // A profile the account does not have.
    s.profiles().await;
    let response = s.send(s.b.get("/manage/fortschritt?profil=5")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// Bibliothek
// ---------------------------------------------------------------------------

fn library_row(i: usize) -> Value {
    json!({"id": format!("lib-{i}"), "content_id": format!("tt{:07}", 1000 + i), "content_type": "movie",
           "name": format!("Film {i}"), "poster": null, "poster_shape": "POSTER",
           "added_at": 1_795_000_000_000_i64 - i as i64 * 1000, "profile_id": 1})
}

#[tokio::test]
async fn library_lists_all_items_sixty_per_page() {
    let Some(s) = setup("library_lists_all_items_sixty_per_page").await else {
        return;
    };
    s.profiles().await;
    let rows: Vec<Value> = (0..61).map(library_row).collect();
    s.rpc(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 0, "p_profile_id": 1}),
        Value::Array(rows),
    )
    .await;

    let response = s.send(s.b.get("/manage/bibliothek")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains("61 Einträge gespeichert · zeige 1–60"),
        "{html}"
    );
    assert!(html.contains("Film 0<"), "{html}");
    assert!(html.contains("tt0001059"), "{html}");
    // Tiles in a grid like Nuvio's "Library", not the progress cards.
    assert!(html.contains(r#"<ul class="library-grid mt-6">"#), "{html}");
    assert!(
        html.contains(r#"<li class="media-card library-tile">"#),
        "{html}"
    );
    assert!(!html.contains("media-card-lg"), "{html}");
    // The type as a chip; without TMDB no year.
    assert!(
        html.contains(r#"<p class="library-tile-meta"><span class="media-type">Film</span></p>"#),
        "{html}"
    );
    assert!(!html.contains("tt0001060"), "{html}");
    assert!(
        html.contains(r#"href="/manage/bibliothek?profil=1&seite=2""#),
        "{html}"
    );

    let html = body_text(s.send(s.b.get("/manage/bibliothek?seite=2")).await).await;
    assert!(html.contains("tt0001060"), "{html}");
    assert!(!html.contains("tt0001059"), "{html}");
    assert!(html.contains("zeige 61–61"), "{html}");
}

#[tokio::test]
async fn library_pages_through_the_snapshot_in_steps_of_500() {
    let Some(s) = setup("library_pages_through_the_snapshot_in_steps_of_500").await else {
        return;
    };
    s.profiles().await;
    let first: Vec<Value> = (0..500).map(library_row).collect();
    s.rpc(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 0, "p_profile_id": 2}),
        Value::Array(first),
    )
    .await;
    s.rpc(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 500, "p_profile_id": 2}),
        json!([library_row(500)]),
    )
    .await;
    let html = body_text(s.send(s.b.get("/manage/bibliothek?profil=2")).await).await;
    assert!(html.contains("501 Einträge gespeichert"), "{html}");
}

#[tokio::test]
async fn library_add_pushes_item_and_refuses_duplicates() {
    let Some(s) = setup("library_add_pushes_item_and_refuses_duplicates").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 0, "p_profile_id": 1}),
        json!([library_row(0)]),
    )
    .await;
    s.accept_rpc("sync_push_library_items").await;

    let before = now_ms();
    let response = s
        .send(s.b.post(
            "/manage/bibliothek/hinzufuegen?profil=1",
            &[
                ("content_id", "tt0944947"),
                ("content_type", "series"),
                ("name", " Game of Thrones "),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/bibliothek?profil=1");
    let bodies = s.bodies("sync_push_library_items").await;
    assert_eq!(bodies.len(), 1);
    let item = &bodies[0]["p_items"][0];
    let added_at = item["added_at"].as_i64().unwrap();
    assert!(added_at >= before && added_at <= now_ms() + 1000);
    assert_eq!(
        bodies[0],
        json!({
            "p_items": [{
                "content_id": "tt0944947", "content_type": "series", "name": "Game of Thrones",
                "poster": null, "poster_shape": "POSTER", "background": null, "description": null,
                "release_info": null, "imdb_rating": null, "genres": [], "addon_base_url": null,
                "added_at": added_at
            }],
            "p_profile_id": 1
        })
    );

    // Already saved: the push would overwrite its metadata.
    let response = s
        .send(s.b.post(
            "/manage/bibliothek/hinzufuegen?profil=1",
            &[
                ("content_id", "tt0001000"),
                ("content_type", "movie"),
                ("name", ""),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("bereits in der Bibliothek"), "{html}");
    assert_eq!(s.bodies("sync_push_library_items").await.len(), 1);
}

#[tokio::test]
async fn library_delete_and_delete_all() {
    let Some(s) = setup("library_delete_and_delete_all").await else {
        return;
    };
    s.profiles().await;
    s.expect_rpc(
        "sync_delete_library_items",
        json!({"p_keys": [{"content_id": "tt0944947", "content_type": "series"}], "p_profile_id": 3}),
        1,
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/bibliothek/loeschen?profil=3",
            &[("content_id", "tt0944947"), ("content_type", "series")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/bibliothek?profil=3");

    // Delete all: the first 500 again and again, deleted in one batch each.
    s.rpc_once(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 0, "p_profile_id": 1}),
        json!([library_row(0), library_row(1)]),
    )
    .await;
    s.rpc(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 0, "p_profile_id": 1}),
        json!([]),
    )
    .await;
    s.expect_rpc(
        "sync_delete_library_items",
        json!({"p_keys": [
            {"content_id": "tt0001000", "content_type": "movie"},
            {"content_id": "tt0001001", "content_type": "movie"}
        ], "p_profile_id": 1}),
        1,
    )
    .await;
    let response = s
        .send(s.b.post("/manage/bibliothek/alle-loeschen?profil=1", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/bibliothek?profil=1");
}

// ---------------------------------------------------------------------------
// Gesehen
// ---------------------------------------------------------------------------

fn watched_rows() -> Value {
    json!([
        {"id": "w1", "content_id": "tt0903747", "content_type": "series", "title": "Breaking Bad",
         "season": 1, "episode": 2, "watched_at": 1_795_000_000_000_i64, "profile_id": 1},
        {"id": "w2", "content_id": "tt0903747", "content_type": "series", "title": "Breaking Bad",
         "season": 1, "episode": 1, "watched_at": 1_794_000_000_000_i64, "profile_id": 1},
        {"id": "w3", "content_id": "tt0133093", "content_type": "movie", "title": "",
         "season": null, "episode": null, "watched_at": 1_793_000_000_000_i64, "profile_id": 1}
    ])
}

/// The exact count the dashboard reads: `select=id` with `Prefer: count=exact`.
async fn mount_watched_count(s: &Setup, profile: u8, total: u64) {
    Mock::given(method("GET"))
        .and(path("/rest/v1/watched_items"))
        .and(query_param("select", "id"))
        .and(query_param("user_id", format!("eq.{}", s.user)))
        .and(query_param("profile_id", format!("eq.{profile}")))
        .and(has_header("prefer", "count=exact"))
        .and(has_header("range", "0-0"))
        .and(has_header("apikey", "anon-key"))
        .and(has_header("authorization", s.b.bearer().as_str()))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", format!("0-0/{total}").as_str())
                .set_body_json(json!([{"id": "w1"}])),
        )
        .mount(&s.gateway)
        .await;
}

#[tokio::test]
async fn watched_lists_a_page_of_fifty_with_navigation() {
    let Some(s) = setup("watched_lists_a_page_of_fifty_with_navigation").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watched_items",
        json!({"p_page": 2, "p_page_size": 50, "p_profile_id": 1}),
        watched_rows(),
    )
    .await;
    mount_watched_count(&s, 1, 120).await;

    let response = s.send(s.b.get("/manage/gesehen?seite=2")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("3 Einträge · 2 Titel auf Seite 2"), "{html}");
    // The same large card as "Fortschritt".
    assert!(
        html.contains(r#"<li class="media-card media-card-lg">"#),
        "{html}"
    );
    assert!(html.contains("Breaking Bad"), "{html}");
    assert!(html.contains("tt0133093"), "{html}");
    assert!(html.contains("S01E02"), "{html}");
    // 11:06 UTC in Berlin's winter time.
    assert!(html.contains("18.11.2026, 12:06"), "{html}");
    assert!(!html.contains("UTC"), "{html}");
    // 100 < 120: there is a third page.
    assert!(
        html.contains(r#"href="/manage/gesehen?profil=1&seite=1""#),
        "{html}"
    );
    assert!(
        html.contains(r#"href="/manage/gesehen?profil=1&seite=3""#),
        "{html}"
    );
}

#[tokio::test]
async fn watched_last_page_has_no_next_link() {
    let Some(s) = setup("watched_last_page_has_no_next_link").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watched_items",
        json!({"p_page": 1, "p_page_size": 50, "p_profile_id": 2}),
        watched_rows(),
    )
    .await;
    mount_watched_count(&s, 2, 3).await;
    let html = body_text(s.send(s.b.get("/manage/gesehen?profil=2")).await).await;
    assert!(html.contains("3 Einträge · 2 Titel auf Seite 1"), "{html}");
    assert!(!html.contains("seite=2"), "{html}");
}

#[tokio::test]
async fn watched_add_pushes_item() {
    let Some(s) = setup("watched_add_pushes_item").await else {
        return;
    };
    s.profiles().await;
    // 2026-11-20 20:15 in Berlin (CET) = 19:15 UTC
    s.expect_rpc(
        "sync_push_watched_items",
        json!({"p_items": [{
            "content_id": "tt0903747", "content_type": "series", "title": "Breaking Bad",
            "season": 2, "episode": 5, "watched_at": 1_795_202_100_000_i64
        }], "p_profile_id": 2}),
        1,
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/gesehen/hinzufuegen?profil=2",
            &[
                ("content_id", "tt0903747"),
                ("content_type", "series"),
                ("name", "Breaking Bad"),
                ("season", "2"),
                ("episode", "5"),
                ("watched_at", "2026-11-20T20:15"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/gesehen?profil=2");

    // A film without a date: now, no season or episode.
    s.accept_rpc("sync_push_watched_items").await;
    let before = now_ms();
    s.send(s.b.post(
        "/manage/gesehen/hinzufuegen?profil=1",
        &[
            ("content_id", "tt0133093"),
            ("content_type", "movie"),
            ("name", ""),
            ("watched_at", ""),
        ],
    ))
    .await;
    let bodies = s.bodies("sync_push_watched_items").await;
    let item = &bodies[1]["p_items"][0];
    let at = item["watched_at"].as_i64().unwrap();
    assert!(at >= before && at <= now_ms() + 1000);
    assert_eq!(
        item,
        &json!({"content_id": "tt0133093", "content_type": "movie", "title": "",
                "season": null, "episode": null, "watched_at": at})
    );
}

#[tokio::test]
async fn watched_add_rejects_half_an_episode() {
    let Some(s) = setup("watched_add_rejects_half_an_episode").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watched_items",
        json!({"p_page": 1, "p_page_size": 50, "p_profile_id": 1}),
        watched_rows(),
    )
    .await;
    mount_watched_count(&s, 1, 3).await;
    s.forbid_rpc("sync_push_watched_items").await;
    let response = s
        .send(s.b.post(
            "/manage/gesehen/hinzufuegen?profil=1",
            &[
                ("content_id", "tt0903747"),
                ("content_type", "series"),
                ("season", "1"),
                ("episode", ""),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("Staffel und Folge"), "{html}");
    let response = s
        .send(s.b.post(
            "/manage/gesehen/hinzufuegen?profil=1",
            &[
                ("content_id", "tt0903747"),
                ("content_type", "movie"),
                ("watched_at", "gestern"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    // Non-ASCII input is refused, not a panic.
    let response = s
        .send(s.b.post(
            "/manage/gesehen/hinzufuegen?profil=1",
            &[
                ("content_id", "tt0903747"),
                ("content_type", "movie"),
                ("watched_at", "202ä-11-27T10:00"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body_text(response).await.contains("gültiges Datum"));
    // 29.03.2026 02:30 does not exist in Berlin (clock change).
    let response = s
        .send(s.b.post(
            "/manage/gesehen/hinzufuegen?profil=1",
            &[
                ("content_id", "tt0903747"),
                ("content_type", "movie"),
                ("watched_at", "2026-03-29T02:30"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body_text(response).await.contains("Zeitumstellung"));
}

#[tokio::test]
async fn watched_delete_and_delete_all() {
    let Some(s) = setup("watched_delete_and_delete_all").await else {
        return;
    };
    s.profiles().await;
    s.expect_rpc(
        "sync_delete_watched_items",
        json!({"p_keys": [{"content_id": "tt0903747", "season": 1, "episode": 2}], "p_profile_id": 1}),
        1,
    )
    .await;
    s.expect_rpc(
        "sync_delete_watched_items",
        json!({"p_keys": [{"content_id": "tt0133093"}], "p_profile_id": 1}),
        1,
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/gesehen/loeschen?profil=1&seite=2",
            &[
                ("content_id", "tt0903747"),
                ("season", "1"),
                ("episode", "2"),
                ("seite", "2"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/gesehen?profil=1&seite=2");
    let response = s
        .send(s.b.post(
            "/manage/gesehen/loeschen?profil=1",
            &[("content_id", "tt0133093"), ("season", ""), ("episode", "")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    // Delete all: pages of 1000 from the start, as the dashboard does.
    s.rpc_once(
        "sync_pull_watched_items",
        json!({"p_page": 1, "p_page_size": 1000, "p_profile_id": 2}),
        watched_rows(),
    )
    .await;
    s.rpc(
        "sync_pull_watched_items",
        json!({"p_page": 1, "p_page_size": 1000, "p_profile_id": 2}),
        json!([]),
    )
    .await;
    s.expect_rpc(
        "sync_delete_watched_items",
        json!({"p_keys": [
            {"content_id": "tt0903747", "season": 1, "episode": 2},
            {"content_id": "tt0903747", "season": 1, "episode": 1},
            {"content_id": "tt0133093"}
        ], "p_profile_id": 2}),
        1,
    )
    .await;
    let response = s
        .send(s.b.post("/manage/gesehen/alle-loeschen?profil=2", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/gesehen?profil=2");
}

/// A series only this test's TVDB knows (`tvdb:990001`), so the cached
/// list of the add-on's `meta` belongs to it alone.
const TVDB_SERIES: u64 = 990_001;

/// TVDB with [`TVDB_SERIES`]: two episodes, German, in every order.
async fn tvdb_with_series() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "tvdb-token"}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/series/{TVDB_SERIES}/extended")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "id": TVDB_SERIES, "name": "Testserie", "overview": "Text.",
            "seasonTypes": [{"type": "default"}]
        }})))
        .mount(&server)
        .await;
    let episodes = json!({"data": {"episodes": [
        {"id": 5001, "seasonNumber": 1, "number": 1, "name": "Der Anfang", "overview": "Text."},
        {"id": 5002, "seasonNumber": 1, "number": 2, "name": "Das Ende", "overview": "Text."}
    ]}, "links": {"next": null}});
    for order in ["default", "dvd", "absolute"] {
        Mock::given(method("GET"))
            .and(path(format!("/series/{TVDB_SERIES}/episodes/{order}/deu")))
            .respond_with(ResponseTemplate::new(200).set_body_json(episodes.clone()))
            .mount(&server)
            .await;
    }
    server
}

/// Builds the add-on's `meta` of [`TVDB_SERIES`] once, so its list is cached.
async fn cache_series_meta(s: &Setup) {
    let tvdb = tvdb_with_series().await;
    let mut state = s.state.clone();
    state.tvdb = std::sync::Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    let pool = common::pool(&s.db_url).await;
    let set_key = |value: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            tivio::tivio_keys::set_in(
                &mut conn,
                &common::SECRET_KEY,
                tivio::tivio_keys::TVDB_APIKEY,
                value,
            )
            .await
            .unwrap();
        }
    };
    set_key(Some("tvdb-key")).await;
    let built = tivio::series_meta::build(
        &state,
        &tivio::series_meta::SeriesKey::Tvdb(TVDB_SERIES),
        tivio::db::ProfileRef {
            user_id: s.user,
            profile_index: 1,
        },
    )
    .await;
    set_key(None).await;
    let meta = built.unwrap();
    assert_eq!(meta["meta"]["videos"][1]["id"], "tvdb:990001:tvdb:5002");
}

/// Rows with a fixed episode id show title and numbers of Tivio's cached
/// `meta` (not the stored numbers); unknown ids and rows without one stay
/// as before. Deleting such a row names its video_id.
#[tokio::test]
async fn pages_show_tvdb_episode_title() {
    let Some(s) = setup("pages_show_tvdb_episode_title").await else {
        return;
    };
    cache_series_meta(&s).await;
    s.profiles().await;
    s.rpc(
        "sync_pull_watched_items",
        json!({"p_page": 1, "p_page_size": 50, "p_profile_id": 1}),
        json!([
            {"id": "w1", "content_id": "tvdb:990001", "content_type": "series", "title": "",
             "season": 3, "episode": 7, "watched_at": 1_795_000_000_000_i64, "profile_id": 1,
             "video_id": "tvdb:990001:tvdb:5002"},
            {"id": "w2", "content_id": "tvdb:990001", "content_type": "series", "title": "",
             "season": 2, "episode": 5, "watched_at": 1_794_000_000_000_i64, "profile_id": 1,
             "video_id": "tvdb:990001:tvdb:9999"},
            {"id": "w3", "content_id": "tt0903747", "content_type": "series", "title": "Breaking Bad",
             "season": 1, "episode": 4, "watched_at": 1_793_000_000_000_i64, "profile_id": 1,
             "video_id": null}
        ]),
    )
    .await;
    mount_watched_count(&s, 1, 3).await;
    let html = body_text(s.send(s.b.get("/manage/gesehen")).await).await;
    assert!(html.contains("S01E02"), "{html}");
    assert!(html.contains("Das Ende"), "{html}");
    assert!(!html.contains("S03E07"), "{html}");
    assert!(html.contains("S02E05"), "{html}");
    assert!(html.contains("S01E04"), "{html}");
    assert!(
        html.contains(r#"<input type="hidden" name="video_id" value="tvdb:990001:tvdb:5002">"#),
        "{html}"
    );

    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        json!([
            {"id": "p1", "progress_key": "tvdb:990001_s4e4", "content_id": "tvdb:990001",
             "content_type": "series", "video_id": "tvdb:990001:tvdb:5001", "season": 4, "episode": 4,
             "position": 600_000, "duration": 2_700_000, "last_watched": 1_795_000_000_000_i64,
             "profile_id": 1}
        ]),
    )
    .await;
    let html = body_text(s.send(s.b.get("/manage/fortschritt")).await).await;
    assert!(html.contains("S01E01"), "{html}");
    assert!(html.contains("Der Anfang"), "{html}");
    assert!(!html.contains("S04E04"), "{html}");

    s.expect_rpc(
        "sync_delete_watched_items",
        json!({"p_keys": [{"content_id": "tvdb:990001", "season": 3, "episode": 7,
                           "video_id": "tvdb:990001:tvdb:5002"}], "p_profile_id": 1}),
        1,
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/gesehen/loeschen?profil=1",
            &[
                ("content_id", "tvdb:990001"),
                ("season", "3"),
                ("episode", "7"),
                ("video_id", "tvdb:990001:tvdb:5002"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

// ---------------------------------------------------------------------------
// Übersicht
// ---------------------------------------------------------------------------

/// The visible (not managed) add-ons of `profile`: `total`.
async fn mount_addon_count(s: &Setup, profile: u8, total: u64) {
    Mock::given(method("GET"))
        .and(path("/rest/v1/addons"))
        .and(query_param("select", "id"))
        .and(query_param("user_id", format!("eq.{}", s.user)))
        .and(query_param("profile_id", format!("eq.{profile}")))
        .and(query_param("managed_by", "is.null"))
        .and(has_header("prefer", "count=exact"))
        .and(has_header("range", "0-0"))
        .and(has_header("apikey", "anon-key"))
        .and(has_header("authorization", s.b.bearer().as_str()))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", format!("0-0/{total}").as_str())
                .set_body_json(json!([{"id": "a1"}])),
        )
        .mount(&s.gateway)
        .await;
}

async fn mount_overview(s: &Setup) {
    s.profiles().await;
    // `get_sync_overview` counts the managed Tivio add-on too (4); the tile
    // shows the visible ones (3), as the add-ons page does.
    mount_addon_count(s, 1, 3).await;
    s.rpc(
        "get_sync_overview",
        json!({}),
        json!({
            "addons": {"1": 4, "2": 7},
            "library_items": {"1": 11, "3": 5},
            "watch_progress": {"1": 3, "3": 9},
            "watched_items": {"1": 42, "3": 1},
            "profiles": {}
        }),
    )
    .await;
    s.rpc(
        "sync_pull_collections",
        json!({"p_profile_id": 1}),
        json!([{"profile_id": 1, "collections_json": [{"id": "a"}, {"id": "b"}], "updated_at": null}]),
    )
    .await;
    s.rpc(
        "sync_pull_collections",
        json!({"p_profile_id": 3}),
        json!([]),
    )
    .await;
    s.rpc(
        "list_my_sessions",
        json!({}),
        json!([
            {"session_id": "s0", "last_active_at": "2026-11-27T21:00:00+00:00", "client_name": "Nuvio Web", "is_current": true},
            {"session_id": "s1", "last_active_at": "2026-11-27T19:17:38.5+00:00", "client_name": "Nuvio TV", "is_current": false},
            {"session_id": "s2", "last_active_at": "2026-11-26T08:00:00+00:00", "client_name": "Nuvio Mobile"}
        ]),
    )
    .await;
}

/// The counter card with `label` shows `value`.
fn counter(html: &str, label: &str, value: i64) -> bool {
    html.contains(&format!(
        r#"<span class="stat-number">{value}</span><span class="stat-label">{label}</span>"#
    ))
}

#[tokio::test]
async fn overview_shows_sync_counters_and_last_sync() {
    let Some(s) = setup("overview_shows_sync_counters_and_last_sync").await else {
        return;
    };
    mount_overview(&s).await;

    let response = s.send(s.b.get("/manage")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Synchronisierte Daten"), "{html}");
    // Plugins were removed: no tile, no link.
    assert!(!html.contains("Plugins"), "{html}");
    assert!(!html.contains("/manage/plugins"), "{html}");
    assert!(counter(&html, "Add-ons", 3), "{html}");
    assert!(counter(&html, "Fortschritt", 3), "{html}");
    assert!(counter(&html, "Bibliothek", 11), "{html}");
    assert!(counter(&html, "Sammlungen", 2), "{html}");
    assert!(counter(&html, "Gesehen", 42), "{html}");
    assert!(html.contains("Letzte App-Aktivität"));
    // 19:17 UTC in Berlin; the current session (22:00 local) does not count.
    assert!(html.contains("27.11.2026, 20:17"), "{html}");
    assert!(!html.contains("22:00"), "{html}");
    assert!(html.contains(r#"href="/manage/fortschritt""#), "{html}");
    // The Tivio parts are still there.
    assert!(html.contains(r#"id="profiles-heading""#));
    // The sidebar shows the tile's add-on count without a second request.
    assert!(html.contains(r#"data-addon-badge="3""#), "{html}");
    let addon_requests = |requests: Vec<wiremock::Request>| {
        requests
            .iter()
            .filter(|r| r.url.path() == "/rest/v1/addons")
            .count()
    };
    assert_eq!(
        addon_requests(s.gateway.received_requests().await.unwrap()),
        1
    );

    // Profile 3 uses profile 1's add-ons.
    let html = body_text(s.send(s.b.get("/manage?profil=3")).await).await;
    assert!(html.contains("Gast"), "{html}");
    assert!(counter(&html, "Add-ons", 3), "{html}");
    assert!(counter(&html, "Fortschritt", 9), "{html}");
    assert!(counter(&html, "Bibliothek", 5), "{html}");
    assert!(counter(&html, "Sammlungen", 0), "{html}");
    assert!(counter(&html, "Gesehen", 1), "{html}");
    assert!(html.contains(r#"href="/manage/bibliothek""#), "{html}");
}

#[tokio::test]
async fn overview_renders_without_gateway() {
    let Some(db_url) = common::db_url("overview_renders_without_gateway") else {
        return;
    };
    // Gateway unreachable (the default test URL has nothing listening).
    let gotrue = MockServer::start().await;
    let state = common::state(&db_url, &gotrue.uri()).await;
    let app = tivio::app(state, web::routes());
    let (user, _) = common::create_user(&db_url).await;
    let b = browser(user);
    let response = app.oneshot(b.get("/manage")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains(r#"id="profiles-heading""#), "{html}");
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar"),
        "{html}"
    );
    assert!(!html.contains("stat-label"), "{html}");
}

// ---------------------------------------------------------------------------
// Fix round 1
// ---------------------------------------------------------------------------

/// GoTrue renews the session, exactly `times` times.
async fn mount_refresh(s: &Setup, fresh: &str, times: u64) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": fresh,
            "refresh_token": "rt-neu",
            "expires_in": 3600,
            "expires_at": common::now() + 3600,
            "user": { "id": s.user },
        })))
        .expect(times)
        .mount(&s.gotrue)
        .await;
}

fn session_cookie(response: &Response) -> Option<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .find(|c| c.starts_with("tivio_session="))
        .map(|c| c.split(';').next().unwrap().to_owned())
}

/// The overview never logs out because of the gateway: a 401 after a successful
/// renewal shows the Tivio parts with the notice and keeps the session.
#[tokio::test]
async fn overview_gateway_401_after_refresh_keeps_the_session() {
    let Some(s) = setup("overview_gateway_401_after_refresh_keeps_the_session").await else {
        return;
    };
    let fresh = common::access_token(s.user, 3700);
    mount_refresh(&s, &fresh, 1).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get("/manage")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = session_cookie(&response).expect("renewed session cookie");
    assert_ne!(cookie, "tivio_session=", "not a logout");
    let html = body_text(response).await;
    assert!(html.contains(r#"id="profiles-heading""#), "{html}");
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar"),
        "{html}"
    );
}

/// `sync_pull_profiles` for any token (before and after a renewal).
async fn mount_profiles_any_token(s: &Setup) {
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"profile_index": 2, "name": "Kinder", "uses_primary_addons": false,
             "uses_primary_plugins": false, "avatar_color_hex": "#FF8800"}
        ])))
        .mount(&s.gateway)
        .await;
}

/// R38 on a list page: the profile read meets a gateway 401 after a successful
/// renewal. Friendly error, renewed session, no logout.
#[tokio::test]
async fn list_page_gateway_401_after_refresh_keeps_the_session() {
    let Some(s) = setup("list_page_gateway_401_after_refresh_keeps_the_session").await else {
        return;
    };
    let fresh = common::access_token(s.user, 3700);
    mount_refresh(&s, &fresh, 1).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get("/manage/fortschritt?profil=1")).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let cookie = session_cookie(&response).expect("renewed session cookie");
    assert_ne!(cookie, "tivio_session=", "not a logout");
    let html = body_text(response).await;
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar"),
        "{html}"
    );
}

/// R38 on a write: the push meets a gateway 401 after a successful renewal.
/// The list is shown again with the friendly error; the session stays.
#[tokio::test]
async fn write_gateway_401_after_refresh_keeps_the_session() {
    let Some(s) = setup("write_gateway_401_after_refresh_keeps_the_session").await else {
        return;
    };
    let fresh = common::access_token(s.user, 3700);
    mount_refresh(&s, &fresh, 1).await;
    mount_profiles_any_token(&s).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_watch_progress"))
        .respond_with(ResponseTemplate::new(200).set_body_json(progress_rows()))
        .mount(&s.gateway)
        .await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_push_watch_progress"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&s.gateway)
        .await;
    let response = s
        .send(s.b.post(
            "/manage/fortschritt/hinzufuegen?profil=1",
            &[
                ("content_id", "tt1"),
                ("content_type", "movie"),
                ("position", "1"),
                ("duration", "2"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let cookie = session_cookie(&response).expect("renewed session cookie");
    assert_ne!(cookie, "tivio_session=", "not a logout");
    let html = body_text(response).await;
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar"),
        "{html}"
    );
}

/// R38 on the watched count: a gateway 401 after a successful renewal only
/// costs the exact count, not the session.
#[tokio::test]
async fn watched_count_gateway_401_after_refresh_keeps_the_session() {
    let Some(s) = setup("watched_count_gateway_401_after_refresh_keeps_the_session").await else {
        return;
    };
    let fresh = common::access_token(s.user, 3700);
    mount_refresh(&s, &fresh, 1).await;
    mount_profiles_any_token(&s).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_watched_items"))
        .respond_with(ResponseTemplate::new(200).set_body_json(watched_rows()))
        .mount(&s.gateway)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/v1/watched_items"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get("/manage/gesehen")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = session_cookie(&response).expect("renewed session cookie");
    assert_ne!(cookie, "tivio_session=", "not a logout");
    assert!(body_text(response).await.contains("Breaking Bad"));
}

/// When GoTrue refuses the renewal, the session is over.
#[tokio::test]
async fn overview_refused_refresh_logs_out() {
    let Some(s) = setup("overview_refused_refresh_logs_out").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
        .mount(&s.gotrue)
        .await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get("/manage")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
    assert_eq!(session_cookie(&response).as_deref(), Some("tivio_session="));
}

/// An entry the RPC skips (newer watched record, later deletion) is
/// reported, not shown as success.
#[tokio::test]
async fn progress_add_skipped_by_the_rpc_is_reported() {
    let Some(s) = setup("progress_add_skipped_by_the_rpc_is_reported").await else {
        return;
    };
    s.profiles().await;
    s.accept_rpc("sync_push_watch_progress").await;
    // The re-read does not contain the new entry.
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        progress_rows(),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/fortschritt/hinzufuegen?profil=1",
            &[
                ("content_id", "tt0111161"),
                ("content_type", "movie"),
                ("position", "10"),
                ("duration", "142"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("nicht übernommen"), "{html}");
    assert!(html.contains("tt0133093"), "{html}");
    assert_eq!(s.bodies("sync_push_watch_progress").await.len(), 1);
}

/// Stored keys go out unchanged; rows the RPC does not remove end the loop
/// with a message instead of a silent success.
#[tokio::test]
async fn delete_all_sends_stored_keys_and_reports_leftovers() {
    let Some(s) = setup("delete_all_sends_stored_keys_and_reports_leftovers").await else {
        return;
    };
    s.profiles().await;
    let stuck = json!([
        {"progress_key": " tt9 ", "content_id": " tt9", "content_type": "movie",
         "position": 1, "duration": 2, "last_watched": 1}
    ]);
    // Every read still finds the row.
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1}),
        stuck.clone(),
    )
    .await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        stuck,
    )
    .await;
    s.expect_rpc(
        "sync_delete_watch_progress",
        json!({"p_keys": [" tt9 ", " tt9"], "p_profile_id": 1}),
        1,
    )
    .await;
    let response = s
        .send(s.b.post("/manage/fortschritt/alle-loeschen?profil=1", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(html.contains("Nicht alle Einträge"), "{html}");
}

// ---------------------------------------------------------------------------
// Cards of Bibliothek and Gesehen
// ---------------------------------------------------------------------------

/// Library rows show their own poster and description; TMDB is asked only
/// for a row without name or poster, and only fills what is missing.
fn library_meta_rows() -> Value {
    json!([
        {"content_id": "tt27419420", "content_type": "movie", "name": "Street Fighter (Addon)",
         "poster": "https://images.example.org/sf.jpg", "description": "English add-on text.",
         "added_at": 1_795_000_000_000_i64},
        {"content_id": "tt0903747", "content_type": "series", "name": "",
         "poster": null, "description": null, "added_at": 1_794_000_000_000_i64},
        {"content_id": "tt0816692", "content_type": "movie", "name": "Interstellar",
         "poster": "javascript:alert(1)", "description": "Eigene Beschreibung.",
         "added_at": 1_793_000_000_000_i64},
        {"content_id": "tt0133093", "content_type": "movie", "name": "Matrix (Addon)",
         "poster": "https://images.example.org/matrix.jpg", "description": "Vom Add-on.",
         "added_at": 1_792_500_000_000_i64},
        {"content_id": "kitsu:1", "content_type": "series", "name": "",
         "poster": "http://insecure.example.org/p.jpg", "added_at": 1_792_000_000_000_i64}
    ])
}

/// Library cards show TMDB's title, poster and overview like progress and
/// watched; the add-on's stored values only where TMDB has nothing.
#[tokio::test]
async fn library_cards_show_tmdb_metadata_over_stored() {
    let Some(s) = setup_with_tmdb("library_cards_show_tmdb_metadata_over_stored").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 0, "p_profile_id": 1}),
        library_meta_rows(),
    )
    .await;
    tmdb_find(
        &s,
        "tt27419420",
        "movie_results",
        json!({"id": 1, "title": "Street Fighter", "poster_path": "/sf.jpg",
               "overview": "Deutsche Beschreibung.", "release_date": "2026-10-16"}),
    )
    .await;
    tmdb_find(
        &s,
        "tt0903747",
        "tv_results",
        json!({"id": 1396, "name": "Breaking Bad", "poster_path": "/bb.jpg", "overview": "Von TMDB.",
               "first_air_date": "2008-01-20"}),
    )
    .await;
    // TMDB knows the title, but has no poster or overview in the language.
    tmdb_find(
        &s,
        "tt0133093",
        "movie_results",
        json!({"id": 603, "title": "Matrix", "poster_path": null, "overview": ""}),
    )
    .await;
    // TMDB fails: the stored values.
    Mock::given(method("GET"))
        .and(path("/3/find/tt0816692"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&s.tmdb)
        .await;
    s.forbid_rpc("sync_push_library_items").await;

    let html = body_text(s.send(s.b.get("/manage/bibliothek")).await).await;
    // TMDB wins over the add-on's name, poster and English text.
    assert!(
        html.contains(
            r#"class="library-tile-title" title="Street Fighter — Deutsche Beschreibung.">Street Fighter</h2>"#
        ),
        "{html}"
    );
    assert!(
        html.contains("https://image.tmdb.org/t/p/w185/sf.jpg"),
        "{html}"
    );
    assert!(html.contains("Deutsche Beschreibung."), "{html}");
    assert!(!html.contains("Street Fighter (Addon)"), "{html}");
    assert!(!html.contains("images.example.org/sf.jpg"), "{html}");
    assert!(!html.contains("English add-on text."), "{html}");
    // No name stored: TMDB as before.
    assert!(
        html.contains(
            r#"class="library-tile-title" title="Breaking Bad — Von TMDB.">Breaking Bad</h2>"#
        ),
        "{html}"
    );
    assert!(html.contains("Von TMDB."), "{html}");
    // TMDB without poster and overview: those stay the stored ones.
    assert!(
        html.contains(r#"class="library-tile-title" title="Matrix — Vom Add-on.">Matrix</h2>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"src="https://images.example.org/matrix.jpg""#),
        "{html}"
    );
    assert!(html.contains("Vom Add-on."), "{html}");
    // TMDB failed: stored name and description, the unusable poster not.
    assert!(!html.contains("javascript:"), "{html}");
    assert!(
        html.contains(
            r#"class="library-tile-title" title="Interstellar — Eigene Beschreibung.">Interstellar</h2>"#
        ),
        "{html}"
    );
    assert!(html.contains("Eigene Beschreibung."), "{html}");
    // Not a TMDB id: the id.
    assert!(!html.contains("insecure.example.org"), "{html}");
    assert!(
        html.contains(r#"class="library-tile-title" title="kitsu:1">kitsu:1</h2>"#),
        "{html}"
    );
    // TMDB's year beside the type chip; none without a date or TMDB.
    assert!(
        html.contains(
            r#"<span class="media-type">Film</span><span class="library-tile-year">2026</span>"#
        ),
        "{html}"
    );
    assert!(
        html.contains(
            r#"<span class="media-type">Serie</span><span class="library-tile-year">2008</span>"#
        ),
        "{html}"
    );
    assert_eq!(html.matches("library-tile-year").count(), 2, "{html}");
    // The tile shows neither the description nor the date added: the
    // description is only the title's tooltip.
    assert!(!html.contains("media-overview"), "{html}");
    assert!(!html.contains(">Deutsche Beschreibung."), "{html}");
    assert!(!html.contains("Hinzugefügt"), "{html}");
}

/// Without a TMDB key the library shows the stored values and asks nobody.
#[tokio::test]
async fn library_without_tmdb_shows_the_stored_values() {
    let Some(s) = setup("library_without_tmdb_shows_the_stored_values").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 0, "p_profile_id": 1}),
        library_meta_rows(),
    )
    .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&s.tmdb)
        .await;
    let html = body_text(s.send(s.b.get("/manage/bibliothek")).await).await;
    assert!(
        html.contains(
            r#"class="library-tile-title" title="Street Fighter (Addon) — English add-on text.">Street Fighter (Addon)</h2>"#
        ),
        "{html}"
    );
    assert!(
        html.contains(r#"src="https://images.example.org/sf.jpg""#),
        "{html}"
    );
    assert!(!html.contains("library-tile-year"), "{html}");
    assert!(
        html.contains(r#"class="library-tile-title" title="tt0903747">tt0903747</h2>"#),
        "{html}"
    );
}

/// The profile's language setting is read only when TMDB is on and the
/// page has cards to look up.
#[tokio::test]
async fn tmdb_language_is_read_only_when_needed() {
    // TMDB off: never read.
    let Some(s) = setup("tmdb_language_is_read_only_when_needed").await else {
        return;
    };
    s.profiles().await;
    s.forbid_rpc("sync_pull_profile_settings_blob").await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        progress_rows(),
    )
    .await;
    let html = body_text(s.send(s.b.get("/manage/fortschritt?ausblenden=0")).await).await;
    assert!(html.contains("tt0133093"), "{html}");

    // TMDB on, but nothing to look up: not read either.
    let Some(s) = setup_with_tmdb("tmdb_language_is_read_only_when_needed").await else {
        return;
    };
    s.profiles().await;
    s.forbid_rpc("sync_pull_profile_settings_blob").await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        json!([]),
    )
    .await;
    let response = s.send(s.b.get("/manage/fortschritt")).await;
    assert_eq!(response.status(), StatusCode::OK);
}

/// The profile's TMDB language setting decides the language of TMDB's
/// data (mobile before TV); without one the UI language.
#[tokio::test]
async fn tmdb_data_follows_the_profiles_language_setting() {
    let Some(s) = setup_with_tmdb("tmdb_data_follows_the_profiles_language_setting").await else {
        return;
    };
    s.profiles().await;
    let typed = |v: &str| json!({"features": {"tmdb_settings": {"tmdb_language": {"type": "string", "value": v}}}});
    let snapshot = |profil: i16, platform: &str, blob: Option<Value>| {
        let answer = match blob {
            Some(blob) => json!([{"settings_json": blob, "updated_at": "2026-12-01T10:00:00Z"}]),
            None => json!([]),
        };
        (
            json!({"p_platform": platform, "p_profile_id": profil}),
            answer,
        )
    };
    // Profile 1: mobile „en“, TV „de“ (mobile wins). Profile 2: TV „de“
    // only. Profile 3: no setting.
    for (profil, platform, blob) in [
        (1, "mobile", Some(typed("en"))),
        (1, "tv", Some(typed("de"))),
        (2, "mobile", None),
        (2, "tv", Some(typed("de"))),
        (3, "mobile", Some(json!({"version": 1}))),
        (3, "tv", None),
    ] {
        let (args, answer) = snapshot(profil, platform, blob);
        s.rpc("sync_pull_profile_settings_blob", args, answer).await;
    }
    for profil in [1, 2, 3] {
        s.rpc(
            "sync_pull_watched_items",
            json!({"p_page": 1, "p_page_size": 50, "p_profile_id": profil}),
            json!([{"content_id": "tt0133093", "content_type": "movie",
                    "watched_at": 1_795_000_000_000_i64}]),
        )
        .await;
        mount_watched_count(&s, profil as u8, 1).await;
    }
    for (language, overview) in [
        ("en", "Neo wakes up."),
        ("de", "Neo erwacht."),
        ("de-DE", "Neo erwacht (UI)."),
    ] {
        Mock::given(method("GET"))
            .and(path("/3/find/tt0133093"))
            .and(query_param("language", language))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "movie_results": [{"id": 603, "title": "Matrix", "overview": overview}]
            })))
            .expect(1)
            .mount(&s.tmdb)
            .await;
    }
    for (profil, overview) in [
        (1, "Neo wakes up."),
        (2, "Neo erwacht."),
        (3, "Neo erwacht (UI)."),
    ] {
        let html = body_text(
            s.send(s.b.get(&format!("/manage/gesehen?profil={profil}")))
                .await,
        )
        .await;
        assert!(html.contains(overview), "{profil}: {html}");
    }
}

/// Watched cards: TMDB poster and overview; a stored title wins; without
/// TMDB the id (or the stored title) as before.
#[tokio::test]
async fn watched_cards_use_tmdb_and_keep_stored_titles() {
    let Some(s) = setup_with_tmdb("watched_cards_use_tmdb_and_keep_stored_titles").await else {
        return;
    };
    s.profiles().await;
    s.rpc(
        "sync_pull_watched_items",
        json!({"p_page": 1, "p_page_size": 50, "p_profile_id": 1}),
        watched_rows(),
    )
    .await;
    mount_watched_count(&s, 1, 3).await;
    tmdb_find(
        &s,
        "tt0903747",
        "tv_results",
        json!({"id": 1396, "name": "Breaking Bad (TMDB)", "poster_path": "/bb.jpg",
               "overview": "Walter White."}),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&s.tmdb)
        .await;

    let html = body_text(s.send(s.b.get("/manage/gesehen")).await).await;
    assert!(
        html.contains(r#"class="media-title">Breaking Bad</h2>"#),
        "{html}"
    );
    assert!(!html.contains("Breaking Bad (TMDB)"), "{html}");
    assert!(
        html.contains("https://image.tmdb.org/t/p/w185/bb.jpg"),
        "{html}"
    );
    assert!(html.contains("Walter White."), "{html}");
    assert!(html.contains("S01E02"), "{html}");
    assert!(html.contains("tt0903747</span>"), "{html}");
    // TMDB failed: the id, no poster.
    assert!(
        html.contains(r#"class="media-title">tt0133093</h2>"#),
        "{html}"
    );
    assert!(html.contains("Gesehen am: "), "{html}");
    assert!(
        html.contains(r#"popovertarget="watched-delete-1""#),
        "{html}"
    );
}

/// Edit sends an empty stored video id back empty; only a form without the
/// field gets one built like an add.
#[tokio::test]
async fn progress_edit_keeps_an_empty_video_id() {
    let Some(s) = setup("progress_edit_keeps_an_empty_video_id").await else {
        return;
    };
    s.profiles().await;
    s.accept_rpc("sync_push_watch_progress").await;
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1, "p_limit": 50}),
        json!([]),
    )
    .await;
    let mut fields = vec![
        ("progress_key", "tt0133093"),
        ("content_id", "tt0133093"),
        ("content_type", "movie"),
        ("season", ""),
        ("episode", ""),
        ("position", "10:00"),
        ("duration", "2:16:00"),
        ("video_id", ""),
    ];
    s.send(s.b.post("/manage/fortschritt/bearbeiten?profil=1", &fields))
        .await;
    fields.pop();
    s.send(s.b.post("/manage/fortschritt/bearbeiten?profil=1", &fields))
        .await;
    let bodies = s.bodies("sync_push_watch_progress").await;
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["p_entries"][0]["video_id"], "");
    assert_eq!(bodies[1]["p_entries"][0]["video_id"], "tt0133093");
}

// ---------------------------------------------------------------------------
// Active profile (account menu)
// ---------------------------------------------------------------------------

const SWITCH: &str = "/manage/profil-wechseln";

/// Rows in `public.profiles` for `user` (the account menu lists them from
/// there).
async fn insert_profiles(user: UserId, profiles: &[(i32, &str)]) {
    let pool = common::pool(&common::db_url("insert_profiles").unwrap()).await;
    for (index, name) in profiles {
        sqlx::query(
            "INSERT INTO public.profiles (user_id, profile_index, profile_id, name)
             VALUES ($1, $2, $2, $3)",
        )
        .bind(user)
        .bind(index)
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
    }
}

/// The `tivio_profile=…` pair a response sets, if any.
fn profile_cookie(response: &Response) -> Option<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("tivio_profile="))
        .map(|v| v.split(';').next().unwrap().to_owned())
}

impl Browser {
    /// The same browser with an additional cookie pair.
    fn with(&self, pair: &str) -> Browser {
        Browser {
            cookie: format!("{}; {pair}", self.cookie),
            csrf: self.csrf.clone(),
            token: self.token.clone(),
        }
    }
}

/// The name in the pill's menu button.
fn menu_name(html: &str) -> &str {
    let marker = r#"<span class="nav-profile-name">"#;
    let start = html.find(marker).unwrap() + marker.len();
    &html[start..start + html[start..].find('<').unwrap()]
}

impl Setup {
    /// Switches to `profil` through the menu; the cookie pair it sets.
    async fn switch(&self, b: &Browser, profil: &str) -> String {
        let response = self
            .send(b.post(
                SWITCH,
                &[("profil", profil), ("zurueck", "/manage/fortschritt")],
            ))
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        profile_cookie(&response).expect("switch sets the cookie")
    }

    async fn progress_of(&self, profile: i16, rows: Value) {
        self.rpc(
            "sync_pull_watch_progress",
            json!({"p_profile_id": profile, "p_limit": 50}),
            rows,
        )
        .await;
    }
}

#[tokio::test]
async fn switching_the_profile_needs_csrf_and_an_own_profile() {
    let Some(s) = setup("switching_the_profile_needs_csrf_and_an_own_profile").await else {
        return;
    };
    insert_profiles(s.user, &[(2, "Kinder"), (3, "Gast")]).await;
    let (other, _) = common::create_user(&common::db_url("x").unwrap()).await;
    insert_profiles(other, &[(4, "Fremd")]).await;
    let form = |body: &str| {
        Request::post(SWITCH)
            .header(header::COOKIE, &s.b.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_owned()))
            .unwrap()
    };

    // No or a wrong CSRF token: refused, nothing set.
    for body in [
        "profil=2&zurueck=%2Fmanage",
        "profil=2&zurueck=%2Fmanage&csrf=00",
    ] {
        let response = s.send(form(body)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{body}");
        assert_eq!(profile_cookie(&response), None);
    }
    // Profiles the account does not have (also another account's).
    for profil in ["5", "4", "0", "x", ""] {
        let response = s
            .send(s.b.post(SWITCH, &[("profil", profil), ("zurueck", "/manage")]))
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{profil}");
        assert_eq!(profile_cookie(&response), None, "{profil}");
    }

    // An own profile: cookie and back to the page, without the old
    // profile parameter.
    let response = s
        .send(s.b.post(
            SWITCH,
            &[
                ("profil", "2"),
                ("zurueck", "/manage/fortschritt?profil=1&ausblenden=0"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/fortschritt?ausblenden=0");
    let set = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .find(|v| v.starts_with("tivio_profile=2."))
        .unwrap();
    assert!(
        set.contains("HttpOnly; Secure; SameSite=Lax; Path=/manage"),
        "{set}"
    );

    // Never somewhere else.
    for target in [
        "https://evil.example/manage",
        "//evil.example",
        "/logout",
        "",
    ] {
        let response = s
            .send(s.b.post(SWITCH, &[("profil", "3"), ("zurueck", target)]))
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{target}");
        assert_eq!(location(&response), "/manage", "{target}");
    }
}

#[tokio::test]
async fn pages_follow_the_active_profile() {
    let Some(s) = setup("pages_follow_the_active_profile").await else {
        return;
    };
    s.profiles().await;
    insert_profiles(s.user, &[(2, "Kinder"), (3, "Gast")]).await;
    s.progress_of(1, json!([])).await;
    s.progress_of(2, progress_rows()).await;

    // Without a choice: the main profile.
    let response = s.send(s.b.get("/manage/fortschritt")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(profile_cookie(&response), None);
    let html = body_text(response).await;
    assert_eq!(menu_name(&html), "Profil 1");
    assert!(html.contains("0 Einträge sichtbar"), "{html}");

    // After switching to "Kinder" the same page shows that profile; the
    // menu marks it and returns to the page.
    let pair = s.switch(&s.b, "2").await;
    let b = s.b.with(&pair);
    let response = s.send(b.get("/manage/fortschritt")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(profile_cookie(&response), None, "unchanged choice");
    let html = body_text(response).await;
    assert_eq!(menu_name(&html), "Kinder");
    assert!(!html.contains("0 Einträge sichtbar"), "{html}");
    assert!(
        html.contains(r#"class="account-menu-profile account-menu-profile-active" aria-current="true" data-profile-index="2">"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<input type="hidden" name="zurueck" value="/manage/fortschritt">"#),
        "{html}"
    );
    assert!(!html.contains("profile-chip"), "{html}");
    let bodies = s.bodies("sync_pull_watch_progress").await;
    assert_eq!(bodies.last().unwrap()["p_profile_id"], 2);

    // The cookie is bound to its session: another login of the same account
    // (or any other account) ignores it.
    let other_session = browser(s.user).with(&pair);
    let html = body_text(s.send(other_session.get("/manage/fortschritt")).await).await;
    assert_eq!(menu_name(&html), "Profil 1");
    // A forged index with the tag of another one is ignored as well.
    let forged = pair.replacen("tivio_profile=2.", "tivio_profile=3.", 1);
    let html = body_text(s.send(s.b.with(&forged).get("/manage/fortschritt")).await).await;
    assert_eq!(menu_name(&html), "Profil 1");
}

#[tokio::test]
async fn deleted_active_profile_falls_back_to_the_main_one() {
    let Some(s) = setup("deleted_active_profile_falls_back_to_the_main_one").await else {
        return;
    };
    insert_profiles(s.user, &[(2, "Kinder"), (3, "Gast")]).await;
    let pair = s.switch(&s.b, "3").await;
    // The apps delete "Gast".
    let pool = common::pool(&common::db_url("x").unwrap()).await;
    sqlx::query("DELETE FROM public.profiles WHERE user_id = $1 AND profile_index = 3")
        .bind(s.user)
        .execute(&pool)
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"profile_index": 2, "name": "Kinder"}])),
        )
        .mount(&s.gateway)
        .await;
    s.progress_of(1, json!([])).await;

    let response = s.send(s.b.with(&pair).get("/manage/fortschritt")).await;
    assert_eq!(response.status(), StatusCode::OK);
    // The page shows the main profile and the choice is reset to it.
    let reset = profile_cookie(&response).unwrap();
    assert!(reset.starts_with("tivio_profile=1."), "{reset}");
    let html = body_text(response).await;
    assert_eq!(menu_name(&html), "Profil 1");
    let bodies = s.bodies("sync_pull_watch_progress").await;
    assert_eq!(bodies.last().unwrap()["p_profile_id"], 1);
}

#[tokio::test]
async fn links_with_profil_make_it_the_active_profile() {
    let Some(s) = setup("links_with_profil_make_it_the_active_profile").await else {
        return;
    };
    s.profiles().await;
    insert_profiles(s.user, &[(2, "Kinder"), (3, "Gast")]).await;
    s.progress_of(2, progress_rows()).await;
    s.progress_of(3, json!([])).await;

    // An old link with ?profil=2 shows profile 2 and makes it the active one.
    let response = s.send(s.b.get("/manage/fortschritt?profil=2")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let pair = profile_cookie(&response).unwrap();
    assert!(pair.starts_with("tivio_profile=2."), "{pair}");
    let html = body_text(response).await;
    assert_eq!(menu_name(&html), "Kinder");
    assert!(!html.contains("0 Einträge sichtbar"), "{html}");

    // htmx partials act on their profile but leave the choice alone.
    let request = Request::get("/manage/fortschritt?profil=3")
        .header(header::COOKIE, &s.b.with(&pair).cookie)
        .header("hx-request", "true")
        .body(Body::empty())
        .unwrap();
    let response = s.send(request).await;
    assert_eq!(profile_cookie(&response), None);

    // A link from another site shows its profile on that page only; the
    // stored choice stays (Fetch Metadata). Own links and typed URLs keep it.
    let cross = |site: &str| {
        Request::get("/manage/fortschritt?profil=3")
            .header(header::COOKIE, &s.b.with(&pair).cookie)
            .header("sec-fetch-site", site)
            .body(Body::empty())
            .unwrap()
    };
    for site in ["cross-site", "same-site"] {
        let response = s.send(cross(site)).await;
        assert_eq!(response.status(), StatusCode::OK, "{site}");
        assert_eq!(profile_cookie(&response), None, "{site}");
        let html = body_text(response).await;
        assert_eq!(menu_name(&html), "Gast", "{site}");
    }
    for site in ["same-origin", "none"] {
        let response = s.send(cross(site)).await;
        let set = profile_cookie(&response).unwrap();
        assert!(set.starts_with("tivio_profile=3."), "{site}: {set}");
    }

    // An unknown profile in a link stays an error, without a new choice.
    let response = s
        .send(s.b.with(&pair).get("/manage/fortschritt?profil=6"))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(profile_cookie(&response), None);
}

#[tokio::test]
async fn logout_clears_the_active_profile() {
    let Some(s) = setup("logout_clears_the_active_profile").await else {
        return;
    };
    insert_profiles(s.user, &[(2, "Kinder")]).await;
    let pair = s.switch(&s.b, "2").await;
    let response = s.send(s.b.with(&pair).post("/manage/abmelden", &[])).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let cleared: Vec<&str> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    assert!(
        cleared.iter().any(|v| v.starts_with("tivio_session=;")),
        "{cleared:?}"
    );
    assert!(
        cleared
            .iter()
            .any(|v| v.starts_with("tivio_profile=; Max-Age=0;") && v.contains("Path=/manage")),
        "{cleared:?}"
    );
}

#[tokio::test]
async fn sidebar_addon_count_follows_the_active_profile() {
    let Some(s) = setup("sidebar_addon_count_follows_the_active_profile").await else {
        return;
    };
    insert_profiles(s.user, &[(2, "Kinder"), (3, "Gast")]).await;
    mount_addon_count(&s, 1, 3).await;
    mount_addon_count(&s, 2, 7).await;
    let badge = |html: &str, n: u64| html.contains(&format!(r#"data-addon-badge="{n}""#));

    let html = body_text(s.send(s.b.get("/manage/quellen")).await).await;
    assert!(badge(&html, 3), "{html}");
    // A page without its own count (sources) counts the active profile's list.
    let pair = s.switch(&s.b, "2").await;
    let html = body_text(s.send(s.b.with(&pair).get("/manage/quellen")).await).await;
    assert!(badge(&html, 7), "{html}");
    // "Gast" uses profile 1's add-ons.
    let pool = common::pool(&common::db_url("x").unwrap()).await;
    sqlx::query(
        "UPDATE public.profiles SET uses_primary_addons = true
          WHERE user_id = $1 AND profile_index = 3",
    )
    .bind(s.user)
    .execute(&pool)
    .await
    .unwrap();
    let pair = s.switch(&s.b, "3").await;
    let html = body_text(s.send(s.b.with(&pair).get("/manage/quellen")).await).await;
    assert!(badge(&html, 3), "{html}");
}

#[tokio::test]
async fn overview_with_an_invalid_profil_keeps_the_choice() {
    let Some(s) = setup("overview_with_an_invalid_profil_keeps_the_choice").await else {
        return;
    };
    mount_overview(&s).await;
    insert_profiles(s.user, &[(2, "Kinder"), (3, "Gast")]).await;
    let pair = s.switch(&s.b, "3").await;
    for uri in ["/manage?profil=abc", "/manage?profil=9", "/manage"] {
        let response = s.send(s.b.with(&pair).get(uri)).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert_eq!(profile_cookie(&response), None, "{uri}");
        let html = body_text(response).await;
        assert_eq!(menu_name(&html), "Gast", "{uri}");
        assert!(counter(&html, "Fortschritt", 9), "{uri}: {html}");
    }
}

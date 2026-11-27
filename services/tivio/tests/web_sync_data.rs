//! Watch progress, library, watched history and the overview counters:
//! Nuvio sync data through the same RPCs the Nuvio dashboard calls, with the
//! signed-in user's own access token. wiremock plays Kong and checks the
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

impl Setup {
    /// `sync_pull_profiles`: profile 1 without a row, 2 "Kinder", 3 "Gast"
    /// (uses profile 1's add-ons and plugins).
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

    /// The RPC `name` called with exactly `args` and the user's token answers `answer`.
    async fn rpc(&self, name: &str, args: Value, answer: Value) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(args))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&self.kong)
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
            .mount(&self.kong)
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
            .mount(&self.kong)
            .await;
    }

    /// Any call of `name` is a failure.
    async fn forbid_rpc(&self, name: &str) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&self.kong)
            .await;
    }

    /// The JSON bodies Kong received for the RPC `name`.
    async fn bodies(&self, name: &str) -> Vec<Value> {
        let wanted = format!("/rest/v1/rpc/{name}");
        self.kong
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

    let response = s.send(s.b.get("/manage/fortschritt")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("2 Einträge"), "{html}");
    assert!(html.contains("tt0133093"), "{html}");
    assert!(html.contains("tt0903747"), "{html}");
    assert!(html.contains("S1 · E2"), "{html}");
    // 42 of 136 minutes; positions as h:mm:ss like the Nuvio dashboard.
    assert!(html.contains("42:00 / 2:16:00"), "{html}");
    assert!(html.contains(r#"value="31""#), "{html}");
    assert!(html.contains("Abgeschlossene ausblenden"));
    assert!(
        html.contains(r#"href="/manage/fortschritt?profil=1&ausblenden=1""#),
        "{html}"
    );
    assert!(
        html.contains(r#"href="/manage/fortschritt?profil=2""#),
        "{html}"
    );

    // 93 % counts as completed (Nuvio: ≥ 85 %).
    let html = body_text(s.send(s.b.get("/manage/fortschritt?ausblenden=1")).await).await;
    assert!(html.contains("tt0133093"), "{html}");
    assert!(!html.contains("tt0903747"), "{html}");
    assert!(
        html.contains("1 Eintrag sichtbar · 1 abgeschlossen ausgeblendet"),
        "{html}"
    );
    assert!(html.contains(r#"aria-checked="true""#), "{html}");
    assert!(
        html.contains(r#"href="/manage/fortschritt?profil=1""#),
        "{html}"
    );
}

#[tokio::test]
async fn progress_add_pushes_entry_with_user_token() {
    let Some(s) = setup("progress_add_pushes_entry_with_user_token").await else {
        return;
    };
    s.profiles().await;
    s.accept_rpc("sync_push_watch_progress").await;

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
    assert_eq!(
        location(&response),
        "/manage/fortschritt?profil=2&ausblenden=1"
    );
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
        .mount(&s.kong)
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
    // Without a limit, like the dashboard's "Delete all".
    s.rpc(
        "sync_pull_watch_progress",
        json!({"p_profile_id": 1}),
        progress_rows(),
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
    s.rpc(
        "sync_pull_library",
        json!({"p_limit": 500, "p_offset": 0, "p_profile_id": 1}),
        json!([library_row(0), library_row(1)]),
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
        .mount(&s.kong)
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
    assert!(html.contains("Breaking Bad"), "{html}");
    assert!(html.contains("tt0133093"), "{html}");
    assert!(html.contains("S1 · E2"), "{html}");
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
    // 2026-11-20 20:15 UTC
    s.expect_rpc(
        "sync_push_watched_items",
        json!({"p_items": [{
            "content_id": "tt0903747", "content_type": "series", "title": "Breaking Bad",
            "season": 2, "episode": 5, "watched_at": 1_795_205_700_000_i64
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
    s.rpc(
        "sync_pull_watched_items",
        json!({"p_page": 1, "p_page_size": 1000, "p_profile_id": 2}),
        watched_rows(),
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

// ---------------------------------------------------------------------------
// Übersicht
// ---------------------------------------------------------------------------

async fn mount_overview(s: &Setup) {
    s.profiles().await;
    s.rpc(
        "get_sync_overview",
        json!({}),
        json!({
            "addons": {"1": 4, "2": 7},
            "plugins": {"1": 2},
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
            {"session_id": "s1", "last_active_at": "2026-11-27T19:17:38.5+00:00", "client_name": "Nuvio TV"},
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
    assert!(counter(&html, "Plugins", 2), "{html}");
    assert!(counter(&html, "Add-ons", 4), "{html}");
    assert!(counter(&html, "Fortschritt", 3), "{html}");
    assert!(counter(&html, "Bibliothek", 11), "{html}");
    assert!(counter(&html, "Sammlungen", 2), "{html}");
    assert!(counter(&html, "Gesehen", 42), "{html}");
    assert!(html.contains("Letzte Synchronisation"));
    assert!(html.contains("27.11.2026, 19:17 UTC"), "{html}");
    assert!(
        html.contains(r#"href="/manage/fortschritt?profil=1""#),
        "{html}"
    );
    // The Tivio parts are still there.
    assert!(html.contains("Offene Angebote"));

    // Profile 3 uses profile 1's add-ons and plugins.
    let html = body_text(s.send(s.b.get("/manage?profil=3")).await).await;
    assert!(html.contains("Gast"), "{html}");
    assert!(counter(&html, "Plugins", 2), "{html}");
    assert!(counter(&html, "Add-ons", 4), "{html}");
    assert!(counter(&html, "Fortschritt", 9), "{html}");
    assert!(counter(&html, "Bibliothek", 5), "{html}");
    assert!(counter(&html, "Sammlungen", 0), "{html}");
    assert!(counter(&html, "Gesehen", 1), "{html}");
    assert!(
        html.contains(r#"href="/manage/bibliothek?profil=3""#),
        "{html}"
    );
}

#[tokio::test]
async fn overview_renders_without_kong() {
    let Some(db_url) = common::db_url("overview_renders_without_kong") else {
        return;
    };
    // Kong unreachable (the default test URL has nothing listening).
    let gotrue = MockServer::start().await;
    let state = common::state(&db_url, &gotrue.uri()).await;
    let app = tivio::app(state, web::routes());
    let (user, _) = common::create_user(&db_url).await;
    let b = browser(user);
    let response = app.oneshot(b.get("/manage")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Offene Angebote"), "{html}");
    assert!(
        html.contains("Die Synchronisationsdaten sind gerade nicht erreichbar"),
        "{html}"
    );
    assert!(!html.contains("stat-label"), "{html}");
}

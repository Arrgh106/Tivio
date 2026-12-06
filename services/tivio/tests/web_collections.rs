//! Collections (Nuvio dashboard section "Collections"): the profile's
//! collections JSON through `sync_pull_collections` / `sync_push_collections`
//! with the signed-in user's own access token. wiremock plays gateway (and an
//! add-on server) and checks the token and the exact payloads.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tivio::collections_model::fingerprint;
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{body_json, header as has_header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const BOUNDARY: &str = "----tivio-test-boundary";

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

/// Reverses askama's HTML escaping of an attribute value.
fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.find(';').unwrap();
        let entity = &tail[1..end];
        let c = match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            e if e.starts_with('#') => char::from_u32(e[1..].parse().unwrap()).unwrap(),
            e => panic!("unknown entity {e}"),
        };
        out.push(c);
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The value of the hidden input `name` in `html`.
fn hidden(html: &str, name: &str) -> String {
    let marker = format!(r#"name="{name}" value=""#);
    let start = html
        .find(&marker)
        .unwrap_or_else(|| panic!("{name}: {html}"))
        + marker.len();
    let end = start + html[start..].find('"').unwrap();
    unescape(&html[start..end])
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

    /// A `multipart/form-data` POST with the CSRF field, `fields` and
    /// optionally a file part `datei`.
    fn upload(
        &self,
        uri: &str,
        fields: &[(&str, &str)],
        file: Option<(&str, &[u8])>,
        csrf: bool,
    ) -> Request<Body> {
        let mut body = Vec::new();
        let mut part = |name: &str, filename: Option<&str>, value: &[u8]| {
            body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
            match filename {
                Some(f) => body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{f}\"\r\nContent-Type: application/json\r\n\r\n"
                    )
                    .as_bytes(),
                ),
                None => body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                ),
            }
            body.extend_from_slice(value);
            body.extend_from_slice(b"\r\n");
        };
        if csrf {
            part("csrf", None, self.csrf.as_bytes());
        }
        for (name, value) in fields {
            part(name, None, value.as_bytes());
        }
        if let Some((filename, content)) = file {
            part("datei", Some(filename), content);
        }
        body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={BOUNDARY}"),
            )
            .body(Body::from(body))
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

/// Collections as the apps and the Nuvio dashboard store them, with fields
/// Tivio does not know on every level.
fn stored() -> Value {
    json!([
        {
            "id": "collection-aaaa1111",
            "title": "Filmabend",
            "focusGlowEnabled": false,
            "pinToTop": true,
            "viewMode": "TABBED_GRID",
            "showAllTab": true,
            "futureFlag": {"x": 1},
            "folders": [
                {
                    "id": "folder-1",
                    "title": "Marvel",
                    "tileShape": "POSTER",
                    "hideTitle": false,
                    "focusGifEnabled": false,
                    "coverImageUrl": "https://img.example/marvel.jpg",
                    "folderExtra": "bleibt",
                    "sources": [
                        {"provider": "tmdb", "tmdbSourceType": "COMPANY", "title": "Marvel Studios",
                         "tmdbId": 420, "mediaType": "MOVIE", "sortBy": "popularity.desc",
                         "filters": {}, "sourceExtra": true}
                    ],
                    "catalogSources": []
                },
                {
                    "id": "folder-2",
                    "title": "Top",
                    "tileShape": "LANDSCAPE",
                    "sources": [
                        {"provider": "addon", "addonId": "com.demo", "type": "movie", "catalogId": "top"}
                    ],
                    "catalogSources": [{"addonId": "com.demo", "type": "movie", "catalogId": "top"}]
                }
            ]
        },
        {
            "id": "collection-bbbb2222",
            "title": "Serien",
            "folders": [
                {"id": "folder-3", "title": "Beliebt",
                 "catalogSources": [{"addonId": "com.demo", "type": "series", "catalogId": "pop"}]}
            ]
        }
    ])
}

impl Setup {
    /// `sync_pull_profiles`: profile 1 without a row, 2 "Kinder", 3 "Gast"
    /// (uses profile 1's add-ons).
    async fn profiles(&self) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_profiles"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"profile_index": 2, "name": "Kinder", "uses_primary_addons": false},
                {"profile_index": 3, "name": "Gast", "uses_primary_addons": true}
            ])))
            .mount(&self.gateway)
            .await;
    }

    /// `sync_pull_collections` of `profile` answers `collections` (no row
    /// when `None`).
    async fn collections(&self, profile: i16, collections: Option<Value>) {
        let answer = match collections {
            Some(c) => json!([{"profile_id": profile, "collections_json": c,
                               "updated_at": "2026-11-27T19:17:38.5+00:00"}]),
            None => json!([]),
        };
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_pull_collections"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(json!({"p_profile_id": profile})))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&self.gateway)
            .await;
    }

    /// Exactly `times` pushes of `collections` for `profile`.
    async fn expect_push(&self, profile: i16, collections: Value, times: u64) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_push_collections"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(
                json!({"p_profile_id": profile, "p_collections_json": collections}),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(times)
            .mount(&self.gateway)
            .await;
    }

    /// Accepts any push (checked afterwards with [`Setup::pushed`]).
    async fn accept_push(&self) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_push_collections"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(204))
            .mount(&self.gateway)
            .await;
    }

    async fn forbid_push(&self) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/sync_push_collections"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&self.gateway)
            .await;
    }

    /// The bodies of all pushes.
    async fn pushed(&self) -> Vec<Value> {
        self.gateway
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path() == "/rest/v1/rpc/sync_push_collections")
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect()
    }

    /// The only push's collections.
    async fn pushed_collections(&self) -> Value {
        let bodies = self.pushed().await;
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        bodies[0]["p_collections_json"].clone()
    }

    /// Profile `profile`'s add-on list: one add-on served by the gateway mock.
    async fn addons(&self, profile: i16) {
        let manifest = format!("{}/demo/manifest.json", self.gateway.uri());
        Mock::given(method("GET"))
            .and(path("/rest/v1/addons"))
            .and(query_param("profile_id", format!("eq.{profile}")))
            .and(query_param("user_id", format!("eq.{}", self.user)))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": "a1", "url": manifest, "name": "Demo", "enabled": true, "sort_order": 0}
            ])))
            .mount(&self.gateway)
            .await;
        Mock::given(method("GET"))
            .and(path("/demo/manifest.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "com.demo",
                "name": "Demo-Add-on",
                "catalogs": [
                    {"type": "movie", "id": "top", "name": "Top-Filme"},
                    {"type": "series", "id": "pop", "name": "Beliebte Serien"},
                    {"type": "movie", "id": "suche", "name": "Suche",
                     "extra": [{"name": "search", "isRequired": true}]}
                ]
            })))
            .mount(&self.gateway)
            .await;
    }

    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }
}

fn stand() -> String {
    fingerprint(&stored())
}

// ---------------------------------------------------------------------------
// Liste
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_shows_collections_with_counts_and_updated() {
    let Some(s) = setup("list_shows_collections_with_counts_and_updated").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;

    let response = s.send(s.b.get("/manage/sammlungen")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Sammlungen"), "{html}");
    // 19:17 UTC is 20:17 in Berlin (R40).
    assert!(html.contains("Aktualisiert: 27.11.2026, 20:17"), "{html}");
    assert!(html.contains(r#"data-stat="collections">2<"#), "{html}");
    assert!(html.contains(r#"data-stat="folders">3<"#), "{html}");
    // folder-3 only has the older `catalogSources`.
    assert!(html.contains(r#"data-stat="sources">3<"#), "{html}");
    assert!(html.contains("Filmabend"), "{html}");
    assert!(html.contains("2 Ordner · 2 Quellen"), "{html}");
    assert!(html.contains("1 Ordner · 1 Quelle"), "{html}");
    assert!(
        html.contains(r#"href="/manage/sammlungen/collection-aaaa1111?profil=1""#),
        "{html}"
    );
    assert!(
        html.contains(r#"href="/manage/sammlungen/export?profil=1""#),
        "{html}"
    );
    assert!(
        html.contains(r#"href="/manage/sammlungen/neu?profil=1""#),
        "{html}"
    );
    assert!(html.contains(r#"enctype="multipart/form-data""#), "{html}");
    assert!(html.contains(&stand()), "{html}");
    assert!(!html.contains("profile-chip"), "{html}");
}

#[tokio::test]
async fn list_without_row_shows_empty_state() {
    let Some(s) = setup("list_without_row_shows_empty_state").await else {
        return;
    };
    s.profiles().await;
    s.collections(2, None).await;

    let html = body_text(s.send(s.b.get("/manage/sammlungen?profil=2")).await).await;
    assert!(html.contains("Noch keine eigenen Sammlungen."), "{html}");
    assert!(html.contains("Aktualisiert: Nie"), "{html}");
    assert!(html.contains(r#"data-stat="collections">0<"#), "{html}");
    assert!(!html.contains("sammlungen-delete-all"), "{html}");
}

#[tokio::test]
async fn invalid_and_missing_profiles_are_refused() {
    let Some(s) = setup("invalid_and_missing_profiles_are_refused").await else {
        return;
    };
    s.profiles().await;
    let response = s.send(s.b.get("/manage/sammlungen?profil=9")).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = s.send(s.b.get("/manage/sammlungen?profil=5")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// Export / Import
// ---------------------------------------------------------------------------

#[tokio::test]
async fn export_downloads_the_stored_json() {
    let Some(s) = setup("export_downloads_the_stored_json").await else {
        return;
    };
    s.profiles().await;
    s.collections(2, Some(stored())).await;

    let response = s.send(s.b.get("/manage/sammlungen/export?profil=2")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        r#"attachment; filename="tivio-sammlungen-profil-2.json""#
    );
    assert!(
        response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    let body: Value = serde_json::from_str(&body_text(response).await).unwrap();
    assert_eq!(body, stored());
}

#[tokio::test]
async fn export_then_import_changes_nothing() {
    let Some(s) = setup("export_then_import_changes_nothing").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    // Exactly the stored JSON goes back, unknown fields included.
    s.expect_push(1, stored(), 1).await;

    let exported = body_text(s.send(s.b.get("/manage/sammlungen/export")).await).await;
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import?profil=1",
            &[("stand", &stand())],
            Some(("sammlungen.json", exported.as_bytes())),
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    // Confirmation with counts before anything is replaced (R41).
    assert!(html.contains("Import bestätigen"), "{html}");
    assert!(html.contains("sammlungen.json"), "{html}");
    assert!(html.contains(r#"data-import="collections">2<"#), "{html}");
    assert!(html.contains(r#"data-import="folders">3<"#), "{html}");
    assert!(html.contains(r#"data-import="sources">3<"#), "{html}");
    assert!(
        html.contains("ersetzt die 2 vorhandenen Sammlungen"),
        "{html}"
    );
    let data = hidden(&html, "daten");
    assert_eq!(hidden(&html, "stand"), stand());

    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import/bestaetigen?profil=1",
            &[("daten", &data), ("stand", &stand())],
            None,
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/sammlungen?profil=1");
}

#[tokio::test]
async fn import_replaces_with_the_file_and_keeps_unknown_fields() {
    let Some(s) = setup("import_replaces_with_the_file_and_keeps_unknown_fields").await else {
        return;
    };
    s.profiles().await;
    s.collections(2, Some(stored())).await;
    let file = json!([
        {"id": "imp-1", "title": "Neu", "neuesFeld": [1, 2],
         "folders": [{"id": "f", "title": "Ordner", "x": null,
                      "sources": [{"provider": "trakt", "traktListId": 99, "mystery": "ok"}]}]}
    ]);
    s.expect_push(2, file.clone(), 1).await;

    let text = serde_json::to_string_pretty(&file).unwrap();
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import?profil=2",
            &[("stand", &stand())],
            Some(("datei.json", text.as_bytes())),
            true,
        ))
        .await;
    let html = body_text(response).await;
    assert!(html.contains(r#"data-import="collections">1<"#), "{html}");
    let data = hidden(&html, "daten");
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import/bestaetigen?profil=2",
            &[("daten", &data), ("stand", &stand())],
            None,
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn import_with_broken_json_shows_a_message() {
    let Some(s) = setup("import_with_broken_json_shows_a_message").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.forbid_push().await;

    let cases: &[(&[u8], &str)] = &[
        (b"{kaputt", "keine gültige JSON-Datei"),
        (b"{\"id\": 1}", "Liste von Sammlungen"),
        (b"[]", "enthält keine Sammlungen"),
        (
            b"[{\"id\": \"a\", \"folders\": []}]",
            "Sammlung 1: Titel fehlt",
        ),
        (
            b"[{\"id\": \"a\", \"title\": \"A\", \"folders\": [{\"id\": \"f\", \"title\": \"F\", \"sources\": [{\"provider\": \"trakt\"}]}]}]",
            "Sammlung 1, Ordner 1, Quelle 1: Trakt-Listen-ID fehlt",
        ),
        (
            b"[{\"id\": \"a\", \"title\": \"A\", \"folders\": [{\"id\": \"f\", \"title\": \"F\", \"tileShape\": \"RUND\", \"sources\": []}]}]",
            "Sammlung 1, Ordner 1: unbekannte Kachelform",
        ),
        (b"\xff\xfe", "keine gültige JSON-Datei"),
    ];
    for (content, message) in cases {
        let response = s
            .send(s.b.upload(
                "/manage/sammlungen/import?profil=1",
                &[("stand", &stand())],
                Some(("x.json", content)),
                true,
            ))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = body_text(response).await;
        assert!(html.contains(message), "{message}: {html}");
        // The list stays visible below the message.
        assert!(html.contains("Filmabend"), "{html}");
    }

    // Without a file.
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import?profil=1",
            &[("stand", &stand())],
            None,
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body_text(response).await.contains("Bitte eine JSON-Datei"));

    // The confirmation step checks the data again.
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import/bestaetigen?profil=1",
            &[("daten", "[{\"id\": \"a\"}]"), ("stand", &stand())],
            None,
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn import_larger_than_one_megabyte_is_refused() {
    let Some(s) = setup("import_larger_than_one_megabyte_is_refused").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.forbid_push().await;

    let big = format!(
        "[{{\"id\": \"a\", \"title\": \"{}\", \"folders\": []}}]",
        "x".repeat(1024 * 1024)
    );
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import?profil=1",
            &[("stand", &stand())],
            Some(("gross.json", big.as_bytes())),
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(body_text(response).await.contains("höchstens 1 MB"));
}

#[tokio::test]
async fn upload_without_csrf_token_is_forbidden() {
    let Some(s) = setup("upload_without_csrf_token_is_forbidden").await else {
        return;
    };
    s.forbid_push().await;
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import?profil=1",
            &[("stand", "x")],
            Some(("x.json", b"[]")),
            false,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn import_on_changed_collections_is_refused() {
    let Some(s) = setup("import_on_changed_collections_is_refused").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.forbid_push().await;
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import/bestaetigen?profil=1",
            &[("daten", &stored().to_string()), ("stand", "veraltet")],
            None,
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(body_text(response).await.contains("geändert"));
}

// ---------------------------------------------------------------------------
// Anlegen aus Vorlage
// ---------------------------------------------------------------------------

#[tokio::test]
async fn new_page_offers_templates_with_addon_catalogs() {
    let Some(s) = setup("new_page_offers_templates_with_addon_catalogs").await else {
        return;
    };
    s.profiles().await;
    // Profile 3 uses profile 1's add-ons.
    s.collections(3, None).await;
    s.addons(1).await;

    let response = s.send(s.b.get("/manage/sammlungen/neu?profil=3")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Netflix"), "{html}");
    assert!(html.contains("Öffentliche Trakt-Liste"), "{html}");
    assert!(html.contains(r#"value="com.demo::movie::top""#), "{html}");
    assert!(html.contains("Demo · Top-Filme"), "{html}");
    assert!(html.contains(r#"value="com.demo::series::pop""#), "{html}");
    // A catalog that needs a search term cannot be browsed.
    assert!(!html.contains("com.demo::movie::suche"), "{html}");
    assert!(html.contains("Leere Sammlung"), "{html}");
}

#[tokio::test]
async fn create_from_tmdb_template_appends_and_pushes() {
    let Some(s) = setup("create_from_tmdb_template_appends_and_pushes").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.accept_push().await;

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/neu?profil=1",
            &[
                ("vorlage", "tmdb"),
                ("preset", "netflix"),
                ("stand", &stand()),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pushed = s.pushed_collections().await;
    let all = pushed.as_array().unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(&all[..2], stored().as_array().unwrap().as_slice());
    let created = &all[2];
    let id = created["id"].as_str().unwrap();
    assert!(
        id.starts_with("collection-") && id.len() == "collection-".len() + 8,
        "{id}"
    );
    assert_eq!(
        location(&response),
        format!("/manage/sammlungen/{id}?profil=1")
    );
    let folder_id = created["folders"][0]["id"].as_str().unwrap().to_owned();
    assert!(folder_id.starts_with("folder-"), "{folder_id}");
    assert_eq!(
        created,
        &json!({
            "id": id,
            "title": "Netflix",
            "focusGlowEnabled": false,
            "pinToTop": false,
            "viewMode": "TABBED_GRID",
            "showAllTab": true,
            "folders": [{
                "id": folder_id,
                "title": "Netflix",
                "tileShape": "LANDSCAPE",
                "hideTitle": false,
                "focusGifEnabled": false,
                "sources": [{
                    "provider": "tmdb",
                    "tmdbSourceType": "NETWORK",
                    "title": "Netflix",
                    "tmdbId": 213,
                    "mediaType": "TV",
                    "sortBy": "popularity.desc",
                    "filters": {}
                }],
                "catalogSources": []
            }]
        })
    );
}

#[tokio::test]
async fn create_from_trakt_template_stores_the_list_id() {
    let Some(s) = setup("create_from_trakt_template_stores_the_list_id").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, None).await;
    s.accept_push().await;

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/neu?profil=1",
            &[
                ("vorlage", "trakt"),
                (
                    "trakt",
                    "https://trakt.tv/users/someone/lists/123456-weihnachten",
                ),
                ("medium", "TV"),
                ("titel", "Weihnachten"),
                ("stand", &fingerprint(&json!([]))),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pushed = s.pushed_collections().await;
    let created = &pushed[0];
    assert_eq!(created["title"], "Weihnachten");
    assert_eq!(created["folders"][0]["title"], "Trakt List");
    assert_eq!(
        created["folders"][0]["sources"][0],
        json!({"provider": "trakt", "title": "Trakt List 123456", "traktListId": 123456,
               "mediaType": "TV", "sortBy": "rank", "sortHow": "asc"})
    );
}

#[tokio::test]
async fn create_with_invalid_input_keeps_it_and_pushes_nothing() {
    let Some(s) = setup("create_with_invalid_input_keeps_it_and_pushes_nothing").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, None).await;
    s.addons(1).await;
    s.forbid_push().await;
    let empty = fingerprint(&json!([]));

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/neu?profil=1",
            &[
                ("vorlage", "trakt"),
                ("trakt", "https://evil.example/lists/12"),
                ("titel", "Meine <Liste>"),
                ("stand", &empty),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("öffentliche Trakt-Liste"), "{html}");
    assert!(html.contains("https://evil.example/lists/12"), "{html}");
    assert!(html.contains("Meine &#60;Liste&#62;"), "{html}");

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/neu?profil=1",
            &[("vorlage", "leer"), ("titel", "  "), ("stand", &empty)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body_text(response).await.contains("Titel"));

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/neu?profil=1",
            &[
                ("vorlage", "tmdb"),
                ("preset", "unbekannt"),
                ("stand", &empty),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn create_from_addon_and_blank_templates() {
    let Some(s) = setup("create_from_addon_and_blank_templates").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, None).await;
    s.accept_push().await;
    let empty = fingerprint(&json!([]));

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/neu?profil=1",
            &[
                ("vorlage", "addon"),
                ("katalog", "com.demo::movie::top"),
                ("titel", "Top-Filme"),
                ("stand", &empty),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/neu?profil=1",
            &[("vorlage", "leer"), ("titel", "Eigene"), ("stand", &empty)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let bodies = s.pushed().await;
    assert_eq!(bodies.len(), 2);
    let addon = &bodies[0]["p_collections_json"][0];
    assert_eq!(addon["title"], "Top-Filme");
    let folder = &addon["folders"][0];
    assert_eq!(folder["title"], "Top-Filme");
    assert_eq!(
        folder["sources"],
        json!([{"provider": "addon", "addonId": "com.demo", "type": "movie", "catalogId": "top"}])
    );
    assert_eq!(
        folder["catalogSources"],
        json!([{"addonId": "com.demo", "type": "movie", "catalogId": "top"}])
    );
    let blank = &bodies[1]["p_collections_json"][0];
    assert_eq!(blank["title"], "Eigene");
    assert_eq!(blank["folders"], json!([]));
}

// ---------------------------------------------------------------------------
// Bearbeiten
// ---------------------------------------------------------------------------

#[tokio::test]
async fn edit_page_shows_folders_and_sources() {
    let Some(s) = setup("edit_page_shows_folders_and_sources").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.addons(1).await;

    let response = s
        .send(s.b.get("/manage/sammlungen/collection-aaaa1111?profil=1"))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Filmabend"), "{html}");
    assert!(html.contains("Marvel"), "{html}");
    assert!(html.contains("https://img.example/marvel.jpg"), "{html}");
    assert!(
        html.contains("Produktionsfirma · Marvel Studios · TMDB 420"),
        "{html}"
    );
    assert!(html.contains("Demo · Top-Filme"), "{html}");
    assert!(
        html.contains(
            r#"action="/manage/sammlungen/collection-aaaa1111/ordner/1/quelle/0/loeschen?profil=1""#
        ),
        "{html}"
    );
    assert!(html.contains(&stand()), "{html}");
    // Moving folders: a joined pair of arrow buttons, named by label and
    // tooltip; the first folder cannot move up.
    assert!(html.contains(r#"<div class="move-pair">"#), "{html}");
    assert!(
        html.contains(r#"aria-label="Hoch" title="Hoch" disabled><svg "#),
        "{html}"
    );
    assert!(
        html.contains(r#"aria-label="Runter" title="Runter"><svg "#),
        "{html}"
    );
    assert!(!html.contains(">Hoch</button>"), "{html}");

    let response = s
        .send(s.b.get("/manage/sammlungen/unbekannt?profil=1"))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn edit_title_and_artwork_keeps_unknown_fields() {
    let Some(s) = setup("edit_title_and_artwork_keeps_unknown_fields").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    let mut expected = stored();
    expected[0]["title"] = json!("Kinoabend");
    expected[0]["backdropImageUrl"] = json!("https://img.example/back.jpg");
    s.expect_push(1, expected, 1).await;

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/collection-aaaa1111/bearbeiten?profil=1",
            &[
                ("titel", " Kinoabend "),
                ("hintergrund", "https://img.example/back.jpg"),
                ("stand", &stand()),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/sammlungen/collection-aaaa1111?profil=1"
    );
}

#[tokio::test]
async fn artwork_must_be_http_and_input_is_kept() {
    let Some(s) = setup("artwork_must_be_http_and_input_is_kept").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.addons(1).await;
    s.forbid_push().await;

    for bad in [
        "javascript:alert(1)",
        "ftp://img.example/x.jpg",
        "data:image/png;base64,AA",
    ] {
        let response = s
            .send(s.b.post(
                "/manage/sammlungen/collection-aaaa1111/bearbeiten?profil=1",
                &[("titel", "Neu"), ("hintergrund", bad), ("stand", &stand())],
            ))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let html = body_text(response).await;
        assert!(html.contains("http(s)"), "{html}");
        assert!(html.contains(r#"value="Neu""#), "{html}");
    }
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/collection-aaaa1111/ordner/0/bearbeiten?profil=1",
            &[
                ("titel", "M"),
                ("cover", "javascript:x"),
                ("kachel", "POSTER"),
                ("stand", &stand()),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn folders_can_be_added_renamed_moved_and_deleted() {
    let Some(s) = setup("folders_can_be_added_renamed_moved_and_deleted").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.accept_push().await;
    let base = "/manage/sammlungen/collection-aaaa1111";

    // Add.
    let response = s
        .send(s.b.post(
            &format!("{base}/ordner-neu?profil=1"),
            &[
                ("titel", "Klassiker"),
                ("kachel", "SQUARE"),
                ("stand", &stand()),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // Rename + cover, removing nothing else.
    s.send(s.b.post(
        &format!("{base}/ordner/0/bearbeiten?profil=1"),
        &[
            ("titel", "MCU"),
            ("cover", ""),
            ("kachel", "POSTER"),
            ("stand", &stand()),
        ],
    ))
    .await;
    // Move the second folder up.
    s.send(s.b.post(
        &format!("{base}/ordner/1/hoch?profil=1"),
        &[("stand", &stand())],
    ))
    .await;
    // Delete the first folder.
    s.send(s.b.post(
        &format!("{base}/ordner/0/loeschen?profil=1"),
        &[("stand", &stand())],
    ))
    .await;

    let bodies = s.pushed().await;
    assert_eq!(bodies.len(), 4, "{bodies:?}");
    let folders = |i: usize| bodies[i]["p_collections_json"][0]["folders"].clone();
    // The other collection is untouched each time.
    for body in &bodies {
        assert_eq!(body["p_collections_json"][1], stored()[1]);
        assert_eq!(body["p_collections_json"][0]["futureFlag"], json!({"x": 1}));
    }

    let added = folders(0);
    assert_eq!(added.as_array().unwrap().len(), 3);
    let new = &added[2];
    assert!(new["id"].as_str().unwrap().starts_with("folder-"));
    assert_eq!(new["title"], "Klassiker");
    assert_eq!(new["tileShape"], "SQUARE");
    assert_eq!(new["sources"], json!([]));
    assert_eq!(new["catalogSources"], json!([]));

    let renamed = folders(1);
    let mut expected = stored()[0]["folders"][0].clone();
    expected["title"] = json!("MCU");
    expected.as_object_mut().unwrap().remove("coverImageUrl");
    assert_eq!(renamed[0], expected);
    assert_eq!(renamed[1], stored()[0]["folders"][1]);

    let moved = folders(2);
    assert_eq!(moved[0]["id"], "folder-2");
    assert_eq!(moved[1]["id"], "folder-1");

    let deleted = folders(3);
    assert_eq!(deleted.as_array().unwrap().len(), 1);
    assert_eq!(deleted[0]["id"], "folder-2");
}

#[tokio::test]
async fn sources_can_be_added_and_deleted() {
    let Some(s) = setup("sources_can_be_added_and_deleted").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.accept_push().await;
    let base = "/manage/sammlungen/collection-aaaa1111/ordner";

    let posts: [(&str, Vec<(&str, &str)>); 4] = [
        (
            "0/quelle-neu",
            vec![
                ("art", "tmdb"),
                ("tmdb_typ", "LIST"),
                ("tmdb_id", "https://www.themoviedb.org/list/8204859-oscars"),
                ("medium", "TV"),
                ("quelle_titel", ""),
            ],
        ),
        (
            "0/quelle-neu",
            vec![
                ("art", "trakt"),
                ("trakt", "777"),
                ("medium", "MOVIE"),
                ("quelle_titel", "Liste"),
            ],
        ),
        (
            "1/quelle-neu",
            vec![("art", "addon"), ("katalog", "com.demo::series::pop")],
        ),
        ("1/quelle/0/loeschen", vec![]),
    ];
    for (action, fields) in &posts {
        let mut fields = fields.clone();
        let st = stand();
        fields.push(("stand", &st));
        let response = s
            .send(s.b.post(&format!("{base}/{action}?profil=1"), &fields))
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{action}");
    }
    let bodies = s.pushed().await;
    let folder = |i: usize, f: usize| bodies[i]["p_collections_json"][0]["folders"][f].clone();

    let tmdb = folder(0, 0);
    let sources = tmdb["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0], stored()[0]["folders"][0]["sources"][0]);
    // Lists are always movies with their own order (as in the dashboard).
    assert_eq!(
        sources[1],
        json!({"provider": "tmdb", "tmdbSourceType": "LIST", "title": "TMDB List",
               "tmdbId": 8204859, "mediaType": "MOVIE", "sortBy": "original", "filters": {}})
    );
    assert_eq!(tmdb["folderExtra"], "bleibt");

    let trakt = folder(1, 0);
    assert_eq!(
        trakt["sources"][1],
        json!({"provider": "trakt", "title": "Liste", "traktListId": 777,
               "mediaType": "MOVIE", "sortBy": "rank", "sortHow": "asc"})
    );

    let addon = folder(2, 1);
    assert_eq!(
        addon["catalogSources"],
        json!([
            {"addonId": "com.demo", "type": "movie", "catalogId": "top"},
            {"addonId": "com.demo", "type": "series", "catalogId": "pop"}
        ])
    );

    let removed = folder(3, 1);
    assert_eq!(removed["sources"], json!([]));
    assert_eq!(removed["catalogSources"], json!([]));
}

#[tokio::test]
async fn invalid_source_input_is_refused() {
    let Some(s) = setup("invalid_source_input_is_refused").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.addons(1).await;
    s.forbid_push().await;
    let base = "/manage/sammlungen/collection-aaaa1111/ordner/0/quelle-neu?profil=1";
    let st = stand();
    for fields in [
        vec![("art", "tmdb"), ("tmdb_typ", "COMPANY"), ("tmdb_id", "")],
        vec![("art", "tmdb"), ("tmdb_typ", "ERFUNDEN"), ("tmdb_id", "1")],
        vec![
            ("art", "trakt"),
            ("trakt", "https://trakt.tv/users/x/lists/ohne-nummer"),
        ],
        vec![("art", "addon"), ("katalog", "nur-eins")],
        vec![("art", "magie")],
    ] {
        let mut fields = fields;
        fields.push(("stand", &st));
        let response = s.send(s.b.post(base, &fields)).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{fields:?}"
        );
    }
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/collection-aaaa1111/ordner/7/loeschen?profil=1",
            &[("stand", &st)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_and_delete_all() {
    let Some(s) = setup("delete_and_delete_all").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    let rest = json!([stored()[1]]);
    s.expect_push(1, rest, 1).await;
    s.expect_push(1, json!([]), 1).await;

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/collection-aaaa1111/loeschen?profil=1",
            &[("stand", &stand())],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/sammlungen?profil=1");
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/alle-loeschen?profil=1",
            &[("stand", &stand())],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let html = body_text(s.send(s.b.get("/manage/sammlungen")).await).await;
    assert!(
        html.contains(r#"popovertarget="sammlungen-delete-all""#),
        "{html}"
    );
    assert!(
        html.contains(r#"popovertarget="sammlung-delete-0""#),
        "{html}"
    );
}

#[tokio::test]
async fn changes_on_stale_data_are_refused() {
    let Some(s) = setup("changes_on_stale_data_are_refused").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.forbid_push().await;
    for (uri, fields) in [
        (
            "/manage/sammlungen/alle-loeschen?profil=1",
            vec![("stand", "alt")],
        ),
        (
            "/manage/sammlungen/collection-aaaa1111/bearbeiten?profil=1",
            vec![("titel", "X"), ("hintergrund", ""), ("stand", "alt")],
        ),
        (
            "/manage/sammlungen/neu?profil=1",
            vec![("vorlage", "leer"), ("titel", "X")],
        ),
    ] {
        let response = s.send(s.b.post(uri, &fields)).await;
        assert_eq!(response.status(), StatusCode::CONFLICT, "{uri}");
        let html = body_text(response).await;
        assert!(html.contains("geändert"), "{html}");
    }
}

#[tokio::test]
async fn gateway_failures_are_not_echoed() {
    let Some(s) = setup("gateway_failures_are_not_echoed").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_push_collections"))
        .respond_with(ResponseTemplate::new(400).set_body_string("GEHEIMER-UPSTREAM-TEXT"))
        .mount(&s.gateway)
        .await;
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/alle-loeschen?profil=1",
            &[("stand", &stand())],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(!html.contains("GEHEIMER-UPSTREAM-TEXT"), "{html}");
    assert!(html.contains("Filmabend"), "{html}");
}

// ---------------------------------------------------------------------------
// Fix round 1: odd or unreadable stored documents, broken uploads, cache
// ---------------------------------------------------------------------------

/// Readable, but with `folders: null` and sources that are no objects.
fn odd() -> Value {
    json!([
        {"id": "c-null", "title": "Ohne Ordner", "folders": null},
        {"id": "c-odd", "title": "Seltsam", "folders": [
            {"id": "f", "title": "Gemischt",
             "sources": ["kaputt", {"provider": "trakt", "title": "Liste", "traktListId": 5}]}
        ]}
    ])
}

#[tokio::test]
async fn odd_documents_are_listed_and_edited_without_losing_entries() {
    let Some(s) = setup("odd_documents_are_listed_and_edited_without_losing_entries").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(odd())).await;
    s.accept_push().await;
    let st = fingerprint(&odd());

    let response = s.send(s.b.get("/manage/sammlungen")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Ohne Ordner"), "{html}");
    assert!(html.contains("Seltsam"), "{html}");

    let response = s.send(s.b.get("/manage/sammlungen/c-odd?profil=1")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Trakt-Liste · Liste · 5"), "{html}");
    assert!(!html.contains("kaputt"), "{html}");
    // The second entry keeps its index for deleting.
    assert!(html.contains("/ordner/0/quelle/1/loeschen"), "{html}");

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/c-odd/ordner/0/quelle-neu?profil=1",
            &[("art", "trakt"), ("trakt", "9"), ("stand", &st)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pushed = s.pushed_collections().await;
    let sources = &pushed[1]["folders"][0]["sources"];
    assert_eq!(sources[0], "kaputt");
    assert_eq!(sources[2]["traktListId"], 9);
}

/// Not a list of collection objects at all.
fn unreadable() -> Value {
    json!([1, {"id": "x", "title": "Rest"}])
}

#[tokio::test]
async fn unreadable_document_can_be_deleted_or_replaced() {
    let Some(s) = setup("unreadable_document_can_be_deleted_or_replaced").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(unreadable())).await;
    let st = fingerprint(&unreadable());
    let file = json!([{"id": "neu", "title": "Neu", "folders": []}]);
    s.expect_push(1, json!([]), 1).await;
    s.expect_push(1, file.clone(), 1).await;

    let response = s.send(s.b.get("/manage/sammlungen")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("unbekanntes Format"), "{html}");
    assert!(
        html.contains(r#"popovertarget="sammlungen-delete-all""#),
        "{html}"
    );
    assert!(
        html.contains(r#"popovertarget="sammlungen-import""#),
        "{html}"
    );
    assert!(html.contains(&st), "{html}");

    // Editing is not possible, recovering is.
    let response = s.send(s.b.get("/manage/sammlungen/x?profil=1")).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/alle-loeschen?profil=1",
            &[("stand", &st)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import?profil=1",
            &[("stand", &st)],
            Some(("neu.json", file.to_string().as_bytes())),
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Anzahl unbekannt"), "{html}");
    let data = hidden(&html, "daten");
    assert_eq!(hidden(&html, "stand"), st);
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import/bestaetigen?profil=1",
            &[("daten", &data), ("stand", &st)],
            None,
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn broken_confirmation_upload_is_refused() {
    let Some(s) = setup("broken_confirmation_upload_is_refused").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.forbid_push().await;
    // The stream ends inside the `daten` part (no closing boundary).
    let body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\n{}\r\n\
         --{BOUNDARY}\r\nContent-Disposition: form-data; name=\"stand\"\r\n\r\n{}\r\n\
         --{BOUNDARY}\r\nContent-Disposition: form-data; name=\"daten\"\r\n\r\n{}",
        s.b.csrf,
        stand(),
        stored()
    );
    let request = Request::post("/manage/sammlungen/import/bestaetigen?profil=1")
        .header(header::COOKIE, &s.b.cookie)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap();
    let response = s.send(request).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body_text(response).await.contains("Bitte eine JSON-Datei"));
}

#[tokio::test]
async fn unknown_collection_action_is_named() {
    let Some(s) = setup("unknown_collection_action_is_named").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    s.forbid_push().await;
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/collection-aaaa1111/zaubern?profil=1",
            &[("stand", &stand())],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let html = body_text(response).await;
    assert!(html.contains("Diese Aktion gibt es nicht."), "{html}");
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/collection-aaaa1111/ordner/x/loeschen?profil=1",
            &[("stand", &stand())],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(body_text(response).await.contains("Diesen Ordner"));
}

#[tokio::test]
async fn manifests_are_cached_between_page_views() {
    let Some(s) = setup("manifests_are_cached_between_page_views").await else {
        return;
    };
    s.profiles().await;
    s.collections(1, Some(stored())).await;
    let manifest = format!("{}/cache/manifest.json", s.gateway.uri());
    Mock::given(method("GET"))
        .and(path("/rest/v1/addons"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "a1", "url": manifest, "name": "Demo", "enabled": true, "sort_order": 0}
        ])))
        .mount(&s.gateway)
        .await;
    Mock::given(method("GET"))
        .and(path("/cache/manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "com.demo", "name": "Demo",
            "catalogs": [{"type": "movie", "id": "top", "name": "Top-Filme"}]
        })))
        .expect(1)
        .mount(&s.gateway)
        .await;
    for uri in [
        "/manage/sammlungen/collection-aaaa1111?profil=1",
        "/manage/sammlungen/neu?profil=1",
        "/manage/sammlungen/collection-aaaa1111?profil=1",
    ] {
        let html = body_text(s.send(s.b.get(uri)).await).await;
        assert!(html.contains("Demo · Top-Filme"), "{uri}: {html}");
    }
}

/// A collection Tivio delivers (`tivio-` id) with a field the page does not
/// know.
fn managed_entry() -> Value {
    json!({
        "id": "tivio-6a0b1c2d",
        "title": "Weihnachten",
        "futureFlag": 1,
        "folders": [{"id": "tivio-f1", "title": "Filme", "tileShape": "POSTER", "sources": [
            {"provider": "addon", "addonId": "org.tivio.sources", "type": "movie",
             "catalogId": "tivio-coll-f1"}
        ]}],
    })
}

#[tokio::test]
async fn tivio_entries_are_read_only() {
    let Some(s) = setup("tivio_entries_are_read_only").await else {
        return;
    };
    s.profiles().await;
    let both = json!([managed_entry(), stored()[1]]);
    s.collections(1, Some(both.clone())).await;
    let stand = fingerprint(&both);

    // Listed with its mark, but without edit and delete.
    let html = body_text(s.send(s.b.get("/manage/sammlungen")).await).await;
    assert!(html.contains("Weihnachten"), "{html}");
    assert!(html.contains("data-managed"), "{html}");
    assert!(html.contains("Vom Server verwaltet"), "{html}");
    assert!(
        !html.contains("/manage/sammlungen/tivio-6a0b1c2d"),
        "{html}"
    );
    assert!(
        !html.contains(r#"popovertarget="sammlung-delete-0""#),
        "{html}"
    );
    // The user's own entry keeps both.
    assert!(
        html.contains(r#"popovertarget="sammlung-delete-1""#),
        "{html}"
    );

    // Its edit page and every change lead back to the list; nothing is pushed.
    s.forbid_push().await;
    let response = s
        .send(s.b.get("/manage/sammlungen/tivio-6a0b1c2d?profil=1"))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/sammlungen?profil=1");
    for action in ["bearbeiten", "loeschen", "ordner-neu"] {
        let response = s
            .send(s.b.post(
                &format!("/manage/sammlungen/tivio-6a0b1c2d/{action}?profil=1"),
                &[("stand", &stand), ("titel", "Anders")],
            ))
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{action}");
        assert_eq!(location(&response), "/manage/sammlungen?profil=1");
    }
    let response = s
        .send(s.b.post(
            "/manage/sammlungen/tivio-6a0b1c2d/ordner/0/loeschen?profil=1",
            &[("stand", &stand)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/sammlungen?profil=1");
}

#[tokio::test]
async fn delete_all_and_import_keep_tivio_entries() {
    let Some(s) = setup("delete_all_and_import_keep_tivio_entries").await else {
        return;
    };
    s.profiles().await;
    let both = json!([managed_entry(), stored()[1]]);
    s.collections(1, Some(both.clone())).await;
    let stand = fingerprint(&both);
    // "Delete all" leaves the managed entry, unchanged; an import brings its
    // own entries behind it and none that claims a `tivio-` id.
    let imported = json!([
        {"id": "imp-1", "title": "Neu", "folders": []},
        {"id": "tivio-fake", "title": "Falsch", "folders": []}
    ]);
    s.expect_push(1, json!([managed_entry()]), 1).await;
    s.expect_push(
        1,
        json!([
            managed_entry(),
            {"id": "imp-1", "title": "Neu", "folders": []}
        ]),
        1,
    )
    .await;

    let response = s
        .send(s.b.post(
            "/manage/sammlungen/alle-loeschen?profil=1",
            &[("stand", &stand)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let data = imported.to_string();
    let response = s
        .send(s.b.upload(
            "/manage/sammlungen/import/bestaetigen?profil=1",
            &[("daten", &data), ("stand", &stand)],
            None,
            true,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

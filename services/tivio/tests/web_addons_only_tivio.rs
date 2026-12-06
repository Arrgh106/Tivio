//! "Nur das Tivio-Add-on" (part C): Tivio no longer shows or manages
//! add-ons. No sidebar entry, no overview tile, no count; the old page and
//! its forms lead to the overview without touching the gateway. While Tivio
//! serves its infos ("Infos liefern"; the catalogs come with it), the
//! manifest tells the apps they get Tivio's add-on only (the database keeps
//! every other row away from them, migrations 35 and 36, checked in
//! `tests/assert-tivio-schema.sh`). Root switching "Infos liefern" on
//! deletes every other add-on of every profile, after a question.
//!
//! The switches are global rows, so those tests hold [`LOCK`] and put them
//! back as they found them.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::session::{self, SessionData, Tokens};
use tivio::tivio_settings::SERVE_SERIES_META;
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// A signed-in browser: session cookie and its CSRF token.
struct Browser {
    cookie: String,
    csrf: String,
}

fn browser(user: UserId) -> Browser {
    let session = SessionData::new(Tokens {
        access_token: common::access_token(user, 3600),
        refresh_token: "rt".to_owned(),
        expires_at: 0,
    });
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &session);
    Browser {
        cookie: set_cookie.split(';').next().unwrap().to_owned(),
        csrf: session::csrf_token(&common::SECRET_KEY, &session.session_id),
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
}

struct Setup {
    app: Router,
    gateway: MockServer,
    b: Browser,
}

/// A user account with the gateway at a mock that must never be asked for
/// add-ons (neither the table nor the push).
async fn setup(test: &str) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let gateway = MockServer::start().await;
    let gotrue = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let (user, _) = common::create_user(&db_url).await;
    for p in ["/rest/v1/addons", "/rest/v1/rpc/sync_push_addons"] {
        Mock::given(path(p))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&gateway)
            .await;
    }
    Some(Setup {
        app: tivio::app(state, web::routes()),
        gateway,
        b: browser(user),
    })
}

impl Setup {
    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }
}

#[tokio::test]
async fn no_addons_entry_tile_or_count() {
    let Some(s) = setup("no_addons_entry_tile_or_count").await else {
        return;
    };
    // The overview (its sync part fails against the empty mock, the page
    // still renders) and a page without sync data.
    for uri in ["/manage", "/manage/quellen"] {
        let response = s.send(s.b.get(uri)).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let html = body_text(response).await;
        assert!(html.contains("side-link"), "{uri}: {html}");
        assert!(!html.contains("/manage/addons"), "{uri}: {html}");
        assert!(!html.contains(">Add-ons<"), "{uri}: {html}");
        assert!(!html.contains("data-addon-badge"), "{uri}: {html}");
        assert!(!html.contains("tivio:addon-count"), "{uri}: {html}");
    }
}

#[tokio::test]
async fn old_addons_page_leads_to_the_overview() {
    let Some(s) = setup("old_addons_page_leads_to_the_overview").await else {
        return;
    };
    for request in [
        s.b.get("/manage/addons"),
        s.b.get("/manage/addons?profil=2"),
        s.b.post(
            "/manage/addons/hinzufuegen?profil=1",
            &[("url", "https://cinemeta.example/manifest.json")],
        ),
        s.b.post("/manage/addons/alle-loeschen", &[]),
        s.b.post(
            "/manage/addons/11111111-1111-1111-1111-111111111111/loeschen",
            &[],
        ),
    ] {
        let uri = request.uri().to_string();
        let response = s.send(request).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(response.headers()[header::LOCATION], "/manage", "{uri}");
    }
}

/// The plugin pages stay gone (migration 26): `404`, nothing asks the
/// gateway for the table.
#[tokio::test]
async fn plugin_pages_are_gone() {
    let Some(s) = setup("plugin_pages_are_gone").await else {
        return;
    };
    for p in ["/rest/v1/plugins", "/rest/v1/rpc/sync_push_plugins"] {
        Mock::given(path(p))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&s.gateway)
            .await;
    }
    for request in [
        s.b.get("/manage/plugins"),
        s.b.get("/manage/plugins?profil=2"),
        s.b.post(
            "/manage/plugins/hinzufuegen?profil=2",
            &[("url", "https://repo.example/plugins.json")],
        ),
        s.b.post("/manage/plugins/alle-loeschen", &[]),
    ] {
        let response = s.send(request).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

async fn stored(pool: &PgPool, name: &str) -> Option<Value> {
    sqlx::query_scalar("SELECT value FROM tivio.tivio_settings WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn restore(pool: &PgPool, name: &str, value: Option<Value>) {
    match value {
        Some(value) => sqlx::query(
            "INSERT INTO tivio.tivio_settings (name, value) VALUES ($1, $2)
             ON CONFLICT (name) DO UPDATE SET value = excluded.value",
        )
        .bind(name)
        .bind(value)
        .execute(pool)
        .await
        .unwrap(),
        None => sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = $1")
            .bind(name)
            .execute(pool)
            .await
            .unwrap(),
    };
}

async fn set_switch(pool: &PgPool, name: &str, on: bool) {
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, name, on)
        .await
        .unwrap();
}

/// The former switch "Kataloge und Suche liefern" (`serve_catalogs`): a row
/// a database may still hold (migration 36 deletes it).
const FORMER_CATALOGS: &str = "serve_catalogs";

/// `behaviorHints.tivio.only_tivio`: on exactly while "Infos liefern" is
/// on, as `tivio.only_tivio_addon()`; a leftover row of the former catalogs
/// switch changes nothing. With "Infos liefern" come the `catalog`
/// resource and the search catalogs.
#[tokio::test]
async fn manifest_says_only_tivio_while_infos_are_served() {
    let Some(db_url) = common::db_url("manifest_says_only_tivio_while_infos_are_served") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&db_url).await;
    let app = tivio::app(
        common::state(&db_url, "http://127.0.0.1:9").await,
        Router::new(),
    );
    let before = (
        stored(&pool, SERVE_SERIES_META).await,
        stored(&pool, FORMER_CATALOGS).await,
    );
    let flag = || async {
        let response = app
            .clone()
            .oneshot(
                Request::get("/addon/irgendwas/manifest.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let manifest: Value = serde_json::from_str(&body_text(response).await).unwrap();
        let rule: bool = sqlx::query_scalar("SELECT tivio.only_tivio_addon()")
            .fetch_one(&pool)
            .await
            .unwrap();
        let flag = manifest["behaviorHints"]["tivio"]["only_tivio"]
            .as_bool()
            .unwrap_or_else(|| panic!("{manifest}"));
        assert_eq!(flag, rule, "manifest and database disagree: {manifest}");
        let catalog = manifest["resources"]
            .as_array()
            .unwrap()
            .contains(&json!("catalog"));
        assert_eq!(catalog, flag, "{manifest}");
        let search = manifest["catalogs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "tivio-search");
        assert_eq!(search, flag, "{manifest}");
        flag
    };

    set_switch(&pool, SERVE_SERIES_META, false).await;
    assert!(!flag().await);
    restore(&pool, FORMER_CATALOGS, Some(json!(true))).await;
    assert!(!flag().await);
    set_switch(&pool, SERVE_SERIES_META, true).await;
    assert!(flag().await);
    restore(&pool, FORMER_CATALOGS, Some(json!(false))).await;
    assert!(flag().await);
    restore(&pool, FORMER_CATALOGS, None).await;
    assert!(flag().await);
    set_switch(&pool, SERVE_SERIES_META, false).await;
    assert!(!flag().await);

    restore(&pool, SERVE_SERIES_META, before.0).await;
    restore(&pool, FORMER_CATALOGS, before.1).await;
}

const INTEGRATIONS: &str = "/manage/verwaltung/integrationen";

/// One account's add-ons: the Tivio row and a catalog add-on in profile 1,
/// another add-on in profile 2.
async fn seed_addons(db_url: &str, user: UserId) {
    let admin = common::admin_pool(db_url).await;
    sqlx::query("DELETE FROM public.addons WHERE user_id = $1")
        .bind(user)
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.addons (user_id, profile_id, url, name, sort_order, managed_by) VALUES
           ($1, 1, 'https://tivio.example/addon/k/manifest.json', 'Tivio', 0, 'tivio'),
           ($1, 1, 'https://catalog.example/manifest.json', 'Catalog', 1, NULL),
           ($1, 2, 'https://other.example/manifest.json', 'Other', 0, NULL)",
    )
    .bind(user)
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;
}

async fn addon_names(pool: &PgPool, user: UserId) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT name FROM public.addons WHERE user_id = $1 ORDER BY profile_id, sort_order",
    )
    .bind(user)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn encode(fields: &[(String, String)]) -> String {
    let mut form = form_urlencoded::Serializer::new(String::new());
    for (name, value) in fields {
        form.append_pair(name, value);
    }
    form.finish()
}

/// Root's integrations page: the warning next to "Infos liefern" (tab
/// "Einstellungen"); saving it on asks first (nothing changes without the
/// answer), the answer deletes every other add-on of every profile in the
/// same save, audited with the number; the Tivio rows stay. Off again
/// (saved on the page) restores nothing.
#[tokio::test]
async fn switching_info_on_deletes_the_other_addons_after_a_question() {
    let Some(db_url) =
        common::db_url("switching_info_on_deletes_the_other_addons_after_a_question")
    else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&db_url).await;
    let before = stored(&pool, SERVE_SERIES_META).await;
    set_switch(&pool, SERVE_SERIES_META, false).await;
    let gotrue = MockServer::start().await;
    let app = tivio::app(common::state(&db_url, &gotrue.uri()).await, web::routes());
    let root = common::root_browser(&pool).await;
    let (user, _) = common::create_user(&db_url).await;
    // Profile 2 first: creating it brings the apps' default add-ons, which
    // the seed replaces.
    add_profile(&db_url, user, 2).await;
    seed_addons(&db_url, user).await;
    let since: i64 = sqlx::query_scalar("SELECT coalesce(max(id), 0) FROM tivio.audit_log")
        .fetch_one(&pool)
        .await
        .unwrap();

    let send = |request: Request<Body>| {
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let location = response
                .headers()
                .get(header::LOCATION)
                .map(|l| l.to_str().unwrap().to_owned());
            (status, body_text(response).await, location)
        }
    };
    let get = || {
        Request::get(INTEGRATIONS)
            .header(header::COOKIE, &root.cookie)
            .body(Body::empty())
            .unwrap()
    };
    let post = |fields: Vec<(String, String)>| {
        let mut all = vec![("csrf".to_owned(), root.csrf.clone())];
        all.extend(fields.into_iter().filter(|(n, _)| n != "csrf"));
        Request::post(INTEGRATIONS)
            .header(header::COOKIE, &root.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(encode(&all)))
            .unwrap()
    };
    let switched_on = |mut form: Vec<(String, String)>| {
        form.push((format!("f:{SERVE_SERIES_META}"), "1".to_owned()));
        form
    };

    let (status, html, _) = send(get()).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(
        html.contains("Beim Einschalten werden alle anderen Add-ons aller Profile gelöscht."),
        "{html}"
    );
    // The help names everything the switch delivers, catalogs included.
    assert!(
        html.contains(concat!(
            "dazu die Reihen der Startseite, die Suche und Tivios Sammlungen ",
            "(Daten von TMDB). Tivio ist dann das einzige Add-on der Apps."
        )),
        "{html}"
    );
    assert!(!html.contains("Kataloge und Suche liefern"), "{html}");
    assert!(!html.contains("serve_catalogs"), "{html}");
    assert!(
        html.contains(r#"data-confirm-switch="f:serve_series_meta" data-confirm-was-on="0""#),
        "{html}"
    );

    // Without the answer: the question, nothing saved or deleted.
    let form = switched_on(common::browser_form(&html));
    let (status, html, _) = send(post(form)).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("data-info-confirm"), "{html}");
    assert!(html.contains("„Infos liefern“ einschalten?"), "{html}");
    assert!(html.contains(r#"name="confirmed" value="1""#), "{html}");
    assert!(!tivio::tivio_settings::enabled(&pool, SERVE_SERIES_META).await);
    assert_eq!(
        addon_names(&pool, user).await,
        ["Tivio", "Catalog", "Other"]
    );

    // An app's sync holds the table: after the lock timeout nothing is
    // saved, the answered form comes back with a message.
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE public.addons IN ROW EXCLUSIVE MODE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let (status, busy, _) = send(post(common::browser_form(&html))).await;
    holder.rollback().await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");
    assert!(busy.contains("synchronisiert eine App"), "{busy}");
    assert!(busy.contains("data-info-confirm"), "{busy}");
    assert!(!tivio::tivio_settings::enabled(&pool, SERVE_SERIES_META).await);
    assert_eq!(
        addon_names(&pool, user).await,
        ["Tivio", "Catalog", "Other"]
    );

    // The question's own form (the submitted values, confirmed).
    let (status, _, location) = send(post(common::browser_form(&html))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        location.as_deref(),
        Some(&*format!("{INTEGRATIONS}?ergebnis=tivio"))
    );
    assert!(tivio::tivio_settings::enabled(&pool, SERVE_SERIES_META).await);
    // Profile 2 had no Tivio row (no sources): it got one in the same save,
    // profile 1's row (seeded without a key) a working key.
    assert_eq!(addon_names(&pool, user).await, ["Tivio", "Tivio"]);
    for profile in [1, 2] {
        let key = tivio_key(&pool, user, profile).await;
        let resolves: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM tivio.profile_addon_keys
                             WHERE user_id = $1 AND profile_index = $2 AND key_hash = $3)",
        )
        .bind(user)
        .bind(i16::try_from(profile).unwrap())
        .bind(tivio::crypto::hash_addon_key(&key))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(resolves, "profile {profile}");
    }
    let foreign: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.addons WHERE managed_by IS DISTINCT FROM 'tivio'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(foreign, 0);
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM tivio.audit_log
          WHERE id > $1 AND action = 'integrations.update' ORDER BY id DESC LIMIT 1",
    )
    .bind(since)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        details["addons_deleted"].as_u64().is_some_and(|n| n >= 2),
        "{details}"
    );
    assert!(
        details["tivio_addons_added"]
            .as_u64()
            .is_some_and(|n| n >= 2),
        "{details}"
    );
    assert_eq!(
        details["tivio_settings"][SERVE_SERIES_META],
        json!(true),
        "{details}"
    );

    // Already on: saving asks nothing and deletes nothing more; the
    // warning is gone.
    let (_, html, _) = send(get()).await;
    assert!(html.contains(r#"data-confirm-was-on="1""#), "{html}");
    assert!(
        !html.contains("Beim Einschalten werden alle anderen Add-ons aller Profile gelöscht."),
        "{html}"
    );

    // Off again, saved on the page without a question: nothing comes back.
    let off: Vec<(String, String)> = common::browser_form(&html)
        .into_iter()
        .filter(|(n, _)| *n != format!("f:{SERVE_SERIES_META}"))
        .collect();
    let (status, html, _) = send(post(off)).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{html}");
    assert!(!tivio::tivio_settings::enabled(&pool, SERVE_SERIES_META).await);
    assert_eq!(addon_names(&pool, user).await, ["Tivio", "Tivio"]);

    restore(&pool, SERVE_SERIES_META, before).await;
}

async fn add_profile(db_url: &str, user: UserId, profile: i32) {
    let admin = common::admin_pool(db_url).await;
    sqlx::query(
        "INSERT INTO public.profiles (user_id, profile_index, name) VALUES ($1, $2, 'Kind')",
    )
    .bind(user)
    .bind(profile)
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;
}

/// The add-on key in the URL of the managed row of `profile`.
async fn tivio_key(pool: &PgPool, user: UserId, profile: i32) -> String {
    let url: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(user)
    .bind(profile)
    .fetch_one(pool)
    .await
    .unwrap();
    url.strip_suffix("/manifest.json")
        .and_then(|u| u.rsplit('/').next())
        .unwrap()
        .to_owned()
}

/// While Tivio's add-on is the only one, every profile has it: the round
/// every minute gives a profile without sources (also one an app created
/// later) its row, losing the last source or the right to request keeps
/// it, and its key answers the manifest and streams (empty, no error).
/// With the rule off again the old behaviour holds: no sources, no row.
#[tokio::test]
async fn every_profile_has_the_tivio_addon_while_it_is_the_only_one() {
    let Some(db_url) = common::db_url("every_profile_has_the_tivio_addon_while_it_is_the_only_one")
    else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&db_url).await;
    let before = stored(&pool, SERVE_SERIES_META).await;
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    let public_url = state.config.public_url.clone();
    let app = tivio::app(state, Router::new());
    let (user, _) = common::create_user(&db_url).await;
    add_profile(&db_url, user, 3).await;
    let rows = |pool: PgPool| async move {
        sqlx::query_scalar::<_, i32>(
            "SELECT profile_id FROM public.addons
              WHERE user_id = $1 AND managed_by = 'tivio' ORDER BY profile_id",
        )
        .bind(user)
        .fetch_all(&pool)
        .await
        .unwrap()
    };

    // Rule off: the round adds nothing.
    set_switch(&pool, SERVE_SERIES_META, false).await;
    tivio::addon_rows::ensure_all_rows(&pool, &public_url)
        .await
        .unwrap();
    assert!(rows(pool.clone()).await.is_empty());

    // Rule on ("Infos liefern"): profile 1 (without a profiles row) and
    // profile 3 get theirs.
    set_switch(&pool, SERVE_SERIES_META, true).await;
    let added = tivio::addon_rows::ensure_all_rows(&pool, &public_url)
        .await
        .unwrap();
    assert!(added >= 2, "{added}");
    assert_eq!(rows(pool.clone()).await, [1, 3]);
    // A second round has nothing left to do for this account.
    tivio::addon_rows::ensure_all_rows(&pool, &public_url)
        .await
        .unwrap();
    assert_eq!(rows(pool.clone()).await, [1, 3]);

    // An app adds profile 2 later: the next round covers it.
    add_profile(&db_url, user, 2).await;
    tivio::addon_rows::ensure_all_rows(&pool, &public_url)
        .await
        .unwrap();
    assert_eq!(rows(pool.clone()).await, [1, 2, 3]);

    // A sync after the last source or right went away keeps the row.
    let p3 = tivio::db::ProfileRef {
        user_id: user,
        profile_index: 3,
    };
    let key3 = tivio_key(&pool, user, 3).await;
    assert_eq!(
        tivio::addon_rows::sync_profile_addon(&pool, &public_url, p3)
            .await
            .unwrap(),
        None
    );
    assert_eq!(tivio_key(&pool, user, 3).await, key3);

    // The key works without any source: manifest, and streams empty.
    for uri in [
        format!("/addon/{key3}/manifest.json"),
        format!("/addon/{key3}/stream/movie/tt0133093.json"),
        format!("/addon/{key3}/stream/series/tt0944947:1:1.json"),
    ] {
        let response = app
            .clone()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let body: Value = serde_json::from_str(&body_text(response).await).unwrap();
        if uri.contains("/stream/") {
            assert_eq!(body, json!({"streams": []}), "{uri}");
        }
    }

    // Rule off again: the next sync of a profile without sources removes it.
    set_switch(&pool, SERVE_SERIES_META, false).await;
    tivio::addon_rows::sync_profile_addon(&pool, &public_url, p3)
        .await
        .unwrap();
    assert_eq!(rows(pool.clone()).await, [1, 2]);

    restore(&pool, SERVE_SERIES_META, before).await;
}

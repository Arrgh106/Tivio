//! Root's page "Integrationen" (`/manage/verwaltung/integrationen`): the
//! standards of the integrations for every profile of every account, the
//! profiles keeping own values and putting them back on the standard.
//!
//! The standards are one set for the whole database: the tests take turns
//! ([`ROOT_LOCK`]) and clear them before and after.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::Arc;

use tivio::integrations::{reconcile, store};
use tivio::lists::Lists;
use tivio::mdblist::Mdblist;
use tivio::net::NetPolicy;
use tivio::session::{self, SessionData, Tokens};
use tivio::settings_schema::{self as schema, Platform};
use tivio::tivio_keys::{self, KeyState, TRAKT_CLIENT_ID, TVDB_APIKEY, TVDB_PIN};
use tivio::tmdb::Tmdb;
use tivio::tvdb::Tvdb;
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::MockServer;
use wiremock::matchers::{any, body_json, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const PAGE: &str = "/manage/verwaltung/integrationen";
const RESET: &str = "/manage/verwaltung/integrationen/zuruecksetzen";
const LANG: &str = "tmdb_settings.tmdb_language";
const TVDB_TEST: &str = "/manage/verwaltung/integrationen/tvdb/test";
const TRAKT_TEST: &str = "/manage/verwaltung/integrationen/trakt/test";
const TMDB_TEST: &str = "/manage/verwaltung/integrationen/tmdb/test";
const MDBLIST_TEST: &str = "/manage/verwaltung/integrationen/mdblist/test";

fn app(state: tivio::AppState) -> Router {
    tivio::app(state, web::routes())
}

struct Browser {
    cookie: String,
    csrf: String,
}

fn user_browser(user: UserId) -> Browser {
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

fn encode(fields: &[(String, String)]) -> String {
    let mut form = form_urlencoded::Serializer::new(String::new());
    for (name, value) in fields {
        form.append_pair(name, value);
    }
    form.finish()
}

impl Browser {
    fn get(&self, uri: &str) -> Request<Body> {
        Request::get(uri)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap()
    }

    fn post(&self, uri: &str, fields: &[(&str, &str)]) -> Request<Body> {
        let fields: Vec<(String, String)> = fields
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect();
        self.post_all(uri, fields)
    }

    /// Posts `fields` (a whole form, e.g. from [`common::browser_form`]);
    /// the CSRF token is set.
    fn post_all(&self, uri: &str, fields: Vec<(String, String)>) -> Request<Body> {
        let mut all = vec![("csrf".to_owned(), self.csrf.clone())];
        all.extend(fields.into_iter().filter(|(n, _)| n != "csrf"));
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(encode(&all)))
            .unwrap()
    }
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String, Option<String>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|l| l.to_str().unwrap().to_owned());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap(), location)
}

static ROOT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Ctx {
    db_url: String,
    pool: PgPool,
    admin: PgPool,
    app: Router,
    root: Browser,
    since: i64,
    _gotrue: MockServer,
    _turn: tokio::sync::MutexGuard<'static, ()>,
}

async fn setup(test: &str) -> Option<Ctx> {
    setup_with(test, |_| {}).await
}

/// [`setup`] with TVDB at the mock `tvdb`.
async fn setup_tvdb(test: &str, tvdb: &MockServer) -> Option<Ctx> {
    let base = tvdb.uri().parse().unwrap();
    setup_with(test, move |state| {
        state.tvdb = Arc::new(Tvdb::new(base, NetPolicy::AllowPrivate));
    })
    .await
}

/// [`setup`] with TMDB and MDBList at `base` (a mock, or nothing listening).
async fn setup_keys(test: &str, base: &str) -> Option<Ctx> {
    let tmdb = base.parse().unwrap();
    let mdblist = base.parse().unwrap();
    setup_with(test, move |state| {
        state.tmdb = Arc::new(Tmdb::with_base_url(None, tmdb, NetPolicy::AllowPrivate));
        state.mdblist = Arc::new(Mdblist::new(mdblist, NetPolicy::AllowPrivate));
        state.lists = Arc::new(Lists::new(
            base.parse().unwrap(),
            base.parse().unwrap(),
            NetPolicy::AllowPrivate,
        ));
    })
    .await
}

async fn setup_with(test: &str, adjust: impl FnOnce(&mut tivio::AppState)) -> Option<Ctx> {
    let db_url = common::db_url(test)?;
    let turn = ROOT_LOCK.lock().await;
    let gotrue = MockServer::start().await;
    let mut state = common::state(&db_url, &gotrue.uri()).await;
    adjust(&mut state);
    let pool = common::pool(&db_url).await;
    let admin = common::admin_pool(&db_url).await;
    clear_standards(&pool).await;
    let since: i64 = sqlx::query_scalar("SELECT coalesce(max(id), 0) FROM tivio.audit_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    let root = common::root_browser(&pool).await;
    Some(Ctx {
        db_url,
        pool,
        admin,
        app: app(state),
        root: Browser {
            cookie: root.cookie,
            csrf: root.csrf,
        },
        since,
        _gotrue: gotrue,
        _turn: turn,
    })
}

async fn clear_standards(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.integration_standards")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.integration_standard_keys")
        .execute(pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    for name in [TVDB_APIKEY, TVDB_PIN, TRAKT_CLIENT_ID] {
        tivio_keys::set_in(&mut conn, &common::SECRET_KEY, name, None)
            .await
            .unwrap();
    }
}

fn tv(entries: &[(&str, Value)]) -> Value {
    let mut blob = json!({"version": 1, "features": {}});
    for (path, value) in entries {
        let field = Platform::Tv.schema().field(path).expect("known path");
        schema::write(
            Platform::Tv.schema(),
            &mut blob,
            path,
            &field.blob_type,
            value.clone(),
        );
    }
    blob
}

impl Ctx {
    async fn user(&self) -> (UserId, String) {
        common::create_user(&self.db_url).await
    }

    async fn profile(&self, user: UserId, index: i32, name: &str) {
        sqlx::query(
            "INSERT INTO public.profiles (user_id, profile_index, profile_id, name)
             VALUES ($1, $2, $2, $3)",
        )
        .bind(user)
        .bind(index)
        .bind(name)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    /// The TV app of the profile pushes `blob` (insert or overwrite,
    /// unguarded).
    async fn app_tv(&self, user: UserId, profile: i32, blob: &Value) {
        sqlx::query(
            "INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json)
             VALUES ($1, $2, 'tv', $3)
             ON CONFLICT (user_id, profile_id, platform)
             DO UPDATE SET settings_json = excluded.settings_json, updated_at = clock_timestamp()",
        )
        .bind(user)
        .bind(profile)
        .bind(blob)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn tv_language(&self, user: UserId, profile: i32) -> Option<Value> {
        let blob: Value = sqlx::query_scalar(
            "SELECT settings_json FROM public.profile_settings_blobs
              WHERE user_id = $1 AND profile_id = $2 AND platform = 'tv'",
        )
        .bind(user)
        .bind(profile)
        .fetch_one(&self.admin)
        .await
        .unwrap();
        schema::stored(Platform::Tv.schema(), LANG, &blob)
    }

    async fn key(&self, user: UserId, profile: i32, provider: &str) -> Option<Value> {
        sqlx::query_scalar(
            "SELECT credential_json FROM public.provider_credentials
              WHERE user_id = $1 AND profile_id = $2 AND provider = $3",
        )
        .bind(user)
        .bind(profile)
        .bind(provider)
        .fetch_optional(&self.admin)
        .await
        .unwrap()
    }

    async fn page(&self) -> String {
        let (status, html, _) = send(&self.app, self.root.get(PAGE)).await;
        assert_eq!(status, StatusCode::OK, "{html}");
        html
    }

    /// Submits the page's form with `changes` (form name → value; a name
    /// not in the form is added; [`UNCHECK`] takes a ticked switch out, as
    /// a browser sends a switch that is off).
    async fn save(&self, changes: &[(&str, &str)]) -> (StatusCode, String, Option<String>) {
        let html = self.page().await;
        let mut form = common::browser_form(&html);
        for (name, value) in changes {
            if *value == UNCHECK {
                form.retain(|(n, _)| n != name);
                continue;
            }
            match form.iter_mut().find(|(n, _)| n == name) {
                Some(entry) => entry.1 = (*value).to_owned(),
                None => form.push(((*name).to_owned(), (*value).to_owned())),
            }
        }
        send(&self.app, self.root.post_all(PAGE, form)).await
    }

    /// Root's audit rows since the test started: action, target, details.
    async fn audit(&self) -> Vec<(String, String, Value)> {
        sqlx::query_as(
            "SELECT action, target, details FROM tivio.audit_log
              WHERE actor_kind = 'root' AND actor_user_id IS NULL AND id > $1
              ORDER BY id",
        )
        .bind(self.since)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn done(self) {
        clear_standards(&self.pool).await;
        self.admin.close().await;
    }
}

/// The `<select>` of setting `id` with its options, to look at the choice.
fn select_of<'a>(html: &'a str, id: &str) -> &'a str {
    let start = html
        .find(&format!(r#"name="f:{id}""#))
        .unwrap_or_else(|| panic!("{id} missing"));
    let end = start + html[start..].find("</select>").unwrap();
    &html[start..end]
}

/// For [`Ctx::save`]: switch the setting off (its checkbox is not sent).
const UNCHECK: &str = "\u{0}uncheck";

/// Whether the switch of setting `id` is on.
fn switched_on(html: &str, id: &str) -> bool {
    let row = row_of(html, id);
    let tag = row
        .split("<input ")
        .skip(1)
        .filter_map(|tag| tag.find('>').map(|end| &tag[..end]))
        .find(|tag| tag.contains(r#"class="switch""#))
        .unwrap_or_else(|| panic!("{id}: no switch: {row}"));
    assert!(
        tag.contains(&format!(r#"name="f:{id}" value="1""#)),
        "{tag}"
    );
    tag.ends_with(" checked")
}

/// The selected value of the choice list of setting `id`.
fn selected(html: &str, id: &str) -> String {
    let select = select_of(html, id);
    let option = select
        .split("<option ")
        .find(|o| o.contains(" selected>"))
        .unwrap_or_else(|| panic!("nothing selected for {id}: {select}"));
    let i = option.find("value=\"").unwrap() + 7;
    option[i..i + option[i..].find('"').unwrap()].to_owned()
}

/// The `integrations.update` audit entries' settings, in order.
fn saved_settings(audit: &[(String, String, Value)]) -> Vec<Value> {
    audit
        .iter()
        .filter(|(a, _, _)| a == "integrations.update")
        .map(|(_, _, d)| d["settings"].clone())
        .collect()
}

#[tokio::test]
async fn non_root_gets_404() {
    let Some(ctx) = setup("non_root_gets_404").await else {
        return;
    };
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&ctx._gotrue)
        .await;
    let (user, _) = ctx.user().await;
    let b = user_browser(user);

    let (status, _, _) = send(&ctx.app, b.get(PAGE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "GET {PAGE}");
    let (status, _, _) = send(
        &ctx.app,
        b.post(
            PAGE,
            &[("feld", "tmdb_language"), ("f:tmdb_language", "de")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "POST {PAGE}");
    let (status, _, _) = send(&ctx.app, b.post(RESET, &[("alle", "1")])).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "POST {RESET}");

    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert!(standards.values.is_empty());
    ctx.done().await;
}

#[tokio::test]
async fn save_stores_only_changed_standards() {
    let Some(ctx) = setup("save_stores_only_changed_standards").await else {
        return;
    };
    // A profile whose TV state is new: it gets the standard right away.
    let (user, _) = ctx.user().await;
    sqlx::query(
        "INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json)
         VALUES ($1, 1, 'tv', $2)",
    )
    .bind(user)
    .bind(tv(&[(LANG, json!("en"))]))
    .execute(&ctx.admin)
    .await
    .unwrap();

    // Nothing set: every value shows its default, no "App" state.
    let html = ctx.page().await;
    assert_eq!(selected(&html, "tmdb_language"), "en");
    assert!(!switched_on(&html, "tmdb_enabled"));
    assert!(switched_on(&html, "tmdb_use_trailers"));
    assert!(!html.contains("App entscheidet"), "{html}");
    assert!(!html.contains("nicht festgelegt"), "{html}");
    // Sub-settings carry their live condition; the switch is off by
    // default, so they are hidden.
    assert!(common::row_of(&html, "tmdb_use_trailers").contains("data-show-if"));
    assert!(common::row_of(&html, "tmdb_use_trailers").contains(" hidden"));

    // The form sent back untouched (defaults included): nothing is stored.
    let (status, _, location) = ctx.save(&[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some(PAGE));
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert!(standards.values.is_empty(), "{:?}", standards.values);
    assert!(saved_settings(&ctx.audit().await).is_empty());

    // Only the changed value becomes a standard.
    let (status, _, location) = ctx.save(&[("f:tmdb_language", "de")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = location.unwrap();
    assert!(location.starts_with(PAGE), "{location}");
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(standards.value("tmdb_language"), Some(&json!("de")));
    assert_eq!(standards.values.len(), 1, "{:?}", standards.values);
    // Distributed right after saving.
    assert_eq!(ctx.tv_language(user, 1).await, Some(json!("de")));
    // The page says what was distributed.
    let (_, html, _) = send(&ctx.app, ctx.root.get(&location)).await;
    assert!(html.contains("data-integrations-saved"), "{html}");
    assert_eq!(selected(&html, "tmdb_language"), "de");

    // A standard cannot be taken back to "nicht festgelegt": "-" is refused.
    let (status, html, _) = ctx.save(&[("f:tmdb_language", "-")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("setting-row-error"), "{html}");
    let (status, _, _) = ctx.save(&[("f:tmdb_enabled", "-")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // An invalid value is refused and nothing is stored.
    let (status, html, _) = ctx
        .save(&[("f:tmdb_language", "xx-nope"), ("f:tmdb_enabled", "1")])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("setting-row-error"), "{html}");
    let (status, _, _) = ctx.save(&[("f:mdblist_enabled", "ja")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(standards.value("tmdb_language"), Some(&json!("de")));
    assert_eq!(standards.values.len(), 1, "{:?}", standards.values);

    // One audit entry per save, with the changed values.
    assert_eq!(
        saved_settings(&ctx.audit().await),
        vec![json!({"tmdb_language": "de"})]
    );
    ctx.done().await;
}

#[tokio::test]
async fn save_is_all_or_nothing() {
    let Some(ctx) = setup("save_is_all_or_nothing").await else {
        return;
    };
    // Storing this one key fails in the database (after the values).
    const FAILING: &str = "mdblist-scheitert-0815";
    let hash = tivio::integrations::decide::key_hash(FAILING);
    sqlx::query(&format!(
        "CREATE FUNCTION tivio.test_refuse_key() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF NEW.key_hash = '{hash}' THEN RAISE EXCEPTION 'refused'; END IF;
           RETURN NEW;
         END $$"
    ))
    .execute(&ctx.admin)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER test_refuse_key BEFORE INSERT OR UPDATE ON tivio.integration_standard_keys
         FOR EACH ROW EXECUTE FUNCTION tivio.test_refuse_key()",
    )
    .execute(&ctx.admin)
    .await
    .unwrap();

    let (status, _, _) = ctx
        .save(&[("f:tmdb_language", "de"), ("k:mdblist", FAILING)])
        .await;
    sqlx::query("DROP FUNCTION tivio.test_refuse_key() CASCADE")
        .execute(&ctx.admin)
        .await
        .unwrap();

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert!(standards.values.is_empty(), "{:?}", standards.values);
    assert!(standards.keys.is_empty());
    let audit = ctx.audit().await;
    assert!(
        !audit.iter().any(|(a, _, _)| a == "integrations.update"),
        "{audit:?}"
    );
    ctx.done().await;
}

#[tokio::test]
async fn key_never_in_html() {
    let Some(ctx) = setup("key_never_in_html").await else {
        return;
    };
    const SECRET: &str = "tmdb-geheim-4711-abcdef";
    let html = ctx.page().await;
    assert!(html.contains(r#"name="k:tmdb""#));
    assert!(!html.contains(r#"name="entfernen" value="tmdb""#));

    let (status, _, location) = ctx.save(&[("k:tmdb", SECRET)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(
        standards.keys.get("tmdb").and_then(|k| k.plain.as_deref()),
        Some(SECRET)
    );
    let (_, html, _) = send(&ctx.app, ctx.root.get(&location.unwrap())).await;
    assert!(!html.contains(SECRET));
    assert!(html.contains("Schlüssel hinterlegt"));
    assert!(html.contains(r#"name="entfernen" value="tmdb""#));
    // Saving other values keeps the key (an empty input changes nothing).
    let (status, html, _) = ctx.save(&[("f:tmdb_enabled", "1")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{html}");
    assert!(!html.contains(SECRET));
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert!(standards.keys.contains_key("tmdb"));
    // A refused form does not show the entered key again either.
    let (status, html, _) = ctx
        .save(&[("k:mdblist", SECRET), ("f:tmdb_language", "xx-nope")])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!html.contains(SECRET));

    // Removing.
    let (status, _, _) = ctx.save(&[("entfernen", "tmdb")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert!(!standards.keys.contains_key("tmdb"));
    assert!(!standards.keys.contains_key("mdblist"));

    // The audit names what happened to the key, never the key.
    let audit = ctx.audit().await;
    assert!(
        !audit.iter().any(|(_, _, d)| d.to_string().contains(SECRET)),
        "{audit:?}"
    );
    let keys: Vec<&Value> = audit
        .iter()
        .filter(|(a, _, _)| a == "integrations.update")
        .map(|(_, _, d)| &d["keys"])
        .collect();
    assert_eq!(keys.first(), Some(&&json!({"tmdb": "set"})), "{audit:?}");
    assert_eq!(keys.last(), Some(&&json!({"tmdb": "removed"})), "{audit:?}");
    ctx.done().await;
}

#[tokio::test]
async fn unreadable_key_shows_hint_and_is_not_distributed() {
    let Some(ctx) = setup("unreadable_key_shows_hint_and_is_not_distributed").await else {
        return;
    };
    const OTHER: &str = "introdb-anderes-geheimnis-99";
    // Sealed with another secret (TIVIO_SECRET_KEY changed meanwhile).
    store::save_key(&ctx.pool, &[9u8; 32], "introdb", "api_key", Some(OTHER))
        .await
        .unwrap();
    let (user, _) = ctx.user().await;

    let html = ctx.page().await;
    assert!(html.contains("data-key-unreadable"), "{html}");
    assert!(html.contains("nicht lesbar"));
    assert!(!html.contains(OTHER));
    // It can be removed.
    assert!(html.contains(r#"name="entfernen" value="introdb""#));

    // Saving runs a round: the key it cannot read goes nowhere.
    let (status, _, _) = ctx.save(&[("f:tmdb_enabled", "1")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(ctx.key(user, 1, "introdb").await, None);

    // Entering it again makes it readable and distributes it.
    let (status, _, _) = ctx.save(&[("k:introdb", "introdb-neu-1")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = ctx.page().await;
    assert!(!html.contains("data-key-unreadable"));
    assert_eq!(
        ctx.key(user, 1, "introdb").await,
        Some(json!({"api_key": "introdb-neu-1"}))
    );
    ctx.done().await;
}

/// A stored key shows as a locked field: dots, its last four characters
/// (only from eight characters on) and "hinterlegt"; never more of it. The
/// form fields stay those the server reads (`k:<name>`, `entfernen`).
#[tokio::test]
async fn stored_key_shows_only_its_last_four() {
    let Some(ctx) = setup("stored_key_shows_only_its_last_four").await else {
        return;
    };
    const LONG: &str = " tmdb-geheim-4711-ab7633 ";
    const SHORT: &str = "md12345";
    const TVDB: &str = "tvdb-geheim-wxyz9876";
    const PIN: &str = "4242";
    let html = ctx.page().await;
    let tmdb = row_of(&html, "tmdb");
    assert!(tmdb.contains("data-secret-missing"), "{tmdb}");
    assert!(!tmdb.contains("data-secret-tail"), "{tmdb}");
    assert!(tmdb.contains(r#"name="k:tmdb""#), "{tmdb}");
    assert!(!tmdb.contains(r#"name="entfernen""#), "{tmdb}");

    let (status, _, _) = ctx
        .save(&[
            ("k:tmdb", LONG),
            ("k:mdblist", SHORT),
            ("k:tvdb_apikey", TVDB),
            ("k:tvdb_pin", PIN),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = ctx.page().await;
    let tmdb = row_of(&html, "tmdb");
    assert!(tmdb.contains("data-secret-stored"), "{tmdb}");
    assert!(tmdb.contains(">hinterlegt<"), "{tmdb}");
    assert!(tmdb.contains("data-secret-tail>7633<"), "{tmdb}");
    assert!(tmdb.contains(r#"name="k:tmdb""#), "{tmdb}");
    assert!(tmdb.contains(r#"name="entfernen" value="tmdb""#), "{tmdb}");
    assert!(tmdb.contains("data-secret-change"), "{tmdb}");
    assert!(tmdb.contains("data-secret-remove"), "{tmdb}");
    // Nothing of the key but those four characters.
    assert!(!html.contains("tmdb-geheim") && !html.contains("ab7633"));
    for part in ["4711", "b763"] {
        assert!(!tmdb.contains(part), "{part}: {tmdb}");
    }
    // Shorter than eight characters: dots only.
    let mdblist = row_of(&html, "mdblist");
    assert!(mdblist.contains("data-secret-stored"), "{mdblist}");
    assert!(!mdblist.contains("data-secret-tail"), "{mdblist}");
    assert!(!mdblist.contains("2345"), "{mdblist}");
    assert!(!html.contains(SHORT));
    // Tivio's own keys likewise.
    let tvdb = row_of(&html, TVDB_APIKEY);
    assert!(tvdb.contains("data-secret-tail>9876<"), "{tvdb}");
    assert!(!html.contains("wxyz"), "{tvdb}");
    let pin = row_of(&html, TVDB_PIN);
    assert!(pin.contains(">hinterlegt<"), "{pin}");
    assert!(!pin.contains("data-secret-tail"), "{pin}");
    let display = &pin[pin.find("secret-display").unwrap()..];
    let display = &display[..display.find("</p>").unwrap()];
    assert!(!display.contains(PIN), "{display}");

    // A refused new key: the stored field comes back opened.
    let (status, refused, _) = ctx.save(&[("k:tmdb", "neu\u{7}schl")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let tmdb = row_of(&refused, "tmdb");
    assert!(
        tmdb.contains(r#"class="secret-field is-editing" data-secret data-secret-stored"#),
        "{tmdb}"
    );
    assert!(tmdb.contains(r#"aria-invalid="true""#), "{tmdb}");
    assert!(row_of(&html, "tmdb").contains(r#"class="secret-field" data-secret"#));

    // In English.
    let (_, en, _) = send(
        &ctx.app,
        Request::get(PAGE)
            .header(header::COOKIE, &ctx.root.cookie)
            .header(header::ACCEPT_LANGUAGE, "en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let tmdb = row_of(&en, "tmdb");
    assert!(tmdb.contains(">stored<"), "{tmdb}");
    assert!(tmdb.contains(">Change<"), "{tmdb}");

    // Removing through the unchanged field still works.
    let (status, _, _) = ctx.save(&[("entfernen", "tmdb")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = ctx.page().await;
    assert!(row_of(&html, "tmdb").contains("data-secret-missing"));

    // Not readable: a warning field, the input open, removable, no tail.
    store::save_key(&ctx.pool, &[9u8; 32], "tmdb", "api_key", Some(LONG.trim()))
        .await
        .unwrap();
    let html = ctx.page().await;
    let tmdb = row_of(&html, "tmdb");
    assert!(tmdb.contains("data-secret-unreadable"), "{tmdb}");
    assert!(tmdb.contains("nicht lesbar – bitte neu eingeben"), "{tmdb}");
    assert!(!tmdb.contains("data-secret-tail"), "{tmdb}");
    assert!(!tmdb.contains("data-secret-change"), "{tmdb}");
    assert!(tmdb.contains(r#"name="entfernen" value="tmdb""#), "{tmdb}");
    assert!(!tmdb.contains("7633"), "{tmdb}");
    ctx.done().await;
}

#[tokio::test]
async fn deviations_and_reset() {
    let Some(ctx) = setup("deviations_and_reset").await else {
        return;
    };
    let (a, email_a) = ctx.user().await;
    let (b, email_b) = ctx.user().await;
    ctx.profile(a, 2, "Kinder").await;
    ctx.app_tv(a, 2, &tv(&[(LANG, json!("en"))])).await;
    ctx.app_tv(b, 1, &tv(&[(LANG, json!("en"))])).await;
    // Root's save reaches them; afterwards the apps pick own languages.
    let (status, _, _) = ctx.save(&[("f:tmdb_language", "de")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(ctx.tv_language(a, 2).await, Some(json!("de")));
    ctx.app_tv(a, 2, &tv(&[(LANG, json!("it"))])).await;
    ctx.app_tv(b, 1, &tv(&[(LANG, json!("fr"))])).await;

    let html = ctx.page().await;
    let section = &html[html.find("data-deviations").expect("deviations")..];
    assert!(section.contains(&email_a), "{section}");
    assert!(section.contains("Kinder"));
    assert!(section.contains(&email_b));
    assert!(section.contains(&format!(r#"value="{a}:2""#)));
    assert!(section.contains(r#"name="alle" value="1""#));
    // Each reset asks first (a dialog).
    assert!(section.contains(&format!(r#"popovertarget="reset-{a}-2""#)));

    // One profile.
    let target = format!("{a}:2");
    let (status, _, location) = send(
        &ctx.app,
        ctx.root.post(RESET, &[("profil", target.as_str())]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = location.unwrap();
    assert!(location.starts_with(PAGE), "{location}");
    assert_eq!(ctx.tv_language(a, 2).await, Some(json!("de")));
    assert_eq!(ctx.tv_language(b, 1).await, Some(json!("fr")));
    // The page reports it like a save.
    let (_, html, _) = send(&ctx.app, ctx.root.get(&location)).await;
    assert!(
        html.contains("Auf Standard zurückgesetzt: 1 Einstellungsstände geändert"),
        "{location}"
    );
    let html = ctx.page().await;
    let section = &html[html.find("data-deviations").unwrap()..];
    assert!(!section.contains(&email_a));
    assert!(section.contains(&email_b));

    // All.
    let (status, _, _) = send(&ctx.app, ctx.root.post(RESET, &[("alle", "1")])).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(ctx.tv_language(b, 1).await, Some(json!("de")));
    let html = ctx.page().await;
    let section = &html[html.find("data-deviations").unwrap()..];
    assert!(!section.contains(&email_b));

    // Nonsense is refused.
    for fields in [
        vec![("profil", "keine-uuid:1")],
        vec![("profil", "00000000-0000-0000-0000-000000000000:9")],
        vec![],
    ] {
        let (status, _, _) = send(&ctx.app, ctx.root.post(RESET, &fields)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{fields:?}");
    }

    let resets: Vec<(String, String, Value)> = ctx
        .audit()
        .await
        .into_iter()
        .filter(|(a, _, _)| a == "integrations.reset")
        .collect();
    assert_eq!(resets.len(), 2, "{resets:?}");
    assert_eq!(resets[0].1, format!("profile:{a}:2"));
    assert_eq!(resets[1].1, "integrations");
    ctx.done().await;
}

#[tokio::test]
async fn texts_say_last_change_wins() {
    let Some(ctx) = setup("texts_say_last_change_wins").await else {
        return;
    };
    // A differing profile, so the reset dialogs are on the page too.
    let (user, _) = ctx.user().await;
    ctx.app_tv(user, 1, &tv(&[(LANG, json!("en"))])).await;
    let (status, _, _) = ctx.save(&[("f:tmdb_language", "de")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    ctx.app_tv(user, 1, &tv(&[(LANG, json!("it"))])).await;

    let de = ctx.page().await;
    let (status, en, _) = send(
        &ctx.app,
        Request::get(PAGE)
            .header(header::COOKIE, &ctx.root.cookie)
            .header(header::ACCEPT_LANGUAGE, "en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{en}");
    assert!(de.contains(r#"popovertarget="reset-all""#), "{de}");
    let last = "danach gilt, was zuletzt geändert wurde – in der App oder hier";
    // Intro and both hints.
    assert_eq!(de.matches(last).count(), 3, "{de}");
    assert!(
        de.contains("Danach gilt wieder, was zuletzt geändert wurde"),
        "{de}"
    );
    assert!(de.contains("gerade anders eingestellt"), "{de}");
    assert!(de.contains("neue Änderung von hier"), "{de}");
    for old in [
        "eigene Anpassung",
        "eigener Anpassung",
        "eigenen Werte",
        "überschreibt nie",
        "unangetastet",
        "folgt es wieder",
        "folgen sie wieder",
    ] {
        assert!(!de.contains(old), "{old}");
    }
    assert_eq!(
        en.matches("whatever was changed last applies").count(),
        3,
        "{en}"
    );
    assert!(en.contains("currently set differently"), "{en}");
    for old in [
        "own changes",
        "own values",
        "never overwrites",
        "leaves these values alone",
        "follows the defaults again",
    ] {
        assert!(!en.contains(old), "{old}");
    }
    ctx.done().await;
}

#[tokio::test]
async fn menu_has_integrations_after_requests() {
    let Some(ctx) = setup("menu_has_integrations_after_requests").await else {
        return;
    };
    let html = ctx.page().await;
    let nav = &html[..html.find("<main").unwrap_or(html.len())];
    let at = |href: &str| {
        nav.find(&format!(r#"href="{href}""#))
            .unwrap_or_else(|| panic!("{href} missing"))
    };
    let requests = at("/manage/verwaltung/anfragen");
    let integrations = at(PAGE);
    let audit = at("/manage/verwaltung/protokoll");
    assert!(requests < integrations && integrations < audit);
    let link = &nav[integrations..integrations + nav[integrations..].find('>').unwrap()];
    assert!(link.contains("aria-current=\"page\""), "{link}");
    ctx.done().await;
}

/// The row of the setting `name` alone: from its `feld` input to the next.
fn row_of<'a>(html: &'a str, name: &str) -> &'a str {
    let feld = format!(r#"name="feld" value="{name}""#);
    let at = html
        .find(&feld)
        .unwrap_or_else(|| panic!("{name} missing: {html}"));
    let end = html[at + 1..]
        .find(r#"name="feld""#)
        .map_or(html.len(), |i| at + 1 + i);
    &html[at..end]
}

/// The HTML of setting or key `name` between the previous and the next
/// item of the form (label, marks and inputs).
fn item_of<'a>(html: &'a str, name: &str) -> &'a str {
    let feld = format!(r#"name="feld" value="{name}""#);
    let at = html
        .find(&feld)
        .unwrap_or_else(|| panic!("{name} missing: {html}"));
    let start = html[..at].rfind(r#"name="feld""#).map_or(0, |i| i + 1);
    let end = html[at + 1..]
        .find(r#"name="feld""#)
        .map_or(html.len(), |i| at + 1 + i);
    &html[start..end]
}

/// Each card is headed by its provider's mark; settings and keys only one
/// device knows say so.
#[tokio::test]
async fn shows_brand_headers() {
    let Some(ctx) = setup("shows_brand_headers").await else {
        return;
    };
    let html = ctx.page().await;
    // TMDB: the official logo (inline, hidden from screen readers, which
    // read the name instead).
    assert!(
        html.contains(r#"<h3 class="settings-group-title settings-group-brand"><span class="sr-only">TMDB</span><svg xmlns="http://www.w3.org/2000/svg" class="service-logo" aria-hidden="true" focusable="false" viewBox="0 0 273.42 35.52">"#),
        "{html}"
    );
    // MDBList: the Simple Icons symbol in the text colour, the name visible.
    let mdblist = &html[html.find(r#"<h3 class="settings-group-title settings-group-brand"><svg xmlns="http://www.w3.org/2000/svg" class="service-icon" aria-hidden="true""#).expect(&html)..];
    let mdblist = &mdblist[..mdblist.find("</h3>").unwrap()];
    assert!(mdblist.ends_with("</svg>MDBList"), "{mdblist}");
    assert!(mdblist.contains(r#"fill="currentColor""#), "{mdblist}");
    // Anime Skip: its logo file (served here, unchanged) before the
    // visible name, decorative for screen readers.
    let head = format!(
        r#"<h3 class="settings-group-title settings-group-brand"><img src="/manage/static/{}/logos/animeskip.svg?v="#,
        env!("CARGO_PKG_VERSION")
    );
    let at = html.find(&head).unwrap_or_else(|| panic!("{head}: {html}"));
    let head = &html[at..at + html[at..].find("</h3>").unwrap()];
    assert!(
        head.ends_with(r#"" alt="" class="service-image">Anime Skip"#),
        "{head}"
    );
    let src = &head[head.find("src=\"").unwrap() + 5..head.find("\" alt").unwrap()];
    let (status, _, _) = send(&ctx.app, Request::get(src).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{src}");
    // IntroDB: a neutral monogram before the visible name.
    assert!(
        html.contains(r#"<h3 class="settings-group-title settings-group-brand"><span class="service-monogram" aria-hidden="true">ID</span>IntroDB</h3>"#),
        "{html}"
    );
    // No plain headings, nothing loaded from the providers.
    assert!(
        !html.contains(r#"<h3 class="settings-group-title">"#),
        "{html}"
    );
    assert!(!html.contains("themoviedb.org/assets"), "{html}");

    // Device marks: TV only, phone only (a setting and IntroDB's key);
    // settings both devices know have none.
    let modern_home = item_of(&html, "tmdb_modern_home");
    assert!(modern_home.contains("nur TV"), "{modern_home}");
    let season_posters = item_of(&html, "tmdb_use_season_posters");
    assert!(season_posters.contains("nur Handy"), "{season_posters}");
    let introdb = item_of(&html, "introdb");
    assert!(introdb.contains("nur Handy"), "{introdb}");
    let language = item_of(&html, "tmdb_language");
    assert!(!language.contains("nur TV"), "{language}");
    assert!(!language.contains("nur Handy"), "{language}");
    let tmdb = item_of(&html, "tmdb");
    assert!(!tmdb.contains("nur Handy"), "{tmdb}");
    ctx.done().await;
}

// ---------------------------------------------------------------------------
// TVDB: Tivio's own access, never handed out
// ---------------------------------------------------------------------------

/// The TVDB card's heading: the name for screen readers, then TheTVDB's
/// logo inline.
const TVDB_HEAD: &str = r#"<h3 class="settings-group-title settings-group-brand"><span class="sr-only">TVDB</span><svg xmlns="http://www.w3.org/2000/svg" class="service-logo" aria-hidden="true" focusable="false" viewBox="0 0 100 54">"#;

/// The TVDB card: from its heading to the end of the tab "Zugänge" (it is
/// the last row there).
fn tvdb_card(html: &str) -> &str {
    let start = html
        .find(TVDB_HEAD)
        .unwrap_or_else(|| panic!("TVDB card missing: {html}"));
    let end = start + html[start..].find("</section>").unwrap();
    &html[start..end]
}

/// The cards TVDB and OpenSubtitles on the tab "Einstellungen" (between
/// TMDB and MDBList).
fn serves_card(html: &str) -> &str {
    let panel = part_of(html, "einstellungen");
    let start = panel
        .find(r#"<span class="sr-only">TVDB</span>"#)
        .unwrap_or_else(|| panic!("card TVDB missing: {panel}"));
    let second = start + panel[start..].find("</details>").unwrap() + 1;
    let end = second + panel[second..].find("</details>").unwrap();
    &panel[start..end]
}

#[tokio::test]
async fn tvdb_group_shown_with_tivio_only_hint() {
    let Some(ctx) = setup("tvdb_group_shown_with_tivio_only_hint").await else {
        return;
    };
    let html = ctx.page().await;
    // After IntroDB, headed by TheTVDB's logo: the green as is, the
    // lettering in the text colour (readable on light and dark).
    let introdb = html.find(">IntroDB</h3>").expect("IntroDB");
    let card = tvdb_card(&html);
    let head = &card[..card.find("</h3>").unwrap()];
    assert!(head.contains(r##"fill="#6CD591""##), "{head}");
    assert!(head.contains(r#"fill="currentColor""#), "{head}");
    assert!(!head.contains("#FFFFFF"), "{head}");
    assert!(html.find(card).unwrap() > introdb);
    assert!(
        card.contains("nur Tivio – wird nicht an Apps verteilt"),
        "{card}"
    );
    assert!(card.contains("Serien"), "{card}");
    // Two write-only keys, neither set.
    let apikey = item_of(&html, TVDB_APIKEY);
    assert!(apikey.contains("API-Schlüssel"), "{apikey}");
    assert!(apikey.contains(r#"name="k:tvdb_apikey""#), "{apikey}");
    assert!(apikey.contains(r#"type="password""#), "{apikey}");
    assert!(apikey.contains("Nicht gesetzt"), "{apikey}");
    assert!(apikey.contains("nur Tivio"), "{apikey}");
    let pin = item_of(&html, TVDB_PIN);
    assert!(pin.contains("Abo-PIN (optional)"), "{pin}");
    assert!(pin.contains(r#"name="k:tvdb_pin""#), "{pin}");
    assert!(!card.contains(r#"name="entfernen""#), "{card}");
    // The connection test sends nothing of the form.
    assert!(
        card.contains(&format!(r#"hx-post="{TVDB_TEST}" hx-params="none""#)),
        "{card}"
    );
    assert!(card.contains("Verbindung testen"), "{card}");
    // English.
    let (_, en, _) = send(
        &ctx.app,
        Request::get(PAGE)
            .header(header::COOKIE, &ctx.root.cookie)
            .header(header::ACCEPT_LANGUAGE, "en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(
        tvdb_card(&en).contains("Tivio only – not handed out to apps"),
        "{en}"
    );
    ctx.done().await;
}

#[tokio::test]
async fn tvdb_key_saved_sealed_and_never_rendered() {
    let Some(ctx) = setup("tvdb_key_saved_sealed_and_never_rendered").await else {
        return;
    };
    const KEY: &str = "tvdb-geheim-4711-abcdef";
    const PIN: &str = "pin-geheim-0815";
    let (status, _, location) = ctx
        .save(&[("k:tvdb_apikey", KEY), ("k:tvdb_pin", PIN)])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        tivio_keys::get(&ctx.pool, &common::SECRET_KEY, TVDB_APIKEY)
            .await
            .unwrap(),
        KeyState::Present(KEY.to_owned())
    );
    assert_eq!(
        tivio_keys::get(&ctx.pool, &common::SECRET_KEY, TVDB_PIN)
            .await
            .unwrap(),
        KeyState::Present(PIN.to_owned())
    );
    // Sealed: the plain text is nowhere in the rows.
    let plain: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tivio.tivio_keys
          WHERE position(convert_to($1, 'UTF8') in sealed) > 0
             OR position(convert_to($2, 'UTF8') in sealed) > 0",
    )
    .bind(KEY)
    .bind(PIN)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(plain, 0);
    // Only Tivio's own keys changed: their notice, no "verteilt" line.
    let location = location.unwrap();
    let (_, html, _) = send(&ctx.app, ctx.root.get(&location)).await;
    assert!(html.contains("data-own-keys-saved"), "{html}");
    assert!(
        html.contains("Tivios eigene Zugänge und Einstellungen gespeichert (nur Tivio)."),
        "{html}"
    );
    assert!(!html.contains("data-integrations-saved"), "{html}");
    assert!(!html.contains("verteilt:"), "{html}");
    // Never shown; "hinterlegt" and removable.
    assert!(!html.contains(KEY) && !html.contains(PIN));
    assert!(item_of(&html, TVDB_APIKEY).contains("Schlüssel hinterlegt"));
    assert!(html.contains(r#"name="entfernen" value="tvdb_apikey""#));
    assert!(html.contains(r#"name="entfernen" value="tvdb_pin""#));
    // Saving other values keeps them; a refused form does not echo them.
    let (status, _, _) = ctx.save(&[("f:tmdb_enabled", "1")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, html, _) = ctx
        .save(&[
            ("k:tvdb_apikey", "tvdb-neu-1"),
            ("f:tmdb_language", "xx-nope"),
        ])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!html.contains("tvdb-neu-1") && !html.contains(KEY));
    assert_eq!(
        tivio_keys::get(&ctx.pool, &common::SECRET_KEY, TVDB_APIKEY)
            .await
            .unwrap(),
        KeyState::Present(KEY.to_owned())
    );
    // Removing the PIN.
    let (status, _, _) = ctx.save(&[("entfernen", TVDB_PIN)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        tivio_keys::get(&ctx.pool, &common::SECRET_KEY, TVDB_PIN)
            .await
            .unwrap(),
        KeyState::Missing
    );
    // The audit says what happened, never the value.
    let audit = ctx.audit().await;
    assert!(
        !audit
            .iter()
            .any(|(_, _, d)| d.to_string().contains(KEY) || d.to_string().contains(PIN)),
        "{audit:?}"
    );
    let keys: Vec<&Value> = audit
        .iter()
        .filter(|(a, _, _)| a == "integrations.update")
        .map(|(_, _, d)| &d["keys"])
        .collect();
    assert_eq!(
        keys.first(),
        Some(&&json!({"tvdb_apikey": "set", "tvdb_pin": "set"})),
        "{audit:?}"
    );
    assert_eq!(
        keys.last(),
        Some(&&json!({"tvdb_pin": "removed"})),
        "{audit:?}"
    );

    // Sealed with another secret: "nicht lesbar", removable, never shown.
    let mut conn = ctx.pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, &[9u8; 32], TVDB_APIKEY, Some("tvdb-anders-99"))
        .await
        .unwrap();
    drop(conn);
    let html = ctx.page().await;
    let apikey = item_of(&html, TVDB_APIKEY);
    assert!(apikey.contains("data-key-unreadable"), "{apikey}");
    assert!(apikey.contains("nicht lesbar"), "{apikey}");
    assert!(
        apikey.contains("Tivio kann TVDB so nicht nutzen"),
        "{apikey}"
    );
    assert!(!apikey.contains("wird nicht verteilt"), "{apikey}");
    assert!(apikey.contains(r#"name="entfernen" value="tvdb_apikey""#));
    assert!(!html.contains("tvdb-anders-99"));
    ctx.done().await;
}

#[tokio::test]
async fn tvdb_not_distributed_to_profiles() {
    let Some(ctx) = setup("tvdb_not_distributed_to_profiles").await else {
        return;
    };
    const KEY: &str = "tvdb-nur-tivio-1234";
    const PIN: &str = "pin-nur-tivio-5678";
    let (user, _) = ctx.user().await;
    ctx.profile(user, 2, "Kinder").await;
    // A distributed key alongside, so the round does hand out something.
    let (status, _, location) = ctx
        .save(&[
            ("k:tvdb_apikey", KEY),
            ("k:tvdb_pin", PIN),
            ("k:tmdb", "tmdb-verteilt-1"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // Both notices: what was handed out, and TVDB saved for Tivio only.
    let (_, html, _) = send(&ctx.app, ctx.root.get(&location.unwrap())).await;
    assert!(html.contains("data-integrations-saved"), "{html}");
    assert!(html.contains("data-own-keys-saved"), "{html}");
    reconcile::run_once(&ctx.pool, &common::SECRET_KEY)
        .await
        .unwrap();
    assert_eq!(
        ctx.key(user, 1, "tmdb").await,
        Some(json!({"api_key": "tmdb-verteilt-1"}))
    );
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT provider, credential_json FROM public.provider_credentials WHERE user_id = $1",
    )
    .bind(user)
    .fetch_all(&ctx.admin)
    .await
    .unwrap();
    for (provider, credential) in &rows {
        assert!(!provider.contains("tvdb"), "{rows:?}");
        let text = credential.to_string();
        assert!(!text.contains(KEY) && !text.contains(PIN), "{rows:?}");
    }
    let blobs: Vec<Value> = sqlx::query_scalar(
        "SELECT settings_json FROM public.profile_settings_blobs WHERE user_id = $1",
    )
    .bind(user)
    .fetch_all(&ctx.admin)
    .await
    .unwrap();
    for blob in &blobs {
        let text = blob.to_string();
        assert!(!text.contains(KEY) && !text.contains(PIN), "{text}");
    }
    ctx.done().await;
}

/// Sends the connection test as the button does (no form values).
async fn tvdb_test(ctx: &Ctx) -> String {
    let (status, html, _) = send(&ctx.app, ctx.root.post(TVDB_TEST, &[])).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    html
}

#[tokio::test]
async fn tvdb_test_ok_and_error() {
    let tvdb = MockServer::start().await;
    let Some(ctx) = setup_tvdb("tvdb_test_ok_and_error", &tvdb).await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/login"))
        .and(body_json(json!({"apikey": "tvdb-richtig", "pin": "1234"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "tok-1"}})))
        .mount(&tvdb)
        .await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(401))
        .with_priority(10)
        .mount(&tvdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/series/81189"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"id": 81189, "name": "Breaking Bad"}})),
        )
        .mount(&tvdb)
        .await;

    // Nothing stored: TVDB is not asked.
    let html = tvdb_test(&ctx).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(html.contains("Kein Schlüssel hinterlegt"), "{html}");
    assert!(tvdb.received_requests().await.unwrap().is_empty());

    // The stored access, not what the form holds.
    let (status, _, _) = ctx
        .save(&[("k:tvdb_apikey", "tvdb-richtig"), ("k:tvdb_pin", "1234")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, html, _) = send(
        &ctx.app,
        ctx.root
            .post(TVDB_TEST, &[("k:tvdb_apikey", "tvdb-ungespeichert")]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("test-ok"), "{html}");
    assert!(html.contains("Verbunden (Breaking Bad)"), "{html}");

    // Not accepted: a text of its own, without the key.
    let (status, _, _) = ctx.save(&[("k:tvdb_apikey", "tvdb-falsch")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = tvdb_test(&ctx).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(html.contains("nicht akzeptiert"), "{html}");
    assert!(
        !html.contains("tvdb-falsch") && !html.contains("1234"),
        "{html}"
    );

    // In English too.
    let (status, en, _) = send(
        &ctx.app,
        Request::post(TVDB_TEST)
            .header(header::COOKIE, &ctx.root.cookie)
            .header("x-csrf-token", &ctx.root.csrf)
            .header(header::ACCEPT_LANGUAGE, "en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{en}");
    assert!(en.contains("did not accept"), "{en}");

    // A key sealed with another secret is not sent at all.
    tvdb.reset().await;
    let mut conn = ctx.pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, &[9u8; 32], TVDB_PIN, Some("9999"))
        .await
        .unwrap();
    drop(conn);
    let html = tvdb_test(&ctx).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(html.contains("nicht lesbar"), "{html}");
    assert!(tvdb.received_requests().await.unwrap().is_empty());

    // An unexpected answer.
    let mut conn = ctx.pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, &common::SECRET_KEY, TVDB_PIN, None)
        .await
        .unwrap();
    drop(conn);
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "tok-2"}})))
        .mount(&tvdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/series/81189"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tvdb)
        .await;
    let html = tvdb_test(&ctx).await;
    assert!(html.contains("Unerwartete Antwort von TVDB"), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn tvdb_test_unreachable() {
    // Nothing listens there.
    let base = "http://127.0.0.1:9".parse().unwrap();
    let Some(ctx) = setup_with("tvdb_test_unreachable", move |state| {
        state.tvdb = Arc::new(Tvdb::new(base, NetPolicy::AllowPrivate));
    })
    .await
    else {
        return;
    };
    let mut conn = ctx.pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, &common::SECRET_KEY, TVDB_APIKEY, Some("tvdb-x"))
        .await
        .unwrap();
    drop(conn);
    let html = tvdb_test(&ctx).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(html.contains("TVDB nicht erreichbar"), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn non_root_cannot_test() {
    let tvdb = MockServer::start().await;
    let Some(ctx) = setup_tvdb("non_root_cannot_test", &tvdb).await else {
        return;
    };
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&tvdb)
        .await;
    let mut conn = ctx.pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, &common::SECRET_KEY, TVDB_APIKEY, Some("tvdb-x"))
        .await
        .unwrap();
    drop(conn);
    let (user, _) = ctx.user().await;
    let b = user_browser(user);
    let (status, html, _) = send(&ctx.app, b.post(TVDB_TEST, &[])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!html.contains("Verbunden"));
    ctx.done().await;
}

// ---------------------------------------------------------------------------
// The layout: tabs, three-way switches, summaries, the differences' badge
// ---------------------------------------------------------------------------

/// The page's tab bar.
fn tab_bar(html: &str) -> &str {
    let at = html.find("data-tabs").expect("tabs");
    &html[at..at + html[at..].find("</nav>").unwrap()]
}

/// The HTML of the part `id` (a tab's target) up to the next part.
fn part_of<'a>(html: &'a str, id: &str) -> &'a str {
    let start = html
        .find(&format!(r#"<section id="{id}""#))
        .unwrap_or_else(|| panic!("part {id} missing"));
    let end = html[start + 1..]
        .find("<section id=")
        .map_or(html.len(), |i| start + 1 + i);
    &html[start..end]
}

/// The summaries of the cards on the tab "Einstellungen", in order.
fn summaries(html: &str) -> Vec<String> {
    html.split("data-int-summary>")
        .skip(1)
        .map(|rest| rest[..rest.find("</span>").unwrap()].to_owned())
        .collect()
}

#[tokio::test]
async fn page_has_three_tabs_with_anchors() {
    let Some(ctx) = setup("page_has_three_tabs_with_anchors").await else {
        return;
    };
    let html = ctx.page().await;
    let tabs = tab_bar(&html);
    // Three links to the parts, in this order; the parts in the same order.
    // "Einstellungen" was "Standards für Apps": its old anchor is an alias.
    let mut last_tab = 0;
    let mut last_part = 0;
    for (id, attrs, label) in [
        ("zugaenge", "", "Zugänge"),
        (
            "einstellungen",
            r#" data-tab-alias="standards""#,
            "Einstellungen",
        ),
        ("abweichungen", "", "Abweichungen"),
    ] {
        let link =
            format!(r##"<a href="#{id}" class="settings-tab" data-tab="{id}"{attrs}>{label}"##);
        let at = tabs.find(&link).unwrap_or_else(|| panic!("{link}: {tabs}"));
        assert!(at >= last_tab, "{tabs}");
        last_tab = at;
        let part = html.find(&format!(r#"<section id="{id}""#)).unwrap();
        assert!(part > last_part, "{id}");
        last_part = part;
    }
    assert!(!tabs.contains("Standards für Apps"), "{tabs}");
    // The keys on "Zugänge" (TVDB last), the values on "Einstellungen";
    // both in the one form, the differences after it (they have their own
    // forms).
    let access = part_of(&html, "zugaenge");
    for key in [
        "tmdb",
        "mdblist",
        "animeskip",
        "introdb",
        TVDB_APIKEY,
        TVDB_PIN,
    ] {
        assert!(access.contains(&format!(r#"name="k:{key}""#)), "{key}");
        // As long as the server takes a key.
        assert!(
            access.contains(&format!(
                r#"name="k:{key}" value="" autocomplete="off" spellcheck="false" maxlength="8192""#
            )),
            "{key}"
        );
    }
    assert!(access.find(">IntroDB</h3>").unwrap() < access.find(TVDB_HEAD).unwrap());
    // Only credentials there: no setting, no switch, no subtitles row.
    assert_eq!(access.matches(r#"name="f:"#).count(), 0, "{access}");
    assert!(!access.contains(r#"class="switch""#), "{access}");
    assert!(!access.contains("OpenSubtitles"), "{access}");
    // "Einstellungen": TMDB, then the folding cards TVDB and OpenSubtitles
    // with Tivio's own switches and the language boxes (22), then the rest.
    let settings = part_of(&html, "einstellungen");
    assert!(
        settings.starts_with(r#"<section id="einstellungen""#),
        "{settings}"
    );
    assert!(
        settings.contains(r#"<span id="standards" class="tab-alias" aria-hidden="true"></span>"#),
        "{settings}"
    );
    let serves = serves_card(&html);
    assert_eq!(serves.matches("data-int-summary>").count(), 2, "{serves}");
    assert!(serves.contains(">OpenSubtitles</h3>"), "{serves}");
    assert!(
        !serves.contains("<details class=\"int-card\" data-int-card open"),
        "{serves}"
    );
    assert_eq!(serves.matches(r#"name="f:"#).count(), 24, "{serves}");
    for name in ["serve_series_meta", "serve_subtitles", "subtitle_languages"] {
        assert!(serves.contains(&format!(r#"name="f:{name}""#)), "{name}");
    }
    let tmdb_at = settings.find(r#"name="f:tmdb_enabled""#).unwrap();
    let tvdb_at = settings.find(r#"name="f:serve_series_meta""#).unwrap();
    let mdb_at = settings.find(r#"name="f:mdblist_enabled""#).unwrap();
    assert!(tmdb_at < tvdb_at && tvdb_at < mdb_at, "{settings}");
    assert!(settings.contains(r#"name="f:animeskip_enabled""#));
    assert!(!settings.contains(r#"name="k:"#), "{settings}");
    // The former switch "Kataloge und Suche liefern" is gone.
    assert!(!html.contains("serve_catalogs"), "{html}");
    assert!(!html.contains("Kataloge und Suche"), "{html}");
    let form = &html[html.find(r#"<form id="settings-form""#).unwrap()..];
    let form = &form[..form.find("</form>").unwrap()];
    assert!(
        form.contains(r#"<section id="zugaenge""#)
            && form.contains(r#"<section id="einstellungen""#)
    );
    assert!(!form.contains(r#"<section id="abweichungen""#));
    // Usage of each key.
    assert!(item_of(&html, "tmdb").contains("für Apps + Tivio"));
    assert!(item_of(&html, "mdblist").contains("für Apps"));
    assert!(item_of(&html, TVDB_APIKEY).contains("nur Tivio"));
    // The scripts that make the tabs (shared with Root's requests) and the
    // summaries.
    for script in ["tabs.js", "integrations.js"] {
        assert!(html.contains(&format!("/{script}?v=")), "{html}");
        let (status, body, _) = send(
            &ctx.app,
            Request::get(format!(
                "/manage/static/{}/{script}",
                env!("CARGO_PKG_VERSION")
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{script}");
        if script == "tabs.js" {
            // Old links (#standards) open the renamed tab.
            assert!(body.contains("data-tab-alias"), "{body}");
        }
    }
    // No profile differs: no badge.
    assert!(!tabs.contains("data-deviation-count"), "{tabs}");
    // English.
    let (_, en, _) = send(
        &ctx.app,
        Request::get(PAGE)
            .header(header::COOKIE, &ctx.root.cookie)
            .header(header::ACCEPT_LANGUAGE, "en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let tabs = tab_bar(&en);
    for label in [">Access<", ">Settings<", ">Differences<"] {
        assert!(tabs.contains(label), "{label}: {tabs}");
    }
    assert!(serves_card(&en).contains("Serve subtitles"), "{en}");
    assert!(!en.contains("catalogs and search"), "{en}");
    ctx.done().await;
}

#[tokio::test]
async fn switches_look_like_the_settings_pages() {
    let Some(ctx) = setup("switches_look_like_the_settings_pages").await else {
        return;
    };
    let html = ctx.page().await;
    // The switch of the settings pages, no three-way choice.
    let row = row_of(&html, "tmdb_enabled");
    assert!(
        row.contains(r#"<input type="checkbox" class="switch" id="s-tmdb-enabled" aria-labelledby="s-tmdb-enabled-label" name="f:tmdb_enabled" value="1">"#),
        "{row}"
    );
    assert!(
        row.contains(r#"<input type="hidden" name="o:tmdb_enabled" value="">"#),
        "{row}"
    );
    assert!(!row.contains("radiogroup"), "{row}");
    assert!(!html.contains("tristate"));
    assert!(!html.contains(r#"value="-""#), "{html}");
    // The language: its values only, the default chosen.
    let select = select_of(&html, "tmdb_language");
    assert!(!select.contains("App entscheidet"), "{select}");
    assert!(
        select.contains(r#"<option value="en" selected>Englisch</option>"#),
        "{select}"
    );
    // "App" is gone from the hint too.
    assert!(!html.contains("„App“"), "{html}");

    // Switching one on stores exactly that standard.
    let (status, _, _) = ctx.save(&[("f:tmdb_enabled", "1")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(standards.value("tmdb_enabled"), Some(&json!(true)));
    assert_eq!(standards.values.len(), 1, "{:?}", standards.values);
    assert_eq!(
        saved_settings(&ctx.audit().await),
        vec![json!({"tmdb_enabled": true})]
    );
    let html = ctx.page().await;
    assert!(switched_on(&html, "tmdb_enabled"));
    assert!(!switched_on(&html, "mdblist_enabled"));
    // Switched on: its sub-settings are shown.
    assert!(!common::row_of(&html, "tmdb_use_trailers").contains(" hidden"));

    // Back to the default: stored as a standard of its own, not unset.
    let (status, _, _) = ctx.save(&[("f:tmdb_enabled", UNCHECK)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(standards.value("tmdb_enabled"), Some(&json!(false)));
    assert_eq!(standards.values.len(), 1, "{:?}", standards.values);
    // A sub-setting switched off while its standard is not set.
    let (status, _, _) = ctx
        .save(&[("f:tmdb_enabled", "1"), ("f:tmdb_use_trailers", UNCHECK)])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(standards.value("tmdb_use_trailers"), Some(&json!(false)));
    assert_eq!(standards.values.len(), 2, "{:?}", standards.values);
    assert_eq!(
        saved_settings(&ctx.audit().await),
        vec![
            json!({"tmdb_enabled": true}),
            json!({"tmdb_enabled": false}),
            json!({"tmdb_enabled": true, "tmdb_use_trailers": false}),
        ]
    );
    ctx.done().await;
}

#[tokio::test]
async fn sub_settings_follow_their_main_switch() {
    let Some(ctx) = setup("sub_settings_follow_their_main_switch").await else {
        return;
    };
    let html = ctx.page().await;
    // Main switches off (default): their sub-settings are hidden, as in
    // the apps; a hidden sub-setting goes back when hidden (script).
    assert!(html.contains(" data-reset-hidden>"), "{html}");
    for id in ["tmdb_use_trailers", "tmdb_modern_home", "mdblist_imdb"] {
        let row = common::row_of(&html, id);
        assert!(
            row.contains("data-show-if") && row.contains(" hidden"),
            "{id}: {row}"
        );
    }
    // The sub-switches are a grid; the main switch and the language not.
    let standards = part_of(&html, "einstellungen");
    assert_eq!(
        standards.matches("settings-rows int-switch-grid").count(),
        3
    );
    let general = &standards[..standards.find("int-switch-grid").unwrap()];
    assert!(general.contains(r#"name="f:tmdb_enabled""#));
    assert!(general.contains(r#"name="f:tmdb_language""#));

    // A sub-setting sent while its main switch is sent off is not saved.
    let (status, _, _) = ctx.save(&[("f:tmdb_use_trailers", UNCHECK)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let stored = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert!(stored.values.is_empty(), "{:?}", stored.values);

    // Main on: a sub change is stored.
    let (status, _, _) = ctx
        .save(&[("f:tmdb_enabled", "1"), ("f:mdblist_enabled", "1")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, _, _) = ctx.save(&[("f:tmdb_use_trailers", UNCHECK)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let stored = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(stored.value("tmdb_use_trailers"), Some(&json!(false)));

    // A sub changed, then the main switched off: only the main switch.
    let (status, _, _) = ctx
        .save(&[("f:mdblist_imdb", UNCHECK), ("f:mdblist_enabled", UNCHECK)])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let stored = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(stored.value("mdblist_enabled"), Some(&json!(false)));
    assert_eq!(stored.value("mdblist_imdb"), None);
    // Stored sub-standards stay when their main switch goes off.
    let (status, _, _) = ctx.save(&[("f:tmdb_enabled", UNCHECK)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let stored = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(stored.value("tmdb_use_trailers"), Some(&json!(false)));
    assert_eq!(
        saved_settings(&ctx.audit().await),
        vec![
            json!({"tmdb_enabled": true, "mdblist_enabled": true}),
            json!({"tmdb_use_trailers": false}),
            json!({"mdblist_enabled": false}),
            json!({"tmdb_enabled": false}),
        ]
    );
    ctx.done().await;
}

#[tokio::test]
async fn stored_non_default_standard_kept_on_untouched_save() {
    let Some(ctx) = setup("stored_non_default_standard_kept_on_untouched_save").await else {
        return;
    };
    let (status, _, _) = ctx
        .save(&[("f:tmdb_enabled", "1"), ("f:tmdb_use_trailers", UNCHECK)])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let before = ctx.audit().await.len();
    // Shown off (its default is on), the form carries what it showed.
    let html = ctx.page().await;
    assert!(!switched_on(&html, "tmdb_use_trailers"));
    assert!(
        row_of(&html, "tmdb_use_trailers")
            .contains(r#"<input type="hidden" name="o:tmdb_use_trailers" value="">"#)
    );
    // Sent back untouched: no new standard, no audit entry.
    let (status, _, location) = ctx.save(&[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some(PAGE));
    let stored = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert_eq!(stored.value("tmdb_use_trailers"), Some(&json!(false)));
    assert_eq!(stored.values.len(), 2, "{:?}", stored.values);
    assert_eq!(ctx.audit().await.len(), before);
    ctx.done().await;
}

#[tokio::test]
async fn cards_show_a_summary() {
    let Some(ctx) = setup("cards_show_a_summary").await else {
        return;
    };
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name IN ('serve_series_meta', 'serve_subtitles', 'subtitle_languages')")
        .execute(&ctx.pool)
        .await
        .unwrap();
    clear_locale(&ctx.pool).await;
    let html = ctx.page().await;
    // Land und Sprache, TMDB, TVDB, OpenSubtitles, MDBList, Anime Skip
    // (IntroDB has only its key); closed. Nothing set: the defaults.
    let mut want = vec![GERMANY.to_owned()];
    want.extend(vec!["aus".to_owned(); 5]);
    assert_eq!(summaries(&html), want);
    assert_eq!(
        html.matches(r#"<details class="int-card" data-int-card>"#)
            .count(),
        6
    );
    let (status, _, _) = ctx
        .save(&[
            ("f:tmdb_enabled", "1"),
            ("f:tmdb_language", "de"),
            ("f:tmdb_use_trailers", UNCHECK),
            ("f:animeskip_enabled", "1"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = ctx.page().await;
    assert_eq!(
        summaries(&html),
        vec![
            GERMANY.to_owned(),
            "an · Deutsch".to_owned(),
            "aus".to_owned(),
            "aus".to_owned(),
            "aus".to_owned(),
            "an".to_owned()
        ]
    );
    // The texts the script builds them from.
    assert!(
        html.contains(r#"data-int-summary-texts data-on="an" data-off="aus">"#),
        "{html}"
    );
    let (_, en, _) = send(
        &ctx.app,
        Request::get(PAGE)
            .header(header::COOKIE, &ctx.root.cookie)
            .header(header::ACCEPT_LANGUAGE, "en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        summaries(&en),
        vec![
            "Germany · Deutsch (Germany) – de-DE",
            "on · German",
            "off",
            "off",
            "off",
            "on"
        ]
    );
    // A refused value: its card comes back open.
    let (status, html, _) = ctx.save(&[("f:mdblist_enabled", "ja")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        html.matches(r#"<details class="int-card" data-int-card open>"#)
            .count(),
        1
    );
    let open = &html[html.find(r#"data-int-card open>"#).unwrap()..];
    assert!(open[..open.find("</details>").unwrap()].contains("setting-row-error"));
    ctx.done().await;
}

#[tokio::test]
async fn deviations_tab_counts_profiles() {
    let Some(ctx) = setup("deviations_tab_counts_profiles").await else {
        return;
    };
    let (a, email_a) = ctx.user().await;
    let (b, _) = ctx.user().await;
    ctx.profile(a, 2, "Kinder").await;
    ctx.app_tv(a, 2, &tv(&[(LANG, json!("en"))])).await;
    ctx.app_tv(b, 1, &tv(&[(LANG, json!("en"))])).await;
    let (status, _, _) = ctx.save(&[("f:tmdb_language", "de")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // Afterwards the apps pick own languages.
    ctx.app_tv(a, 2, &tv(&[(LANG, json!("it"))])).await;
    ctx.app_tv(b, 1, &tv(&[(LANG, json!("fr"))])).await;

    let html = ctx.page().await;
    let tabs = tab_bar(&html);
    assert!(tabs.contains("data-deviation-count>2</span>"), "{tabs}");
    assert!(tabs.contains("2 Profile weichen ab"), "{tabs}");
    // One table: who, integration, what differs, reset.
    let part = part_of(&html, "abweichungen");
    let head = &part[part.find("<thead>").unwrap()..part.find("</thead>").unwrap()];
    for col in ["Konto · Profil", "Integration", "Weicht ab bei"] {
        assert!(head.contains(col), "{col}: {head}");
    }
    let row = &part[part
        .find(&format!(r#"<tr data-deviation="{a}:2""#))
        .unwrap()..];
    let row = &row[..row.find("</tr>").unwrap()];
    assert!(row.contains(&email_a) && row.contains("Kinder"), "{row}");
    assert!(row.contains(">TMDB<"), "{row}");
    assert!(
        row.contains(&format!(r#"popovertarget="reset-{a}-2""#)),
        "{row}"
    );
    // Resetting comes back to this tab.
    assert!(part.contains(
        r#"<form method="post" action="/manage/verwaltung/integrationen/zuruecksetzen#abweichungen""#
    ));

    // One left, then none: no badge.
    let (status, _, _) = send(
        &ctx.app,
        ctx.root
            .post(RESET, &[("profil", format!("{a}:2").as_str())]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = ctx.page().await;
    assert!(tab_bar(&html).contains("data-deviation-count>1</span>"));
    assert!(tab_bar(&html).contains("1 Profil weicht ab"));
    let (status, _, _) = send(&ctx.app, ctx.root.post(RESET, &[("alle", "1")])).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = ctx.page().await;
    assert!(!tab_bar(&html).contains("data-deviation-count"));
    assert!(part_of(&html, "abweichungen").contains("data-no-deviations"));
    ctx.done().await;
}

// ---------------------------------------------------------------------------
// Connection tests of TMDB and MDBList (the saved central key)
// ---------------------------------------------------------------------------

/// Sends a connection test as the button does (no form values).
async fn key_test(ctx: &Ctx, uri: &str) -> String {
    let (status, html, _) = send(&ctx.app, ctx.root.post(uri, &[])).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    html
}

/// The same in English.
async fn key_test_en(ctx: &Ctx, uri: &str) -> String {
    let (status, en, _) = send(
        &ctx.app,
        Request::post(uri)
            .header(header::COOKIE, &ctx.root.cookie)
            .header("x-csrf-token", &ctx.root.csrf)
            .header(header::ACCEPT_LANGUAGE, "en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{en}");
    en
}

#[tokio::test]
async fn access_tab_has_tests_for_tmdb_and_mdblist() {
    let Some(ctx) = setup("access_tab_has_tests_for_tmdb_and_mdblist").await else {
        return;
    };
    let html = ctx.page().await;
    let access = part_of(&html, "zugaenge");
    for (url, result) in [
        (TMDB_TEST, "tmdb-test-result"),
        (MDBLIST_TEST, "mdblist-test-result"),
        (TVDB_TEST, "tvdb-test-result"),
        (TRAKT_TEST, "trakt-test-result"),
    ] {
        let button = format!(r##"hx-post="{url}" hx-params="none" hx-target="#{result}""##);
        assert!(access.contains(&button), "{button}: {access}");
        assert!(access.contains(&format!(r#"<div id="{result}" aria-live="polite">"#)));
    }
    // Each in its own row: TMDB's button before MDBList's key, MDBList's
    // before Anime Skip's.
    let at = |needle: &str| access.find(needle).unwrap_or_else(|| panic!("{needle}"));
    assert!(at(TMDB_TEST) < at(r#"name="k:mdblist""#));
    assert!(at(r#"name="k:mdblist""#) < at(MDBLIST_TEST));
    assert!(at(MDBLIST_TEST) < at(r#"name="k:animeskip""#));
    // Anime Skip and IntroDB have none.
    assert_eq!(access.matches("hx-post=").count(), 4, "{access}");
    assert!(access.contains("Prüft den gespeicherten Standardschlüssel."));
    ctx.done().await;
}

#[tokio::test]
async fn tmdb_test_ok_and_error() {
    let mock = MockServer::start().await;
    let Some(ctx) = setup_keys("tmdb_test_ok_and_error", &mock.uri()).await else {
        return;
    };
    Mock::given(method("GET"))
        .and(path("/3/configuration"))
        .and(query_param("api_key", "tmdb-richtig-4711"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"images": {"base_url": "x"}})),
        )
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/configuration"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"status_code": 7})))
        .with_priority(10)
        .mount(&mock)
        .await;

    // Nothing stored: TMDB is not asked.
    let html = key_test(&ctx, TMDB_TEST).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(html.contains("Kein Schlüssel hinterlegt"), "{html}");
    assert!(mock.received_requests().await.unwrap().is_empty());

    // The stored key, not what the form holds.
    let (status, _, _) = ctx.save(&[("k:tmdb", "tmdb-richtig-4711")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, html, _) = send(
        &ctx.app,
        ctx.root
            .post(TMDB_TEST, &[("k:tmdb", "tmdb-ungespeichert")]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("test-ok"), "{html}");
    assert!(html.contains("Verbunden"), "{html}");
    assert!(!html.contains("tmdb-richtig-4711"), "{html}");
    let en = key_test_en(&ctx, TMDB_TEST).await;
    assert!(en.contains("Connected"), "{en}");

    // Not accepted: a text of its own, without the key.
    let (status, _, _) = ctx.save(&[("k:tmdb", "tmdb-falsch-0815")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = key_test(&ctx, TMDB_TEST).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(
        html.contains("TMDB hat den Schlüssel nicht akzeptiert"),
        "{html}"
    );
    assert!(!html.contains("tmdb-falsch-0815"), "{html}");
    let en = key_test_en(&ctx, TMDB_TEST).await;
    assert!(en.contains("TMDB did not accept the key"), "{en}");

    // An unexpected answer.
    mock.reset().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .mount(&mock)
        .await;
    let html = key_test(&ctx, TMDB_TEST).await;
    assert!(html.contains("Unerwartete Antwort von TMDB"), "{html}");

    // A key sealed with another secret is not sent at all.
    mock.reset().await;
    store::save_key(&ctx.pool, &[9u8; 32], "tmdb", "api_key", Some("tmdb-alt"))
        .await
        .unwrap();
    let html = key_test(&ctx, TMDB_TEST).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(html.contains("nicht lesbar"), "{html}");
    assert!(mock.received_requests().await.unwrap().is_empty());
    ctx.done().await;
}

#[tokio::test]
async fn mdblist_test_ok_and_error() {
    let mock = MockServer::start().await;
    let Some(ctx) = setup_keys("mdblist_test_ok_and_error", &mock.uri()).await else {
        return;
    };
    Mock::given(method("GET"))
        .and(path("/user"))
        .and(query_param("apikey", "md-richtig-4711"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "user_id": 42,
            "user_name": "eckhardt<b>",
            "api_requests": 1000,
            "api_requests_count": 12,
            "patron_status": "former_patron"
        })))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(
            ResponseTemplate::new(403).set_body_json(json!({"error": "Invalid API key!"})),
        )
        .with_priority(10)
        .mount(&mock)
        .await;

    // Nothing stored: MDBList is not asked.
    let html = key_test(&ctx, MDBLIST_TEST).await;
    assert!(html.contains("Kein Schlüssel hinterlegt"), "{html}");
    assert!(mock.received_requests().await.unwrap().is_empty());

    // Connected, with the user name (escaped) and nothing else.
    let (status, _, _) = ctx.save(&[("k:mdblist", "md-richtig-4711")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = key_test(&ctx, MDBLIST_TEST).await;
    assert!(html.contains("test-ok"), "{html}");
    assert!(
        html.contains("Verbunden (eckhardt&#60;b&#62;)")
            || html.contains("Verbunden (eckhardt&lt;b&gt;)"),
        "{html}"
    );
    assert!(!html.contains("1000") && !html.contains("patron"), "{html}");
    assert!(!html.contains("md-richtig-4711"), "{html}");

    // Not accepted.
    let (status, _, _) = ctx.save(&[("k:mdblist", "md-falsch-0815")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = key_test(&ctx, MDBLIST_TEST).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(
        html.contains("MDBList hat den Schlüssel nicht akzeptiert"),
        "{html}"
    );
    assert!(!html.contains("md-falsch-0815"), "{html}");
    let en = key_test_en(&ctx, MDBLIST_TEST).await;
    assert!(en.contains("MDBList did not accept the key"), "{en}");

    // A success answer without the expected fields: just "Verbunden".
    mock.reset().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"limits": {}})))
        .mount(&mock)
        .await;
    let html = key_test(&ctx, MDBLIST_TEST).await;
    assert!(html.contains("test-ok"), "{html}");
    assert!(html.contains(">Verbunden</span>"), "{html}");

    // A 200 that says the key is wrong.
    mock.reset().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"error": "Invalid API key!"})),
        )
        .mount(&mock)
        .await;
    let html = key_test(&ctx, MDBLIST_TEST).await;
    assert!(html.contains("nicht akzeptiert"), "{html}");

    // Not JSON: unexpected.
    mock.reset().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>Portal</html>"))
        .mount(&mock)
        .await;
    let html = key_test(&ctx, MDBLIST_TEST).await;
    assert!(html.contains("Unerwartete Antwort von MDBList"), "{html}");

    // Unreadable: no request.
    mock.reset().await;
    store::save_key(&ctx.pool, &[9u8; 32], "mdblist", "api_key", Some("md-alt"))
        .await
        .unwrap();
    let html = key_test(&ctx, MDBLIST_TEST).await;
    assert!(html.contains("nicht lesbar"), "{html}");
    assert!(mock.received_requests().await.unwrap().is_empty());
    ctx.done().await;
}

#[tokio::test]
async fn key_tests_unreachable() {
    // Nothing listens there.
    let Some(ctx) = setup_keys("key_tests_unreachable", "http://127.0.0.1:9").await else {
        return;
    };
    let (status, _, _) = ctx
        .save(&[("k:tmdb", "tmdb-x-12345"), ("k:mdblist", "md-x-12345")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = key_test(&ctx, TMDB_TEST).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(html.contains("TMDB nicht erreichbar"), "{html}");
    assert!(
        !html.contains("tmdb-x-12345") && !html.contains("127.0.0.1"),
        "{html}"
    );
    let html = key_test(&ctx, MDBLIST_TEST).await;
    assert!(html.contains("MDBList nicht erreichbar"), "{html}");
    assert!(!html.contains("md-x-12345"), "{html}");
    let en = key_test_en(&ctx, MDBLIST_TEST).await;
    assert!(en.contains("MDBList not reachable"), "{en}");
    ctx.done().await;
}

#[tokio::test]
async fn non_root_cannot_test_keys() {
    let mock = MockServer::start().await;
    let Some(ctx) = setup_keys("non_root_cannot_test_keys", &mock.uri()).await else {
        return;
    };
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(0)
        .mount(&mock)
        .await;
    let (status, _, _) = ctx
        .save(&[("k:tmdb", "tmdb-x-12345"), ("k:mdblist", "md-x-12345")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (user, _) = ctx.user().await;
    let b = user_browser(user);
    for uri in [TMDB_TEST, MDBLIST_TEST] {
        let (status, html, _) = send(&ctx.app, b.post(uri, &[])).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!html.contains("Verbunden"));
    }
    // Without the CSRF token, not even Root.
    for uri in [TMDB_TEST, MDBLIST_TEST] {
        let (status, _, _) = send(
            &ctx.app,
            Request::post(uri)
                .header(header::COOKIE, &ctx.root.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    ctx.done().await;
}

// ---------------------------------------------------------------------------
// Trakt (Listen): client id for lists, Tivio only
// ---------------------------------------------------------------------------

#[tokio::test]
async fn trakt_card_saved_sealed_never_echoed_audited() {
    let Some(ctx) = setup("trakt_card_saved_sealed_never_echoed_audited").await else {
        return;
    };
    const ID: &str = "trakt-client-geheim-4711abcd";
    let (_, html, _) = send(&ctx.app, ctx.root.get(PAGE)).await;
    assert!(html.contains("Trakt (Listen)"), "{html}");
    assert!(html.contains(r#"name="k:trakt_client_id""#), "{html}");
    assert!(
        html.contains("https://trakt.tv/oauth/applications/new"),
        "{html}"
    );
    assert!(html.contains("urn:ietf:wg:oauth:2.0:oob"), "{html}");
    assert!(html.contains(TRAKT_TEST), "{html}");
    assert!(!item_of(&html, TRAKT_CLIENT_ID).contains("data-secret-stored"));

    let (status, _, location) = ctx.save(&[("k:trakt_client_id", ID)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        tivio_keys::get(&ctx.pool, &common::SECRET_KEY, TRAKT_CLIENT_ID)
            .await
            .unwrap(),
        KeyState::Present(ID.to_owned())
    );
    let plain: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tivio.tivio_keys WHERE position(convert_to($1, 'UTF8') in sealed) > 0",
    )
    .bind(ID)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(plain, 0);
    // Tivio only: nothing handed out to the standards.
    let standards = store::load(&ctx.pool, &common::SECRET_KEY).await.unwrap();
    assert!(standards.keys.keys().all(|k| !k.contains("trakt")));

    let (_, html, _) = send(&ctx.app, ctx.root.get(&location.unwrap())).await;
    assert!(html.contains("data-own-keys-saved"), "{html}");
    assert!(!html.contains(ID), "{html}");
    let item = item_of(&html, TRAKT_CLIENT_ID);
    assert!(item.contains("data-secret-stored"), "{item}");
    assert!(item.contains(r#"name="entfernen" value="trakt_client_id""#));

    // A refused form does not echo it either.
    let (status, html, _) = ctx
        .save(&[
            ("k:trakt_client_id", "trakt-neu-9999"),
            ("f:tmdb_language", "xx-nope"),
        ])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!html.contains("trakt-neu-9999") && !html.contains(ID));

    let (status, _, _) = ctx.save(&[("entfernen", TRAKT_CLIENT_ID)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        tivio_keys::get(&ctx.pool, &common::SECRET_KEY, TRAKT_CLIENT_ID)
            .await
            .unwrap(),
        KeyState::Missing
    );
    let audit = ctx.audit().await;
    assert!(
        !audit.iter().any(|(_, _, d)| d.to_string().contains(ID)),
        "{audit:?}"
    );
    let keys: Vec<&Value> = audit
        .iter()
        .filter(|(a, _, _)| a == "integrations.update")
        .map(|(_, _, d)| &d["keys"])
        .collect();
    assert_eq!(
        keys.first(),
        Some(&&json!({"trakt_client_id": "set"})),
        "{audit:?}"
    );
    assert_eq!(
        keys.last(),
        Some(&&json!({"trakt_client_id": "removed"})),
        "{audit:?}"
    );
    // English texts.
    let (_, en, _) = send(
        &ctx.app,
        Request::get(PAGE)
            .header(header::COOKIE, &ctx.root.cookie)
            .header(header::ACCEPT_LANGUAGE, "en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(en.contains("Create a Trakt app"), "{en}");
    ctx.done().await;
}

#[tokio::test]
async fn trakt_test_ok_and_error() {
    let mock = MockServer::start().await;
    let Some(ctx) = setup_keys("trakt_test_ok_and_error", &mock.uri()).await else {
        return;
    };
    const ID: &str = "trakt-richtig-4711";
    Mock::given(method("GET"))
        .and(path("/lists/trending"))
        .and(query_param("limit", "1"))
        .and(wiremock::matchers::header("trakt-api-key", ID))
        .and(wiremock::matchers::header("trakt-api-version", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/lists/trending"))
        .respond_with(ResponseTemplate::new(401))
        .with_priority(10)
        .mount(&mock)
        .await;

    // Nothing stored: Trakt is not asked.
    let html = key_test(&ctx, TRAKT_TEST).await;
    assert!(html.contains("Keine Client-ID hinterlegt"), "{html}");
    assert!(mock.received_requests().await.unwrap().is_empty());

    let (status, _, _) = ctx.save(&[("k:trakt_client_id", ID)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = key_test(&ctx, TRAKT_TEST).await;
    assert!(html.contains("test-ok"), "{html}");
    assert!(!html.contains(ID), "{html}");

    let (status, _, _) = ctx
        .save(&[("k:trakt_client_id", "trakt-falsch-0815")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let html = key_test(&ctx, TRAKT_TEST).await;
    assert!(html.contains("test-error"), "{html}");
    assert!(
        html.contains("Trakt hat die Client-ID nicht akzeptiert"),
        "{html}"
    );
    assert!(!html.contains("trakt-falsch-0815"), "{html}");
    let en = key_test_en(&ctx, TRAKT_TEST).await;
    assert!(en.contains("Trakt did not accept the client ID"), "{en}");

    // Another error status: unexpected.
    mock.reset().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&mock)
        .await;
    let html = key_test(&ctx, TRAKT_TEST).await;
    assert!(html.contains("Unerwartete Antwort von Trakt"), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn trakt_test_root_only_and_csrf() {
    let mock = MockServer::start().await;
    let Some(ctx) = setup_keys("trakt_test_root_only_and_csrf", &mock.uri()).await else {
        return;
    };
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(0)
        .mount(&mock)
        .await;
    let (status, _, _) = ctx.save(&[("k:trakt_client_id", "trakt-x-12345")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (user, _) = ctx.user().await;
    let (status, html, _) = send(&ctx.app, user_browser(user).post(TRAKT_TEST, &[])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!html.contains("Verbunden"));
    // The save of a non-Root account is refused as well.
    let (status, _, _) = send(
        &ctx.app,
        user_browser(user).post(PAGE, &[("k:trakt_client_id", "trakt-y-12345")]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        &ctx.app,
        Request::post(TRAKT_TEST)
            .header(header::COOKIE, &ctx.root.cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        tivio_keys::get(&ctx.pool, &common::SECRET_KEY, TRAKT_CLIENT_ID)
            .await
            .unwrap(),
        KeyState::Present("trakt-x-12345".to_owned())
    );
    ctx.done().await;
}

// ---------------------------------------------------------------------------
// Saving goes through the unsaved bar
// ---------------------------------------------------------------------------

/// The page head: from the title to the first message or the tabs.
fn page_head(html: &str) -> &str {
    let start = html.find(r#"<div class="page-head">"#).expect("page head");
    let end = start + html[start..].find("data-tabs").unwrap();
    &html[start..end]
}

#[tokio::test]
async fn saving_only_through_the_bar_and_without_script() {
    let Some(ctx) = setup("saving_only_through_the_bar_and_without_script").await else {
        return;
    };
    let html = ctx.page().await;
    // No buttons in the head.
    let head = page_head(&html);
    assert!(!head.contains("<button"), "{head}");
    assert!(!head.contains(t_discard()), "{head}");
    // The bar saves the form and resets it.
    let bar = &html[html.find("data-unsaved-bar").expect("bar")..];
    assert!(
        bar.contains(r#"<button type="submit" form="settings-form""#),
        "{bar}"
    );
    assert!(bar.contains("data-unsaved-reset"), "{bar}");
    // Without script the bar never shows: one save button, only then.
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

    // A refused save: the bar shows from the start (and resets to the
    // stored values), still no buttons in the head.
    let (status, html, _) = ctx.save(&[("f:mdblist_enabled", "ja")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        html.contains(r#"class="settings-form" autocomplete="off" data-unsaved-initial="1""#),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"data-unsaved-reset data-reload="{PAGE}""#)),
        "{html}"
    );
    assert!(!page_head(&html).contains("<button") && !page_head(&html).contains("<a "));
    ctx.done().await;
}

fn t_discard() -> &'static str {
    ">Verwerfen<"
}

/// The manifest's resources and the status of a `meta` request (any key).
async fn addon_meta_state(app: &Router) -> (Value, StatusCode) {
    let (status, body, _) = send(
        app,
        Request::get("/addon/irgendwas/manifest.json")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let manifest: Value = serde_json::from_str(&body).unwrap();
    let (meta, ..) = send(
        app,
        Request::get("/addon/irgendwas/meta/series/tt0118480.json")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    (manifest["resources"].clone(), meta)
}

/// "Infos liefern": off by default (no `meta` resource, no
/// meta, streams by `tvdb:` ids still accepted); Root turns it on in the
/// card TVDB (tab "Einstellungen"), after the question about
/// deleting the other add-ons; the save is audited, the manifest offers
/// `meta` and the catalogs again. Off again: no question.
#[tokio::test]
async fn serve_meta_switch_default_off() {
    let Some(ctx) = setup("serve_meta_switch_default_off").await else {
        return;
    };
    const SWITCH: &str = "serve_series_meta";
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = $1")
        .bind(SWITCH)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let (resources, meta) = addon_meta_state(&ctx.app).await;
    assert_eq!(resources, json!(["stream"]));
    assert_eq!(meta, StatusCode::NOT_FOUND);

    let html = ctx.page().await;
    let card = serves_card(&html);
    assert!(card.contains("Infos liefern"), "{card}");
    assert!(
        card.contains("Erst einschalten, wenn alle Apps aktualisiert sind"),
        "{card}"
    );
    assert!(
        card.contains("Beim Einschalten werden alle anderen Add-ons aller Profile gelöscht."),
        "{card}"
    );
    assert!(!tvdb_card(&html).contains("Infos liefern"), "{html}");
    assert!(!switched_on(&html, SWITCH));

    // Without the answer: the question, nothing saved.
    let before = ctx.audit().await.len();
    let (status, body, _) = ctx.save(&[(&format!("f:{SWITCH}"), "1")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("data-info-confirm"), "{body}");
    assert!(!tivio::tivio_settings::enabled(&ctx.pool, SWITCH).await);
    assert_eq!(ctx.audit().await.len(), before);

    let (status, _, location) = ctx
        .save(&[(&format!("f:{SWITCH}"), "1"), ("confirmed", "1")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        location.as_deref(),
        Some(&*format!("{PAGE}?ergebnis=tivio"))
    );
    assert!(tivio::tivio_settings::enabled(&ctx.pool, SWITCH).await);
    let html = ctx.page().await;
    assert!(switched_on(&html, SWITCH));
    // On: the warning is gone.
    assert!(
        !serves_card(&html).contains("Beim Einschalten werden"),
        "{html}"
    );
    let (resources, _) = addon_meta_state(&ctx.app).await;
    assert_eq!(
        resources,
        json!(["stream", {"name": "meta", "types": ["movie", "series"], "idPrefixes": ["tt", "tmdb:", "tvdb:"]}, "catalog"])
    );
    let audit = ctx.audit().await;
    let last = audit
        .iter()
        .rfind(|(a, _, _)| a == "integrations.update")
        .unwrap();
    assert_eq!(last.2["tivio_settings"], json!({SWITCH: true}), "{audit:?}");
    assert!(last.2["addons_deleted"].is_u64(), "{audit:?}");

    // Unchanged: nothing written; off again.
    let before = ctx.audit().await.len();
    let (status, ..) = ctx.save(&[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(ctx.audit().await.len(), before);
    let (status, ..) = ctx.save(&[(&format!("f:{SWITCH}"), UNCHECK)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(!tivio::tivio_settings::enabled(&ctx.pool, SWITCH).await);
    let (resources, meta) = addon_meta_state(&ctx.app).await;
    assert_eq!(resources, json!(["stream"]));
    assert_eq!(meta, StatusCode::NOT_FOUND);
    let audit = ctx.audit().await;
    assert_eq!(
        audit.last().unwrap().2["tivio_settings"],
        json!({SWITCH: false})
    );
    ctx.done().await;
}

/// "Untertitel liefern" and the languages (cards TVDB and OpenSubtitles): off with
/// German and English by default; saved, audited and effective in the
/// manifest; no language is refused.
#[tokio::test]
async fn subtitles_switch_and_languages() {
    let Some(ctx) = setup("subtitles_switch_and_languages").await else {
        return;
    };
    const SWITCH: &str = "serve_subtitles";
    const LANGS: &str = "subtitle_languages";
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name IN ($1, $2)")
        .bind(SWITCH)
        .bind(LANGS)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let html = ctx.page().await;
    let card = serves_card(&html);
    assert!(card.contains("Untertitel liefern"), "{card}");
    assert!(card.contains("OpenSubtitles v3"), "{card}");
    assert!(card.contains("Sprachen der Untertitel"), "{card}");
    assert!(!switched_on(&html, SWITCH));
    assert!(card.contains(r#"data-int-summary>aus<"#), "{card}");
    let ticked = |html: &str, code: &str| {
        let id = format!(r#"id="s-subtitle-languages-{code}""#);
        let at = html.find(&id).unwrap_or_else(|| panic!("{code}: {html}"));
        let tag = &html[at..at + html[at..].find('>').unwrap()];
        tag.ends_with(" checked")
    };
    assert!(ticked(&html, "de") && ticked(&html, "en") && !ticked(&html, "fr"));

    // Switch on, languages as shown: only the switch is saved.
    let (status, _, location) = ctx.save(&[(&format!("f:{SWITCH}"), "1")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        location.as_deref(),
        Some(&*format!("{PAGE}?ergebnis=tivio"))
    );
    assert!(tivio::tivio_settings::enabled(&ctx.pool, SWITCH).await);
    assert_eq!(
        tivio::tivio_settings::subtitle_languages(&ctx.pool).await,
        ["de", "en"]
    );
    let html = ctx.page().await;
    assert!(
        serves_card(&html).contains("an · Deutsch, English"),
        "{html}"
    );
    let audit = ctx.audit().await;
    let last = audit
        .iter()
        .rfind(|(a, _, _)| a == "integrations.update")
        .unwrap();
    assert_eq!(last.2["tivio_settings"], json!({SWITCH: true}), "{audit:?}");
    let manifest = send(
        &ctx.app,
        Request::get("/addon/irgendwas/manifest.json")
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .1;
    assert!(manifest.contains(r#""subtitles""#), "{manifest}");

    // Another language: stored in the page's order, audited.
    let (status, ..) = ctx
        .save(&[
            (&format!("f:{LANGS}"), UNCHECK),
            (&format!("f:{LANGS}"), "fr"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        tivio::tivio_settings::subtitle_languages(&ctx.pool).await,
        ["fr"]
    );
    let html = ctx.page().await;
    assert!(ticked(&html, "fr") && !ticked(&html, "de"));
    let audit = ctx.audit().await;
    assert_eq!(
        audit.last().unwrap().2["tivio_settings"],
        json!({LANGS: ["fr"]}),
        "{audit:?}"
    );

    // None: refused, nothing saved.
    let before = ctx.audit().await.len();
    let (status, body, _) = ctx.save(&[(&format!("f:{LANGS}"), UNCHECK)]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("Mindestens eine Sprache"), "{body}");
    assert_eq!(
        tivio::tivio_settings::subtitle_languages(&ctx.pool).await,
        ["fr"]
    );
    assert_eq!(ctx.audit().await.len(), before);

    // Off again; the languages stay.
    let (status, ..) = ctx.save(&[(&format!("f:{SWITCH}"), UNCHECK)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(!tivio::tivio_settings::enabled(&ctx.pool, SWITCH).await);
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = $1")
        .bind(LANGS)
        .execute(&ctx.pool)
        .await
        .unwrap();
    ctx.done().await;
}

// ---------------------------------------------------------------------------
// Land und Sprache
// ---------------------------------------------------------------------------

/// The summary of the card "Land und Sprache" without a stored setting.
const GERMANY: &str = "Deutschland · Deutsch (Deutschland) – de-DE";

/// Takes the stored country and language away (and the kept choice lists:
/// another test's TMDB may have filled them).
async fn clear_locale(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name IN ('country', 'content_language')")
        .execute(pool)
        .await
        .unwrap();
    tivio::locale::forget();
    tivio::locale::forget_choices();
}

async fn stored_locale(pool: &PgPool) -> Vec<(String, Value)> {
    sqlx::query_as(
        "SELECT name, value FROM tivio.tivio_settings
          WHERE name IN ('country', 'content_language') ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The card "Land und Sprache": the first on the tab "Einstellungen".
fn locale_card(html: &str) -> &str {
    let panel = part_of(html, "einstellungen");
    let start = panel.find("<details").expect("a card");
    let end = start + panel[start..].find("</details>").unwrap();
    &panel[start..end]
}

/// First on "Einstellungen", `DE` / `de-DE` without a setting (the short
/// list while TMDB cannot be asked); a change is saved, audited and shown;
/// a code not in the list is refused with the input kept.
#[tokio::test]
async fn locale_card_defaults_saving_and_refusal() {
    let Some(ctx) = setup("locale_card_defaults_saving_and_refusal").await else {
        return;
    };
    clear_locale(&ctx.pool).await;
    let html = ctx.page().await;
    let card = locale_card(&html);
    assert!(card.contains("Land und Sprache"), "{card}");
    assert!(card.contains("TMDB ist gerade nicht erreichbar"), "{card}");
    assert!(
        card.contains(&format!("data-int-summary>{GERMANY}<")),
        "{card}"
    );
    assert_eq!(selected(&html, "country"), "DE");
    assert_eq!(selected(&html, "content_language"), "de-DE");
    assert!(select_of(&html, "country").contains(r#"value="AT""#));

    // Saved unchanged: nothing stored, nothing audited.
    let before = ctx.audit().await.len();
    let (status, _, location) = ctx.save(&[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some(PAGE));
    assert!(stored_locale(&ctx.pool).await.is_empty());
    assert_eq!(ctx.audit().await.len(), before);

    // Austria, Austrian German.
    let (status, _, location) = ctx
        .save(&[("f:country", "AT"), ("f:content_language", "de-AT")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        location.as_deref(),
        Some(&*format!("{PAGE}?ergebnis=tivio"))
    );
    assert_eq!(
        stored_locale(&ctx.pool).await,
        [
            ("content_language".to_owned(), json!("de-AT")),
            ("country".to_owned(), json!("AT"))
        ]
    );
    let audit = ctx.audit().await;
    let last = audit.last().unwrap();
    assert_eq!(last.0, "integrations.update");
    assert_eq!(
        last.2["tivio_settings"],
        json!({"country": "AT", "content_language": "de-AT"}),
        "{audit:?}"
    );
    let html = ctx.page().await;
    assert_eq!(selected(&html, "country"), "AT");
    assert_eq!(selected(&html, "content_language"), "de-AT");
    assert!(
        locale_card(&html).contains("data-int-summary>Österreich · Deutsch (Österreich) – de-AT<"),
        "{html}"
    );

    // Only the language: only it is audited.
    let (status, ..) = ctx.save(&[("f:content_language", "de-DE")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        ctx.audit().await.last().unwrap().2["tivio_settings"],
        json!({"content_language": "de-DE"})
    );

    // No code at all: refused, the input kept, the card open, nothing
    // saved.
    let before = ctx.audit().await.len();
    let (status, body, _) = ctx
        .save(&[("f:country", "J1"), ("f:content_language", "de_AT")])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body.contains("Dieses Land steht nicht zur Auswahl."),
        "{body}"
    );
    assert!(
        body.contains("Diese Sprache steht nicht zur Auswahl."),
        "{body}"
    );
    assert_eq!(selected(&body, "country"), "J1");
    assert_eq!(selected(&body, "content_language"), "de_AT");
    assert!(locale_card(&body).starts_with(r#"<details class="int-card" data-int-card open>"#));
    let (status, body, _) = ctx.save(&[("f:country", "at")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(ctx.audit().await.len(), before);
    assert_eq!(
        stored_locale(&ctx.pool).await,
        [
            ("content_language".to_owned(), json!("de-DE")),
            ("country".to_owned(), json!("AT"))
        ]
    );
    // The fixed list stands in for TMDB's: a well-formed code it lacks is
    // accepted (TMDB's list may hold it).
    let (status, body, _) = ctx
        .save(&[("f:country", "JP"), ("f:content_language", "ja-JP")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(
        stored_locale(&ctx.pool).await,
        [
            ("content_language".to_owned(), json!("ja-JP")),
            ("country".to_owned(), json!("JP"))
        ]
    );
    clear_locale(&ctx.pool).await;
    ctx.done().await;
}

/// With TMDB the lists are TMDB's (a country the short list lacks can be
/// chosen).
#[tokio::test]
async fn locale_choices_from_tmdb() {
    let mock = MockServer::start().await;
    let Some(ctx) = setup_keys("locale_choices_from_tmdb", &mock.uri()).await else {
        return;
    };
    Mock::given(method("GET"))
        .and(path("/3/configuration/countries"))
        .and(query_param("api_key", "tmdb-land-4711"))
        .and(query_param("language", "de-DE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"iso_3166_1": "DE", "english_name": "Germany", "native_name": "Deutschland"},
            {"iso_3166_1": "JP", "english_name": "Japan", "native_name": "Japan"}
        ])))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/configuration/primary_translations"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(["de-DE", "ja-JP"])))
        .mount(&mock)
        .await;
    store::save_key(
        &ctx.pool,
        &common::SECRET_KEY,
        "tmdb",
        "api_key",
        Some("tmdb-land-4711"),
    )
    .await
    .unwrap();
    clear_locale(&ctx.pool).await;
    let html = ctx.page().await;
    let card = locale_card(&html);
    assert!(!card.contains("TMDB ist gerade nicht erreichbar"), "{card}");
    assert!(select_of(&html, "country").contains(r#"value="JP""#));
    assert!(!select_of(&html, "country").contains(r#"value="AT""#));
    let (status, _, _) = ctx
        .save(&[("f:country", "JP"), ("f:content_language", "ja-JP")])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        stored_locale(&ctx.pool).await,
        [
            ("content_language".to_owned(), json!("ja-JP")),
            ("country".to_owned(), json!("JP"))
        ]
    );
    // Austria is not in TMDB's list here: refused.
    let (status, body, _) = ctx.save(&[("f:country", "AT")]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    clear_locale(&ctx.pool).await;
    ctx.done().await;
}

/// Saving the country is Root's only, and only with the CSRF token.
#[tokio::test]
async fn locale_save_root_only_and_csrf() {
    let Some(ctx) = setup("locale_save_root_only_and_csrf").await else {
        return;
    };
    clear_locale(&ctx.pool).await;
    let (user, _) = ctx.user().await;
    let fields = [("feld", "country"), ("f:country", "AT")];
    let (status, _, _) = send(&ctx.app, user_browser(user).post(PAGE, &fields)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, html, _) = send(&ctx.app, user_browser(user).get(PAGE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!html.contains("Land und Sprache"));
    let (status, _, _) = send(
        &ctx.app,
        Request::post(PAGE)
            .header(header::COOKIE, &ctx.root.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("feld=country&f%3Acountry=AT"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(stored_locale(&ctx.pool).await.is_empty());
    // With the token it goes through.
    let (status, _, _) = send(&ctx.app, ctx.root.post(PAGE, &fields)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        stored_locale(&ctx.pool).await,
        [("country".to_owned(), json!("AT"))]
    );
    clear_locale(&ctx.pool).await;
    ctx.done().await;
}

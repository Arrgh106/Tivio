//! Shared helpers for integration tests.
//!
//! Database tests need `TEST_DATABASE_URL` (the `tivio_app` role, see
//! `scripts/test-db.sh url`). Creating users in `auth.users` needs a superuser
//! connection: `TEST_DATABASE_ADMIN_URL` (see `scripts/test-db.sh admin-url`);
//! when unset it is derived from `TEST_DATABASE_URL` by switching the role to
//! `supabase_admin`, which shares the password of the throwaway database.
#![allow(dead_code)]

use std::io::Write;

use jsonwebtoken::{EncodingKey, Header};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tivio::config::Config;
use tivio::{AppState, UserId};

pub const JWT_SECRET: &str = "test-jwt-secret-with-at-least-32-characters";
pub const SECRET_KEY: [u8; 32] = [7u8; 32];

/// Returns the test database URL, or prints a notice and `None` when unset.
pub fn db_url(test: &str) -> Option<String> {
    match std::env::var("TEST_DATABASE_URL") {
        Ok(url) if !url.is_empty() => Some(url),
        _ => {
            // Written past the test harness's output capture so the skip is visible.
            let _ = writeln!(
                std::io::stderr(),
                "{test}: übersprungen, TEST_DATABASE_URL ist nicht gesetzt"
            );
            None
        }
    }
}

fn admin_url(db_url: &str) -> String {
    match std::env::var("TEST_DATABASE_ADMIN_URL") {
        Ok(url) if !url.is_empty() => url,
        _ => db_url.replacen("://tivio_app:", "://supabase_admin:", 1),
    }
}

pub fn config(db_url: &str, gotrue_url: &str) -> Config {
    Config {
        database_url: db_url.to_owned(),
        jwt_secret: JWT_SECRET.to_owned(),
        gotrue_url: gotrue_url.to_owned(),
        anon_key: "anon-key".to_owned(),
        service_role_key: "service-key".to_owned(),
        // Nothing listens there; tests that talk to the gateway set a wiremock URL.
        gateway_url: "http://127.0.0.1:9".to_owned(),
        secret_key: SECRET_KEY,
        public_url: "https://tivio.example".to_owned(),
        tmdb_api_key: None,
        setup_code_file: None,
        listen: "127.0.0.1:0".parse().unwrap(),
        proxy_hops: 1,
        // The fixtures talk to wiremock on 127.0.0.1; the SSRF tests switch
        // this off again (see `web_sources.rs`).
        allow_private_sources: true,
        timezone: tivio::time::zone("Europe/Berlin").unwrap(),
        home_networks: Vec::new(),
        terms_url: tivio::config::DEFAULT_TERMS_URL.to_owned(),
        privacy_url: tivio::config::DEFAULT_PRIVACY_URL.to_owned(),
        tile_cache_dir: None,
        mediathek_list_url: tivio::mediathek::index::DEFAULT_LIST_URL.parse().unwrap(),
        geo_db: "/nonexistent/dbip-country-lite.mmdb".into(),
    }
}

pub async fn pool(db_url: &str) -> PgPool {
    PgPoolOptions::new()
        .max_connections(2)
        .connect(db_url)
        .await
        .expect("connect to test database")
}

/// State of a set-up service: Root counts as existing, so the pages are not
/// sent to the setup page (the root tests in `web_root.rs` build their state
/// without this).
pub async fn state(db_url: &str, gotrue_url: &str) -> AppState {
    set_up(AppState::new(
        config(db_url, gotrue_url),
        pool(db_url).await,
    ))
}

/// Marks Root as existing in `state` (see [`state`]) and points TVDB, TMDB's
/// network export and the logo images at an address where nothing
/// listens: a TVDB key another test stored in the shared database must
/// never lead to the real TVDB. Tests of the TVDB matching set their own
/// wiremock.
pub fn set_up(mut state: AppState) -> AppState {
    state.root.mark_exists();
    state.tvdb = std::sync::Arc::new(tivio::tvdb::Tvdb::new(
        "http://127.0.0.1:9/".parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    // TMDB's network export and logo images are never reached for real
    // either; the tests of the tile logos set their own wiremock.
    state.network_logos = std::sync::Arc::new(tivio::network_logos::NetworkLogos::new(
        "http://127.0.0.1:9/".parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state.tiles = std::sync::Arc::new(tivio::tile_image::Tiles::new(
        "http://127.0.0.1:9/".parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
        std::env::temp_dir().join("tivio-tiles-tests"),
    ));
    state
}

/// A signed-in Root browser: `cookie` for the `Cookie` header and the CSRF
/// token of the session (form field `csrf` or header `X-CSRF-Token`).
/// Needs no Root account row: the session is what the pages check.
pub struct RootBrowser {
    pub cookie: String,
    pub csrf: String,
    /// The session token (the value of the `tivio_root` cookie).
    pub token: String,
}

/// Starts a Root session in the database (see `tivio::session::RootSession`).
pub async fn root_browser(pool: &PgPool) -> RootBrowser {
    let token = tivio::session::root::create_session(pool)
        .await
        .expect("create root session");
    RootBrowser {
        cookie: format!("{}={token}", tivio::session::root::COOKIE_NAME),
        csrf: tivio::session::csrf_token(&SECRET_KEY, &tivio::session::root::csrf_basis(&token)),
        token,
    }
}

/// State whose pool never connects: for tests that must not reach the database.
pub fn lazy_state(gotrue_url: &str) -> AppState {
    let url = "postgres://nobody:nothing@127.0.0.1:9/none";
    let pool = PgPoolOptions::new().connect_lazy(url).unwrap();
    set_up(AppState::new(config(url, gotrue_url), pool))
}

/// [`lazy_state`] with the gateway at `gateway_url` (a wiremock server).
pub fn lazy_state_with_gateway(gotrue_url: &str, gateway_url: &str) -> AppState {
    let url = "postgres://nobody:nothing@127.0.0.1:9/none";
    let pool = PgPoolOptions::new().connect_lazy(url).unwrap();
    let mut config = config(url, gotrue_url);
    config.gateway_url = gateway_url.to_owned();
    set_up(AppState::new(config, pool))
}

/// Creates a confirmed user in `auth.users` and returns its id and e-mail address.
pub async fn create_user(db_url: &str) -> (UserId, String) {
    create_user_with(db_url, true).await
}

/// Creates a user whose e-mail address is confirmed or not.
pub async fn create_user_with(db_url: &str, confirmed: bool) -> (UserId, String) {
    let id = uuid::Uuid::new_v4();
    let email = format!("test-{id}@tivio.test");
    let admin = pool(&admin_url(db_url)).await;
    sqlx::query(
        "INSERT INTO auth.users (id, email, aud, role, email_confirmed_at)
         VALUES ($1, $2, 'authenticated', 'authenticated', CASE WHEN $3 THEN now() END)",
    )
    .bind(id)
    .bind(&email)
    .bind(confirmed)
    .execute(&admin)
    .await
    .expect("insert auth user");
    admin.close().await;
    (id, email)
}

/// A superuser connection, e.g. for test-only triggers.
pub async fn admin_pool(db_url: &str) -> PgPool {
    pool(&admin_url(db_url)).await
}

/// Stores `key` as the TMDB key of profile `profile` of `user`, the way the
/// apps sync it (`provider_credentials`, provider `tmdb`).
pub async fn set_tmdb_key(db_url: &str, user: UserId, profile: i32, key: &str) {
    let admin = pool(&admin_url(db_url)).await;
    sqlx::query(
        "INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json)
         VALUES ($1, $2, 'tmdb', jsonb_build_object('api_key', $3::text))",
    )
    .bind(user)
    .bind(profile)
    .bind(key)
    .execute(&admin)
    .await
    .expect("insert TMDB key");
    admin.close().await;
}

/// Bans a user in `auth.users` for good (100 years): a shorter ban expires
/// while the account stays in the shared test database and would show up
/// as active in later runs.
pub async fn ban_user(db_url: &str, id: UserId) {
    let admin = pool(&admin_url(db_url)).await;
    sqlx::query("UPDATE auth.users SET banned_until = now() + interval '100 years' WHERE id = $1")
        .bind(id)
        .execute(&admin)
        .await
        .expect("ban auth user");
    admin.close().await;
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// An HS256 access token like GoTrue issues, expiring `exp_in` seconds from now.
pub fn access_token(user: UserId, exp_in: i64) -> String {
    let claims = serde_json::json!({
        "sub": user.to_string(),
        "aud": "authenticated",
        "role": "authenticated",
        "exp": now() + exp_in,
    });
    jsonwebtoken::encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(JWT_SECRET.as_bytes()),
    )
    .unwrap()
}

/// The opening tag of the setting row (or tile) of `name`, up to its first
/// input, to look at its attributes.
pub fn row_of<'a>(html: &'a str, name: &str) -> &'a str {
    let feld = format!(r#"<input type="hidden" name="feld" value="{name}">"#);
    let end = html
        .find(&feld)
        .unwrap_or_else(|| panic!("{name} missing: {html}"));
    let start = html[..end].rfind("<div class=\"setting-row").unwrap_or(0);
    let start = start.max(
        html[..end]
            .rfind("<label class=\"setting-tile")
            .unwrap_or(0),
    );
    &html[start..end]
}

/// The fields a browser submits for the form `settings-form` in `html`:
/// hidden and text inputs, ticked checkboxes and radio buttons, selected
/// options and text areas (in document order).
pub fn browser_form(html: &str) -> Vec<(String, String)> {
    let start = html
        .find(r#"<form id="settings-form""#)
        .expect("settings form");
    let form = &html[start..start + html[start..].find("</form>").unwrap()];
    let attr = |tag: &str, name: &str| -> Option<String> {
        let needle = format!(" {name}=\"");
        let i = tag.find(&needle)? + needle.len();
        let end = tag[i..].find('"')?;
        Some(unescape(&tag[i..i + end]))
    };
    let has = |tag: &str, name: &str| {
        tag.contains(&format!(" {name}>"))
            || tag.contains(&format!(" {name} "))
            || tag.ends_with(&format!(" {name}"))
    };
    let mut out = Vec::new();
    let mut rest = form;
    while let Some(i) = rest.find('<') {
        rest = &rest[i..];
        let end = rest.find('>').unwrap() + 1;
        let tag = &rest[..end];
        if tag.starts_with("<input ") {
            if let Some(name) = attr(tag, "name") {
                let value = attr(tag, "value").unwrap_or_default();
                match attr(tag, "type").as_deref() {
                    Some("checkbox" | "radio") => {
                        if has(tag, "checked") {
                            out.push((name, value));
                        }
                    }
                    Some("submit" | "button") => {}
                    _ => out.push((name, value)),
                }
            }
        } else if tag.starts_with("<select ") {
            let name = attr(tag, "name").unwrap();
            let close = rest.find("</select>").unwrap();
            let options = &rest[..close];
            let chosen = options
                .split("<option ")
                .skip(1)
                .find(|o| o.contains(" selected>"))
                .or_else(|| options.split("<option ").nth(1))
                .map(|o| attr(&format!(" {o}"), "value").unwrap_or_default())
                .unwrap_or_default();
            out.push((name, chosen));
        } else if tag.starts_with("<textarea ") {
            let name = attr(tag, "name").unwrap();
            let close = rest.find("</textarea>").unwrap();
            let text = rest[end..close]
                .strip_prefix('\n')
                .unwrap_or(&rest[end..close]);
            out.push((name, unescape(text)));
        }
        rest = &rest[end..];
    }
    out
}

fn unescape(text: &str) -> String {
    text.replace("&#34;", "\"")
        .replace("&#38;", "&")
        .replace("&#39;", "'")
        .replace("&#60;", "<")
        .replace("&#62;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Turns "Infos liefern" off, so "Nur das Tivio-Add-on"
/// (`tivio.only_tivio_addon()`, migration 36) does not hold: for tests of
/// the managed add-on rows' usual behaviour (a profile without sources has
/// none), which another test binary may have left switched on.
pub async fn only_tivio_off(db_url: &str) {
    let pool = pool(db_url).await;
    let mut conn = pool.acquire().await.expect("connection");
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, false)
        .await
        .expect("switch infos off");
}

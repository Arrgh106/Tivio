mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::json;
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;

fn app(state: tivio::AppState) -> Router {
    tivio::app(state, web::routes())
}

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// A signed-in browser: session cookie plus its CSRF token.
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

async fn setup(test: &str) -> Option<(String, tivio::AppState)> {
    let db_url = common::db_url(test)?;
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    Some((db_url, state))
}

async fn profile_rows(pool: &PgPool, user: UserId) -> Vec<(i32, String, String, bool)> {
    sqlx::query_as(
        "SELECT profile_index, name, avatar_color_hex, pin_enabled FROM public.profiles
          WHERE user_id = $1 ORDER BY profile_index",
    )
    .bind(user)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn insert_profile(pool: &PgPool, user: UserId, index: i32, name: &str) {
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

async fn audit_actions(pool: &PgPool, actor: UserId) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT action, target FROM tivio.audit_log WHERE actor_user_id = $1 ORDER BY id",
    )
    .bind(actor)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

/// Gives an own Plex source to one of the owner's profiles, with its own access.
async fn assign_plex(pool: &sqlx::PgPool, actor: &Actor, source: uuid::Uuid, target: ProfileRef) {
    let credential = AccessCredential::Plex {
        token: "plex-geheim".to_owned(),
    };
    let label = format!("Profil {}", target.profile_index);
    let access = db::create_access(
        pool,
        &common::SECRET_KEY,
        actor,
        source,
        &label,
        &credential,
    )
    .await
    .unwrap();
    db::grant_access(pool, actor, access, actor.user_id)
        .await
        .unwrap();
    db::assign_profile(pool, "https://tivio.example", actor, target, access)
        .await
        .unwrap();
}

#[tokio::test]
async fn seventh_profile_rejected() {
    let Some((db_url, state)) = setup("seventh_profile_rejected").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);

    // Profile 1 counts as present even without a public.profiles row.
    for n in 2..=6 {
        let name = format!("Kind {n}");
        let response = app
            .clone()
            .oneshot(b.post(
                "/manage/profile",
                &[("name", &name), ("avatar_color", "#ff8800")],
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "profile {n}");
        assert_eq!(location(&response), "/manage/profile");
    }
    let rows = profile_rows(&state.db, user).await;
    let indices: Vec<i32> = rows.iter().map(|r| r.0).collect();
    assert_eq!(indices, vec![2, 3, 4, 5, 6]);
    assert_eq!(rows[0].1, "Kind 2");
    assert_eq!(rows[0].2, "#FF8800");

    let response = app
        .clone()
        .oneshot(b.post(
            "/manage/profile",
            &[("name", "Zu viel"), ("avatar_color", "#112233")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(
        html.contains("Es sind bereits 6 Profile angelegt."),
        "{html}"
    );
    assert_eq!(profile_rows(&state.db, user).await.len(), 5);

    let actions = audit_actions(&state.db, user).await;
    assert_eq!(actions.len(), 5, "{actions:?}");
    assert_eq!(
        actions[0],
        ("profile.create".to_owned(), format!("profile:{user}:2"))
    );
}

#[tokio::test]
async fn create_and_edit_validate_input() {
    let Some(s) = setup_gateway("create_and_edit_validate_input").await else {
        return;
    };
    let (state, user, app, b) = (s.state.clone(), s.user, s.app.clone(), &s.b);

    for (name, color) in [
        ("Anna", "rot"),
        ("Anna", "#12345"),
        ("Anna", "#12345G"),
        ("   ", "#123456"),
    ] {
        let response = app
            .clone()
            .oneshot(b.post(
                "/manage/profile",
                &[("name", name), ("avatar_color", color)],
            ))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{name}/{color}"
        );
    }
    assert!(profile_rows(&state.db, user).await.is_empty());

    // Editing profile 1 without a row creates it (as the apps would), then
    // the change goes through the dashboard's RPC; a form without avatar
    // and switches leaves those alone.
    s.expect_rpc(
        "sync_patch_profile",
        patch_body(
            1,
            "Papa",
            "#AABBCC",
            Value::Null,
            Value::Null,
            None,
            false,
            None,
            false,
        ),
        patched(1, false),
    )
    .await;
    let response = app
        .clone()
        .oneshot(b.post(
            "/manage/profile/1",
            &[("name", " Papa "), ("avatar_color", "#aabbcc")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let rows = profile_rows(&state.db, user).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, 1);
    // A refusal of the RPC is a friendly message, not the upstream text.
    s.expect_rpc(
        "sync_patch_profile",
        patch_body(
            1,
            "Papa 2",
            "#000000",
            Value::Null,
            Value::Null,
            None,
            false,
            None,
            false,
        ),
        ResponseTemplate::new(400)
            .set_body_json(json!({"message": "Profile name cannot be empty"})),
    )
    .await;
    let response = app
        .clone()
        .oneshot(b.post(
            "/manage/profile/1",
            &[("name", "Papa 2"), ("avatar_color", "#000000")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(!html.contains("Profile name cannot be empty"), "{html}");

    // Profiles 2..6 are not created by editing; out-of-range indices are 404.
    for uri in [
        "/manage/profile/3",
        "/manage/profile/0",
        "/manage/profile/7",
        "/manage/profile/x",
    ] {
        let response = app
            .clone()
            .oneshot(b.post(uri, &[("name", "X"), ("avatar_color", "#000000")]))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    // Only the successful change has its entry.
    let actions = audit_actions(&state.db, user).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].0, "profile.update");
}

#[tokio::test]
async fn profile_1_cannot_be_deleted() {
    let Some((db_url, state)) = setup("profile_1_cannot_be_deleted").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, user, 1, "Haupt").await;
    let app = app(state.clone());
    let b = browser(user);

    let response = app
        .clone()
        .oneshot(b.post("/manage/profile/1/loeschen", &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(
        html.contains("Profil 1 ist das Hauptprofil und kann nicht gelöscht werden."),
        "{html}"
    );
    assert_eq!(profile_rows(&state.db, user).await.len(), 1);

    // The list offers no delete button for profile 1.
    let html = body_text(app.oneshot(b.get("/manage/profile")).await.unwrap()).await;
    assert!(html.contains("Haupt"), "{html}");
    assert!(
        !html.contains(r#"action="/manage/profile/1/loeschen""#),
        "{html}"
    );
    assert!(audit_actions(&state.db, user).await.is_empty());
}

#[tokio::test]
async fn delete_profile_removes_tivio_assignments() {
    let Some((db_url, state)) = setup("delete_profile_removes_tivio_assignments").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);
    let response = app
        .clone()
        .oneshot(b.post(
            "/manage/profile",
            &[("name", "Gast"), ("avatar_color", "#123456")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let actor = Actor {
        user_id: user,
        is_admin: false,
    };
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        user,
        NewSource {
            kind: SourceType::Plex,
            name: "Wohnzimmer-Plex".to_owned(),
            internal_url: None,
            public_url: "https://plex.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let target = ProfileRef {
        user_id: user,
        profile_index: 2,
    };
    assign_plex(&state.db, &actor, source.id, target).await;
    let count = |sql: &'static str| {
        let pool = state.db.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .bind(user)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    let assignments =
        "SELECT count(*) FROM tivio.profile_sources WHERE user_id = $1 AND profile_index = 2";
    let keys =
        "SELECT count(*) FROM tivio.profile_addon_keys WHERE user_id = $1 AND profile_index = 2";
    let managed = "SELECT count(*) FROM public.addons
                    WHERE user_id = $1 AND profile_id = 2 AND managed_by IS NOT NULL";
    assert_eq!(count(assignments).await, 1);
    assert_eq!(count(keys).await, 1);
    assert_eq!(count(managed).await, 1);

    // The overview lists the source by name, never its credential.
    let html = body_text(app.clone().oneshot(b.get("/manage")).await.unwrap()).await;
    assert!(html.contains("Gast"), "{html}");
    assert!(html.contains("Wohnzimmer-Plex"), "{html}");
    assert!(!html.contains("plex-geheim"), "{html}");

    let response = app
        .clone()
        .oneshot(b.post("/manage/profile/2/loeschen", &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/profile");
    assert!(profile_rows(&state.db, user).await.is_empty());
    assert_eq!(count(assignments).await, 0);
    assert_eq!(count(keys).await, 0);
    assert_eq!(count(managed).await, 0);
    let actions = audit_actions(&state.db, user).await;
    assert_eq!(
        actions.last().unwrap(),
        &("profile.delete".to_owned(), format!("profile:{user}:2"))
    );

    // Deleting again: gone.
    let response = app
        .oneshot(b.post("/manage/profile/2/loeschen", &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pin_reset_clears_pin() {
    let Some((db_url, state)) = setup("pin_reset_clears_pin").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, user, 3, "Kind").await;
    sqlx::query(
        "UPDATE public.profiles
            SET pin_enabled = true, pin_hash = 'hash', failed_pin_attempts = 2,
                pin_locked_until = now() + interval '1 hour'
          WHERE user_id = $1 AND profile_index = 3",
    )
    .bind(user)
    .execute(&state.db)
    .await
    .unwrap();
    let app = app(state.clone());
    // The super-admin resets another account's PIN without knowing it; the
    // owner has no such shortcut (they use the PIN or their password).
    let (admin, admin_email) = common::create_user(&db_url).await;
    db::bootstrap_admin(&state.db, &admin_email).await.unwrap();
    let a = browser(admin);
    let base = format!("/manage/konten/{user}/profile");
    let response = app
        .clone()
        .oneshot(browser(user).post("/manage/profile/3/pin-zuruecksetzen", &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let html = body_text(app.clone().oneshot(a.get(&base)).await.unwrap()).await;
    assert!(
        html.contains(&format!(r#"action="{base}/3/pin-zuruecksetzen""#)),
        "{html}"
    );
    // The account menu stays the admin's own: their profiles, never the
    // viewed account's, plus the administration entry.
    let menu = &html[html.find(r#"id="account-menu""#).unwrap()..html.find("</header>").unwrap()];
    assert!(menu.contains(r#"data-profile-index="1""#), "{menu}");
    assert!(!menu.contains(r#"data-profile-index="3""#), "{menu}");
    assert!(!menu.contains("Kind"), "{menu}");
    assert!(menu.contains("data-menu-admin"), "{menu}");

    let response = app
        .clone()
        .oneshot(a.post(&format!("{base}/3/pin-zuruecksetzen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let row: (bool, Option<String>, i32, bool) = sqlx::query_as(
        "SELECT pin_enabled, pin_hash, failed_pin_attempts, pin_locked_until IS NULL
           FROM public.profiles WHERE user_id = $1 AND profile_index = 3",
    )
    .bind(user)
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(row, (false, None, 0, true));
    assert_eq!(
        audit_actions(&state.db, admin).await,
        vec![("profile.pin_reset".to_owned(), format!("profile:{user}:3"))]
    );

    let response = app
        .oneshot(a.post(&format!("{base}/4/pin-zuruecksetzen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn overview_shows_profiles() {
    let Some((db_url, state)) = setup("overview_shows_profiles").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let (owner, _) = common::create_user(&db_url).await;
    let (adm, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, user, 2, "Lea").await;
    let owner_actor = Actor {
        user_id: owner,
        is_admin: false,
    };
    let admin = Actor {
        user_id: adm,
        is_admin: true,
    };
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &owner_actor,
        owner,
        NewSource {
            kind: SourceType::Plex,
            name: "Fremd-A".to_owned(),
            internal_url: None,
            public_url: "https://plex.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let access = db::create_access(
        &state.db,
        &common::SECRET_KEY,
        &owner_actor,
        source.id,
        "gast",
        &AccessCredential::Plex {
            token: "vergabe-geheim".to_owned(),
        },
    )
    .await
    .unwrap();
    db::submit_source(&state.db, "https://tivio.example", &owner_actor, source.id)
        .await
        .unwrap();
    db::accept_source(&state.db, "https://tivio.example", &admin, source.id)
        .await
        .unwrap();
    db::grant_access(&state.db, &admin, access, user)
        .await
        .unwrap();
    let app = app(state.clone());
    let html = body_text(app.oneshot(browser(user).get("/manage")).await.unwrap()).await;
    // Profile 1 placeholder plus profile 2.
    assert!(html.contains("Profil 1"), "{html}");
    assert!(html.contains("Lea"), "{html}");
    // Granted but in no profile: no source name, no credential.
    assert!(!html.contains("Fremd-A"), "{html}");
    assert!(!html.contains("vergabe-geheim"), "{html}");
    assert!(!html.to_lowercase().contains("nuvio"), "{html}");
    assert!(!html.contains(" style="), "inline styles would be blocked");
}

/// A profile that (again) uses profile 1's add-ons in the app does not see
/// its own managed add-on: overview and profile page warn about it, but only
/// when it has Tivio sources.
#[tokio::test]
async fn warns_when_profile_with_sources_uses_primary_addons() {
    let Some((db_url, state)) = setup("warns_when_profile_with_sources_uses_primary_addons").await
    else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, user, 2, "Lea").await;
    insert_profile(&state.db, user, 3, "Gast").await;
    let actor = Actor {
        user_id: user,
        is_admin: false,
    };
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        user,
        NewSource {
            kind: SourceType::Plex,
            name: "Wohnzimmer-Plex".to_owned(),
            internal_url: None,
            public_url: "https://plex.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    for index in [1, 2] {
        assign_plex(
            &state.db,
            &actor,
            source.id,
            ProfileRef {
                user_id: user,
                profile_index: index,
            },
        )
        .await;
    }
    let app = app(state.clone());
    let warning_de = "nutzt in der App die Add-ons von Profil 1";
    let get = |uri: &'static str, lang: &'static str| {
        let app = app.clone();
        let mut request = browser(user).get(uri);
        request
            .headers_mut()
            .insert(header::ACCEPT_LANGUAGE, lang.parse().unwrap());
        async move { body_text(app.oneshot(request).await.unwrap()).await }
    };

    // The assignment switched the profile to its own add-ons: no warning.
    for uri in ["/manage", "/manage/profile"] {
        let html = get(uri, "de").await;
        assert!(!html.contains(warning_de), "{uri}: {html}");
    }

    // The app switches profiles 2 (with sources) and 3 (without) back.
    sqlx::query(
        "UPDATE public.profiles SET uses_primary_addons = true
          WHERE user_id = $1 AND profile_index IN (2, 3)",
    )
    .bind(user)
    .execute(&state.db)
    .await
    .unwrap();
    for uri in ["/manage", "/manage/profile"] {
        let html = get(uri, "de").await;
        assert_eq!(html.matches(warning_de).count(), 1, "{uri}: {html}");
        assert!(
            html.contains(r#"data-primary-addons-warning="2""#),
            "{uri}: {html}"
        );
        assert!(
            !html.contains(r#"data-primary-addons-warning="3""#),
            "{uri}: {html}"
        );
        assert!(
            !html.contains(r#"data-primary-addons-warning="1""#),
            "{uri}: {html}"
        );
        let html = get(uri, "en").await;
        assert!(
            html.contains("uses the add-ons of profile 1 in the app"),
            "{uri}: {html}"
        );
    }
}

#[tokio::test]
async fn foreign_account_profile_route_404_for_non_admin() {
    let Some((db_url, state)) = setup("foreign_account_profile_route_404_for_non_admin").await
    else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let (other, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, other, 2, "Fremdes Profil").await;
    let app = app(state.clone());
    let b = browser(user);

    let base = format!("/manage/konten/{other}");
    for uri in [base.clone(), format!("{base}/profile")] {
        let response = app.clone().oneshot(b.get(&uri)).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        let html = body_text(response).await;
        assert!(!html.contains("Fremdes Profil"), "{html}");
    }
    // Even the own account is not reachable through the admin prefix.
    let response = app
        .clone()
        .oneshot(b.get(&format!("/manage/konten/{user}/profile")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    for (uri, fields) in [
        (
            format!("{base}/profile"),
            vec![("name", "X"), ("avatar_color", "#000000")],
        ),
        (
            format!("{base}/profile/2"),
            vec![("name", "Übernommen"), ("avatar_color", "#000000")],
        ),
        (format!("{base}/profile/2/pin-zuruecksetzen"), vec![]),
        (format!("{base}/profile/2/loeschen"), vec![]),
    ] {
        let response = app.clone().oneshot(b.post(&uri, &fields)).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(
        profile_rows(&state.db, other).await,
        vec![(2, "Fremdes Profil".to_owned(), "#1E88E5".to_owned(), false)]
    );
    // The own routes only ever address the own account.
    let response = app
        .clone()
        .oneshot(b.post("/manage/profile/2/loeschen", &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(profile_rows(&state.db, other).await.len(), 1);
    assert!(audit_actions(&state.db, user).await.is_empty());

    // An admin manages the other account through the prefix.
    let (admin, admin_email) = common::create_user(&db_url).await;
    db::bootstrap_admin(&state.db, &admin_email).await.unwrap();
    let a = browser(admin);
    let response = app
        .clone()
        .oneshot(a.get(&format!("{base}/profile")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Fremdes Profil"), "{html}");
    assert!(
        html.contains(&format!(r#"action="{base}/profile/2/loeschen""#)),
        "{html}"
    );
    let response = app.clone().oneshot(a.get(&base)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = app
        .clone()
        .oneshot(a.post(
            &format!("{base}/profile/2"),
            &[("name", "Umbenannt"), ("avatar_color", "#00ff00")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("{base}/profile"));
    assert_eq!(profile_rows(&state.db, other).await[0].1, "Umbenannt");
    assert_eq!(
        audit_actions(&state.db, admin).await,
        vec![("profile.update".to_owned(), format!("profile:{other}:2"))]
    );
    // Unknown or malformed account ids: 404 for admins too.
    for uri in [
        format!("/manage/konten/{}/profile", uuid::Uuid::new_v4()),
        "/manage/konten/kein-uuid/profile".to_owned(),
    ] {
        let response = app.clone().oneshot(a.get(&uri)).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn failed_audit_rolls_back_profile_change() {
    let Some((db_url, state)) = setup("failed_audit_rolls_back_profile_change").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, user, 3, "Bleibt").await;
    let admin = common::admin_pool(&db_url).await;
    let suffix = user.simple().to_string();
    let function = format!("tivio.test_fail_audit_{suffix}");
    let trigger = format!("test_fail_audit_{suffix}");
    sqlx::raw_sql(&format!(
        "CREATE FUNCTION {function}() RETURNS trigger LANGUAGE plpgsql AS
           $f$ BEGIN RAISE EXCEPTION 'audit kaputt'; END $f$;
         CREATE TRIGGER {trigger} BEFORE INSERT ON tivio.audit_log FOR EACH ROW
           WHEN (NEW.target LIKE 'profile:{user}:%') EXECUTE FUNCTION {function}();"
    ))
    .execute(&admin)
    .await
    .unwrap();

    let app = app(state.clone());
    let b = browser(user);
    let requests = [
        b.post(
            "/manage/profile",
            &[("name", "Neu"), ("avatar_color", "#123456")],
        ),
        b.post(
            "/manage/profile/3",
            &[("name", "Anders"), ("avatar_color", "#123456")],
        ),
        b.post("/manage/profile/3/loeschen", &[]),
    ];
    let mut statuses = Vec::new();
    for request in requests {
        statuses.push(app.clone().oneshot(request).await.unwrap().status());
    }

    sqlx::raw_sql(&format!(
        "DROP TRIGGER {trigger} ON tivio.audit_log; DROP FUNCTION {function}();"
    ))
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;

    assert_eq!(statuses, vec![StatusCode::INTERNAL_SERVER_ERROR; 3]);
    // No change without its audit entry.
    assert_eq!(
        profile_rows(&state.db, user).await,
        vec![(3, "Bleibt".to_owned(), "#1E88E5".to_owned(), false)]
    );
}

#[tokio::test]
async fn asset_links_carry_content_hash() {
    // Assets are cached as immutable: a changed stylesheet needs a new URL
    // even when the crate version stays the same.
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let html = body_text(
        app.oneshot(
            Request::get("/manage/anmelden")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    let version = web::asset_version();
    assert_eq!(version.len(), 12);
    for file in ["app.css", "htmx.min.js", "tivio-wordmark.svg"] {
        assert!(
            html.contains(&format!("/{file}?v={version}\"")),
            "{file}: {html}"
        );
    }
}

// ---------------------------------------------------------------------------
// Profile dialog like the Nuvio dashboard: avatar, shared setup, PIN.
// wiremock plays gateway; the owner writes through the dashboard's RPCs, the
// admin writes another account's profiles in the database.
// ---------------------------------------------------------------------------

use serde_json::Value;
use wiremock::matchers::{body_json, header as has_header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MAX: &str = "/storage/v1/object/public/avatars/avatar_linear_purple_v3.png";
const LIN: &str = "/storage/v1/object/public/avatars/avatar_linear_teal_v3.png";

struct GatewaySetup {
    db_url: String,
    app: Router,
    gateway: MockServer,
    state: tivio::AppState,
    user: UserId,
    b: Browser,
    token: String,
}

async fn setup_gateway(test: &str) -> Option<GatewaySetup> {
    let db_url = common::db_url(test)?;
    let gateway = MockServer::start().await;
    let mut config = common::config(&db_url, "http://127.0.0.1:9");
    config.gateway_url = gateway.uri();
    let state = tivio::AppState::new(config, common::pool(&db_url).await);
    let (user, _) = common::create_user(&db_url).await;
    let token = common::access_token(user, 3600);
    let session = SessionData::new(Tokens {
        access_token: token.clone(),
        refresh_token: "rt".to_owned(),
        expires_at: 0,
    });
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &session);
    let b = Browser {
        cookie: set_cookie.split(';').next().unwrap().to_owned(),
        csrf: session::csrf_token(&common::SECRET_KEY, &session.session_id),
    };
    Some(GatewaySetup {
        db_url,
        app: app(state.clone()),
        gateway,
        state,
        user,
        b,
        token,
    })
}

/// `get_avatar_catalog` as the baseline returns it (two of its entries and a
/// broken one); the catalog is public, so Tivio asks with the anon key.
async fn mount_catalog(gateway: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/get_avatar_catalog"))
        .and(has_header("apikey", "anon-key"))
        .and(has_header("authorization", "Bearer anon-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "avatar_linear_man_purple", "display_name": "Max",
             "storage_path": "avatar_linear_purple_v3.png", "category": "linear",
             "sort_order": 36, "is_active": true, "created_at": "2026-03-24T05:39:36Z",
             "bg_color": "#6B21A8"},
            {"id": "avatar_linear_woman_teal", "display_name": "Lin",
             "storage_path": "avatar_linear_teal_v3.png", "category": "linear",
             "sort_order": 35, "is_active": true, "created_at": "2026-03-24T05:39:36Z",
             "bg_color": "#008080"},
            {"id": "avatar_kaputt", "display_name": "Kaputt",
             "storage_path": "../../auth/v1/admin", "category": "linear",
             "sort_order": 99, "is_active": true, "created_at": "2026-03-24T05:39:36Z",
             "bg_color": "red"}
        ])))
        .mount(gateway)
        .await;
}

/// The body the Nuvio dashboard sends to `sync_patch_profile`.
#[allow(clippy::too_many_arguments)]
fn patch_body(
    index: i32,
    name: &str,
    color: &str,
    addons: Value,
    plugins: Value,
    url: Option<&str>,
    url_provided: bool,
    id: Option<&str>,
    id_provided: bool,
) -> Value {
    json!({
        "p_profile_id": index,
        "p_name": name,
        "p_avatar_color_hex": color,
        "p_uses_primary_addons": addons,
        "p_uses_primary_plugins": plugins,
        "p_avatar_url": url,
        "p_avatar_url_provided": url_provided,
        "p_avatar_id": id,
        "p_avatar_id_provided": id_provided,
        "p_profile_background_id": null,
        "p_profile_background_id_provided": false,
        "p_profile_background_url": null,
        "p_profile_background_url_provided": false
    })
}

impl GatewaySetup {
    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }

    /// Expects exactly one `name` call with `body`, as the signed-in user.
    async fn expect_rpc(&self, name: &str, body: Value, answer: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .and(has_header("apikey", "anon-key"))
            .and(has_header(
                "authorization",
                format!("Bearer {}", self.token).as_str(),
            ))
            .and(body_json(body))
            .respond_with(answer)
            .expect(1)
            .named(name)
            .mount(&self.gateway)
            .await;
    }

    /// Any call of `name` fails the test.
    async fn forbid_rpc(&self, name: &str) {
        Mock::given(method("POST"))
            .and(path(format!("/rest/v1/rpc/{name}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .named(format!("kein {name}"))
            .mount(&self.gateway)
            .await;
    }

    async fn html(&self, uri: &str) -> String {
        body_text(self.send(self.b.get(uri)).await).await
    }
}

/// The row `sync_patch_profile` answers with.
fn patched(index: i32, addons: bool) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!([{
        "profile_index": index, "name": "x", "avatar_color_hex": "#123456",
        "uses_primary_addons": addons, "uses_primary_plugins": false,
        "avatar_id": null, "avatar_url": null
    }]))
}

async fn avatar_columns(
    pool: &PgPool,
    user: UserId,
    index: i32,
) -> (Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT avatar_id, avatar_url FROM public.profiles WHERE user_id = $1 AND profile_index = $2",
    )
    .bind(user)
    .bind(index)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn catalog_avatar_is_saved_through_the_rpc_and_shown() {
    let Some(s) = setup_gateway("catalog_avatar_is_saved_through_the_rpc_and_shown").await else {
        return;
    };
    mount_catalog(&s.gateway).await;
    insert_profile(&s.state.db, s.user, 2, "Lea").await;

    // The dialog offers the catalog grouped by category, as images.
    let html = s.html("/manage/profile").await;
    assert!(html.contains(MAX), "{html}");
    assert!(html.contains(LIN), "{html}");
    assert!(
        html.contains(r#"value="id:avatar_linear_man_purple""#),
        "{html}"
    );
    assert!(html.contains("Linear"), "{html}");
    // A catalog entry with an unusable path is left out.
    assert!(!html.contains("auth/v1/admin"), "{html}");
    assert!(!html.contains("avatar_kaputt"), "{html}");

    s.expect_rpc(
        "sync_patch_profile",
        patch_body(
            2,
            "Lea",
            "#FF8800",
            json!(false),
            json!(true),
            None,
            true,
            Some("avatar_linear_man_purple"),
            true,
        ),
        patched(2, false),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/2",
            &[
                ("name", " Lea "),
                ("avatar_color", "#ff8800"),
                ("avatar", "id:avatar_linear_man_purple"),
                ("avatar_url", "https://ignoriert.example/x.png"),
                ("shared", "1"),
                ("uses_primary_plugins", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/profile");
    assert_eq!(
        audit_actions(&s.state.db, s.user).await,
        vec![("profile.update".to_owned(), format!("profile:{}:2", s.user))]
    );

    // An unknown catalog id never reaches the RPC.
    let response = s
        .send(s.b.post(
            "/manage/profile/2",
            &[
                ("name", "Lea"),
                ("avatar_color", "#ff8800"),
                ("avatar", "id:avatar_gibtsnicht"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // What the apps saved is shown on the cards and the overview.
    sqlx::query(
        "UPDATE public.profiles SET avatar_id = 'avatar_linear_man_purple' WHERE user_id = $1",
    )
    .bind(s.user)
    .execute(&s.state.db)
    .await
    .unwrap();
    for uri in ["/manage/profile", "/manage"] {
        let html = s.html(uri).await;
        assert!(
            html.contains(&format!(r#"<img src="{MAX}""#)),
            "{uri}: {html}"
        );
        assert!(
            !html.contains(" style="),
            "{uri}: inline styles would be blocked"
        );
    }
}

#[tokio::test]
async fn custom_avatar_url_must_be_https() {
    let Some(s) = setup_gateway("custom_avatar_url_must_be_https").await else {
        return;
    };
    mount_catalog(&s.gateway).await;
    insert_profile(&s.state.db, s.user, 2, "Lea").await;
    s.expect_rpc(
        "sync_patch_profile",
        patch_body(
            2,
            "Lea",
            "#123456",
            Value::Null,
            Value::Null,
            Some("https://bilder.example/lea.png"),
            true,
            None,
            false,
        ),
        patched(2, false),
    )
    .await;
    let long = format!("https://bilder.example/{}", "a".repeat(2048));
    for bad in [
        "http://bilder.example/lea.png",
        "javascript:alert(1)",
        "data:image/png;base64,AAAA",
        "//bilder.example/lea.png",
        "https://",
        "https://bilder.example/mit leerzeichen.png",
        "https://nutzer:pass@bilder.example/lea.png",
        "",
        long.as_str(),
    ] {
        let response = s
            .send(s.b.post(
                "/manage/profile/2",
                &[
                    ("name", "Lea"),
                    ("avatar_color", "#123456"),
                    ("avatar", "url"),
                    ("avatar_url", bad),
                ],
            ))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let html = body_text(response).await;
        assert!(html.contains("https://"), "{bad}: {html}");
    }
    let response = s
        .send(s.b.post(
            "/manage/profile/2",
            &[
                ("name", "Lea"),
                ("avatar_color", "#123456"),
                ("avatar", "url"),
                ("avatar_url", " https://bilder.example/lea.png "),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    // The page shows a stored custom URL as an image, escaped; Tivio itself
    // never fetches it (wiremock would see the request).
    sqlx::query(
        "UPDATE public.profiles SET avatar_url = $2 WHERE user_id = $1 AND profile_index = 2",
    )
    .bind(s.user)
    .bind(format!(
        "{}/eigen.png?a=1&b=\"2\"",
        s.gateway.uri().replace("http://", "https://")
    ))
    .execute(&s.state.db)
    .await
    .unwrap();
    let html = s.html("/manage/profile").await;
    assert!(html.contains("/eigen.png?a=1&#38;b=&#34;2&#34;"), "{html}");
    assert!(!html.contains("b=\"2\""), "{html}");
    assert!(html.contains(r#"referrerpolicy="no-referrer""#), "{html}");
    let requests = s.gateway.received_requests().await.unwrap();
    assert!(
        requests.iter().all(|r| !r.url.path().contains("eigen.png")),
        "Tivio fetched the custom avatar"
    );
}

#[tokio::test]
async fn initials_clear_avatar_id_and_url() {
    let Some(s) = setup_gateway("initials_clear_avatar_id_and_url").await else {
        return;
    };
    mount_catalog(&s.gateway).await;
    // Owner: profile 1 has no row yet; Tivio creates it (like the apps do)
    // before the RPC, which needs the row.
    s.expect_rpc(
        "sync_patch_profile",
        patch_body(
            1,
            "Papa",
            "#AABBCC",
            Value::Null,
            Value::Null,
            None,
            true,
            None,
            true,
        ),
        patched(1, false),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/1",
            &[
                ("name", "Papa"),
                ("avatar_color", "#aabbcc"),
                ("avatar", "initials"),
                // Profile 1 has no shared setup; the switches are ignored.
                ("shared", "1"),
                ("uses_primary_addons", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(profile_rows(&s.state.db, s.user).await.len(), 1);

    // Admin on another account: the same semantics in the database.
    let (other, _) = common::create_user(&s.db_url).await;
    insert_profile(&s.state.db, other, 2, "Kind").await;
    sqlx::query(
        "UPDATE public.profiles SET avatar_id = 'avatar_linear_man_purple' WHERE user_id = $1 AND profile_index = 2",
    )
    .bind(other)
    .execute(&s.state.db)
    .await
    .unwrap();
    let (admin, admin_email) = common::create_user(&s.db_url).await;
    db::bootstrap_admin(&s.state.db, &admin_email)
        .await
        .unwrap();
    let a = browser(admin);
    let base = format!("/manage/konten/{other}/profile");
    let post = |avatar: &'static str, url: &'static str| {
        a.post(
            &format!("{base}/2"),
            &[
                ("name", "Kind"),
                ("avatar_color", "#123456"),
                ("avatar", avatar),
                ("avatar_url", url),
            ],
        )
    };
    let response = s.send(post("url", "https://bilder.example/kind.png")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // A URL wins and clears the catalog id.
    assert_eq!(
        avatar_columns(&s.state.db, other, 2).await,
        (None, Some("https://bilder.example/kind.png".to_owned()))
    );
    let response = s.send(post("id:avatar_linear_woman_teal", "")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        avatar_columns(&s.state.db, other, 2).await,
        (Some("avatar_linear_woman_teal".to_owned()), None)
    );
    let html = body_text(s.send(a.get(&base)).await).await;
    assert!(html.contains(LIN), "{html}");
    let response = s.send(post("initials", "")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(avatar_columns(&s.state.db, other, 2).await, (None, None));
    // Admins are held to the catalog and to https as well.
    for (avatar, url) in [
        ("id:avatar_gibtsnicht", ""),
        ("url", "http://bilder.example/x.png"),
    ] {
        let response = s.send(post(avatar, url)).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{avatar}"
        );
    }
    // A form without the avatar field leaves the avatar alone.
    sqlx::query(
        "UPDATE public.profiles SET avatar_id = 'avatar_linear_man_purple' WHERE user_id = $1 AND profile_index = 2",
    )
    .bind(other)
    .execute(&s.state.db)
    .await
    .unwrap();
    let response = s
        .send(a.post(
            &format!("{base}/2"),
            &[("name", "Kind 2"), ("avatar_color", "#123456")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        avatar_columns(&s.state.db, other, 2).await,
        (Some("avatar_linear_man_purple".to_owned()), None)
    );
}

async fn shared_flags(pool: &PgPool, user: UserId, index: i32) -> (bool, bool) {
    sqlx::query_as(
        "SELECT uses_primary_addons, uses_primary_plugins FROM public.profiles
          WHERE user_id = $1 AND profile_index = $2",
    )
    .bind(user)
    .bind(index)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn managed_rows(pool: &PgPool, user: UserId, index: i32) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(user)
    .bind(index)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn plex_source(pool: &PgPool, actor: &Actor, owner: UserId) -> uuid::Uuid {
    db::create_source(
        pool,
        &common::SECRET_KEY,
        actor,
        owner,
        NewSource {
            kind: SourceType::Plex,
            name: "Wohnzimmer-Plex".to_owned(),
            internal_url: None,
            public_url: "https://plex.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
    .id
}

/// R19: switching "use the primary profile's add-ons" must leave the
/// managed add-on row of profiles 2–6 right: it stays while the switch is on
/// (the profile page warns), and is there again once the switch is off.
#[tokio::test]
async fn shared_setup_switches_keep_the_managed_addon_row() {
    let Some(s) = setup_gateway("shared_setup_switches_keep_the_managed_addon_row").await else {
        return;
    };
    mount_catalog(&s.gateway).await;
    let (other, _) = common::create_user(&s.db_url).await;
    insert_profile(&s.state.db, other, 2, "Lea").await;
    insert_profile(&s.state.db, other, 3, "Gast").await;
    let owner = Actor {
        user_id: other,
        is_admin: false,
    };
    let source = plex_source(&s.state.db, &owner, other).await;
    assign_plex(
        &s.state.db,
        &owner,
        source,
        ProfileRef {
            user_id: other,
            profile_index: 2,
        },
    )
    .await;
    let row = managed_rows(&s.state.db, other, 2).await;
    assert_eq!(row.len(), 1);

    let (admin, admin_email) = common::create_user(&s.db_url).await;
    db::bootstrap_admin(&s.state.db, &admin_email)
        .await
        .unwrap();
    let a = browser(admin);
    let base = format!("/manage/konten/{other}/profile");
    let save = |index: i32, addons: bool, plugins: bool| {
        let mut fields = vec![
            ("name", "Name"),
            ("avatar_color", "#123456"),
            ("shared", "1"),
        ];
        if addons {
            fields.push(("uses_primary_addons", "1"));
        }
        if plugins {
            fields.push(("uses_primary_plugins", "1"));
        }
        a.post(&format!("{base}/{index}"), &fields)
    };

    // On: the switch is stored, the managed row and its key stay as they
    // are (the app just does not read them now), the page warns.
    let response = s.send(save(2, true, true)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(shared_flags(&s.state.db, other, 2).await, (true, true));
    assert_eq!(managed_rows(&s.state.db, other, 2).await, row);
    let html = body_text(s.send(a.get(&base)).await).await;
    assert!(
        html.contains(r#"data-primary-addons-warning="2""#),
        "{html}"
    );

    // Off again: the same row is in place.
    let response = s.send(save(2, false, true)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(shared_flags(&s.state.db, other, 2).await, (false, true));
    assert_eq!(managed_rows(&s.state.db, other, 2).await, row);

    // Off while the row went missing: Tivio puts it back.
    sqlx::query("DELETE FROM public.addons WHERE user_id = $1 AND managed_by = 'tivio'")
        .bind(other)
        .execute(&s.state.db)
        .await
        .unwrap();
    let response = s.send(save(2, false, false)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(managed_rows(&s.state.db, other, 2).await.len(), 1);

    // A profile without sources gets no managed row either way.
    for on in [true, false] {
        let response = s.send(save(3, on, on)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(shared_flags(&s.state.db, other, 3).await, (on, on));
        assert!(managed_rows(&s.state.db, other, 3).await.is_empty());
    }

    // The owner's switches go through the RPC; when the answer says the
    // profile uses its own add-ons, Tivio checks its managed row.
    let me = Actor {
        user_id: s.user,
        is_admin: false,
    };
    insert_profile(&s.state.db, s.user, 2, "Lea").await;
    let source = plex_source(&s.state.db, &me, s.user).await;
    assign_plex(
        &s.state.db,
        &me,
        source,
        ProfileRef {
            user_id: s.user,
            profile_index: 2,
        },
    )
    .await;
    sqlx::query("DELETE FROM public.addons WHERE user_id = $1 AND managed_by = 'tivio'")
        .bind(s.user)
        .execute(&s.state.db)
        .await
        .unwrap();
    s.expect_rpc(
        "sync_patch_profile",
        patch_body(
            2,
            "Lea",
            "#123456",
            json!(true),
            json!(false),
            None,
            false,
            None,
            false,
        ),
        patched(2, true),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/2",
            &[
                ("name", "Lea"),
                ("avatar_color", "#123456"),
                ("shared", "1"),
                ("uses_primary_addons", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // Switched on: nothing is copied or rebuilt (that would undo the switch).
    assert!(managed_rows(&s.state.db, s.user, 2).await.is_empty());
    s.gateway.verify().await;
    s.gateway.reset().await;
    mount_catalog(&s.gateway).await;
    s.expect_rpc(
        "sync_patch_profile",
        patch_body(
            2,
            "Lea",
            "#123456",
            json!(false),
            json!(false),
            None,
            false,
            None,
            false,
        ),
        patched(2, false),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/2",
            &[
                ("name", "Lea"),
                ("avatar_color", "#123456"),
                ("shared", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(managed_rows(&s.state.db, s.user, 2).await.len(), 1);
}

#[tokio::test]
async fn owner_sets_changes_and_removes_pin_through_rpcs() {
    let Some(s) = setup_gateway("owner_sets_changes_and_removes_pin_through_rpcs").await else {
        return;
    };
    mount_catalog(&s.gateway).await;
    insert_profile(&s.state.db, s.user, 2, "Lea").await;

    let html = s.html("/manage/profile").await;
    assert!(html.contains(r#"action="/manage/profile/2/pin""#), "{html}");
    // The owner removes a PIN with the PIN or the account password, not
    // with the admin's reset.
    assert!(!html.contains("pin-zuruecksetzen"), "{html}");

    // Malformed input never reaches gateway.
    s.forbid_rpc("set_profile_pin").await;
    for (pin, confirm) in [
        ("12a4", "12a4"),
        ("123", "123"),
        ("12345", "12345"),
        ("1234", "4321"),
    ] {
        let response = s
            .send(s.b.post(
                "/manage/profile/2/pin",
                &[("pin", pin), ("pin_confirm", confirm)],
            ))
            .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{pin}/{confirm}"
        );
    }
    s.gateway.verify().await;
    s.gateway.reset().await;
    mount_catalog(&s.gateway).await;

    // Set (no PIN yet: no current PIN).
    s.expect_rpc(
        "set_profile_pin",
        json!({"p_profile_id": 2, "p_pin": "1234", "p_current_pin": null}),
        ResponseTemplate::new(204),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/2/pin",
            &[
                ("pin", "1234"),
                ("pin_confirm", "1234"),
                ("current_pin", ""),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/profile");

    // Change with the current PIN; a wrong one is refused by the RPC.
    s.expect_rpc(
        "set_profile_pin",
        json!({"p_profile_id": 2, "p_pin": "5678", "p_current_pin": "0000"}),
        ResponseTemplate::new(400).set_body_json(json!({
            "code": "P0001", "message": "Current PIN is required to change PIN"
        })),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/2/pin",
            &[
                ("pin", "5678"),
                ("pin_confirm", "5678"),
                ("current_pin", "0000"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("PIN wurde nicht"), "{html}");
    assert!(!html.contains("Current PIN is required"), "{html}");

    s.expect_rpc(
        "set_profile_pin",
        json!({"p_profile_id": 2, "p_pin": "5678", "p_current_pin": "1234"}),
        ResponseTemplate::new(204),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/2/pin",
            &[
                ("pin", "5678"),
                ("pin_confirm", "5678"),
                ("current_pin", "1234"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    // Remove with the PIN …
    s.expect_rpc(
        "clear_profile_pin",
        json!({"p_profile_id": 2, "p_current_pin": "5678"}),
        ResponseTemplate::new(204),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/2/pin-entfernen",
            &[("current_pin", "5678"), ("account_password", "")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // … or, PIN forgotten, with the account password.
    s.expect_rpc(
        "clear_profile_pin_with_account_password",
        json!({"p_account_password": "geheim pw", "p_profile_id": 2}),
        ResponseTemplate::new(204),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/2/pin-entfernen",
            &[("current_pin", ""), ("account_password", "geheim pw")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // Neither given: nothing to send.
    let response = s
        .send(s.b.post(
            "/manage/profile/2/pin-entfernen",
            &[("current_pin", ""), ("account_password", "")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Profile 1 without a row: Tivio creates it first, as for editing.
    s.expect_rpc(
        "set_profile_pin",
        json!({"p_profile_id": 1, "p_pin": "4321", "p_current_pin": null}),
        ResponseTemplate::new(204),
    )
    .await;
    let response = s
        .send(s.b.post(
            "/manage/profile/1/pin",
            &[("pin", "4321"), ("pin_confirm", "4321")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(
        profile_rows(&s.state.db, s.user)
            .await
            .iter()
            .any(|r| r.0 == 1)
    );

    // Missing profiles: 404 without a call.
    let response = s
        .send(s.b.post(
            "/manage/profile/5/pin",
            &[("pin", "1111"), ("pin_confirm", "1111")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let actions: Vec<String> = audit_actions(&s.state.db, s.user)
        .await
        .into_iter()
        .map(|(action, _)| action)
        .collect();
    assert_eq!(
        actions,
        vec![
            "profile.pin_set",
            "profile.pin_set",
            "profile.pin_clear",
            "profile.pin_clear",
            "profile.pin_set"
        ]
    );
    // No PIN or password ends up in the audit log.
    let details: Vec<String> =
        sqlx::query_scalar("SELECT details::text FROM tivio.audit_log WHERE actor_user_id = $1")
            .bind(s.user)
            .fetch_all(&s.state.db)
            .await
            .unwrap();
    for d in details {
        assert!(
            !d.contains("1234") && !d.contains("5678") && !d.contains("geheim"),
            "{d}"
        );
    }
}

#[tokio::test]
async fn admin_edits_avatar_and_switches_but_cannot_set_pin() {
    let Some(s) = setup_gateway("admin_edits_avatar_and_switches_but_cannot_set_pin").await else {
        return;
    };
    mount_catalog(&s.gateway).await;
    // The admin never calls a sync RPC for another account.
    for name in [
        "sync_patch_profile",
        "set_profile_pin",
        "clear_profile_pin",
        "clear_profile_pin_with_account_password",
    ] {
        s.forbid_rpc(name).await;
    }
    let (other, _) = common::create_user(&s.db_url).await;
    insert_profile(&s.state.db, other, 2, "Kind").await;
    sqlx::query("UPDATE public.profiles SET pin_enabled = true, pin_hash = 'x' WHERE user_id = $1")
        .bind(other)
        .execute(&s.state.db)
        .await
        .unwrap();
    let (admin, admin_email) = common::create_user(&s.db_url).await;
    db::bootstrap_admin(&s.state.db, &admin_email)
        .await
        .unwrap();
    let a = browser(admin);
    let base = format!("/manage/konten/{other}/profile");

    let html = body_text(s.send(a.get(&base)).await).await;
    assert!(
        html.contains(r#"value="id:avatar_linear_man_purple""#),
        "{html}"
    );
    assert!(html.contains(r#"name="uses_primary_addons""#), "{html}");
    assert!(
        html.contains(&format!(r#"action="{base}/2/pin-zuruecksetzen""#)),
        "{html}"
    );
    assert!(
        !html.contains(&format!(r#"action="{base}/2/pin""#)),
        "{html}"
    );
    assert!(!html.contains("pin-entfernen"), "{html}");

    for uri in [format!("{base}/2/pin"), format!("{base}/2/pin-entfernen")] {
        let response = s
            .send(a.post(
                &uri,
                &[
                    ("pin", "1234"),
                    ("pin_confirm", "1234"),
                    ("account_password", "x"),
                ],
            ))
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    let response = s
        .send(a.post(
            &format!("{base}/2"),
            &[
                ("name", "Kind"),
                ("avatar_color", "#123456"),
                ("avatar", "id:avatar_linear_man_purple"),
                ("shared", "1"),
                ("uses_primary_addons", "1"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        avatar_columns(&s.state.db, other, 2).await,
        (Some("avatar_linear_man_purple".to_owned()), None)
    );
    assert_eq!(shared_flags(&s.state.db, other, 2).await, (true, false));
    let response = s
        .send(a.post(&format!("{base}/2/pin-zuruecksetzen"), &[]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(!profile_rows(&s.state.db, other).await[0].3);
    let actions: Vec<String> = audit_actions(&s.state.db, admin)
        .await
        .into_iter()
        .map(|(action, _)| action)
        .collect();
    assert_eq!(actions, vec!["profile.update", "profile.pin_reset"]);

    // A non-admin reaches none of this for the other account.
    let response = s.send(s.b.get(&base)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = s
        .send(s.b.post(
            &format!("{base}/2"),
            &[
                ("name", "Weg"),
                ("avatar_color", "#000000"),
                ("avatar", "initials"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        avatar_columns(&s.state.db, other, 2).await,
        (Some("avatar_linear_man_purple".to_owned()), None)
    );
}

#[tokio::test]
async fn profile_dialog_posts_need_csrf() {
    let Some(s) = setup_gateway("profile_dialog_posts_need_csrf").await else {
        return;
    };
    for name in [
        "sync_patch_profile",
        "set_profile_pin",
        "clear_profile_pin",
        "clear_profile_pin_with_account_password",
    ] {
        s.forbid_rpc(name).await;
    }
    insert_profile(&s.state.db, s.user, 2, "Lea").await;
    let wrong = Browser {
        cookie: s.b.cookie.clone(),
        csrf: "falsch".to_owned(),
    };
    for (uri, fields) in [
        (
            "/manage/profile/2",
            vec![
                ("name", "X"),
                ("avatar_color", "#000000"),
                ("avatar", "initials"),
            ],
        ),
        (
            "/manage/profile/2/pin",
            vec![("pin", "1234"), ("pin_confirm", "1234")],
        ),
        (
            "/manage/profile/2/pin-entfernen",
            vec![("account_password", "pw")],
        ),
    ] {
        let response = s.send(wrong.post(uri, &fields)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{uri}");
    }
    assert_eq!(
        profile_rows(&s.state.db, s.user).await,
        vec![(2, "Lea".to_owned(), "#1E88E5".to_owned(), false)]
    );
}

/// The account menu shows the avatars the apps saved (from the database,
/// the signed-in account's own profiles only).
#[tokio::test]
async fn account_menu_shows_avatar_images() {
    let Some(s) = setup_gateway("account_menu_shows_avatar_images").await else {
        return;
    };
    mount_catalog(&s.gateway).await;
    insert_profile(&s.state.db, s.user, 1, "Anna").await;
    insert_profile(&s.state.db, s.user, 2, "Ben").await;
    insert_profile(&s.state.db, s.user, 3, "Gast").await;
    sqlx::query(
        "UPDATE public.profiles SET avatar_id = 'avatar_linear_man_purple',
                avatar_url = CASE WHEN profile_index = 2 THEN 'https://bilder.example/ben.png' END
          WHERE user_id = $1 AND profile_index IN (1, 2)",
    )
    .bind(s.user)
    .execute(&s.state.db)
    .await
    .unwrap();
    // Another account's profile never shows up.
    let (other, _) = common::create_user(&s.db_url).await;
    insert_profile(&s.state.db, other, 4, "Fremd").await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/sync_pull_profiles"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"profile_index": 1, "name": "Anna"},
            {"profile_index": 2, "name": "Ben"},
            {"profile_index": 3, "name": "Gast"}
        ])))
        .mount(&s.gateway)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/v1/plugins"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&s.gateway)
        .await;
    let html = s.html("/manage/plugins").await;
    let menu = &html[html.find(r#"id="account-menu""#).unwrap()..];
    let list = &menu[menu.find("account-menu-profiles").unwrap()..];
    let list = &list[..list.find("</ul>").unwrap()];
    assert!(list.contains(&format!(r#"<img src="{MAX}""#)), "{list}");
    // The custom URL wins over the catalog id, like in the apps.
    assert!(
        list.contains(r#"<img src="https://bilder.example/ben.png""#),
        "{list}"
    );
    assert_eq!(list.matches("<img src=").count(), 2, "{list}");
    assert_eq!(list.matches("data-profile-index=").count(), 3, "{list}");
    assert!(!html.contains("Fremd"), "{html}");
    // The pill shows the active profile (the main one without a choice).
    let button = &html[html.find("data-account-menu-button").unwrap()..];
    let button = &button[..button.find("</button>").unwrap()];
    assert!(button.contains(&format!(r#"<img src="{MAX}""#)), "{button}");
    assert!(button.contains(">Anna</span>"), "{button}");
}

/// Without a proxy in front (local mode) Tivio passes the public catalog
/// images through from the gateway, so they stay same-origin; nothing else.
#[tokio::test]
async fn catalog_images_are_served_locally() {
    let Some(s) = setup_gateway("catalog_images_are_served_locally").await else {
        return;
    };
    Mock::given(method("GET"))
        .and(path(MAX))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "image/png")
                .set_body_bytes(b"\x89PNG-bild".to_vec()),
        )
        .mount(&s.gateway)
        .await;
    Mock::given(method("GET"))
        .and(path("/storage/v1/object/public/avatars/boese.png"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "image/svg+xml")
                .set_body_string("<svg onload=alert(1)>"),
        )
        .mount(&s.gateway)
        .await;
    let get = |uri: &str| Request::get(uri).body(Body::empty()).unwrap();
    let response = s.send(get(MAX)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert!(
        response.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .starts_with("public")
    );
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&bytes[..], b"\x89PNG-bild");
    for uri in [
        "/storage/v1/object/public/avatars/boese.png",
        "/storage/v1/object/public/avatars/fehlt.png",
        "/storage/v1/object/public/avatars/..%2F..%2Frest%2Fv1%2Fprofiles",
        "/storage/v1/object/public/anderer/avatar_linear_purple_v3.png",
        "/storage/v1/object/sign/avatars/avatar_linear_purple_v3.png",
    ] {
        let response = s.send(get(uri)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
}

/// Catalog images are same-origin; custom avatars are https images of any
/// host. Nothing else (no http:, no wildcard) may load images.
#[tokio::test]
async fn csp_allows_https_images_only() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let response = app
        .oneshot(
            Request::get("/manage/anmelden")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap()
        .to_owned();
    let img = csp
        .split(';')
        .map(str::trim)
        .find(|d| d.starts_with("img-src"))
        .unwrap();
    assert_eq!(img, "img-src 'self' data: https:", "{csp}");
    assert!(csp.contains("default-src 'self'"), "{csp}");
}

/// The avatar radios of profile `index`'s edit dialog that are pre-checked.
fn checked_avatar_radios(html: &str, index: i16) -> Vec<String> {
    let start = html
        .find(&format!(r#"id="profile-edit-{index}""#))
        .expect("edit dialog");
    let dialog = &html[start..];
    let dialog = &dialog[..dialog.find("</form>").unwrap()];
    dialog
        .split("<input ")
        .skip(1)
        .map(|tag| tag.split('>').next().unwrap())
        .filter(|tag| tag.contains(r#"name="avatar""#) && tag.contains("checked"))
        .map(str::to_owned)
        .collect()
}

/// An `http` URL saved by the apps (the RPC allows it) is not shown and not
/// pre-selected: a rename saves without touching the stored avatar.
#[tokio::test]
async fn app_http_avatar_does_not_block_saving() {
    let Some(s) = setup_gateway("app_http_avatar_does_not_block_saving").await else {
        return;
    };
    mount_catalog(&s.gateway).await;
    let http_url = "http://bilder.example/aus-der-app.png";
    let store = |user: UserId| {
        let pool = s.state.db.clone();
        async move {
            sqlx::query(
                "UPDATE public.profiles SET avatar_url = $2, avatar_id = 'avatar_linear_man_purple'
                  WHERE user_id = $1 AND profile_index = 2",
            )
            .bind(user)
            .bind(http_url)
            .execute(&pool)
            .await
            .unwrap();
        }
    };

    // Owner: hint, nothing checked, the rename goes out without the avatar.
    insert_profile(&s.state.db, s.user, 2, "Lea").await;
    store(s.user).await;
    let html = s.html("/manage/profile").await;
    assert!(checked_avatar_radios(&html, 2).is_empty(), "{html}");
    assert!(html.contains(r#"data-avatar-unusable="2""#), "{html}");
    assert!(!html.contains(http_url), "{html}");
    s.expect_rpc(
        "sync_patch_profile",
        patch_body(
            2,
            "Lea neu",
            "#123456",
            Value::Null,
            Value::Null,
            None,
            false,
            None,
            false,
        ),
        patched(2, false),
    )
    .await;
    // What the browser sends: no `avatar` field, the empty URL field.
    let response = s
        .send(s.b.post(
            "/manage/profile/2",
            &[
                ("name", "Lea neu"),
                ("avatar_color", "#123456"),
                ("avatar_url", ""),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    // Admin on another account: the stored URL stays as it is.
    let (other, _) = common::create_user(&s.db_url).await;
    insert_profile(&s.state.db, other, 2, "Kind").await;
    store(other).await;
    let (admin, admin_email) = common::create_user(&s.db_url).await;
    db::bootstrap_admin(&s.state.db, &admin_email)
        .await
        .unwrap();
    let a = browser(admin);
    let base = format!("/manage/konten/{other}/profile");
    let html = body_text(s.send(a.get(&base)).await).await;
    assert!(checked_avatar_radios(&html, 2).is_empty(), "{html}");
    let response = s
        .send(a.post(
            &format!("{base}/2"),
            &[
                ("name", "Kind neu"),
                ("avatar_color", "#123456"),
                ("avatar_url", ""),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(profile_rows(&s.state.db, other).await[0].1, "Kind neu");
    assert_eq!(
        avatar_columns(&s.state.db, other, 2).await,
        (
            Some("avatar_linear_man_purple".to_owned()),
            Some(http_url.to_owned())
        )
    );

    // A shown avatar is still pre-selected.
    sqlx::query("UPDATE public.profiles SET avatar_url = NULL WHERE user_id = $1")
        .bind(other)
        .execute(&s.state.db)
        .await
        .unwrap();
    let html = body_text(s.send(a.get(&base)).await).await;
    let checked = checked_avatar_radios(&html, 2);
    assert_eq!(checked.len(), 1, "{html}");
    assert!(
        checked[0].contains("id:avatar_linear_man_purple"),
        "{checked:?}"
    );
    assert!(!html.contains("data-avatar-unusable"), "{html}");
}

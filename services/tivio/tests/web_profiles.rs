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
    let Some((db_url, state)) = setup("create_and_edit_validate_input").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);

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

    // Editing profile 1 without a row creates it.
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
    assert_eq!(
        rows,
        vec![(1, "Papa".to_owned(), "#AABBCC".to_owned(), false)]
    );
    // And again (update path).
    let response = app
        .clone()
        .oneshot(b.post(
            "/manage/profile/1",
            &[("name", "Papa 2"), ("avatar_color", "#000000")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(profile_rows(&state.db, user).await[0].1, "Papa 2");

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
    let actions = audit_actions(&state.db, user).await;
    assert_eq!(actions.len(), 2);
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
    let b = browser(user);

    let html = body_text(app.clone().oneshot(b.get("/manage/profile")).await.unwrap()).await;
    assert!(
        html.contains(r#"action="/manage/profile/3/pin-zuruecksetzen""#),
        "{html}"
    );

    let response = app
        .clone()
        .oneshot(b.post("/manage/profile/3/pin-zuruecksetzen", &[]))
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
        audit_actions(&state.db, user).await,
        vec![("profile.pin_reset".to_owned(), format!("profile:{user}:3"))]
    );

    let response = app
        .oneshot(b.post("/manage/profile/4/pin-zuruecksetzen", &[]))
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

mod common;

use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use tivio::db::{
    self, AccessCredential, AccessState, Actor, Error, NewSource, ProfileRef, SecretChange,
    SourceSecret, SourceStatus, SourceType, UpdateSource, UserId,
};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
const INSTANCE: db::Instance = db::Instance {
    key: &KEY,
    public_url: PUBLIC_URL,
};

fn actor(user_id: UserId) -> Actor {
    Actor::User(user_id)
}

fn profile(user_id: UserId, profile_index: i16) -> ProfileRef {
    ProfileRef {
        user_id,
        profile_index,
    }
}

fn jellyfin(secret: Option<&str>) -> NewSource {
    NewSource {
        kind: SourceType::Jellyfin,
        name: "Jellyfin Keller".to_owned(),
        internal_url: Some("http://192.168.3.28:8096".to_owned()),
        home_url: None,
        public_url: "https://jelly.example".to_owned(),
        config: json!({}),
        secret: secret.map(|admin_key| {
            SourceSecret::JellyfinAdmin {
                admin_key: admin_key.to_owned(),
            }
            .to_json()
        }),
    }
}

fn plex() -> NewSource {
    NewSource {
        kind: SourceType::Plex,
        name: "Plex".to_owned(),
        internal_url: None,
        home_url: None,
        public_url: "https://plex.example".to_owned(),
        config: json!({}),
        secret: None,
    }
}

fn jf_access(token: &str) -> AccessCredential {
    AccessCredential::Jellyfin {
        user_id: "jf-user".to_owned(),
        token: token.to_owned(),
    }
}

async fn setup(test: &str) -> Option<(String, PgPool)> {
    let url = common::db_url(test)?;
    common::only_tivio_off(&url).await;
    let pool = common::pool(&url).await;
    Some((url, pool))
}

async fn status(pool: &PgPool, id: uuid::Uuid) -> SourceStatus {
    sqlx::query_scalar("SELECT status FROM tivio.sources WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn granted_to(pool: &PgPool, access: uuid::Uuid) -> Option<UserId> {
    sqlx::query_scalar("SELECT granted_to FROM tivio.source_accesses WHERE id = $1")
        .bind(access)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Number of managed add-on rows of a profile.
async fn managed_rows(pool: &PgPool, p: ProfileRef) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn assigned_sources(pool: &PgPool, p: ProfileRef) -> Vec<uuid::Uuid> {
    db::assignments_for_profile(pool, &KEY, p)
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.source.id)
        .collect()
}

/// A Jellyfin source of `owner` that Root has accepted, with one access.
async fn accepted_source(pool: &PgPool, owner: UserId, label: &str) -> (db::Source, uuid::Uuid) {
    let o = actor(owner);
    let source = db::create_source(pool, &KEY, &o, Some(owner), jellyfin(None))
        .await
        .unwrap();
    let access = db::create_access(pool, &KEY, &o, source.id, label, &jf_access("tok"))
        .await
        .unwrap();
    db::submit_source(pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    db::accept_source(pool, PUBLIC_URL, &Actor::Root, source.id)
        .await
        .unwrap();
    (source, access)
}

macro_rules! assert_err {
    ($result:expr, $pattern:pat) => {
        match $result {
            Err($pattern) => {}
            other => panic!("unexpected result: {other:?}"),
        }
    };
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

#[tokio::test]
async fn owner_sees_own_source_other_gets_none() {
    let Some((url, pool)) = setup("owner_sees_own_source_other_gets_none").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin(None))
        .await
        .unwrap();
    assert_eq!(source.status, SourceStatus::Private);

    let own = db::get_source_for(&pool, &actor(a), source.id)
        .await
        .unwrap();
    assert_eq!(own.map(|s| s.id), Some(source.id));
    let foreign = db::get_source_for(&pool, &actor(b), source.id)
        .await
        .unwrap();
    assert!(foreign.is_none());
}

#[tokio::test]
async fn root_sees_all() {
    let Some((url, pool)) = setup("root_sees_all").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    // Root may also create sources for an account; they start accepted
    // (R8), so Root can set up and grant accesses at once.
    let source = db::create_source(&pool, &KEY, &Actor::Root, Some(a), jellyfin(Some("k")))
        .await
        .unwrap();
    assert_eq!(source.owner_user_id, Some(a));
    assert_eq!(source.status, SourceStatus::Accepted);
    let seen = db::get_source_for(&pool, &Actor::Root, source.id)
        .await
        .unwrap();
    assert_eq!(seen.map(|s| s.owner_user_id), Some(Some(a)));
    assert!(
        db::source_secret(&pool, &KEY, &Actor::Root, source.id)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn root_source_starts_accepted() {
    let Some((url, pool)) = setup("root_source_starts_accepted").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, &Actor::Root, None, jellyfin(None))
        .await
        .unwrap();
    assert_eq!(source.owner_user_id, None);
    assert_eq!(source.status, SourceStatus::Accepted);
    // Only Root owns sources without an account; an account may not create
    // one (nor one for another account).
    assert_err!(
        db::create_source(&pool, &KEY, &actor(a), None, plex()).await,
        Error::Forbidden
    );
    // Root's sources are Root's alone: no account sees or manages them.
    assert!(
        db::get_source_for(&pool, &actor(a), source.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_err!(
        db::source_secret(&pool, &KEY, &actor(a), source.id).await,
        Error::NotFound
    );

    // A source of Root stays accepted: no submit, withdraw or reject.
    let me = Actor::Root;
    assert_err!(
        db::withdraw_source(&pool, PUBLIC_URL, &me, source.id).await,
        Error::Invalid(_)
    );
    assert_err!(
        db::submit_source(&pool, PUBLIC_URL, &me, source.id).await,
        Error::Invalid(_)
    );
    assert_err!(
        db::reject_source(&pool, PUBLIC_URL, &Actor::Root, source.id).await,
        Error::Invalid(_)
    );
    assert_eq!(status(&pool, source.id).await, SourceStatus::Accepted);
}

#[tokio::test]
async fn status_transitions() {
    let Some((url, pool)) = setup("status_transitions").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (o, x, other) = (actor(a), Actor::Root, actor(b));
    let id = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap()
        .id;
    let db = &pool;

    // private: only submit.
    assert_err!(
        db::withdraw_source(db, PUBLIC_URL, &o, id).await,
        Error::Invalid(_)
    );
    assert_err!(
        db::accept_source(db, PUBLIC_URL, &x, id).await,
        Error::Invalid(_)
    );
    assert_err!(
        db::reject_source(db, PUBLIC_URL, &x, id).await,
        Error::Invalid(_)
    );
    // Only the owner submits; other accounts do not even see the source.
    assert_err!(
        db::submit_source(db, PUBLIC_URL, &other, id).await,
        Error::NotFound
    );
    assert_err!(
        db::submit_source(db, PUBLIC_URL, &x, id).await,
        Error::Forbidden
    );
    db::submit_source(db, PUBLIC_URL, &o, id).await.unwrap();
    assert_eq!(status(db, id).await, SourceStatus::Submitted);

    // submitted: accept/reject by the admin, withdraw by the owner.
    assert_err!(
        db::submit_source(db, PUBLIC_URL, &o, id).await,
        Error::Invalid(_)
    );
    assert_err!(
        db::accept_source(db, PUBLIC_URL, &o, id).await,
        Error::Forbidden
    );
    assert_err!(
        db::reject_source(db, PUBLIC_URL, &o, id).await,
        Error::Forbidden
    );
    assert_err!(
        db::accept_source(db, PUBLIC_URL, &other, id).await,
        Error::NotFound
    );
    assert_err!(
        db::withdraw_source(db, PUBLIC_URL, &x, id).await,
        Error::Forbidden
    );
    db::withdraw_source(db, PUBLIC_URL, &o, id).await.unwrap();
    assert_eq!(status(db, id).await, SourceStatus::Private);
    db::submit_source(db, PUBLIC_URL, &o, id).await.unwrap();
    db::reject_source(db, PUBLIC_URL, &x, id).await.unwrap();
    assert_eq!(status(db, id).await, SourceStatus::Rejected);

    // rejected: only submit again.
    assert_err!(
        db::withdraw_source(db, PUBLIC_URL, &o, id).await,
        Error::Invalid(_)
    );
    assert_err!(
        db::accept_source(db, PUBLIC_URL, &x, id).await,
        Error::Invalid(_)
    );
    assert_err!(
        db::reject_source(db, PUBLIC_URL, &x, id).await,
        Error::Invalid(_)
    );
    db::submit_source(db, PUBLIC_URL, &o, id).await.unwrap();
    db::accept_source(db, PUBLIC_URL, &x, id).await.unwrap();
    assert_eq!(status(db, id).await, SourceStatus::Accepted);

    // accepted: withdraw by the owner, reject by the admin.
    assert_err!(
        db::submit_source(db, PUBLIC_URL, &o, id).await,
        Error::Invalid(_)
    );
    assert_err!(
        db::accept_source(db, PUBLIC_URL, &x, id).await,
        Error::Invalid(_)
    );
    db::reject_source(db, PUBLIC_URL, &x, id).await.unwrap();
    assert_eq!(status(db, id).await, SourceStatus::Rejected);
    db::submit_source(db, PUBLIC_URL, &o, id).await.unwrap();
    db::accept_source(db, PUBLIC_URL, &x, id).await.unwrap();
    db::withdraw_source(db, PUBLIC_URL, &o, id).await.unwrap();
    assert_eq!(status(db, id).await, SourceStatus::Private);

    assert_err!(
        db::submit_source(db, PUBLIC_URL, &o, uuid::Uuid::new_v4()).await,
        Error::NotFound
    );
}

#[tokio::test]
async fn submitted_sources_only_for_admins() {
    let Some((url, pool)) = setup("submitted_sources_only_for_admins").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let o = actor(a);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    db::create_access(&pool, &KEY, &o, source.id, "gast1", &jf_access("t1"))
        .await
        .unwrap();
    db::create_access(&pool, &KEY, &o, source.id, "gast2", &jf_access("t2"))
        .await
        .unwrap();
    let listed = |list: &[db::SubmittedSource]| list.iter().any(|s| s.source.id == source.id);

    let before = db::submitted_sources(&pool, &Actor::Root).await.unwrap();
    assert!(!listed(&before));
    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    let after = db::submitted_sources(&pool, &Actor::Root).await.unwrap();
    let entry = after.iter().find(|s| s.source.id == source.id).unwrap();
    assert_eq!(entry.accesses, 2);
    assert!(entry.owner.contains("@tivio.test"), "{}", entry.owner);
    assert_err!(db::submitted_sources(&pool, &o).await, Error::Forbidden);
}

// ---------------------------------------------------------------------------
// Accesses
// ---------------------------------------------------------------------------

#[tokio::test]
async fn access_label_unique_per_source() {
    let Some((url, pool)) = setup("access_label_unique_per_source").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let o = actor(a);
    let first = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let second = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    db::create_access(&pool, &KEY, &o, first.id, "gast2", &jf_access("t"))
        .await
        .unwrap();
    assert_err!(
        db::create_access(&pool, &KEY, &o, first.id, " gast2 ", &jf_access("u")).await,
        Error::Invalid(_)
    );
    db::create_access(&pool, &KEY, &o, second.id, "gast2", &jf_access("t"))
        .await
        .unwrap();
    assert_err!(
        db::create_access(&pool, &KEY, &o, first.id, "  ", &jf_access("t")).await,
        Error::Invalid(_)
    );
    // The credential must match the source type.
    assert_err!(
        db::create_access(
            &pool,
            &KEY,
            &o,
            first.id,
            "plex",
            &AccessCredential::Plex {
                token: "t".to_owned()
            }
        )
        .await,
        Error::Invalid(_)
    );
}

#[tokio::test]
async fn who_may_create_accesses() {
    let Some((url, pool)) = setup("who_may_create_accesses").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let o = actor(a);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    assert_err!(
        db::create_access(&pool, &KEY, &actor(b), source.id, "x", &jf_access("t")).await,
        Error::NotFound
    );
    // The admin creates accesses only at accepted sources.
    assert_err!(
        db::create_access(&pool, &KEY, &Actor::Root, source.id, "x", &jf_access("t")).await,
        Error::Forbidden
    );
    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    assert_err!(
        db::create_access(&pool, &KEY, &Actor::Root, source.id, "x", &jf_access("t")).await,
        Error::Forbidden
    );
    db::accept_source(&pool, PUBLIC_URL, &Actor::Root, source.id)
        .await
        .unwrap();
    db::create_access(&pool, &KEY, &Actor::Root, source.id, "x", &jf_access("t"))
        .await
        .unwrap();
}

#[tokio::test]
async fn admin_may_not_delete_access_of_submitted_source() {
    let Some((url, pool)) = setup("admin_may_not_delete_access_of_submitted_source").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let o = actor(a);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let access = db::create_access(&pool, &KEY, &o, source.id, "gast", &jf_access("t"))
        .await
        .unwrap();
    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    assert_err!(
        db::delete_access(&pool, PUBLIC_URL, &Actor::Root, access).await,
        Error::Forbidden
    );
    db::accept_source(&pool, PUBLIC_URL, &Actor::Root, source.id)
        .await
        .unwrap();
    assert_err!(
        db::delete_access(&pool, PUBLIC_URL, &Actor::Root, access).await,
        Error::Forbidden
    );
    assert_err!(
        db::delete_access(&pool, PUBLIC_URL, &actor(b), access).await,
        Error::NotFound
    );
    db::delete_access(&pool, PUBLIC_URL, &o, access)
        .await
        .unwrap();
    assert_err!(
        db::delete_access(&pool, PUBLIC_URL, &o, access).await,
        Error::NotFound
    );
}

#[tokio::test]
async fn admin_deletes_foreign_sources_only_while_private_or_rejected() {
    let Some((url, pool)) =
        setup("admin_deletes_foreign_sources_only_while_private_or_rejected").await
    else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let o = actor(a);
    let private = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let submitted = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let accepted = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let rejected = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    for id in [submitted.id, accepted.id, rejected.id] {
        db::submit_source(&pool, PUBLIC_URL, &o, id).await.unwrap();
    }
    db::accept_source(&pool, PUBLIC_URL, &Actor::Root, accepted.id)
        .await
        .unwrap();
    db::reject_source(&pool, PUBLIC_URL, &Actor::Root, rejected.id)
        .await
        .unwrap();
    // Submitted and accepted: the owner's alone.
    for id in [submitted.id, accepted.id] {
        assert_err!(
            db::delete_source(&pool, PUBLIC_URL, &Actor::Root, id).await,
            Error::Forbidden
        );
    }
    // Private and rejected: the admin may.
    for id in [private.id, rejected.id] {
        db::delete_source(&pool, PUBLIC_URL, &Actor::Root, id)
            .await
            .unwrap();
    }
    // The owner deletes at any status.
    for id in [submitted.id, accepted.id] {
        db::delete_source(&pool, PUBLIC_URL, &o, id).await.unwrap();
    }
    // Root's own accepted source: its own to delete.
    let own = db::create_source(&pool, &KEY, &Actor::Root, None, jellyfin(None))
        .await
        .unwrap();
    db::delete_source(&pool, PUBLIC_URL, &Actor::Root, own.id)
        .await
        .unwrap();
}

#[tokio::test]
async fn list_accesses_shows_state_without_recipient() {
    let Some((url, pool)) = setup("list_accesses_shows_state_without_recipient").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (c, _) = common::create_user(&url).await;
    let o = actor(a);
    let (source, given) = accepted_source(&pool, a, "gast").await;
    let mine = db::create_access(&pool, &KEY, &o, source.id, "selbst", &jf_access("m"))
        .await
        .unwrap();
    let free = db::create_access(&pool, &KEY, &o, source.id, "frei", &jf_access("f"))
        .await
        .unwrap();
    let to_c = db::create_access(&pool, &KEY, &o, source.id, "admin", &jf_access("x"))
        .await
        .unwrap();
    db::grant_access(&pool, &Actor::Root, given, b)
        .await
        .unwrap();
    db::grant_access(&pool, &o, mine, a).await.unwrap();
    db::grant_access(&pool, &Actor::Root, to_c, c)
        .await
        .unwrap();

    let owner_view = db::list_accesses(&pool, &o, source.id).await.unwrap();
    let state = |list: &[db::AccessView], id| {
        let v = list.iter().find(|v| v.id == id).unwrap();
        (v.state, v.granted_to)
    };
    assert_eq!(state(&owner_view, given), (AccessState::Distributed, None));
    assert_eq!(state(&owner_view, mine), (AccessState::Mine, None));
    assert_eq!(state(&owner_view, free), (AccessState::Free, None));
    assert_eq!(state(&owner_view, to_c), (AccessState::Distributed, None));
    let labels: Vec<&str> = owner_view.iter().map(|v| v.label.as_str()).collect();
    assert_eq!(labels, ["admin", "frei", "gast", "selbst"]);

    let admin_view = db::list_accesses(&pool, &Actor::Root, source.id)
        .await
        .unwrap();
    assert_eq!(
        state(&admin_view, given),
        (AccessState::Distributed, Some(b))
    );
    // Root holds no access itself: every grant is a distribution.
    assert_eq!(
        state(&admin_view, to_c),
        (AccessState::Distributed, Some(c))
    );
    assert_eq!(
        state(&admin_view, mine),
        (AccessState::Distributed, Some(a))
    );

    assert_err!(
        db::list_accesses(&pool, &actor(b), source.id).await,
        Error::NotFound
    );
}

#[tokio::test]
async fn update_access_credential_reaches_every_profile() {
    let Some((url, pool)) = setup("update_access_credential_reaches_every_profile").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let o = actor(a);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let access = db::create_access(&pool, &KEY, &o, source.id, "familie", &jf_access("alt"))
        .await
        .unwrap();
    db::grant_access(&pool, &o, access, a).await.unwrap();
    // One access serves several profiles of the same account.
    for i in [1, 3] {
        db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, i), access)
            .await
            .unwrap();
    }
    db::update_access_credential(&pool, &KEY, &o, access, &jf_access("neu"))
        .await
        .unwrap();
    for i in [1, 3] {
        let assigned = db::assignments_for_profile(&pool, &KEY, profile(a, i))
            .await
            .unwrap();
        assert_eq!(assigned.len(), 1);
        assert_eq!(assigned[0].access_id, access);
        assert_eq!(
            AccessCredential::parse(SourceType::Jellyfin, &assigned[0].credential.0).unwrap(),
            jf_access("neu")
        );
    }
    assert_err!(
        db::update_access_credential(&pool, &KEY, &actor(b), access, &jf_access("x")).await,
        Error::NotFound
    );
    // Stored encrypted.
    let raw: Vec<u8> =
        sqlx::query_scalar("SELECT credential_enc FROM tivio.source_accesses WHERE id = $1")
            .bind(access)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("neu"));
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

#[tokio::test]
async fn foreign_grant_needs_accepted_source_and_admin() {
    let Some((url, pool)) = setup("foreign_grant_needs_accepted_source_and_admin").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (o, x) = (actor(a), Actor::Root);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let access = db::create_access(&pool, &KEY, &o, source.id, "gast", &jf_access("t"))
        .await
        .unwrap();

    // The owner grants only to itself, in any status.
    assert_err!(
        db::grant_access(&pool, &o, access, b).await,
        Error::Forbidden
    );
    assert_err!(
        db::grant_access(&pool, &actor(b), access, b).await,
        Error::NotFound
    );
    // Not before the source is accepted, not even by the admin.
    assert_err!(
        db::grant_access(&pool, &x, access, b).await,
        Error::Forbidden
    );
    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    assert_err!(
        db::grant_access(&pool, &x, access, b).await,
        Error::Forbidden
    );
    db::accept_source(&pool, PUBLIC_URL, &x, source.id)
        .await
        .unwrap();
    assert_err!(
        db::grant_access(&pool, &o, access, b).await,
        Error::Forbidden
    );
    db::grant_access(&pool, &x, access, b).await.unwrap();
    assert_eq!(granted_to(&pool, access).await, Some(b));

    // A second, private source: the owner uses it itself.
    let private = db::create_source(&pool, &KEY, &o, Some(a), plex())
        .await
        .unwrap();
    let own = db::create_access(
        &pool,
        &KEY,
        &o,
        private.id,
        "ich",
        &AccessCredential::Plex {
            token: "p".to_owned(),
        },
    )
    .await
    .unwrap();
    db::grant_access(&pool, &o, own, a).await.unwrap();
    assert_eq!(granted_to(&pool, own).await, Some(a));
}

#[tokio::test]
async fn double_grant_is_rejected() {
    let Some((url, pool)) = setup("double_grant_is_rejected").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (c, _) = common::create_user(&url).await;
    let x = Actor::Root;
    let (_, access) = accepted_source(&pool, a, "gast2").await;
    db::grant_access(&pool, &x, access, c).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(c), profile(c, 1), access)
        .await
        .unwrap();

    assert_err!(
        db::grant_access(&pool, &x, access, b).await,
        Error::AlreadyGranted
    );
    assert_err!(
        db::grant_access(&pool, &actor(a), access, a).await,
        Error::AlreadyGranted
    );
    assert_eq!(granted_to(&pool, access).await, Some(c));
    assert_eq!(assigned_sources(&pool, profile(c, 1)).await.len(), 1);
    // Granting to the same account again changes nothing.
    db::grant_access(&pool, &x, access, c).await.unwrap();
    assert_eq!(assigned_sources(&pool, profile(c, 1)).await.len(), 1);
}

#[tokio::test]
async fn revoke_grant_removes_assignments_and_addon_row() {
    let Some((url, pool)) = setup("revoke_grant_removes_assignments_and_addon_row").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let x = Actor::Root;
    let (_, access) = accepted_source(&pool, a, "gast").await;
    db::grant_access(&pool, &x, access, b).await.unwrap();
    // The admin assigns for the account (centrally managed).
    db::assign_profile(&pool, PUBLIC_URL, &x, profile(b, 2), access)
        .await
        .unwrap();
    assert_eq!(managed_rows(&pool, profile(b, 2)).await, 1);

    // The owner cannot see or take back the grant to another account.
    assert_err!(
        db::revoke_grant(&pool, PUBLIC_URL, &actor(a), access).await,
        Error::Forbidden
    );
    assert_err!(
        db::revoke_grant(&pool, PUBLIC_URL, &actor(b), access).await,
        Error::NotFound
    );
    let affected = db::revoke_grant(&pool, PUBLIC_URL, &x, access)
        .await
        .unwrap();
    assert_eq!(affected, vec![profile(b, 2)]);
    assert_eq!(granted_to(&pool, access).await, None);
    assert!(assigned_sources(&pool, profile(b, 2)).await.is_empty());
    assert_eq!(managed_rows(&pool, profile(b, 2)).await, 0);
    assert_err!(
        db::revoke_grant(&pool, PUBLIC_URL, &x, access).await,
        Error::NotFound
    );

    // The owner takes back its own grant.
    db::grant_access(&pool, &actor(a), access, a).await.unwrap();
    db::revoke_grant(&pool, PUBLIC_URL, &actor(a), access)
        .await
        .unwrap();
    assert_eq!(granted_to(&pool, access).await, None);
}

// ---------------------------------------------------------------------------
// Profile assignments
// ---------------------------------------------------------------------------

#[tokio::test]
async fn assign_with_foreign_access_is_rejected() {
    let Some((url, pool)) = setup("assign_with_foreign_access_is_rejected").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (c, _) = common::create_user(&url).await;
    let x = Actor::Root;
    let (source, of_c) = accepted_source(&pool, a, "c").await;
    let of_b = db::create_access(&pool, &KEY, &actor(a), source.id, "b", &jf_access("b"))
        .await
        .unwrap();
    let free = db::create_access(&pool, &KEY, &actor(a), source.id, "frei", &jf_access("f"))
        .await
        .unwrap();
    db::grant_access(&pool, &x, of_c, c).await.unwrap();
    db::grant_access(&pool, &x, of_b, b).await.unwrap();

    // B tries C's access (a forged form): no trace of it.
    assert_err!(
        db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), of_c).await,
        Error::NotFound
    );
    // Not even the admin may connect them.
    assert_err!(
        db::assign_profile(&pool, PUBLIC_URL, &x, profile(b, 1), of_c).await,
        Error::Forbidden
    );
    // A free access does not reach any profile, the owner's included.
    assert_err!(
        db::assign_profile(&pool, PUBLIC_URL, &x, profile(b, 1), free).await,
        Error::Forbidden
    );
    assert_err!(
        db::assign_profile(&pool, PUBLIC_URL, &actor(a), profile(a, 1), free).await,
        Error::Forbidden
    );
    // C may not use its access in B's profile.
    assert_err!(
        db::assign_profile(&pool, PUBLIC_URL, &actor(c), profile(b, 1), of_c).await,
        Error::NotFound
    );
    assert!(assigned_sources(&pool, profile(b, 1)).await.is_empty());
    assert_eq!(managed_rows(&pool, profile(b, 1)).await, 0);

    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), of_b)
        .await
        .unwrap();
    assert_eq!(
        assigned_sources(&pool, profile(b, 1)).await,
        vec![source.id]
    );
    assert_err!(
        db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 7), of_b).await,
        Error::Invalid(_)
    );

    // The data rule holds without the function as well.
    let forged = sqlx::query(
        "UPDATE tivio.profile_sources SET access_id = $1
          WHERE source_id = $2 AND user_id = $3 AND profile_index = 1",
    )
    .bind(of_c)
    .bind(source.id)
    .bind(b)
    .execute(&pool)
    .await;
    assert!(forged.is_err(), "the database accepted a foreign access");
}

#[tokio::test]
async fn one_access_per_profile_and_source() {
    let Some((url, pool)) = setup("one_access_per_profile_and_source").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let o = actor(a);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let first = db::create_access(&pool, &KEY, &o, source.id, "eins", &jf_access("1"))
        .await
        .unwrap();
    let second = db::create_access(&pool, &KEY, &o, source.id, "zwei", &jf_access("2"))
        .await
        .unwrap();
    db::grant_access(&pool, &o, first, a).await.unwrap();
    db::grant_access(&pool, &o, second, a).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 2), first)
        .await
        .unwrap();
    // Assigning another access of the same source replaces the first.
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 2), second)
        .await
        .unwrap();
    let assigned = db::assignments_for_profile(&pool, &KEY, profile(a, 2))
        .await
        .unwrap();
    assert_eq!(assigned.len(), 1);
    assert_eq!(assigned[0].access_id, second);

    db::unassign_profile(&pool, PUBLIC_URL, &o, profile(a, 2), source.id)
        .await
        .unwrap();
    assert!(assigned_sources(&pool, profile(a, 2)).await.is_empty());
    assert_err!(
        db::unassign_profile(&pool, PUBLIC_URL, &o, profile(a, 2), source.id).await,
        Error::NotFound
    );
}

#[tokio::test]
async fn unassign_only_by_account_or_admin() {
    let Some((url, pool)) = setup("unassign_only_by_account_or_admin").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let x = Actor::Root;
    let (source, access) = accepted_source(&pool, a, "gast").await;
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), access)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 2), access)
        .await
        .unwrap();
    // The source's owner no longer reaches into other accounts' profiles.
    assert_err!(
        db::unassign_profile(&pool, PUBLIC_URL, &actor(a), profile(b, 1), source.id).await,
        Error::NotFound
    );
    db::unassign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), source.id)
        .await
        .unwrap();
    db::unassign_profile(&pool, PUBLIC_URL, &x, profile(b, 2), source.id)
        .await
        .unwrap();
    assert_eq!(managed_rows(&pool, profile(b, 2)).await, 0);
}

// ---------------------------------------------------------------------------
// Status changes and deletion
// ---------------------------------------------------------------------------

#[tokio::test]
async fn withdraw_and_resubmit_does_not_revive_grants() {
    let Some((url, pool)) = setup("withdraw_and_resubmit_does_not_revive_grants").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (o, x) = (actor(a), Actor::Root);
    let (source, access) = accepted_source(&pool, a, "gast").await;
    let own = db::create_access(&pool, &KEY, &o, source.id, "selbst", &jf_access("s"))
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::grant_access(&pool, &o, own, a).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), access)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 1), own)
        .await
        .unwrap();
    assert_eq!(managed_rows(&pool, profile(b, 1)).await, 1);

    let affected = db::withdraw_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    assert_eq!(affected, vec![profile(b, 1)]);
    assert_eq!(granted_to(&pool, access).await, None);
    assert!(assigned_sources(&pool, profile(b, 1)).await.is_empty());
    assert_eq!(managed_rows(&pool, profile(b, 1)).await, 0);
    assert!(
        db::sources_for_account(&pool, &actor(b), b)
            .await
            .unwrap()
            .granted
            .is_empty()
    );
    // The owner keeps using its source.
    assert_eq!(granted_to(&pool, own).await, Some(a));
    assert_eq!(
        assigned_sources(&pool, profile(a, 1)).await,
        vec![source.id]
    );

    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    db::accept_source(&pool, PUBLIC_URL, &x, source.id)
        .await
        .unwrap();
    assert_eq!(granted_to(&pool, access).await, None);
    assert!(assigned_sources(&pool, profile(b, 1)).await.is_empty());
    assert_eq!(managed_rows(&pool, profile(b, 1)).await, 0);
    let states: Vec<AccessState> = db::list_accesses(&pool, &o, source.id)
        .await
        .unwrap()
        .into_iter()
        .map(|v| v.state)
        .collect();
    assert_eq!(states, [AccessState::Free, AccessState::Mine]);
}

#[tokio::test]
async fn owner_grants_survive_reject() {
    let Some((url, pool)) = setup("owner_grants_survive_reject").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (o, x) = (actor(a), Actor::Root);
    let (source, access) = accepted_source(&pool, a, "gast").await;
    let own = db::create_access(&pool, &KEY, &o, source.id, "selbst", &jf_access("s"))
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    // The admin may also grant to the owner.
    db::grant_access(&pool, &x, own, a).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 3), access)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 3), own)
        .await
        .unwrap();

    let affected = db::reject_source(&pool, PUBLIC_URL, &x, source.id)
        .await
        .unwrap();
    assert_eq!(affected, vec![profile(b, 3)]);
    assert_eq!(granted_to(&pool, access).await, None);
    assert_eq!(granted_to(&pool, own).await, Some(a));
    assert!(assigned_sources(&pool, profile(b, 3)).await.is_empty());
    assert_eq!(
        assigned_sources(&pool, profile(a, 3)).await,
        vec![source.id]
    );
    assert_eq!(managed_rows(&pool, profile(a, 3)).await, 1);

    // The owner keeps its grants and may still grant to itself.
    db::grant_access(&pool, &o, access, a).await.unwrap();
    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    db::withdraw_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    assert_eq!(granted_to(&pool, access).await, Some(a));
    assert_eq!(
        assigned_sources(&pool, profile(a, 3)).await,
        vec![source.id]
    );
}

#[tokio::test]
async fn deleting_granted_access_removes_assignments_and_addon_rows() {
    let Some((url, pool)) =
        setup("deleting_granted_access_removes_assignments_and_addon_rows").await
    else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (o, x) = (actor(a), Actor::Root);
    let (source, access) = accepted_source(&pool, a, "gast").await;
    let other = db::create_access(&pool, &KEY, &o, source.id, "zweiter", &jf_access("z"))
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::grant_access(&pool, &x, other, b).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), access)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 2), access)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 4), other)
        .await
        .unwrap();
    for i in [1, 2, 4] {
        assert_eq!(managed_rows(&pool, profile(b, i)).await, 1);
    }

    let affected = db::delete_access(&pool, PUBLIC_URL, &o, access)
        .await
        .unwrap();
    assert_eq!(affected, vec![profile(b, 1), profile(b, 2)]);
    for i in [1, 2] {
        assert!(assigned_sources(&pool, profile(b, i)).await.is_empty());
        assert_eq!(managed_rows(&pool, profile(b, i)).await, 0);
    }
    // Profile 4 uses another access and keeps its row.
    assert_eq!(
        assigned_sources(&pool, profile(b, 4)).await,
        vec![source.id]
    );
    assert_eq!(managed_rows(&pool, profile(b, 4)).await, 1);
}

#[tokio::test]
async fn delete_source_cascades() {
    let Some((url, pool)) = setup("delete_source_cascades").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (o, x) = (actor(a), Actor::Root);
    let (source, access) = accepted_source(&pool, a, "gast").await;
    let own = db::create_access(&pool, &KEY, &o, source.id, "selbst", &jf_access("s"))
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::grant_access(&pool, &o, own, a).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 1), own)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 5), access)
        .await
        .unwrap();

    let mut affected = db::delete_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    affected.sort_by_key(|p| (p.user_id == b, p.profile_index));
    assert_eq!(affected, vec![profile(a, 1), profile(b, 5)]);
    assert!(
        db::get_source_for(&pool, &o, source.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(assigned_sources(&pool, profile(b, 5)).await.is_empty());
    assert_eq!(managed_rows(&pool, profile(b, 5)).await, 0);
    let accesses: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.source_accesses WHERE source_id = $1")
            .bind(source.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(accesses, 0);
    // Every grant that went is in the audit log.
    assert_eq!(
        dropped_grants(&pool, access).await,
        [(b.to_string(), "source_deleted".to_owned())]
    );
    assert_eq!(
        dropped_grants(&pool, own).await,
        [(a.to_string(), "source_deleted".to_owned())]
    );
    assert_err!(
        db::delete_source(&pool, PUBLIC_URL, &o, source.id).await,
        Error::NotFound
    );
}

#[tokio::test]
async fn deleting_recipient_account_cascades() {
    let Some((url, pool)) = setup("deleting_recipient_account_cascades").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (_, access) = accepted_source(&pool, a, "gast").await;
    db::grant_access(&pool, &Actor::Root, access, b)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), access)
        .await
        .unwrap();
    let superuser = common::admin_pool(&url).await;
    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(b)
        .execute(&superuser)
        .await
        .unwrap();
    // The access stays with the owner, free again.
    assert_eq!(granted_to(&pool, access).await, None);
}

// ---------------------------------------------------------------------------
// What an account sees
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sources_for_account_lists_own_and_granted() {
    let Some((url, pool)) = setup("sources_for_account_lists_own_and_granted").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let x = Actor::Root;
    let (source, access) = accepted_source(&pool, a, "gast").await;
    let second = db::create_access(&pool, &KEY, &actor(a), source.id, "gast2", &jf_access("2"))
        .await
        .unwrap();
    let own_b = db::create_source(&pool, &KEY, &actor(b), Some(b), plex())
        .await
        .unwrap();

    let seen = db::sources_for_account(&pool, &actor(b), b).await.unwrap();
    assert_eq!(
        seen.own.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![own_b.id]
    );
    assert!(seen.granted.is_empty());

    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::grant_access(&pool, &x, second, b).await.unwrap();
    let seen = db::sources_for_account(&pool, &actor(b), b).await.unwrap();
    assert_eq!(seen.granted.len(), 1, "one entry per source");
    assert_eq!(seen.granted[0].id, source.id);
    assert_eq!(seen.granted[0].name, "Jellyfin Keller");
    assert_eq!(seen.granted[0].kind, SourceType::Jellyfin);
    let accesses = db::account_accesses(&pool, &actor(b), b, source.id)
        .await
        .unwrap();
    let labels: Vec<&str> = accesses.iter().map(|g| g.label.as_str()).collect();
    assert_eq!(labels, ["gast", "gast2"]);

    // The owner's view lists the source as its own only.
    let owner = db::sources_for_account(&pool, &actor(a), a).await.unwrap();
    assert_eq!(owner.own.len(), 1);
    assert!(owner.granted.is_empty());

    assert_err!(
        db::sources_for_account(&pool, &actor(a), b).await,
        Error::NotFound
    );
    assert_err!(
        db::account_accesses(&pool, &actor(a), b, source.id).await,
        Error::NotFound
    );
    assert!(
        db::sources_for_account(&pool, &x, b)
            .await
            .unwrap()
            .granted
            .iter()
            .any(|g| g.id == source.id)
    );
}

#[tokio::test]
async fn assignments_decrypt_the_access() {
    let Some((url, pool)) = setup("assignments_decrypt_the_access").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let o = actor(a);
    let first = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(Some("admin-key")))
        .await
        .unwrap();
    let mut named = plex();
    named.name = "Aaa Plex".to_owned();
    let second = db::create_source(&pool, &KEY, &o, Some(a), named)
        .await
        .unwrap();
    let jf = db::create_access(&pool, &KEY, &o, first.id, "ich", &jf_access("tok"))
        .await
        .unwrap();
    let px = db::create_access(
        &pool,
        &KEY,
        &o,
        second.id,
        "ich",
        &AccessCredential::Plex {
            token: "ptok".to_owned(),
        },
    )
    .await
    .unwrap();
    db::grant_access(&pool, &o, jf, a).await.unwrap();
    db::grant_access(&pool, &o, px, a).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 1), jf)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 1), px)
        .await
        .unwrap();
    let assigned = db::assignments_for_profile(&pool, &KEY, profile(a, 1))
        .await
        .unwrap();
    // Ordered by name; the Jellyfin admin key never reaches a profile.
    assert_eq!(
        assigned.iter().map(|x| x.source.id).collect::<Vec<_>>(),
        vec![second.id, first.id]
    );
    assert_eq!(assigned[0].credential.0, br#"{"token":"ptok"}"#.to_vec());
    assert_eq!(
        AccessCredential::parse(SourceType::Jellyfin, &assigned[1].credential.0).unwrap(),
        jf_access("tok")
    );
    assert!(!format!("{assigned:?}").contains("tok"));

    // A ciphertext moved to another access no longer opens.
    let other = db::create_access(&pool, &KEY, &o, first.id, "andere", &jf_access("x"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tivio.source_accesses SET credential_enc =
                (SELECT credential_enc FROM tivio.source_accesses WHERE id = $1)
          WHERE id = $2",
    )
    .bind(other)
    .bind(jf)
    .execute(&pool)
    .await
    .unwrap();
    assert_err!(
        db::assignments_for_profile(&pool, &KEY, profile(a, 1)).await,
        Error::Crypto(_)
    );
}

/// Accesses taken over by migration 14 keep the ciphertext of the old
/// per-profile credential and the AAD it was sealed with.
#[tokio::test]
async fn taken_over_accesses_open_with_their_old_aad() {
    let Some((url, pool)) = setup("taken_over_accesses_open_with_their_old_aad").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let o = actor(a);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let other = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let access = db::create_access(&pool, &KEY, &o, source.id, "Profil 1", &jf_access("x"))
        .await
        .unwrap();
    db::grant_access(&pool, &o, access, a).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 1), access)
        .await
        .unwrap();
    let old_aad = format!("profile_source:{}:{a}:1", source.id);
    let plain = jf_access("alt").to_json();
    sqlx::query(
        "UPDATE tivio.source_accesses SET credential_enc = $2, legacy_aad = $3 WHERE id = $1",
    )
    .bind(access)
    .bind(tivio::crypto::seal(&KEY, &old_aad, &plain))
    .bind(&old_aad)
    .execute(&pool)
    .await
    .unwrap();
    let assigned = db::assignments_for_profile(&pool, &KEY, profile(a, 1))
        .await
        .unwrap();
    assert_eq!(assigned[0].credential.0, plain);

    // The old AAD must name the access's own source.
    let foreign = sqlx::query("UPDATE tivio.source_accesses SET legacy_aad = $2 WHERE id = $1")
        .bind(access)
        .bind(format!("profile_source:{}:{a}:1", other.id))
        .execute(&pool)
        .await;
    assert!(foreign.is_err(), "an AAD of another source was accepted");

    // Overwriting seals with the access's own AAD.
    db::update_access_credential(&pool, &KEY, &o, access, &jf_access("neu"))
        .await
        .unwrap();
    let legacy: Option<String> =
        sqlx::query_scalar("SELECT legacy_aad FROM tivio.source_accesses WHERE id = $1")
            .bind(access)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(legacy, None);
    let assigned = db::assignments_for_profile(&pool, &KEY, profile(a, 1))
        .await
        .unwrap();
    assert_eq!(assigned[0].credential.0, jf_access("neu").to_json());
}

// ---------------------------------------------------------------------------
// Concurrency
// ---------------------------------------------------------------------------

/// Number of sessions blocked on a lock while running `query_part`.
async fn lock_waiters(pool: &PgPool, query_part: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
          WHERE wait_event_type = 'Lock' AND state = 'active'
            AND position($1 in query) > 0",
    )
    .bind(query_part)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn revoke_waits_for_concurrent_assign() {
    let Some((url, pool)) = setup("revoke_waits_for_concurrent_assign").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (_, access) = accepted_source(&pool, a, "gast").await;
    db::grant_access(&pool, &Actor::Root, access, b)
        .await
        .unwrap();

    // Assign inside a transaction that stays open.
    let assign_pool = common::pool(&url).await;
    let mut tx = assign_pool.begin().await.unwrap();
    db::assign_profile_in(&mut tx, PUBLIC_URL, &actor(b), profile(b, 6), access)
        .await
        .unwrap();

    // Revoke concurrently: it must block on the access row.
    let revoke_pool = common::pool(&url).await;
    let revoke = tokio::spawn(async move {
        db::revoke_grant(&revoke_pool, PUBLIC_URL, &Actor::Root, access).await
    });
    let mut blocked = false;
    for _ in 0..100 {
        if lock_waiters(&pool, "FROM tivio.source_accesses").await > 0 {
            blocked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(blocked, "revoke_grant did not wait for the open assign");
    assert!(!revoke.is_finished());

    tx.commit().await.unwrap();
    let affected = tokio::time::timeout(Duration::from_secs(10), revoke)
        .await
        .expect("revoke finishes after the assign commits")
        .unwrap()
        .unwrap();
    assert_eq!(affected, vec![profile(b, 6)]);
    assert!(assigned_sources(&pool, profile(b, 6)).await.is_empty());
    assert_eq!(managed_rows(&pool, profile(b, 6)).await, 0);
}

#[tokio::test]
async fn delete_waits_for_concurrent_assign() {
    let Some((url, pool)) = setup("delete_waits_for_concurrent_assign").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let o = actor(a);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let access = db::create_access(&pool, &KEY, &o, source.id, "ich", &jf_access("t"))
        .await
        .unwrap();
    db::grant_access(&pool, &o, access, a).await.unwrap();

    let assign_pool = common::pool(&url).await;
    let mut tx = assign_pool.begin().await.unwrap();
    db::assign_profile_in(&mut tx, PUBLIC_URL, &o, profile(a, 2), access)
        .await
        .unwrap();

    let delete_pool = common::pool(&url).await;
    let delete = tokio::spawn(async move {
        db::delete_source(&delete_pool, PUBLIC_URL, &actor(a), source.id).await
    });
    let mut blocked = false;
    for _ in 0..100 {
        if lock_waiters(&pool, "FROM tivio.sources WHERE id = $1 FOR UPDATE").await > 0 {
            blocked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(blocked, "delete_source did not wait for the open assign");

    tx.commit().await.unwrap();
    let affected = tokio::time::timeout(Duration::from_secs(10), delete)
        .await
        .expect("delete finishes after the assign commits")
        .unwrap()
        .unwrap();
    // The concurrently added assignment is reported for the add-on sync.
    assert_eq!(affected, vec![profile(a, 2)]);
}

// ---------------------------------------------------------------------------
// Secrets and the source-wide fields
// ---------------------------------------------------------------------------

#[tokio::test]
async fn secrets_not_in_source_struct() {
    let Some((url, pool)) = setup("secrets_not_in_source_struct").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let oa = actor(a);
    let secret = "very-secret-admin-key-4711";
    let source = db::create_source(&pool, &KEY, &oa, Some(a), jellyfin(Some(secret)))
        .await
        .unwrap();
    assert!(!serde_json::to_string(&source).unwrap().contains(secret));
    assert!(!format!("{source:?}").contains(secret));
    let loaded = db::get_source_for(&pool, &oa, source.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!serde_json::to_string(&loaded).unwrap().contains(secret));

    // Stored encrypted, bound to the row.
    let raw: Vec<u8> = sqlx::query_scalar("SELECT secret_enc FROM tivio.sources WHERE id = $1")
        .bind(source.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains(secret));
    let plain = db::source_secret(&pool, &KEY, &oa, source.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        SourceSecret::parse(SourceType::Jellyfin, &plain).unwrap(),
        Some(SourceSecret::JellyfinAdmin {
            admin_key: secret.to_owned()
        })
    );
}

#[tokio::test]
async fn update_source_keeps_or_replaces_secret() {
    let Some((url, pool)) = setup("update_source_keeps_or_replaces_secret").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let oa = actor(a);
    let source = db::create_source(&pool, &KEY, &oa, Some(a), jellyfin(Some("old")))
        .await
        .unwrap();
    let access = db::create_access(&pool, &KEY, &oa, source.id, "ich", &jf_access("t"))
        .await
        .unwrap();
    db::grant_access(&pool, &oa, access, a).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &oa, profile(a, 2), access)
        .await
        .unwrap();
    let change = |secret| UpdateSource {
        name: "Neu".to_owned(),
        internal_url: None,
        home_url: None,
        public_url: "https://neu.example".to_owned(),
        config: json!({"x": 1}),
        secret,
    };

    let (updated, affected) =
        db::update_source(&pool, INSTANCE, &oa, source.id, change(SecretChange::Keep))
            .await
            .unwrap();
    assert_eq!(updated.name, "Neu");
    assert_eq!(updated.internal_url, None);
    assert_eq!(affected, vec![profile(a, 2)]);
    let secret = db::source_secret(&pool, &KEY, &oa, source.id)
        .await
        .unwrap()
        .unwrap();
    assert!(String::from_utf8(secret).unwrap().contains("old"));

    let new = SourceSecret::JellyfinAdmin {
        admin_key: "new".to_owned(),
    }
    .to_json();
    db::update_source(
        &pool,
        INSTANCE,
        &oa,
        source.id,
        change(SecretChange::Set(new.clone())),
    )
    .await
    .unwrap();
    assert_eq!(
        db::source_secret(&pool, &KEY, &oa, source.id)
            .await
            .unwrap(),
        Some(new)
    );

    db::update_source(&pool, INSTANCE, &oa, source.id, change(SecretChange::Clear))
        .await
        .unwrap();
    assert_eq!(
        db::source_secret(&pool, &KEY, &oa, source.id)
            .await
            .unwrap(),
        None
    );

    let err = db::update_source(
        &pool,
        INSTANCE,
        &oa,
        uuid::Uuid::new_v4(),
        change(SecretChange::Keep),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::NotFound), "{err:?}");
}

#[tokio::test]
async fn create_source_rejects_wrong_secret_format() {
    let Some((url, pool)) = setup("create_source_rejects_wrong_secret_format").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let mut wrong = jellyfin(Some("k"));
    wrong.kind = SourceType::Xtream;
    let err = db::create_source(&pool, &KEY, &actor(a), Some(a), wrong)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");
}

/// Xtream logins live only in the accesses: a source keeps none (not on
/// create, not on update, and the database refuses one written directly).
#[tokio::test]
async fn xtream_source_keeps_no_login() {
    let Some((url, pool)) = setup("xtream_source_keeps_no_login").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let o = actor(a);
    let login = SourceSecret::Xtream {
        username: "u".to_owned(),
        password: "p".to_owned(),
    }
    .to_json();
    let mut new = plex();
    new.kind = SourceType::Xtream;
    new.secret = Some(login.clone());
    let err = db::create_source(&pool, &KEY, &o, Some(a), new)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");

    let mut new = plex();
    new.kind = SourceType::Xtream;
    let source = db::create_source(&pool, &KEY, &o, Some(a), new)
        .await
        .unwrap();
    let change = UpdateSource {
        name: source.name.clone(),
        internal_url: None,
        home_url: None,
        public_url: source.public_url.clone(),
        config: json!({}),
        secret: SecretChange::Set(login),
    };
    let err = db::update_source(&pool, INSTANCE, &o, source.id, change)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");

    let written = sqlx::query("UPDATE tivio.sources SET secret_enc = '\\x01' WHERE id = $1")
        .bind(source.id)
        .execute(&pool)
        .await;
    assert!(written.is_err(), "the database stored an Xtream login");
    assert_eq!(
        db::source_secret(&pool, &KEY, &o, source.id).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn audit_writes_row() {
    let Some((url, pool)) = setup("audit_writes_row").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    db::audit(
        &pool,
        &actor(a),
        "source.create",
        "source:x",
        json!({"name": "Keller"}),
    )
    .await
    .unwrap();
    let (action, details): (String, serde_json::Value) =
        sqlx::query_as("SELECT action, details FROM tivio.audit_log WHERE actor_user_id = $1")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(action, "source.create");
    assert_eq!(details, json!({"name": "Keller"}));
}

#[tokio::test]
async fn root_actions_are_audited_without_account() {
    let Some((url, pool)) = setup("root_actions_are_audited_without_account").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let target = format!("test:{}", uuid::Uuid::new_v4());
    db::audit(&pool, &Actor::Root, "source.create", &target, json!({}))
        .await
        .unwrap();
    db::audit(&pool, &actor(a), "source.create", &target, json!({}))
        .await
        .unwrap();
    let rows: Vec<(Option<UserId>, String)> = sqlx::query_as(
        "SELECT actor_user_id, actor_kind FROM tivio.audit_log WHERE target = $1 ORDER BY id",
    )
    .bind(&target)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [(None, "root".to_owned()), (Some(a), "user".to_owned())]
    );
    // Root never carries an account id, and the kind is one of the two.
    let admin = common::admin_pool(&url).await;
    for (user, kind) in [(Some(a), "root"), (None, "admin")] {
        let inserted = sqlx::query(
            "INSERT INTO tivio.audit_log (actor_user_id, actor_kind, action) VALUES ($1, $2, 'x')",
        )
        .bind(user)
        .bind(kind)
        .execute(&admin)
        .await;
        assert!(inserted.is_err(), "{kind} with {user:?} was accepted");
    }
    admin.close().await;
}

/// A source of Root: accepted at once, granted to an account, which sees it
/// as granted (never as its own) and streams it; the overview names Root.
#[tokio::test]
async fn root_source_is_granted_to_accounts() {
    let Some((url, pool)) = setup("root_source_is_granted_to_accounts").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let root = Actor::Root;
    let source = db::create_source(&pool, &KEY, &root, None, jellyfin(None))
        .await
        .unwrap();
    assert_eq!(
        (source.owner_user_id, source.status),
        (None, SourceStatus::Accepted)
    );
    let access = db::create_access(&pool, &KEY, &root, source.id, "gast", &jf_access("tok"))
        .await
        .unwrap();
    // Accounts never manage a source of Root, also not to grant it to
    // themselves.
    assert_err!(
        db::grant_access(&pool, &actor(a), access, a).await,
        Error::NotFound
    );
    db::grant_access(&pool, &root, access, a).await.unwrap();
    let p = profile(a, 1);
    db::assign_profile(&pool, PUBLIC_URL, &actor(a), p, access)
        .await
        .unwrap();
    // The account that holds no grant sees nothing.
    assert_err!(
        db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), access).await,
        Error::NotFound
    );

    let seen = db::sources_for_account(&pool, &actor(a), a).await.unwrap();
    assert!(seen.own.is_empty());
    assert_eq!(
        seen.granted.iter().map(|g| g.id).collect::<Vec<_>>(),
        [source.id]
    );
    let names = db::profile_source_names(&pool, &actor(a), a).await.unwrap();
    assert_eq!(names.len(), 1);
    assert!(!names[0].is_own);
    let assignments = db::assignments_for_profile(&pool, &KEY, p).await.unwrap();
    assert_eq!(assignments.len(), 1);
    assert!(assignments[0].root_source);
    assert_eq!(managed_rows(&pool, p).await, 1);

    let overview = db::all_sources(&pool, &root).await.unwrap();
    let entry = overview.iter().find(|s| s.id == source.id).unwrap();
    assert_eq!((entry.owner.as_str(), entry.grants), ("Root", 1));
    let accesses = db::list_accesses(&pool, &root, source.id).await.unwrap();
    assert_eq!(
        (accesses[0].state, accesses[0].granted_to),
        (AccessState::Distributed, Some(a))
    );

    // Deleting it drops the grant (audited) and the assignment.
    db::delete_source(&pool, PUBLIC_URL, &root, source.id)
        .await
        .unwrap();
    assert!(assigned_sources(&pool, p).await.is_empty());
    assert_eq!(managed_rows(&pool, p).await, 0);
    let dropped: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tivio.audit_log
          WHERE action = 'access.grant_dropped' AND actor_kind = 'root'
            AND target = $1",
    )
    .bind(db::access_audit_target(access))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dropped, 1);
}

#[test]
fn credentials_debug_is_redacted() {
    let c = db::Credential(b"{\"token\":\"geheim\"}".to_vec());
    assert!(!format!("{c:?}").contains("geheim"));
    let a = AccessCredential::Xtream {
        username: "u".to_owned(),
        password: "geheim".to_owned(),
    };
    assert!(!format!("{a:?}").contains("geheim"));
    let s = SourceSecret::JellyfinAdmin {
        admin_key: "geheim".to_owned(),
    };
    assert!(!format!("{s:?}").contains("geheim"));
}

#[test]
fn credential_formats_follow_source_type() {
    let plex = AccessCredential::Plex {
        token: "t".to_owned(),
    };
    assert_eq!(plex.to_json(), br#"{"token":"t"}"#.to_vec());
    assert_eq!(plex.kind(), SourceType::Plex);
    assert_eq!(
        AccessCredential::parse(SourceType::Plex, br#"{"token":"t"}"#).unwrap(),
        plex
    );
    assert_eq!(
        AccessCredential::parse(SourceType::Jellyfin, br#"{"user_id":"u","token":"t"}"#).unwrap(),
        AccessCredential::Jellyfin {
            user_id: "u".to_owned(),
            token: "t".to_owned()
        }
    );
    assert!(AccessCredential::parse(SourceType::Jellyfin, br#"{"token":"t"}"#).is_err());
    assert!(AccessCredential::parse(SourceType::M3u, br#"{"token":"t"}"#).is_err());

    let xtream = SourceSecret::Xtream {
        username: "u".to_owned(),
        password: "p".to_owned(),
    };
    assert_eq!(
        SourceSecret::parse(SourceType::Xtream, &xtream.to_json()).unwrap(),
        Some(xtream.clone())
    );
    // The Xtream source secret has the access-credential format.
    assert!(AccessCredential::parse(SourceType::Xtream, &xtream.to_json()).is_ok());
    assert_eq!(
        SourceSecret::parse(SourceType::Plex, b"null").unwrap(),
        None
    );
    assert_eq!(SourceSecret::parse(SourceType::Plex, b"").unwrap(), None);
    assert!(SourceSecret::parse(SourceType::Plex, br#"{"admin_key":"k"}"#).is_err());
}

// ---------------------------------------------------------------------------
// Fix round 1: audit of dropped grants, no bait-and-switch, admin limits
// ---------------------------------------------------------------------------

/// `access.grant_dropped` entries of an access: (former holder, reason).
async fn dropped_grants(pool: &PgPool, access: uuid::Uuid) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT details->>'former_holder', details->>'reason' FROM tivio.audit_log
          WHERE action = 'access.grant_dropped' AND target = $1 ORDER BY id",
    )
    .bind(format!("access:{access}"))
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn dropped_grants_without_assignments_are_audited() {
    let Some((url, pool)) = setup("dropped_grants_without_assignments_are_audited").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (o, x) = (actor(a), Actor::Root);
    let (source, access) = accepted_source(&pool, a, "gast").await;
    let holder = b.to_string();
    // No profile uses any of these grants.
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::reject_source(&pool, PUBLIC_URL, &x, source.id)
        .await
        .unwrap();
    assert_eq!(
        dropped_grants(&pool, access).await,
        [(holder.clone(), "source_rejected".to_owned())]
    );

    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    db::accept_source(&pool, PUBLIC_URL, &x, source.id)
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::withdraw_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    db::accept_source(&pool, PUBLIC_URL, &x, source.id)
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::revoke_grant(&pool, PUBLIC_URL, &x, access)
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::delete_access(&pool, PUBLIC_URL, &o, access)
        .await
        .unwrap();
    let reasons: Vec<String> = dropped_grants(&pool, access)
        .await
        .into_iter()
        .map(|(h, reason)| {
            assert_eq!(h, holder);
            reason
        })
        .collect();
    assert_eq!(
        reasons,
        [
            "source_rejected",
            "source_withdrawn",
            "revoked",
            "access_deleted"
        ]
    );
    // The entries name the source and never the access content.
    let details: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT details FROM tivio.audit_log WHERE action = 'access.grant_dropped' AND target = $1",
    )
    .bind(format!("access:{access}"))
    .fetch_all(&pool)
    .await
    .unwrap();
    for d in details {
        assert_eq!(d["source"], json!(source.id));
        assert!(!d.to_string().contains("tok"), "{d}");
    }
}

fn source_change(public_url: &str, name: &str) -> UpdateSource {
    UpdateSource {
        name: name.to_owned(),
        internal_url: Some("http://192.168.3.28:8096".to_owned()),
        home_url: None,
        public_url: public_url.to_owned(),
        config: json!({}),
        secret: SecretChange::Keep,
    }
}

#[tokio::test]
async fn owner_change_of_accepted_source_resubmits() {
    let Some((url, pool)) = setup("owner_change_of_accepted_source_resubmits").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (o, x) = (actor(a), Actor::Root);
    let (source, access) = accepted_source(&pool, a, "gast").await;
    let own = db::create_access(&pool, &KEY, &o, source.id, "selbst", &jf_access("s"))
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::grant_access(&pool, &o, own, a).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(b), profile(b, 1), access)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &o, profile(a, 1), own)
        .await
        .unwrap();

    // Renaming keeps the review.
    let (renamed, _) = db::update_source(
        &pool,
        INSTANCE,
        &o,
        source.id,
        source_change("https://jelly.example", "Neuer Name"),
    )
    .await
    .unwrap();
    assert_eq!(renamed.status, SourceStatus::Accepted);
    assert_eq!(granted_to(&pool, access).await, Some(b));

    // An admin may change the address without a new review.
    let (by_admin, _) = db::update_source(
        &pool,
        INSTANCE,
        &x,
        source.id,
        source_change("https://jelly2.example", "Neuer Name"),
    )
    .await
    .unwrap();
    assert_eq!(by_admin.status, SourceStatus::Accepted);
    assert_eq!(
        assigned_sources(&pool, profile(b, 1)).await,
        vec![source.id]
    );

    // The owner pointing it at another server: back to submitted, the
    // other account loses grant and assignment, the owner keeps its own.
    let (moved, affected) = db::update_source(
        &pool,
        INSTANCE,
        &o,
        source.id,
        source_change("https://anderer-server.example", "Neuer Name"),
    )
    .await
    .unwrap();
    assert_eq!(moved.status, SourceStatus::Submitted);
    assert_eq!(status(&pool, source.id).await, SourceStatus::Submitted);
    assert_eq!(affected, vec![profile(a, 1)]);
    assert_eq!(granted_to(&pool, access).await, None);
    assert!(assigned_sources(&pool, profile(b, 1)).await.is_empty());
    assert_eq!(managed_rows(&pool, profile(b, 1)).await, 0);
    assert_eq!(granted_to(&pool, own).await, Some(a));
    assert_eq!(
        assigned_sources(&pool, profile(a, 1)).await,
        vec![source.id]
    );
    assert_eq!(
        dropped_grants(&pool, access).await,
        [(b.to_string(), "source_changed".to_owned())]
    );

    // A new source-wide secret counts as a change too.
    db::accept_source(&pool, PUBLIC_URL, &x, source.id)
        .await
        .unwrap();
    let mut change = source_change("https://anderer-server.example", "Neuer Name");
    change.secret = SecretChange::Set(
        SourceSecret::JellyfinAdmin {
            admin_key: "neu".to_owned(),
        }
        .to_json(),
    );
    let (rekeyed, _) = db::update_source(&pool, INSTANCE, &o, source.id, change)
        .await
        .unwrap();
    assert_eq!(rekeyed.status, SourceStatus::Submitted);
}

#[tokio::test]
async fn admin_distributes_only_at_accepted_sources() {
    let Some((url, pool)) = setup("admin_distributes_only_at_accepted_sources").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (o, x) = (actor(a), Actor::Root);
    let source = db::create_source(&pool, &KEY, &o, Some(a), jellyfin(None))
        .await
        .unwrap();
    let mine = db::create_access(&pool, &KEY, &o, source.id, "selbst", &jf_access("s"))
        .await
        .unwrap();
    let free = db::create_access(&pool, &KEY, &o, source.id, "frei", &jf_access("f"))
        .await
        .unwrap();
    db::grant_access(&pool, &o, mine, a).await.unwrap();

    // Private, submitted, rejected: the admin neither grants (not even to
    // the owner) nor revokes.
    for step in ["private", "submitted", "rejected"] {
        match step {
            "submitted" => {
                db::submit_source(&pool, PUBLIC_URL, &o, source.id)
                    .await
                    .unwrap();
            }
            "rejected" => {
                db::reject_source(&pool, PUBLIC_URL, &x, source.id)
                    .await
                    .unwrap();
            }
            _ => {}
        }
        assert_err!(db::grant_access(&pool, &x, free, a).await, Error::Forbidden);
        assert_err!(
            db::revoke_grant(&pool, PUBLIC_URL, &x, mine).await,
            Error::Forbidden
        );
    }
    assert_eq!(granted_to(&pool, mine).await, Some(a));
    assert_eq!(granted_to(&pool, free).await, None);

    // The owner manages its own grants in any status.
    db::revoke_grant(&pool, PUBLIC_URL, &o, mine).await.unwrap();
    db::grant_access(&pool, &o, mine, a).await.unwrap();

    // Accepted: the admin may.
    db::submit_source(&pool, PUBLIC_URL, &o, source.id)
        .await
        .unwrap();
    db::accept_source(&pool, PUBLIC_URL, &x, source.id)
        .await
        .unwrap();
    db::grant_access(&pool, &x, free, a).await.unwrap();
    db::revoke_grant(&pool, PUBLIC_URL, &x, mine).await.unwrap();
    assert_eq!(granted_to(&pool, mine).await, None);

    // Root's own source is always accepted: it distributes freely.
    let own = db::create_source(&pool, &KEY, &x, None, plex())
        .await
        .unwrap();
    let px = db::create_access(
        &pool,
        &KEY,
        &x,
        own.id,
        "a",
        &AccessCredential::Plex {
            token: "p".to_owned(),
        },
    )
    .await
    .unwrap();
    db::grant_access(&pool, &x, px, a).await.unwrap();
    db::revoke_grant(&pool, PUBLIC_URL, &x, px).await.unwrap();
}

#[tokio::test]
async fn home_url_only_on_root_sources() {
    let Some((url, pool)) = setup("home_url_only_on_root_sources").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let home = "http://192.168.3.28:8096";

    // A source of an account never has a home network address: the CHECK
    // of migration 20 refuses it, on insert and on update.
    let err = db::create_source(
        &pool,
        &KEY,
        &actor(a),
        Some(a),
        NewSource {
            home_url: Some(home.to_owned()),
            ..plex()
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::Db(_)), "{err:?}");
    let own = db::create_source(&pool, &KEY, &actor(a), Some(a), plex())
        .await
        .unwrap();
    assert_eq!(own.home_url, None);
    let err = db::update_source(
        &pool,
        INSTANCE,
        &actor(a),
        own.id,
        UpdateSource {
            name: own.name.clone(),
            internal_url: None,
            home_url: Some(home.to_owned()),
            public_url: own.public_url.clone(),
            config: json!({}),
            secret: SecretChange::Keep,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::Db(_)), "{err:?}");

    // A source of Root may have one; it is read back with the source.
    let root = db::create_source(
        &pool,
        &KEY,
        &Actor::Root,
        None,
        NewSource {
            home_url: Some(home.to_owned()),
            ..jellyfin(None)
        },
    )
    .await
    .unwrap();
    assert_eq!(root.home_url.as_deref(), Some(home));
    let loaded = db::get_source_for(&pool, &Actor::Root, root.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.home_url.as_deref(), Some(home));
    let (cleared, _) = db::update_source(
        &pool,
        INSTANCE,
        &Actor::Root,
        root.id,
        UpdateSource {
            home_url: None,
            ..source_change(&root.public_url, &root.name)
        },
    )
    .await
    .unwrap();
    assert_eq!(cleared.home_url, None);

    // Longer than 2048 characters: refused as well.
    let long = format!("http://jelly.lan/{}", "a".repeat(2048));
    let err = db::create_source(
        &pool,
        &KEY,
        &Actor::Root,
        None,
        NewSource {
            home_url: Some(long),
            ..plex()
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::Db(_)), "{err:?}");
}

// ---------------------------------------------------------------------------
// Mediathek source
// ---------------------------------------------------------------------------

/// One test function for everything that needs the (single) Mediathek
/// source, so tests never fight over it.
#[tokio::test]
async fn mediathek_source_lifecycle() {
    let Some((url, pool)) = setup("mediathek_source_lifecycle").await else {
        return;
    };
    // Shared test database: no Mediathek source of an earlier run.
    sqlx::query("DELETE FROM tivio.sources WHERE type = 'mediathek'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!db::mediathek_source_exists(&pool).await.unwrap());
    let (user, _) = common::create_user(&url).await;
    let (other, _) = common::create_user(&url).await;

    // An account may neither create the source nor an access.
    let err = db::create_mediathek_source(&pool, &KEY, &actor(user))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Forbidden), "{err:?}");
    assert!(!db::mediathek_source_exists(&pool).await.unwrap());

    // Root creates it: its own, accepted, with a first, ungranted access.
    let source = db::create_mediathek_source(&pool, &KEY, &Actor::Root)
        .await
        .unwrap();
    assert_eq!(source.kind, SourceType::Mediathek);
    assert_eq!(source.name, "Mediathek");
    assert_eq!(source.owner_user_id, None);
    assert_eq!(source.status, SourceStatus::Accepted);
    assert_eq!(source.public_url, "https://liste.mediathekview.de/");
    assert!(db::mediathek_source_exists(&pool).await.unwrap());
    let accesses = db::list_accesses(&pool, &Actor::Root, source.id)
        .await
        .unwrap();
    assert_eq!(accesses.len(), 1);
    assert_eq!(accesses[0].label, "Mediathek");
    let access = accesses[0].id;
    assert_eq!(granted_to(&pool, access).await, None);

    // The access holds an encrypted `{}`.
    let enc: Vec<u8> =
        sqlx::query_scalar("SELECT credential_enc FROM tivio.source_accesses WHERE id = $1")
            .bind(access)
            .fetch_one(&pool)
            .await
            .unwrap();
    let plain = tivio::crypto::open(&KEY, &format!("access:{access}"), &enc).unwrap();
    assert_eq!(plain, b"{}");
    assert!(matches!(
        AccessCredential::parse(SourceType::Mediathek, &plain).unwrap(),
        AccessCredential::Mediathek
    ));

    // A second source is refused (nothing left behind).
    let err = db::create_mediathek_source(&pool, &KEY, &Actor::Root)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Invalid("Es gibt bereits eine Mediathek-Quelle")),
        "{err:?}"
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.sources WHERE type = 'mediathek'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1);

    // Further accesses: Root only, unique label; the generic path refuses.
    let err = db::create_mediathek_access(&pool, &KEY, &actor(user), "Gast")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Forbidden), "{err:?}");
    let second = db::create_mediathek_access(&pool, &KEY, &Actor::Root, "Gast")
        .await
        .unwrap();
    let err = db::create_mediathek_access(&pool, &KEY, &Actor::Root, "Gast")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");
    let err = db::create_access(
        &pool,
        &KEY,
        &Actor::Root,
        source.id,
        "Roh",
        &AccessCredential::Mediathek,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");
    assert_eq!(
        db::list_accesses(&pool, &Actor::Root, source.id)
            .await
            .unwrap()
            .len(),
        2
    );

    // Ordinary access model: grant to an account, assign to its profile.
    db::grant_access(&pool, &Actor::Root, access, user)
        .await
        .unwrap();
    let p = profile(user, 1);
    db::assign_profile(&pool, PUBLIC_URL, &actor(user), p, access)
        .await
        .unwrap();
    assert_eq!(assigned_sources(&pool, p).await, vec![source.id]);
    // Not granted to this account: no assignment.
    let err = db::assign_profile(&pool, PUBLIC_URL, &actor(other), profile(other, 1), second)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound | Error::Forbidden), "{err:?}");

    // Deleting the account holding the grant works; the access is free again.
    let superuser = common::admin_pool(&url).await;
    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(user)
        .execute(&superuser)
        .await
        .unwrap();
    assert_eq!(granted_to(&pool, access).await, None);

    // The database refuses a non-Root owner and another list address.
    sqlx::query("DELETE FROM tivio.sources WHERE type = 'mediathek'")
        .execute(&pool)
        .await
        .unwrap();
    let owned = sqlx::query(
        "INSERT INTO tivio.sources (owner_user_id, type, name, public_url, status)
         VALUES ($1, 'mediathek', 'x', 'https://liste.mediathekview.de/', 'private')",
    )
    .bind(other)
    .execute(&pool)
    .await;
    assert!(owned.is_err());
    let other_url = sqlx::query(
        "INSERT INTO tivio.sources (type, name, public_url, status)
         VALUES ('mediathek', 'x', 'https://other.example', 'accepted')",
    )
    .execute(&pool)
    .await;
    assert!(other_url.is_err());
    assert!(!db::mediathek_source_exists(&pool).await.unwrap());
}

/// The migrations are in place (they are applied twice by hand and in the
/// start-up runner; running DDL here would race with the other tests).
#[tokio::test]
async fn mediathek_migration_objects_exist() {
    let Some((url, pool)) = setup("mediathek_migration_objects_exist").await else {
        return;
    };
    let admin = common::admin_pool(&url).await;
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT version FROM tivio_migrations.schema_migrations
          WHERE version IN ('00000000000042', '00000000000043') ORDER BY version",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(rows, ["00000000000042", "00000000000043"]);
    let index: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_indexes WHERE indexname = 'sources_one_mediathek'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(index, 1);
}

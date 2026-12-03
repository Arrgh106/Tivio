mod common;

use serde_json::json;
use sqlx::PgPool;
use tivio::addon_rows;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType, UserId};
use tivio::requests::arr::ServiceKind;

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";

fn actor(user_id: UserId) -> Actor {
    Actor::User(user_id)
}

fn profile(user_id: UserId, profile_index: i16) -> ProfileRef {
    ProfileRef {
        user_id,
        profile_index,
    }
}

fn jellyfin() -> NewSource {
    NewSource {
        kind: SourceType::Jellyfin,
        name: "Jellyfin Keller".to_owned(),
        internal_url: None,
        home_url: None,
        public_url: "https://jelly.example".to_owned(),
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

/// The owner's own access "ich" of `source` (created and granted on first use).
async fn own_access(pool: &PgPool, owner: UserId, source: uuid::Uuid) -> uuid::Uuid {
    let o = actor(owner);
    let existing = db::list_accesses(pool, &o, source)
        .await
        .unwrap()
        .into_iter()
        .find(|a| a.label == "ich");
    if let Some(access) = existing {
        return access.id;
    }
    let access = db::create_access(pool, &KEY, &o, source, "ich", &jf_access("tok"))
        .await
        .unwrap();
    db::grant_access(pool, &o, access, owner).await.unwrap();
    access
}

/// Assigns an own source to one of the owner's profiles.
async fn assign(pool: &PgPool, owner: UserId, source: uuid::Uuid, p: ProfileRef) {
    let access = own_access(pool, owner, source).await;
    db::assign_profile(pool, PUBLIC_URL, &actor(owner), p, access)
        .await
        .unwrap();
}

async fn setup(test: &str) -> Option<(String, PgPool)> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    Some((url, pool))
}

/// Creates the `public.profiles` row of a profile (as the Nuvio apps would).
async fn create_profile(pool: &PgPool, p: ProfileRef, uses_primary_addons: bool) {
    sqlx::query(
        "INSERT INTO public.profiles (user_id, profile_index, name, uses_primary_addons)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .bind(format!("Profil {}", p.profile_index))
    .bind(uses_primary_addons)
    .execute(pool)
    .await
    .expect("insert profile");
}

/// Managed add-on rows of a profile: (url, name, sort_order).
async fn managed_rows(pool: &PgPool, p: ProfileRef) -> Vec<(String, Option<String>, i32)> {
    sqlx::query_as(
        "SELECT url, name, sort_order FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .fetch_all(pool)
    .await
    .unwrap()
}

/// All add-on rows of a profile: (url, name, sort_order, managed_by), sorted by url.
async fn all_rows(
    pool: &PgPool,
    p: ProfileRef,
) -> Vec<(String, Option<String>, i32, Option<String>)> {
    sqlx::query_as(
        "SELECT url, name, sort_order, managed_by FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 ORDER BY url",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn key_hash(pool: &PgPool, p: ProfileRef) -> Option<String> {
    sqlx::query_scalar(
        "SELECT key_hash FROM tivio.profile_addon_keys WHERE user_id = $1 AND profile_index = $2",
    )
    .bind(p.user_id)
    .bind(p.profile_index)
    .fetch_optional(pool)
    .await
    .unwrap()
}

/// The add-on key inside a managed row's URL.
fn key_of(url: &str) -> &str {
    url.strip_prefix(&format!("{PUBLIC_URL}/addon/"))
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap_or_else(|| panic!("unexpected managed add-on URL shape"))
}

#[tokio::test]
async fn first_assignment_creates_row_and_key() {
    let Some((url, pool)) = setup("first_assignment_creates_row_and_key").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let p = profile(a, 2);
    create_profile(&pool, p, false).await;
    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    assert!(managed_rows(&pool, p).await.is_empty());
    assert!(key_hash(&pool, p).await.is_none());

    assign(&pool, a, source.id, p).await;

    let rows = managed_rows(&pool, p).await;
    assert_eq!(rows.len(), 1);
    let (row_url, name, sort_order) = &rows[0];
    assert_eq!(name.as_deref(), Some("Tivio"));
    assert_eq!(*sort_order, 0);
    let key = key_of(row_url);
    assert_eq!(key.len(), 43);
    assert_eq!(
        key_hash(&pool, p).await,
        Some(tivio::crypto::hash_addon_key(key))
    );

    // Already in place: no new key, row unchanged.
    assert_eq!(
        addon_rows::sync_profile_addon(&pool, PUBLIC_URL, p)
            .await
            .unwrap(),
        None
    );
    assert_eq!(managed_rows(&pool, p).await, rows);

    // A second source keeps the same row.
    let second = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    assign(&pool, a, second.id, p).await;
    assert_eq!(managed_rows(&pool, p).await, rows);
}

#[tokio::test]
async fn sync_returns_key_only_on_creation() {
    let Some((url, pool)) = setup("sync_returns_key_only_on_creation").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let p = profile(a, 3);
    create_profile(&pool, p, false).await;
    // No assignment: nothing to create.
    assert_eq!(
        addon_rows::sync_profile_addon(&pool, PUBLIC_URL, p)
            .await
            .unwrap(),
        None
    );
    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    let access = own_access(&pool, a, source.id).await;
    sqlx::query(
        "INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, access_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(source.id)
    .bind(a)
    .bind(3i16)
    .bind(access)
    .execute(&pool)
    .await
    .unwrap();
    let key = addon_rows::sync_profile_addon(&pool, PUBLIC_URL, p)
        .await
        .unwrap()
        .expect("key on creation");
    assert_eq!(key_of(&managed_rows(&pool, p).await[0].0), key);
    assert_eq!(
        addon_rows::sync_profile_addon(&pool, PUBLIC_URL, p)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn last_unassign_removes_row_and_key() {
    let Some((url, pool)) = setup("last_unassign_removes_row_and_key").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let p = profile(a, 2);
    create_profile(&pool, p, false).await;
    let first = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    let second = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    assign(&pool, a, first.id, p).await;
    assign(&pool, a, second.id, p).await;
    let unmanaged_before = all_rows(&pool, p).await.len() - 1;

    db::unassign_profile(&pool, PUBLIC_URL, &actor(a), p, first.id)
        .await
        .unwrap();
    assert_eq!(managed_rows(&pool, p).await.len(), 1);
    assert!(key_hash(&pool, p).await.is_some());

    db::unassign_profile(&pool, PUBLIC_URL, &actor(a), p, second.id)
        .await
        .unwrap();
    assert!(managed_rows(&pool, p).await.is_empty());
    assert!(key_hash(&pool, p).await.is_none());
    // The profile's own add-ons stay.
    assert_eq!(all_rows(&pool, p).await.len(), unmanaged_before);
}

#[tokio::test]
async fn managed_row_goes_first_and_others_shift() {
    let Some((url, pool)) = setup("managed_row_goes_first_and_others_shift").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let p = profile(a, 2);
    create_profile(&pool, p, false).await;
    // Drop the add-ons a new user starts with.
    sqlx::query("DELETE FROM public.addons WHERE user_id = $1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    for (addon_url, name, order) in [
        ("https://a.example/manifest.json", "A", 0),
        ("https://b.example/manifest.json", "B", 1),
    ] {
        sqlx::query(
            "INSERT INTO public.addons (user_id, profile_id, url, name, enabled, sort_order)
             VALUES ($1, 2, $2, $3, true, $4)",
        )
        .bind(a)
        .bind(addon_url)
        .bind(name)
        .bind(order)
        .execute(&pool)
        .await
        .unwrap();
    }
    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    assign(&pool, a, source.id, p).await;

    let mut rows = all_rows(&pool, p).await;
    rows.sort_by_key(|r| r.2);
    let summary: Vec<(Option<String>, i32, Option<String>)> = rows
        .iter()
        .map(|(_, name, order, managed)| (name.clone(), *order, managed.clone()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Some("Tivio".to_owned()), 0, Some("tivio".to_owned())),
            (Some("A".to_owned()), 1, None),
            (Some("B".to_owned()), 2, None),
        ]
    );
    let enabled: bool = sqlx::query_scalar(
        "SELECT enabled FROM public.addons
          WHERE user_id = $1 AND profile_id = 2 AND managed_by = 'tivio'",
    )
    .bind(a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(enabled);
}

#[tokio::test]
async fn uses_primary_addons_is_resolved() {
    let Some((url, pool)) = setup("uses_primary_addons_is_resolved").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let p1 = profile(a, 1);
    let p3 = profile(a, 3);
    create_profile(&pool, p1, false).await;
    create_profile(&pool, p3, true).await;
    // Profile 1 has exactly the add-ons X and Y.
    sqlx::query("DELETE FROM public.addons WHERE user_id = $1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    for (addon_url, name, order) in [
        ("https://x.example/manifest.json", "X", 0),
        ("https://y.example/manifest.json", "Y", 1),
    ] {
        sqlx::query(
            "INSERT INTO public.addons (user_id, profile_id, url, name, enabled, sort_order)
             VALUES ($1, 1, $2, $3, true, $4)",
        )
        .bind(a)
        .bind(addon_url)
        .bind(name)
        .bind(order)
        .execute(&pool)
        .await
        .unwrap();
    }
    // Profile 1 has a source too: its managed row must not be copied.
    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    assign(&pool, a, source.id, p1).await;
    assert!(all_rows(&pool, p3).await.is_empty());

    assign(&pool, a, source.id, p3).await;

    let rows = all_rows(&pool, p3).await;
    let summary: Vec<(Option<String>, i32, Option<String>)> = rows
        .iter()
        .map(|(_, name, order, managed)| (name.clone(), *order, managed.clone()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Some("Tivio".to_owned()), 0, Some("tivio".to_owned())),
            (Some("X".to_owned()), 1, None),
            (Some("Y".to_owned()), 2, None),
        ]
    );
    assert_eq!(rows[1].0, "https://x.example/manifest.json");
    assert_eq!(rows[2].0, "https://y.example/manifest.json");
    // Profile 3 has its own key, not profile 1's.
    assert_ne!(
        managed_rows(&pool, p3).await[0].0,
        managed_rows(&pool, p1).await[0].0
    );
    let uses_primary: bool = sqlx::query_scalar(
        "SELECT uses_primary_addons FROM public.profiles WHERE user_id = $1 AND profile_index = 3",
    )
    .bind(a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!uses_primary);
}

#[tokio::test]
async fn revoke_removes_managed_row() {
    let Some((url, pool)) = setup("revoke_removes_managed_row").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let (oa, ob, x) = (actor(a), actor(b), Actor::Root);
    let (pb2, pb3, pb4) = (profile(b, 2), profile(b, 3), profile(b, 4));
    for p in [pb2, pb3, pb4] {
        create_profile(&pool, p, false).await;
    }
    let shared = db::create_source(&pool, &KEY, &oa, Some(a), jellyfin())
        .await
        .unwrap();
    let access = db::create_access(&pool, &KEY, &oa, shared.id, "gast", &jf_access("tok-b"))
        .await
        .unwrap();
    db::submit_source(&pool, PUBLIC_URL, &oa, shared.id)
        .await
        .unwrap();
    db::accept_source(&pool, PUBLIC_URL, &x, shared.id)
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &ob, pb2, access)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &ob, pb3, access)
        .await
        .unwrap();
    // Profile 3 also has an own source and keeps its row.
    let own = db::create_source(&pool, &KEY, &ob, Some(b), jellyfin())
        .await
        .unwrap();
    assign(&pool, b, own.id, pb3).await;
    let pb3_row = managed_rows(&pool, pb3).await;
    assert_eq!(pb3_row.len(), 1);

    db::revoke_grant(&pool, PUBLIC_URL, &x, access)
        .await
        .unwrap();
    assert!(managed_rows(&pool, pb2).await.is_empty());
    assert!(key_hash(&pool, pb2).await.is_none());
    assert_eq!(managed_rows(&pool, pb3).await, pb3_row);

    // Rejecting the source does the same.
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &ob, pb4, access)
        .await
        .unwrap();
    assert_eq!(managed_rows(&pool, pb4).await.len(), 1);
    db::reject_source(&pool, PUBLIC_URL, &x, shared.id)
        .await
        .unwrap();
    assert!(managed_rows(&pool, pb4).await.is_empty());

    // Deleting a source too.
    db::submit_source(&pool, PUBLIC_URL, &oa, shared.id)
        .await
        .unwrap();
    db::accept_source(&pool, PUBLIC_URL, &x, shared.id)
        .await
        .unwrap();
    db::grant_access(&pool, &x, access, b).await.unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &ob, pb2, access)
        .await
        .unwrap();
    assert_eq!(managed_rows(&pool, pb2).await.len(), 1);
    db::delete_source(&pool, PUBLIC_URL, &oa, shared.id)
        .await
        .unwrap();
    assert!(managed_rows(&pool, pb2).await.is_empty());
    assert!(key_hash(&pool, pb2).await.is_none());
    assert_eq!(managed_rows(&pool, pb3).await, pb3_row);
}

#[tokio::test]
async fn key_is_stored_hashed() {
    let Some((url, pool)) = setup("key_is_stored_hashed").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let p = profile(a, 4);
    create_profile(&pool, p, false).await;
    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    assign(&pool, a, source.id, p).await;
    let rows = managed_rows(&pool, p).await;
    let key = key_of(&rows[0].0);
    let stored = key_hash(&pool, p).await.unwrap();
    assert_ne!(stored, key);
    assert_eq!(stored.len(), 64);
    // The plaintext key appears nowhere in Tivio's own tables.
    let found: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tivio.profile_addon_keys t
                         WHERE strpos(t::text, $1) > 0)",
    )
    .bind(key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!found);
}

#[tokio::test]
async fn rotate_replaces_key_and_url() {
    let Some((url, pool)) = setup("rotate_replaces_key_and_url").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let p = profile(a, 5);
    create_profile(&pool, p, false).await;
    // No key yet.
    let err = addon_rows::rotate_profile_key(&pool, PUBLIC_URL, p)
        .await
        .unwrap_err();
    assert!(matches!(err, db::Error::NotFound), "{err:?}");

    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    assign(&pool, a, source.id, p).await;
    let old = managed_rows(&pool, p).await[0].0.clone();
    let old_hash = key_hash(&pool, p).await.unwrap();

    let new_key = addon_rows::rotate_profile_key(&pool, PUBLIC_URL, p)
        .await
        .unwrap();
    let rows = managed_rows(&pool, p).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].0,
        format!("{PUBLIC_URL}/addon/{new_key}/manifest.json")
    );
    assert_ne!(rows[0].0, old);
    let new_hash = key_hash(&pool, p).await.unwrap();
    assert_ne!(new_hash, old_hash);
    assert_eq!(new_hash, tivio::crypto::hash_addon_key(&new_key));
    let rotated: bool = sqlx::query_scalar(
        "SELECT rotated_at IS NOT NULL FROM tivio.profile_addon_keys
          WHERE user_id = $1 AND profile_index = $2",
    )
    .bind(a)
    .bind(5i16)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(rotated);
}

#[tokio::test]
async fn profile_without_profiles_row_gets_managed_row() {
    let Some((url, pool)) = setup("profile_without_profiles_row_gets_managed_row").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    // Profile 1 has add-ons (auth trigger) but no public.profiles row.
    let p1 = profile(a, 1);
    let profiles: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.profiles WHERE user_id = $1")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(profiles, 0);
    let unmanaged_before = all_rows(&pool, p1).await;
    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();

    assign(&pool, a, source.id, p1).await;
    let rows = managed_rows(&pool, p1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1.as_deref(), Some("Tivio"));
    assert_eq!(
        key_hash(&pool, p1).await,
        Some(tivio::crypto::hash_addon_key(key_of(&rows[0].0)))
    );

    db::unassign_profile(&pool, PUBLIC_URL, &actor(a), p1, source.id)
        .await
        .unwrap();
    assert!(managed_rows(&pool, p1).await.is_empty());
    assert!(key_hash(&pool, p1).await.is_none());
    // Assigning shifted the other rows by one; removing the managed row leaves
    // that gap, so compare everything but the order.
    let without_order = |rows: Vec<(String, Option<String>, i32, Option<String>)>| {
        rows.into_iter()
            .map(|(url, name, _, managed)| (url, name, managed))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        without_order(all_rows(&pool, p1).await),
        without_order(unmanaged_before)
    );
}

// ---------------------------------------------------------------------------
// Right to request (Radarr/Sonarr)
// ---------------------------------------------------------------------------

/// The services are one row per kind for the whole database: the tests
/// that change them run one at a time.
static SERVICE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Removes both services, then stores Radarr, `complete` or without the
/// minimum availability.
async fn only_radarr(pool: &PgPool, complete: bool) {
    sqlx::query("DELETE FROM tivio.request_services")
        .execute(pool)
        .await
        .unwrap();
    db::requests::save_request_service(
        pool,
        &KEY,
        PUBLIC_URL,
        &Actor::Root,
        ServiceKind::Radarr,
        db::requests::ServiceUpdate {
            url: "http://radarr.local:7878".to_owned(),
            api_key: Some("k".to_owned()),
            quality_profile_id: Some(4),
            quality_profile_name: Some("1080p eigen".to_owned()),
            root_folder_path: Some("/movies".to_owned()),
            minimum_availability: complete.then(|| "released".to_owned()),
        },
    )
    .await
    .unwrap();
}

async fn set_right(pool: &PgPool, p: ProfileRef, on: bool) {
    db::requests::set_may_request(pool, PUBLIC_URL, &Actor::Root, p, on)
        .await
        .unwrap();
}

#[tokio::test]
async fn request_right_with_complete_service_gets_addon_row() {
    let Some((url, pool)) = setup("request_right_with_complete_service_gets_addon_row").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (a, _) = common::create_user(&url).await;
    // Profile 1 without a public.profiles row and without a source.
    let p = profile(a, 1);
    set_right(&pool, p, true).await;
    let rows = managed_rows(&pool, p).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(key_hash(&pool, p).await.is_some());

    set_right(&pool, p, false).await;
    assert!(managed_rows(&pool, p).await.is_empty());
    assert!(key_hash(&pool, p).await.is_none());
}

#[tokio::test]
async fn incomplete_service_gives_no_row() {
    let Some((url, pool)) = setup("incomplete_service_gives_no_row").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, false).await;
    let (a, _) = common::create_user(&url).await;
    let p = profile(a, 1);
    set_right(&pool, p, true).await;
    assert!(managed_rows(&pool, p).await.is_empty());

    // Completing the service gives every profile with the right its row.
    only_radarr(&pool, true).await;
    assert_eq!(managed_rows(&pool, p).await.len(), 1);
}

#[tokio::test]
async fn deleting_the_service_removes_rights_only_rows() {
    let Some((url, pool)) = setup("deleting_the_service_removes_rights_only_rows").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (a, _) = common::create_user(&url).await;
    let rights_only = profile(a, 1);
    let with_source = profile(a, 2);
    create_profile(&pool, with_source, false).await;
    let source = db::create_source(&pool, &KEY, &actor(a), Some(a), jellyfin())
        .await
        .unwrap();
    assign(&pool, a, source.id, with_source).await;
    set_right(&pool, rights_only, true).await;
    set_right(&pool, with_source, true).await;
    assert_eq!(managed_rows(&pool, rights_only).await.len(), 1);
    let kept = managed_rows(&pool, with_source).await;
    assert_eq!(kept.len(), 1);

    db::requests::delete_request_service(&pool, PUBLIC_URL, &Actor::Root, ServiceKind::Radarr)
        .await
        .unwrap();
    assert!(managed_rows(&pool, rights_only).await.is_empty());
    assert_eq!(managed_rows(&pool, with_source).await, kept);
}

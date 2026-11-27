mod common;

use serde_json::json;
use sqlx::PgPool;
use tivio::addon_rows;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType, UserId};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
const INSTANCE: db::Instance = db::Instance {
    key: &KEY,
    public_url: PUBLIC_URL,
};

fn actor(user_id: UserId) -> Actor {
    Actor {
        user_id,
        is_admin: false,
    }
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
        public_url: "https://jelly.example".to_owned(),
        config: json!({}),
        secret: None,
    }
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
    let source = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();
    assert!(managed_rows(&pool, p).await.is_empty());
    assert!(key_hash(&pool, p).await.is_none());

    db::assign(&pool, INSTANCE, &actor(a), source.id, p, None, 0)
        .await
        .unwrap();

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
    let second = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &actor(a), second.id, p, None, 1)
        .await
        .unwrap();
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
    let source = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tivio.profile_sources (source_id, user_id, profile_index) VALUES ($1, $2, $3)",
    )
    .bind(source.id)
    .bind(a)
    .bind(3i16)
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
    let first = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();
    let second = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &actor(a), first.id, p, None, 0)
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &actor(a), second.id, p, None, 1)
        .await
        .unwrap();
    let unmanaged_before = all_rows(&pool, p).await.len() - 1;

    db::unassign(&pool, PUBLIC_URL, &actor(a), first.id, p)
        .await
        .unwrap();
    assert_eq!(managed_rows(&pool, p).await.len(), 1);
    assert!(key_hash(&pool, p).await.is_some());

    db::unassign(&pool, PUBLIC_URL, &actor(a), second.id, p)
        .await
        .unwrap();
    assert!(managed_rows(&pool, p).await.is_empty());
    assert!(key_hash(&pool, p).await.is_none());
    // The profile's own add-ons stay.
    assert_eq!(all_rows(&pool, p).await.len(), unmanaged_before);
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
    let source = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &actor(a), source.id, p1, None, 0)
        .await
        .unwrap();
    assert!(all_rows(&pool, p3).await.is_empty());

    db::assign(&pool, INSTANCE, &actor(a), source.id, p3, None, 0)
        .await
        .unwrap();

    let rows = all_rows(&pool, p3).await;
    let summary: Vec<(Option<String>, i32, Option<String>)> = rows
        .iter()
        .map(|(_, name, order, managed)| (name.clone(), *order, managed.clone()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Some("Tivio".to_owned()), 0, Some("tivio".to_owned())),
            (Some("X".to_owned()), 0, None),
            (Some("Y".to_owned()), 1, None),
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
    let (oa, ob) = (actor(a), actor(b));
    let (pb2, pb3, pb4) = (profile(b, 2), profile(b, 3), profile(b, 4));
    for p in [pb2, pb3, pb4] {
        create_profile(&pool, p, false).await;
    }
    let shared = db::create_source(&pool, &KEY, &oa, a, jellyfin())
        .await
        .unwrap();
    let credential = AccessCredential::Jellyfin {
        user_id: "jf-user".to_owned(),
        token: "tok-b".to_owned(),
    }
    .to_json();
    db::offer_source(&pool, &KEY, &oa, shared.id, b, &credential)
        .await
        .unwrap();
    db::decide_offer(&pool, PUBLIC_URL, &ob, shared.id, b, true)
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &ob, shared.id, pb2, None, 0)
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &ob, shared.id, pb3, None, 0)
        .await
        .unwrap();
    // Profile 3 also has an own source and keeps its row.
    let own = db::create_source(&pool, &KEY, &ob, b, jellyfin())
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &ob, own.id, pb3, None, 1)
        .await
        .unwrap();
    let pb3_row = managed_rows(&pool, pb3).await;
    assert_eq!(pb3_row.len(), 1);

    db::revoke_offer(&pool, PUBLIC_URL, &oa, shared.id, b)
        .await
        .unwrap();
    assert!(managed_rows(&pool, pb2).await.is_empty());
    assert!(key_hash(&pool, pb2).await.is_none());
    assert_eq!(managed_rows(&pool, pb3).await, pb3_row);

    // Declining an accepted offer does the same.
    db::offer_source(&pool, &KEY, &oa, shared.id, b, &credential)
        .await
        .unwrap();
    db::decide_offer(&pool, PUBLIC_URL, &ob, shared.id, b, true)
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &ob, shared.id, pb4, None, 0)
        .await
        .unwrap();
    assert_eq!(managed_rows(&pool, pb4).await.len(), 1);
    db::decide_offer(&pool, PUBLIC_URL, &ob, shared.id, b, false)
        .await
        .unwrap();
    assert!(managed_rows(&pool, pb4).await.is_empty());

    // Deleting a source too.
    db::offer_source(&pool, &KEY, &oa, shared.id, b, &credential)
        .await
        .unwrap();
    db::decide_offer(&pool, PUBLIC_URL, &ob, shared.id, b, true)
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &ob, shared.id, pb2, None, 0)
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
    let source = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &actor(a), source.id, p, None, 0)
        .await
        .unwrap();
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

    let source = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();
    db::assign(&pool, INSTANCE, &actor(a), source.id, p, None, 0)
        .await
        .unwrap();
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
    let source = db::create_source(&pool, &KEY, &actor(a), a, jellyfin())
        .await
        .unwrap();

    db::assign(&pool, INSTANCE, &actor(a), source.id, p1, None, 0)
        .await
        .unwrap();
    let rows = managed_rows(&pool, p1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1.as_deref(), Some("Tivio"));
    assert_eq!(
        key_hash(&pool, p1).await,
        Some(tivio::crypto::hash_addon_key(key_of(&rows[0].0)))
    );

    db::unassign(&pool, PUBLIC_URL, &actor(a), source.id, p1)
        .await
        .unwrap();
    assert!(managed_rows(&pool, p1).await.is_empty());
    assert!(key_hash(&pool, p1).await.is_none());
    assert_eq!(all_rows(&pool, p1).await, unmanaged_before);
}

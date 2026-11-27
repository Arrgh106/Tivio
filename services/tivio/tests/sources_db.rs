mod common;

use serde_json::json;
use sqlx::PgPool;
use tivio::db::{
    self, AccessCredential, Actor, Credential, Error, NewSource, ProfileRef, SecretChange,
    SourceSecret, SourceType, UpdateSource, UserId,
};

const KEY: [u8; 32] = common::SECRET_KEY;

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

fn jellyfin(secret: Option<&str>) -> NewSource {
    NewSource {
        kind: SourceType::Jellyfin,
        name: "Jellyfin Keller".to_owned(),
        internal_url: Some("http://192.168.3.28:8096".to_owned()),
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

fn access(token: &str) -> Vec<u8> {
    AccessCredential::Jellyfin {
        user_id: "jf-user".to_owned(),
        token: token.to_owned(),
    }
    .to_json()
}

async fn setup(test: &str) -> Option<(String, PgPool)> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    Some((url, pool))
}

#[tokio::test]
async fn owner_sees_own_source_other_gets_none() {
    let Some((url, pool)) = setup("owner_sees_own_source_other_gets_none").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();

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
async fn admin_sees_all() {
    let Some((url, pool)) = setup("admin_sees_all").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (admin, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();
    let admin = Actor {
        user_id: admin,
        is_admin: true,
    };
    let seen = db::get_source_for(&pool, &admin, source.id).await.unwrap();
    assert_eq!(seen.map(|s| s.owner_user_id), Some(a));
}

#[tokio::test]
async fn assign_foreign_without_offer_forbidden() {
    let Some((url, pool)) = setup("assign_foreign_without_offer_forbidden").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();

    let err = db::assign(&pool, &KEY, source.id, profile(b, 1), None, 0)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Forbidden), "{err:?}");

    // A pending (not yet accepted) offer does not allow it either.
    db::offer_source(&pool, &KEY, source.id, b, &access("tok-b"))
        .await
        .unwrap();
    let err = db::assign(&pool, &KEY, source.id, profile(b, 1), None, 0)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Forbidden), "{err:?}");

    db::decide_offer(&pool, source.id, b, true).await.unwrap();
    db::assign(&pool, &KEY, source.id, profile(b, 1), None, 0)
        .await
        .unwrap();
    let assigned = db::assignments_for_profile(&pool, &KEY, profile(b, 1))
        .await
        .unwrap();
    assert_eq!(assigned.len(), 1);
    assert_eq!(assigned[0].source.id, source.id);

    // A per-profile credential is only for the owner's own profiles.
    let err = db::assign(
        &pool,
        &KEY,
        source.id,
        profile(b, 2),
        Some(&access("own")),
        0,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::Forbidden), "{err:?}");
}

#[tokio::test]
async fn declining_offer_removes_recipient_assignments() {
    let Some((url, pool)) = setup("declining_offer_removes_recipient_assignments").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();
    db::offer_source(&pool, &KEY, source.id, b, &access("tok-b"))
        .await
        .unwrap();
    db::decide_offer(&pool, source.id, b, true).await.unwrap();
    db::assign(&pool, &KEY, source.id, profile(b, 4), None, 0)
        .await
        .unwrap();

    let affected = db::decide_offer(&pool, source.id, b, false).await.unwrap();
    assert_eq!(affected, vec![profile(b, 4)]);
    assert!(
        db::assignments_for_profile(&pool, &KEY, profile(b, 4))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn offer_needs_credential_and_foreign_recipient() {
    let Some((url, pool)) = setup("offer_needs_credential_and_foreign_recipient").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();
    let err = db::offer_source(&pool, &KEY, source.id, b, b"")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");
    let err = db::offer_source(&pool, &KEY, source.id, a, &access("self"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");
    let err = db::offer_source(&pool, &KEY, uuid::Uuid::new_v4(), b, &access("x"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound), "{err:?}");
}

#[tokio::test]
async fn revoke_removes_recipient_assignments() {
    let Some((url, pool)) = setup("revoke_removes_recipient_assignments").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();
    db::assign(&pool, &KEY, source.id, profile(a, 1), None, 0)
        .await
        .unwrap();
    db::offer_source(&pool, &KEY, source.id, b, &access("tok-b"))
        .await
        .unwrap();
    db::decide_offer(&pool, source.id, b, true).await.unwrap();
    db::assign(&pool, &KEY, source.id, profile(b, 2), None, 0)
        .await
        .unwrap();
    db::assign(&pool, &KEY, source.id, profile(b, 3), None, 1)
        .await
        .unwrap();

    let mut affected = db::revoke_offer(&pool, source.id, b).await.unwrap();
    affected.sort_by_key(|p| p.profile_index);
    assert_eq!(affected, vec![profile(b, 2), profile(b, 3)]);
    for index in [2, 3] {
        assert!(
            db::assignments_for_profile(&pool, &KEY, profile(b, index))
                .await
                .unwrap()
                .is_empty()
        );
    }
    // The owner's own assignment stays.
    assert_eq!(
        db::assignments_for_profile(&pool, &KEY, profile(a, 1))
            .await
            .unwrap()
            .len(),
        1
    );
    // The offer is gone, so assigning again is forbidden.
    let err = db::assign(&pool, &KEY, source.id, profile(b, 2), None, 0)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Forbidden), "{err:?}");
    let err = db::revoke_offer(&pool, source.id, b).await.unwrap_err();
    assert!(matches!(err, Error::NotFound), "{err:?}");
}

#[tokio::test]
async fn delete_source_cascades() {
    let Some((url, pool)) = setup("delete_source_cascades").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, a, jellyfin(Some("admin-key")))
        .await
        .unwrap();
    db::assign(&pool, &KEY, source.id, profile(a, 1), None, 0)
        .await
        .unwrap();
    db::offer_source(&pool, &KEY, source.id, b, &access("tok-b"))
        .await
        .unwrap();
    db::decide_offer(&pool, source.id, b, true).await.unwrap();
    db::assign(&pool, &KEY, source.id, profile(b, 5), None, 0)
        .await
        .unwrap();

    let mut affected = db::delete_source(&pool, source.id).await.unwrap();
    affected.sort_by_key(|p| (p.user_id == b, p.profile_index));
    assert_eq!(affected, vec![profile(a, 1), profile(b, 5)]);

    assert!(
        db::get_source_for(&pool, &actor(a), source.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::assignments_for_profile(&pool, &KEY, profile(b, 5))
            .await
            .unwrap()
            .is_empty()
    );
    let offers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.source_offers WHERE source_id = $1")
            .bind(source.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(offers, 0);
    let err = db::delete_source(&pool, source.id).await.unwrap_err();
    assert!(matches!(err, Error::NotFound), "{err:?}");
}

#[tokio::test]
async fn credential_precedence() {
    let Some((url, pool)) = setup("credential_precedence").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let (b, _) = common::create_user(&url).await;
    let source = db::create_source(&pool, &KEY, a, jellyfin(Some("admin-key")))
        .await
        .unwrap();
    let wide = SourceSecret::JellyfinAdmin {
        admin_key: "admin-key".to_owned(),
    }
    .to_json();

    // Own profile with its own credential.
    db::assign(
        &pool,
        &KEY,
        source.id,
        profile(a, 1),
        Some(&access("tok-a1")),
        0,
    )
    .await
    .unwrap();
    let got = db::assignments_for_profile(&pool, &KEY, profile(a, 1))
        .await
        .unwrap();
    assert!(matches!(&got[0].credential, Credential::Profile(c) if *c == access("tok-a1")));

    // Own profile without one: the source-wide secret.
    db::assign(&pool, &KEY, source.id, profile(a, 2), None, 0)
        .await
        .unwrap();
    let got = db::assignments_for_profile(&pool, &KEY, profile(a, 2))
        .await
        .unwrap();
    assert!(matches!(&got[0].credential, Credential::SourceWide(c) if *c == wide));

    // Recipient: the offer credential, never the owner's source-wide secret.
    db::offer_source(&pool, &KEY, source.id, b, &access("tok-b"))
        .await
        .unwrap();
    db::decide_offer(&pool, source.id, b, true).await.unwrap();
    db::assign(&pool, &KEY, source.id, profile(b, 1), None, 0)
        .await
        .unwrap();
    let got = db::assignments_for_profile(&pool, &KEY, profile(b, 1))
        .await
        .unwrap();
    assert!(matches!(&got[0].credential, Credential::Offer(c) if *c == access("tok-b")));

    // A new offer credential replaces the old one and keeps the offer accepted.
    let affected = db::offer_source(&pool, &KEY, source.id, b, &access("tok-b2"))
        .await
        .unwrap();
    assert_eq!(affected, vec![profile(b, 1)]);
    let got = db::assignments_for_profile(&pool, &KEY, profile(b, 1))
        .await
        .unwrap();
    assert!(matches!(&got[0].credential, Credential::Offer(c) if *c == access("tok-b2")));

    // No secret anywhere: none.
    let plain = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();
    db::assign(&pool, &KEY, plain.id, profile(a, 3), None, 0)
        .await
        .unwrap();
    let got = db::assignments_for_profile(&pool, &KEY, profile(a, 3))
        .await
        .unwrap();
    assert!(matches!(got[0].credential, Credential::None));
}

#[tokio::test]
async fn assignments_ordered_and_unassign() {
    let Some((url, pool)) = setup("assignments_ordered_and_unassign").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let first = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();
    let second = db::create_source(&pool, &KEY, a, jellyfin(None))
        .await
        .unwrap();
    db::assign(&pool, &KEY, first.id, profile(a, 1), None, 5)
        .await
        .unwrap();
    db::assign(&pool, &KEY, second.id, profile(a, 1), None, 1)
        .await
        .unwrap();
    let ids: Vec<_> = db::assignments_for_profile(&pool, &KEY, profile(a, 1))
        .await
        .unwrap()
        .into_iter()
        .map(|x| x.source.id)
        .collect();
    assert_eq!(ids, vec![second.id, first.id]);

    db::unassign(&pool, second.id, profile(a, 1)).await.unwrap();
    let ids: Vec<_> = db::assignments_for_profile(&pool, &KEY, profile(a, 1))
        .await
        .unwrap()
        .into_iter()
        .map(|x| x.source.id)
        .collect();
    assert_eq!(ids, vec![first.id]);
    let err = db::unassign(&pool, second.id, profile(a, 1))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound), "{err:?}");

    let err = db::assign(&pool, &KEY, first.id, profile(a, 7), None, 0)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");
}

#[tokio::test]
async fn secrets_not_in_source_struct() {
    let Some((url, pool)) = setup("secrets_not_in_source_struct").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let secret = "very-secret-admin-key-4711";
    let source = db::create_source(&pool, &KEY, a, jellyfin(Some(secret)))
        .await
        .unwrap();
    assert!(!serde_json::to_string(&source).unwrap().contains(secret));
    assert!(!format!("{source:?}").contains(secret));
    let loaded = db::get_source_for(&pool, &actor(a), source.id)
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
    let plain = db::source_secret(&pool, &KEY, source.id)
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
    let source = db::create_source(&pool, &KEY, a, jellyfin(Some("old")))
        .await
        .unwrap();
    db::assign(&pool, &KEY, source.id, profile(a, 2), None, 0)
        .await
        .unwrap();
    let change = |secret| UpdateSource {
        name: "Neu".to_owned(),
        internal_url: None,
        public_url: "https://neu.example".to_owned(),
        config: json!({"x": 1}),
        secret,
    };

    let (updated, affected) = db::update_source(&pool, &KEY, source.id, change(SecretChange::Keep))
        .await
        .unwrap();
    assert_eq!(updated.name, "Neu");
    assert_eq!(updated.internal_url, None);
    assert_eq!(affected, vec![profile(a, 2)]);
    let secret = db::source_secret(&pool, &KEY, source.id)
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
        &KEY,
        source.id,
        change(SecretChange::Set(new.clone())),
    )
    .await
    .unwrap();
    assert_eq!(
        db::source_secret(&pool, &KEY, source.id).await.unwrap(),
        Some(new)
    );

    db::update_source(&pool, &KEY, source.id, change(SecretChange::Clear))
        .await
        .unwrap();
    assert_eq!(
        db::source_secret(&pool, &KEY, source.id).await.unwrap(),
        None
    );

    let err = db::update_source(
        &pool,
        &KEY,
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
    let mut xtream = jellyfin(Some("k"));
    xtream.kind = SourceType::Xtream;
    let err = db::create_source(&pool, &KEY, a, xtream).await.unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err:?}");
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

#[test]
fn credentials_debug_is_redacted() {
    let c = Credential::Offer(b"{\"token\":\"geheim\"}".to_vec());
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
        Some(xtream)
    );
    assert_eq!(
        SourceSecret::parse(SourceType::Plex, b"null").unwrap(),
        None
    );
    assert_eq!(SourceSecret::parse(SourceType::Plex, b"").unwrap(), None);
    assert!(SourceSecret::parse(SourceType::Plex, br#"{"admin_key":"k"}"#).is_err());
}

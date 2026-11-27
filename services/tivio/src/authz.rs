//! Authorization rules for sources, offers and assignments (spec 7.2).
//!
//! Pure functions; the database layer additionally enforces that a source only
//! reaches a foreign account's profiles through an accepted offer.

use crate::db::{Actor, ProfileRef, Source, UserId};

/// Edit, delete, offer, see credentials: admins and the owner.
pub fn can_manage_source(actor: &Actor, source: &Source) -> bool {
    actor.is_admin || actor.user_id == source.owner_user_id
}

/// Assign `source` to `target`: admins, or the account owning the target
/// profile if it owns the source or has accepted an offer for it.
pub fn can_assign(
    actor: &Actor,
    source: &Source,
    target: &ProfileRef,
    accepted_offer: bool,
) -> bool {
    actor.is_admin
        || (target.user_id == actor.user_id
            && (source.owner_user_id == actor.user_id || accepted_offer))
}

/// Accept or decline an offer made to `to_user_id`: admins and the recipient.
pub fn can_decide_offer(actor: &Actor, to_user_id: UserId) -> bool {
    actor.is_admin || actor.user_id == to_user_id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::SourceType;
    use uuid::Uuid;

    fn user(user_id: UserId) -> Actor {
        Actor {
            user_id,
            is_admin: false,
        }
    }

    fn source(owner: UserId) -> Source {
        Source {
            id: Uuid::new_v4(),
            owner_user_id: owner,
            kind: SourceType::Plex,
            name: "Plex".to_owned(),
            internal_url: None,
            public_url: "https://plex.example".to_owned(),
            config: serde_json::json!({}),
        }
    }

    fn profile(user_id: UserId, profile_index: i16) -> ProfileRef {
        ProfileRef {
            user_id,
            profile_index,
        }
    }

    #[test]
    fn manage_only_owner_or_admin() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let s = source(a);
        assert!(can_manage_source(&user(a), &s));
        assert!(!can_manage_source(&user(b), &s));
        let admin = Actor {
            user_id: b,
            is_admin: true,
        };
        assert!(can_manage_source(&admin, &s));
    }

    #[test]
    fn assign_rules() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let s = source(a);
        // Owner, own profiles.
        assert!(can_assign(&user(a), &s, &profile(a, 1), false));
        // Owner may not place its source into another account's profiles.
        assert!(!can_assign(&user(a), &s, &profile(b, 1), true));
        // Recipient only with an accepted offer, only own profiles.
        assert!(!can_assign(&user(b), &s, &profile(b, 1), false));
        assert!(can_assign(&user(b), &s, &profile(b, 1), true));
        let c = Uuid::new_v4();
        assert!(!can_assign(&user(b), &s, &profile(c, 1), true));
        let admin = Actor {
            user_id: c,
            is_admin: true,
        };
        assert!(can_assign(&admin, &s, &profile(b, 2), true));
    }

    #[test]
    fn decide_only_recipient_or_admin() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert!(can_decide_offer(&user(b), b));
        assert!(!can_decide_offer(&user(a), b));
        let admin = Actor {
            user_id: a,
            is_admin: true,
        };
        assert!(can_decide_offer(&admin, b));
    }
}

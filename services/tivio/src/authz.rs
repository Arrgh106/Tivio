//! Authorization rules for sources (spec 7.2).
//!
//! Pure functions; the database layer adds the rules that depend on stored
//! state (source status, who holds an access), see `crate::db`.

use crate::db::{Actor, Source};

/// See, edit and delete a source, see its access pool: admins and the owner.
pub fn can_manage_source(actor: &Actor, source: &Source) -> bool {
    actor.is_admin || actor.user_id == source.owner_user_id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{SourceStatus, SourceType, UserId};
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
            status: SourceStatus::Private,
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
}

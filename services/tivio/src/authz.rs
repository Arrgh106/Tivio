//! Authorization rules for sources (spec 7.2).
//!
//! Pure functions; the database layer adds the rules that depend on stored
//! state (source status, who holds an access), see `crate::db`.

use crate::db::{Actor, Source};

/// See, edit and delete a source, see its access pool: Root and the owner.
/// A source of Root (no owning account) is Root's alone; no user account has
/// administration rights.
pub fn can_manage_source(actor: &Actor, source: &Source) -> bool {
    actor.is_root() || actor.owns(source.owner_user_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{SourceStatus, SourceType, UserId};
    use uuid::Uuid;

    fn source(owner: Option<UserId>) -> Source {
        Source {
            id: Uuid::new_v4(),
            owner_user_id: owner,
            kind: SourceType::Plex,
            name: "Plex".to_owned(),
            internal_url: None,
            home_url: None,
            public_url: "https://plex.example".to_owned(),
            config: serde_json::json!({}),
            status: if owner.is_none() {
                SourceStatus::Accepted
            } else {
                SourceStatus::Private
            },
        }
    }

    #[test]
    fn users_manage_only_their_own_sources() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let s = source(Some(a));
        assert!(can_manage_source(&Actor::User(a), &s));
        assert!(!can_manage_source(&Actor::User(b), &s));
    }

    #[test]
    fn root_manages_every_source() {
        let a = Uuid::new_v4();
        assert!(can_manage_source(&Actor::Root, &source(Some(a))));
        assert!(can_manage_source(&Actor::Root, &source(None)));
    }

    #[test]
    fn no_user_manages_root_sources() {
        // Also not the nil id or any other account id: a user is never Root.
        let root_source = source(None);
        for user in [Uuid::nil(), Uuid::new_v4(), Uuid::max()] {
            assert!(!can_manage_source(&Actor::User(user), &root_source));
        }
    }

    #[test]
    fn actor_roles() {
        let a = Uuid::new_v4();
        assert!(Actor::Root.is_root());
        assert_eq!(Actor::Root.user_id(), None);
        assert_eq!(Actor::Root.kind(), "root");
        assert!(Actor::Root.owns(None));
        assert!(!Actor::Root.owns(Some(a)));

        let user = Actor::User(a);
        assert!(!user.is_root());
        assert_eq!(user.user_id(), Some(a));
        assert_eq!(user.kind(), "user");
        assert!(user.owns(Some(a)));
        assert!(!user.owns(None));
        assert!(!user.owns(Some(Uuid::new_v4())));
    }
}

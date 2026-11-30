BEGIN;

-- Tivio: the Root account (spec "Root-Konto", 2026-11-30). Exactly one
-- administration account that belongs to Tivio itself, not to GoTrue: it
-- has no profiles and cannot sign in to the apps. It replaces the admin flag
-- of user accounts (tivio.instance_admins), which goes away here: after this
-- migration no user account has administration rights. Accounts, profiles,
-- sources, accesses, grants and submissions stay as they are; sources of
-- former admin accounts stay ordinary sources of their account (no takeover).

-------------------------------------------------------------------------------
-- Root account and its sessions. tivio_private is not reachable through
-- PostgREST; tivio_app gets exactly these two tables in it.
-------------------------------------------------------------------------------

-- Singleton: the primary key can only be true, so there is at most one row.
-- The user name has no '@', so the login page tells it apart from an e-mail.
CREATE TABLE IF NOT EXISTS tivio_private.root_account (
    id boolean PRIMARY KEY DEFAULT true CHECK (id),
    username text NOT NULL CHECK (
        username = btrim(username) AND username <> '' AND strpos(username, '@') = 0
    ),
    password_hash text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    password_changed_at timestamptz NOT NULL DEFAULT now()
);

-- Server-side Root sessions: only the hash of the cookie token is stored, so
-- the table never holds a usable session. Resetting the password deletes all.
CREATE TABLE IF NOT EXISTS tivio_private.root_sessions (
    token_hash bytea PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    last_seen_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_tivio_root_sessions_expires ON tivio_private.root_sessions (expires_at);

REVOKE ALL ON TABLE tivio_private.root_account FROM PUBLIC;
REVOKE ALL ON TABLE tivio_private.root_sessions FROM PUBLIC;
GRANT USAGE ON SCHEMA tivio_private TO tivio_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON tivio_private.root_account TO tivio_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON tivio_private.root_sessions TO tivio_app;

-------------------------------------------------------------------------------
-- Sources of the Root account: owner_user_id NULL. They are always accepted
-- (like the sources of instance admins before). Sources of accounts keep
-- their owner; deleting the account still deletes them.
-------------------------------------------------------------------------------
ALTER TABLE tivio.sources ALTER COLUMN owner_user_id DROP NOT NULL;
COMMENT ON COLUMN tivio.sources.owner_user_id IS
    'Owning account; NULL = source of the Root account, which is always accepted.';

ALTER TABLE tivio.sources DROP CONSTRAINT IF EXISTS sources_root_accepted;
ALTER TABLE tivio.sources
    ADD CONSTRAINT sources_root_accepted CHECK (owner_user_id IS NOT NULL OR status = 'accepted');

-------------------------------------------------------------------------------
-- Audit log: who acted. Root has no account id (actor_user_id NULL,
-- actor_kind 'root'); accounts act as 'user'. Existing entries were all
-- written by accounts.
-------------------------------------------------------------------------------
ALTER TABLE tivio.audit_log ADD COLUMN IF NOT EXISTS actor_kind text NOT NULL DEFAULT 'user';
ALTER TABLE tivio.audit_log ALTER COLUMN actor_kind DROP DEFAULT;

ALTER TABLE tivio.audit_log DROP CONSTRAINT IF EXISTS audit_log_actor_kind_check;
ALTER TABLE tivio.audit_log
    ADD CONSTRAINT audit_log_actor_kind_check CHECK (
        actor_kind IN ('root', 'user') AND (actor_kind = 'user' OR actor_user_id IS NULL)
    );

-------------------------------------------------------------------------------
-- No account keeps administration rights. The sources of former admin
-- accounts keep their status (accepted) and owner, and follow the account
-- rules from now on.
-------------------------------------------------------------------------------
DROP TABLE IF EXISTS tivio.instance_admins;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000019')
ON CONFLICT (version) DO NOTHING;

COMMIT;

BEGIN;

-- Tivio: sources get a status and a pool of accesses. An access belongs to at
-- most one account (the grant); a profile assignment points to one access that
-- is granted to the profile's account. Replaces the offers between accounts
-- (source_offers) and the per-profile credential (profile_sources.credential_enc).

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type t JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
                   WHERE n.nspname = 'tivio' AND t.typname = 'source_status') THEN
        CREATE TYPE tivio.source_status AS ENUM ('private', 'submitted', 'accepted', 'rejected');
    END IF;
END
$$;

-- private: only the owner uses it; submitted: waits for the admin; accepted:
-- the admin may grant its accesses to other accounts; rejected. Sources of
-- instance admins are always accepted.
ALTER TABLE tivio.sources
    ADD COLUMN IF NOT EXISTS status tivio.source_status NOT NULL DEFAULT 'private';

-- instance_admins is dropped by migration 19 (Root account); this takeover
-- only runs while it still exists.
DO $$
BEGIN
    IF to_regclass('tivio.instance_admins') IS NOT NULL THEN
        EXECUTE 'UPDATE tivio.sources s SET status = ''accepted''
                  WHERE EXISTS (SELECT 1 FROM tivio.instance_admins a
                                 WHERE a.user_id = s.owner_user_id)';
    END IF;
END
$$;

CREATE INDEX IF NOT EXISTS idx_tivio_sources_status ON tivio.sources (status);

-- credential_enc: AES-256-GCM, AAD 'access:{id}'. Rows taken over from the
-- old model keep their ciphertext and the AAD it was sealed with
-- (legacy_aad, bound to the same source) until the credential is overwritten.
-- granted_to has no grant row of its own: at most one account by design.
CREATE TABLE IF NOT EXISTS tivio.source_accesses (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source_id uuid NOT NULL REFERENCES tivio.sources(id) ON DELETE CASCADE,
    label text NOT NULL CHECK (label = btrim(label) AND label <> ''),
    credential_enc bytea NOT NULL,
    legacy_aad text CHECK (
        legacy_aad IS NULL
        OR legacy_aad = 'source:' || source_id::text
        OR legacy_aad LIKE 'profile_source:' || source_id::text || ':%'
    ),
    granted_to uuid REFERENCES auth.users(id) ON DELETE SET NULL,
    granted_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT source_accesses_label_key UNIQUE (source_id, label),
    -- Targets of the composite foreign keys of profile_sources.
    CONSTRAINT source_accesses_id_source_key UNIQUE (id, source_id),
    CONSTRAINT source_accesses_id_granted_key UNIQUE (id, granted_to)
);

CREATE INDEX IF NOT EXISTS idx_tivio_source_accesses_granted ON tivio.source_accesses (granted_to);

GRANT ALL ON tivio.source_accesses TO tivio_app;

-------------------------------------------------------------------------------
-- Take over the old data (spec, clarification 2), only while the old column
-- still exists:
-- - every own-profile assignment with its own credential becomes an access
--   "Profil N" granted to the owner;
-- - the source-wide Xtream login becomes the access "Standard" granted to the
--   owner, used by the owner's Xtream assignments without own credential;
-- - the Jellyfin admin key stays the source's admin key, no access;
-- - every other assignment (no access, or through an offer) is dropped.
-------------------------------------------------------------------------------
ALTER TABLE tivio.profile_sources ADD COLUMN IF NOT EXISTS access_id uuid;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM information_schema.columns
                WHERE table_schema = 'tivio' AND table_name = 'profile_sources'
                  AND column_name = 'credential_enc') THEN
        INSERT INTO tivio.source_accesses
            (source_id, label, credential_enc, legacy_aad, granted_to, granted_at)
        SELECT ps.source_id, 'Profil ' || ps.profile_index, ps.credential_enc,
               'profile_source:' || ps.source_id || ':' || ps.user_id || ':' || ps.profile_index,
               ps.user_id, now()
          FROM tivio.profile_sources ps
          JOIN tivio.sources s ON s.id = ps.source_id
         WHERE ps.credential_enc IS NOT NULL AND ps.user_id = s.owner_user_id;

        UPDATE tivio.profile_sources ps SET access_id = a.id
          FROM tivio.sources s, tivio.source_accesses a
         WHERE s.id = ps.source_id
           AND ps.credential_enc IS NOT NULL AND ps.user_id = s.owner_user_id
           AND a.source_id = ps.source_id AND a.label = 'Profil ' || ps.profile_index;

        INSERT INTO tivio.source_accesses
            (source_id, label, credential_enc, legacy_aad, granted_to, granted_at)
        SELECT s.id, 'Standard', s.secret_enc, 'source:' || s.id, s.owner_user_id, now()
          FROM tivio.sources s
         WHERE s.type = 'xtream' AND s.secret_enc IS NOT NULL;

        UPDATE tivio.profile_sources ps SET access_id = a.id
          FROM tivio.sources s, tivio.source_accesses a
         WHERE s.id = ps.source_id AND s.type = 'xtream'
           AND ps.access_id IS NULL AND ps.user_id = s.owner_user_id
           AND a.source_id = ps.source_id AND a.label = 'Standard';
    END IF;
END
$$;

DELETE FROM tivio.profile_sources WHERE access_id IS NULL;

ALTER TABLE tivio.profile_sources ALTER COLUMN access_id SET NOT NULL;
ALTER TABLE tivio.profile_sources DROP COLUMN IF EXISTS credential_enc;

-- The access belongs to the assignment's source, and it is granted to the
-- assignment's account: a grant cannot change while assignments use it
-- (revoking deletes them first), deleting the access deletes them.
ALTER TABLE tivio.profile_sources
    DROP CONSTRAINT IF EXISTS profile_sources_access_source_fkey,
    DROP CONSTRAINT IF EXISTS profile_sources_access_granted_fkey;
ALTER TABLE tivio.profile_sources
    ADD CONSTRAINT profile_sources_access_source_fkey
        FOREIGN KEY (access_id, source_id)
        REFERENCES tivio.source_accesses (id, source_id) ON DELETE CASCADE,
    ADD CONSTRAINT profile_sources_access_granted_fkey
        FOREIGN KEY (access_id, user_id)
        REFERENCES tivio.source_accesses (id, granted_to) ON DELETE CASCADE;

CREATE INDEX IF NOT EXISTS idx_tivio_profile_sources_access ON tivio.profile_sources (access_id);

DROP TABLE IF EXISTS tivio.source_offers;
DROP TYPE IF EXISTS tivio.offer_state;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000014')
ON CONFLICT (version) DO NOTHING;

COMMIT;

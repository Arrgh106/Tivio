BEGIN;

-- Source type `mediathek` (docs/superpowers/specs/2026-12-13-mediathek-quelle-design.md);
-- the enum value itself comes with migration 42.
--
--  - One Mediathek source per installation (partial unique index).
--  - Only Root has one (owner_user_id NULL); public_url is the fixed list
--    address (the column is NOT NULL; it is never used for streams).
--  - Its accesses are never granted to an account (granted_to stays NULL).
--    Root assigns the one access to profiles directly, so for these sources
--    an assignment needs no grant: the foreign key of profile_sources on
--    (access_id, granted_to) becomes two triggers that keep that rule for
--    every other source type and let mediathek sources through.
--
-- Idempotent: every step can run again.

CREATE UNIQUE INDEX IF NOT EXISTS sources_one_mediathek
    ON tivio.sources ((true)) WHERE type = 'mediathek';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'tivio.sources'::regclass AND conname = 'sources_mediathek_root_only'
    ) THEN
        ALTER TABLE tivio.sources
            ADD CONSTRAINT sources_mediathek_root_only
            CHECK (type <> 'mediathek' OR owner_user_id IS NULL);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'tivio.sources'::regclass AND conname = 'sources_mediathek_public_url'
    ) THEN
        ALTER TABLE tivio.sources
            ADD CONSTRAINT sources_mediathek_public_url
            CHECK (type <> 'mediathek' OR public_url = 'https://liste.mediathekview.de/');
    END IF;
END
$$;

-- No grant of an access of a mediathek source.
CREATE OR REPLACE FUNCTION tivio.source_accesses_no_mediathek_grant()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = ''
AS $$
BEGIN
    IF NEW.granted_to IS NOT NULL AND EXISTS (
        SELECT 1 FROM tivio.sources s WHERE s.id = NEW.source_id AND s.type = 'mediathek'
    ) THEN
        RAISE EXCEPTION 'accesses of a mediathek source are never granted to an account'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS source_accesses_no_mediathek_grant ON tivio.source_accesses;
CREATE TRIGGER source_accesses_no_mediathek_grant
    BEFORE INSERT OR UPDATE OF granted_to, source_id ON tivio.source_accesses
    FOR EACH ROW EXECUTE FUNCTION tivio.source_accesses_no_mediathek_grant();

-- The assignment's access is granted to the assignment's account (as the
-- foreign key did), except at a mediathek source, which is never granted.
ALTER TABLE tivio.profile_sources
    DROP CONSTRAINT IF EXISTS profile_sources_access_granted_fkey;

CREATE OR REPLACE FUNCTION tivio.profile_sources_access_granted()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = ''
AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
          FROM tivio.source_accesses a
          JOIN tivio.sources s ON s.id = a.source_id
         WHERE a.id = NEW.access_id
           AND (a.granted_to = NEW.user_id OR s.type = 'mediathek')
    ) THEN
        RAISE EXCEPTION 'the access is not granted to the account of the assignment'
            USING ERRCODE = 'foreign_key_violation';
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS profile_sources_access_granted ON tivio.profile_sources;
CREATE TRIGGER profile_sources_access_granted
    BEFORE INSERT OR UPDATE OF access_id, user_id ON tivio.profile_sources
    FOR EACH ROW EXECUTE FUNCTION tivio.profile_sources_access_granted();

-- A grant cannot change while assignments of another account use it. Checked
-- at commit, so the cascades of deleting an account have run by then.
CREATE OR REPLACE FUNCTION tivio.source_accesses_grant_in_use()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = ''
AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM tivio.profile_sources ps
         WHERE ps.access_id = NEW.id AND ps.user_id IS DISTINCT FROM NEW.granted_to
    ) AND NOT EXISTS (
        SELECT 1 FROM tivio.sources s WHERE s.id = NEW.source_id AND s.type = 'mediathek'
    ) THEN
        RAISE EXCEPTION 'the grant of an access cannot change while assignments use it'
            USING ERRCODE = 'foreign_key_violation';
    END IF;
    RETURN NULL;
END
$$;

DROP TRIGGER IF EXISTS source_accesses_grant_in_use ON tivio.source_accesses;
CREATE CONSTRAINT TRIGGER source_accesses_grant_in_use
    AFTER UPDATE OF granted_to ON tivio.source_accesses
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    WHEN (OLD.granted_to IS DISTINCT FROM NEW.granted_to)
    EXECUTE FUNCTION tivio.source_accesses_grant_in_use();

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000043')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

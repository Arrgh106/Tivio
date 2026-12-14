BEGIN;

-- Source type `mediathek` (docs/superpowers/specs/2026-12-13-mediathek-quelle-design.md);
-- the enum value itself comes with migration 42.
--
--  - One Mediathek source per installation (partial unique index).
--  - Only Root has one (owner_user_id NULL); public_url is the fixed list
--    address (the column is NOT NULL; it is never used for streams).
--  - Its accesses are ordinary accesses (content `{}`); grants and
--    assignments follow the usual model, nothing else changes.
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

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000043')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

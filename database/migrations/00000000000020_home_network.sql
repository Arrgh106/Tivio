BEGIN;

-- Tivio: home network playback (spec "Heimnetz-Wiedergabe", 2026-11-30,
-- revised 2026-12-01). Root marks accounts of its own household as home
-- network accounts, and gives its sources an optional address in the home
-- network. Devices of home network accounts play over that address while
-- they are at home; everyone else always plays over the public address.
-- Tivio itself never calls the home network address.
--
-- Additive only: older images name their columns explicitly and do not
-- read the new ones.

-------------------------------------------------------------------------------
-- Accounts: home network (own household) or public. Accounts without a
-- metadata row count as public.
-------------------------------------------------------------------------------
ALTER TABLE tivio.accounts_meta ADD COLUMN IF NOT EXISTS home_network boolean NOT NULL DEFAULT false;
COMMENT ON COLUMN tivio.accounts_meta.home_network IS
    'Set by Root: the account belongs to the own household; its devices play over the home network addresses of the sources while at home.';

-------------------------------------------------------------------------------
-- Sources: address in the home network, for devices only. Only sources of
-- Root (owner_user_id NULL) may have one.
-------------------------------------------------------------------------------
ALTER TABLE tivio.sources ADD COLUMN IF NOT EXISTS home_url text;
COMMENT ON COLUMN tivio.sources.home_url IS
    'Address in the home network for devices of home network accounts; only for sources of Root, never called by Tivio.';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'tivio.sources'::regclass AND conname = 'sources_home_url_root_only'
    ) THEN
        ALTER TABLE tivio.sources
            ADD CONSTRAINT sources_home_url_root_only CHECK (home_url IS NULL OR owner_user_id IS NULL);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'tivio.sources'::regclass AND conname = 'sources_home_url_length'
    ) THEN
        ALTER TABLE tivio.sources
            ADD CONSTRAINT sources_home_url_length CHECK (home_url IS NULL OR length(home_url) <= 2048);
    END IF;
END
$$;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000020')
ON CONFLICT (version) DO NOTHING;

COMMIT;

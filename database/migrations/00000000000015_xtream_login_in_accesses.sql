BEGIN;

-- Tivio: Xtream logins live only in the accesses. Migration 14 copied each
-- source-wide Xtream login into the access "Standard" (its own ciphertext),
-- so the copy on the source is dropped and may not come back. The Jellyfin
-- admin key stays in sources.secret_enc.

UPDATE tivio.sources SET secret_enc = NULL WHERE type = 'xtream' AND secret_enc IS NOT NULL;

ALTER TABLE tivio.sources DROP CONSTRAINT IF EXISTS sources_xtream_no_secret;
ALTER TABLE tivio.sources
    ADD CONSTRAINT sources_xtream_no_secret CHECK (type <> 'xtream' OR secret_enc IS NULL);

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000015')
ON CONFLICT (version) DO NOTHING;

COMMIT;

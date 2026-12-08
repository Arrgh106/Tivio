BEGIN;

-- Kachelbilder (docs/superpowers/specs/2026-12-08-kachelbilder-design.md).
--
--  - central_collection_folders.tile_logo: the address of a logo on
--    TMDB's image server (absolute https address on image.tmdb.org, up to
--    2000 characters, NULL = none). When set, Tivio delivers a tile picture
--    it makes itself (the logo centred on the tile color, in the tile's
--    aspect ratio) as `coverImageUrl`, and cover_url is not used.
--
-- Existing folders keep their cover_url and get no logo.
--
-- Idempotent: every step can run again.

ALTER TABLE tivio.central_collection_folders
    ADD COLUMN IF NOT EXISTS tile_logo text;
ALTER TABLE tivio.central_collection_folders
    DROP CONSTRAINT IF EXISTS central_collection_folders_tile_logo_check;
ALTER TABLE tivio.central_collection_folders
    ADD CONSTRAINT central_collection_folders_tile_logo_check CHECK (
        tile_logo IS NULL OR (tile_logo ~ '^https://image\.tmdb\.org/[^[:space:]]+$'
                              AND char_length(tile_logo) <= 2000));

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000041')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

BEGIN;

-- Tivio delivers seasonal collections itself (part C). A collection is a
-- titled group of folders; each folder is one catalog of the add-on manifest
-- (`tivio-coll-<folder id>`) while the collection is active:
--
--  - window_start / window_end: `MM-DD`, inclusive, may span the year
--    change (12-01 .. 01-06); both NULL = always;
--  - folder rule: a TMDB discover query as JSON (keywords, genres,
--    year_from, year_to, sort); include / exclude: Stremio ids (`tt...`,
--    `tmdb:<id>`); included titles come first, excluded ones are removed.
--
-- Instance-wide, one family. Only tivio_app reaches it.
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

CREATE TABLE IF NOT EXISTS tivio.central_collections (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    title text NOT NULL CHECK (btrim(title) <> '' AND char_length(title) <= 100),
    backdrop_url text,
    window_start text CHECK (window_start ~ '^(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])$'),
    window_end text CHECK (window_end ~ '^(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])$'),
    position int NOT NULL DEFAULT 0,
    enabled boolean NOT NULL DEFAULT true,
    CHECK ((window_start IS NULL) = (window_end IS NULL))
);

CREATE TABLE IF NOT EXISTS tivio.central_collection_folders (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    collection_id uuid NOT NULL REFERENCES tivio.central_collections (id) ON DELETE CASCADE,
    title text NOT NULL CHECK (btrim(title) <> '' AND char_length(title) <= 100),
    kind text NOT NULL CHECK (kind IN ('movie', 'series')),
    rule jsonb NOT NULL CHECK (jsonb_typeof(rule) = 'object'),
    include text[] NOT NULL DEFAULT '{}',
    exclude text[] NOT NULL DEFAULT '{}',
    position int NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS central_collection_folders_collection_idx
    ON tivio.central_collection_folders (collection_id, position, id);

GRANT SELECT, INSERT, UPDATE, DELETE
    ON tivio.central_collections, tivio.central_collection_folders TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000034')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

BEGIN;

-- Startseite: rows and collection folders get a common source and filters
-- (docs/superpowers/specs/2026-12-07-startseite-design.md).
--
--  - source: where the titles come from, as JSON:
--      {"type": "tmdb", "template": <template>, "params": {...}}
--      {"type": "list", "provider": "mdblist" | "trakt" | "tmdb",
--       "id": <list id>, "url": <address>, "name": <list name>}
--    A stored row gets the TMDB source of its template and params, a stored
--    folder the TMDB source of its rule (template "discover", params = the
--    rule). NULL: derived the same way by the service (rows written by an
--    older service).
--  - filters: the row's filters as JSON; '{}' = none, so every stored row
--    and folder behaves exactly as before.
--  - kind: also 'mixed' (one row of movies and series, each entry with its
--    own type).
--  - catalog_rows.template: also 'list', the template of a row whose source
--    is a list (and only of such a row).
--  - tivio.title_ratings: age ratings (German FSK) set by Root per title;
--    they win over TMDB and Wikidata.
--  - tivio.title_facts: lasting cache of a title's facts from TMDB (release
--    dates, rating, genres, ...), fetched again after 30 days.
--
-- Instance-wide, one family. Only tivio_app reaches the new tables.
--
-- Idempotent: every step can run again (e.g. after an interrupted start);
-- a source already stored is never touched.

ALTER TABLE tivio.catalog_rows
    ADD COLUMN IF NOT EXISTS source jsonb,
    ADD COLUMN IF NOT EXISTS filters jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE tivio.central_collection_folders
    ADD COLUMN IF NOT EXISTS source jsonb,
    ADD COLUMN IF NOT EXISTS filters jsonb NOT NULL DEFAULT '{}'::jsonb;

UPDATE tivio.catalog_rows
   SET source = jsonb_build_object('type', 'tmdb', 'template', template, 'params', params)
 WHERE source IS NULL;

UPDATE tivio.central_collection_folders
   SET source = jsonb_build_object('type', 'tmdb', 'template', 'discover', 'params', rule)
 WHERE source IS NULL;

ALTER TABLE tivio.catalog_rows
    DROP CONSTRAINT IF EXISTS catalog_rows_kind_check,
    DROP CONSTRAINT IF EXISTS catalog_rows_template_check,
    DROP CONSTRAINT IF EXISTS catalog_rows_list_source_check,
    DROP CONSTRAINT IF EXISTS catalog_rows_source_check,
    DROP CONSTRAINT IF EXISTS catalog_rows_filters_check;
ALTER TABLE tivio.catalog_rows
    ADD CONSTRAINT catalog_rows_kind_check CHECK (kind IN ('movie', 'series', 'mixed')),
    ADD CONSTRAINT catalog_rows_template_check CHECK (template IN (
        'trending', 'popular', 'now_playing', 'upcoming', 'top_rated',
        'airing_today', 'on_the_air', 'year', 'language', 'provider', 'genre', 'list')),
    ADD CONSTRAINT catalog_rows_list_source_check CHECK (
        template <> 'list' OR coalesce(source->>'type', '') = 'list'),
    ADD CONSTRAINT catalog_rows_source_check CHECK (
        source IS NULL OR (jsonb_typeof(source) = 'object' AND source->>'type' IN ('tmdb', 'list'))),
    ADD CONSTRAINT catalog_rows_filters_check CHECK (jsonb_typeof(filters) = 'object');

ALTER TABLE tivio.central_collection_folders
    DROP CONSTRAINT IF EXISTS central_collection_folders_kind_check,
    DROP CONSTRAINT IF EXISTS central_collection_folders_source_check,
    DROP CONSTRAINT IF EXISTS central_collection_folders_filters_check;
ALTER TABLE tivio.central_collection_folders
    ADD CONSTRAINT central_collection_folders_kind_check CHECK (kind IN ('movie', 'series', 'mixed')),
    ADD CONSTRAINT central_collection_folders_source_check CHECK (
        source IS NULL OR (jsonb_typeof(source) = 'object' AND source->>'type' IN ('tmdb', 'list'))),
    ADD CONSTRAINT central_collection_folders_filters_check CHECK (jsonb_typeof(filters) = 'object');

CREATE TABLE IF NOT EXISTS tivio.title_ratings (
    kind text NOT NULL CHECK (kind IN ('movie', 'series')),
    stremio_id text NOT NULL CHECK (stremio_id ~ '^(tt[0-9]{1,12}|tmdb:[0-9]{1,12})$'),
    fsk smallint NOT NULL CHECK (fsk IN (0, 6, 12, 16, 18)),
    set_by text NOT NULL CHECK (btrim(set_by) <> '' AND char_length(set_by) <= 100),
    set_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, stremio_id)
);

CREATE TABLE IF NOT EXISTS tivio.title_facts (
    kind text NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb bigint NOT NULL CHECK (tmdb > 0),
    facts jsonb NOT NULL CHECK (jsonb_typeof(facts) = 'object'),
    fetched_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, tmdb)
);

GRANT SELECT, INSERT, UPDATE, DELETE ON tivio.title_ratings, tivio.title_facts TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000038')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

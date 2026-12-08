BEGIN;

-- Sammlungen als eigene Startseiten
-- (docs/superpowers/specs/2026-12-08-sammlungen-startseiten-design.md).
--
--  - central_collections.view_mode: how the apps open the collection's
--    folders (`viewMode` of collections_json): 'TABBED_GRID' as before, or
--    'HOME' (every folder opens as a home page of its own).
--  - central_collection_folders: the tile of the folder in the apps:
--    cover_url (`coverImageUrl`, an absolute https address, NULL = none),
--    tile_shape (`tileShape`, 'POSTER' or 'LANDSCAPE') and tile_color
--    (`tileColor`, `#RRGGBB`, NULL = none).
--  - central_collection_rows: the rows of a folder, in `position` order,
--    each with the title, kind, rule, source, filters, include and exclude a
--    folder had until now; each row is one catalog (`tivio-collrow-<id>`).
--    A folder without rows is allowed (it serves nothing).
--
-- Every stored folder becomes one row (title = the folder's title, the
-- other values taken over as they are), then those columns leave the
-- folders. The way back is the backup only.
--
-- Instance-wide, one family. Only tivio_app reaches the new table.
--
-- Idempotent: every step can run again (e.g. after an interrupted start);
-- a folder that already has a row gets no further one.

ALTER TABLE tivio.central_collections
    ADD COLUMN IF NOT EXISTS view_mode text NOT NULL DEFAULT 'TABBED_GRID';
ALTER TABLE tivio.central_collections
    DROP CONSTRAINT IF EXISTS central_collections_view_mode_check;
ALTER TABLE tivio.central_collections
    ADD CONSTRAINT central_collections_view_mode_check CHECK (view_mode IN ('TABBED_GRID', 'HOME'));

ALTER TABLE tivio.central_collection_folders
    ADD COLUMN IF NOT EXISTS cover_url text,
    ADD COLUMN IF NOT EXISTS tile_shape text NOT NULL DEFAULT 'POSTER',
    ADD COLUMN IF NOT EXISTS tile_color text;
ALTER TABLE tivio.central_collection_folders
    DROP CONSTRAINT IF EXISTS central_collection_folders_cover_url_check,
    DROP CONSTRAINT IF EXISTS central_collection_folders_tile_shape_check,
    DROP CONSTRAINT IF EXISTS central_collection_folders_tile_color_check;
ALTER TABLE tivio.central_collection_folders
    ADD CONSTRAINT central_collection_folders_cover_url_check CHECK (
        cover_url IS NULL OR (cover_url ~ '^https://[^[:space:]]+$' AND char_length(cover_url) <= 2000)),
    ADD CONSTRAINT central_collection_folders_tile_shape_check CHECK (tile_shape IN ('POSTER', 'LANDSCAPE')),
    ADD CONSTRAINT central_collection_folders_tile_color_check CHECK (
        tile_color IS NULL OR tile_color ~ '^#[0-9A-Fa-f]{6}$');

CREATE TABLE IF NOT EXISTS tivio.central_collection_rows (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    folder_id uuid NOT NULL REFERENCES tivio.central_collection_folders (id) ON DELETE CASCADE,
    title text NOT NULL CHECK (btrim(title) <> '' AND char_length(title) <= 100),
    kind text NOT NULL CHECK (kind IN ('movie', 'series', 'mixed')),
    rule jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(rule) = 'object'),
    source jsonb CHECK (
        source IS NULL OR (jsonb_typeof(source) = 'object' AND source->>'type' IN ('tmdb', 'list'))),
    filters jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(filters) = 'object'),
    include text[] NOT NULL DEFAULT '{}',
    exclude text[] NOT NULL DEFAULT '{}',
    position int NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS central_collection_rows_folder_idx
    ON tivio.central_collection_rows (folder_id, position, id);

GRANT SELECT, INSERT, UPDATE, DELETE ON tivio.central_collection_rows TO tivio_app;

-- Every folder as its one row, while the folders still carry the values
-- (dynamic: after the first run the columns are gone).
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM information_schema.columns
              WHERE table_schema = 'tivio' AND table_name = 'central_collection_folders'
                AND column_name = 'kind') THEN
    EXECUTE $sql$
      INSERT INTO tivio.central_collection_rows
             (folder_id, title, kind, rule, source, filters, include, exclude, position)
      SELECT f.id, f.title, f.kind, f.rule, f.source, f.filters, f.include, f.exclude, 0
        FROM tivio.central_collection_folders AS f
       WHERE NOT EXISTS (SELECT 1 FROM tivio.central_collection_rows AS r
                          WHERE r.folder_id = f.id)
    $sql$;
  END IF;
END $$;

ALTER TABLE tivio.central_collection_folders
    DROP COLUMN IF EXISTS kind,
    DROP COLUMN IF EXISTS rule,
    DROP COLUMN IF EXISTS source,
    DROP COLUMN IF EXISTS filters,
    DROP COLUMN IF EXISTS include,
    DROP COLUMN IF EXISTS exclude;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000040')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

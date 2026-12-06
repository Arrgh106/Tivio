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

-- Delivery into the profiles: the active collections are the profile's
-- entries of collections_json whose id starts with `tivio-` (Tivio owns
-- them; an app's change to one is replaced in the next round). They take
-- the place of the first earlier `tivio-` entry, else the front; every
-- other entry stays exactly as it is. Written (and updated_at moved) only
-- when the list really changes; no row and nothing to deliver writes
-- nothing. A collections_json that is no list is left alone. Returns
-- whether it wrote. The row is locked, so an app's push in between is not
-- lost.
CREATE OR REPLACE FUNCTION tivio.collections_set_managed(
    p_user_id uuid,
    p_profile_id integer,
    p_managed jsonb
)
RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
DECLARE
    v_managed jsonb := coalesce(p_managed, '[]'::jsonb);
    v_old jsonb;
    v_new jsonb;
    v_first bigint;
BEGIN
    IF p_user_id IS NULL OR p_profile_id IS NULL OR p_profile_id < 1 OR p_profile_id > 6 THEN
        RAISE EXCEPTION 'Invalid profile id' USING ERRCODE = '22023';
    END IF;
    IF jsonb_typeof(v_managed) <> 'array' OR EXISTS (
        SELECT 1 FROM jsonb_array_elements(v_managed) AS e(value)
         WHERE jsonb_typeof(e.value) <> 'object'
            OR jsonb_typeof(e.value->'id') IS DISTINCT FROM 'string'
            OR NOT starts_with(e.value->>'id', 'tivio-')
    ) THEN
        RAISE EXCEPTION 'Managed collections must be objects with a tivio- id'
            USING ERRCODE = '22023';
    END IF;

    SELECT c.collections_json INTO v_old
      FROM public.collections AS c
     WHERE c.user_id = p_user_id AND c.profile_id = p_profile_id
       FOR UPDATE;

    IF NOT FOUND THEN
        IF jsonb_array_length(v_managed) = 0 THEN
            RETURN false;
        END IF;
        INSERT INTO public.collections (user_id, profile_id, collections_json, updated_at)
        VALUES (p_user_id, p_profile_id, v_managed, now())
        ON CONFLICT (user_id, profile_id) DO NOTHING;
        -- An app created the row meanwhile: the next round merges.
        RETURN FOUND;
    END IF;

    IF jsonb_typeof(v_old) = 'null' THEN
        v_old := '[]'::jsonb;
    ELSIF jsonb_typeof(v_old) <> 'array' THEN
        RETURN false;
    END IF;

    SELECT min(e.ord) INTO v_first
      FROM jsonb_array_elements(v_old) WITH ORDINALITY AS e(value, ord)
     WHERE jsonb_typeof(e.value) = 'object'
       AND starts_with(coalesce(e.value->>'id', ''), 'tivio-');

    -- Own entries keep their places; the managed ones sit at the first
    -- earlier managed entry (or before everything: 0).
    SELECT coalesce(jsonb_agg(item.value ORDER BY item.place, item.sub), '[]'::jsonb)
      INTO v_new
      FROM (
        SELECT e.value, e.ord AS place, 0::bigint AS sub
          FROM jsonb_array_elements(v_old) WITH ORDINALITY AS e(value, ord)
         WHERE NOT (jsonb_typeof(e.value) = 'object'
                    AND starts_with(coalesce(e.value->>'id', ''), 'tivio-'))
        UNION ALL
        SELECT m.value, coalesce(v_first, 0), m.ord
          FROM jsonb_array_elements(v_managed) WITH ORDINALITY AS m(value, ord)
      ) AS item;

    IF v_new = v_old THEN
        RETURN false;
    END IF;
    UPDATE public.collections AS c
       SET collections_json = v_new, updated_at = now()
     WHERE c.user_id = p_user_id AND c.profile_id = p_profile_id;
    RETURN true;
END;
$$;

REVOKE ALL ON FUNCTION tivio.collections_set_managed(uuid, integer, jsonb)
    FROM PUBLIC, anon, authenticated;
GRANT EXECUTE ON FUNCTION tivio.collections_set_managed(uuid, integer, jsonb) TO tivio_app;

-- The profiles whose collections_json still holds a `tivio-` entry: Tivio
-- removes them where the profile is no longer served (no enabled Tivio
-- add-on row), so no stale entries stay behind.
CREATE OR REPLACE FUNCTION tivio.collections_with_managed()
RETURNS TABLE (user_id uuid, profile_id integer)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    SELECT c.user_id, c.profile_id
      FROM public.collections AS c
     WHERE jsonb_typeof(c.collections_json) = 'array'
       AND EXISTS (
           SELECT 1 FROM jsonb_array_elements(c.collections_json) AS e(value)
            WHERE jsonb_typeof(e.value) = 'object'
              AND starts_with(coalesce(e.value->>'id', ''), 'tivio-'))
     ORDER BY c.user_id, c.profile_id;
$$;

REVOKE ALL ON FUNCTION tivio.collections_with_managed() FROM PUBLIC, anon, authenticated;
GRANT EXECUTE ON FUNCTION tivio.collections_with_managed() TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000034')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

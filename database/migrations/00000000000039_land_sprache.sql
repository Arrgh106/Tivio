BEGIN;

-- Land und Sprache: age ratings by the server's country
-- (docs/superpowers/specs/2026-12-08-land-sprache-design.md).
--
--  - tivio.title_ratings: Root's ratings get the country they were set for
--    and a certification of that country's system (TMDB's spelling, e.g.
--    '12', 'PG-13') instead of the German FSK number. Every stored rating
--    is German: country 'DE', certification = the former fsk as text; the
--    column fsk is dropped. A German certification is still an FSK value.
--  - filters of tivio.catalog_rows and tivio.central_collection_folders:
--    the limit "at most FSK n" (`"max_fsk": n`) becomes
--    `"max_rating": {"country": "DE", "certification": "n"}`. Filters that
--    already carry max_rating, or a max_fsk that is no number, are left
--    alone (the service refuses to read such filters and never overwrites
--    them, as before).
--
-- The server's country itself lives in tivio.tivio_settings (no row: 'DE').
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

ALTER TABLE tivio.title_ratings
    ADD COLUMN IF NOT EXISTS country text NOT NULL DEFAULT 'DE',
    ADD COLUMN IF NOT EXISTS certification text;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM information_schema.columns
                WHERE table_schema = 'tivio' AND table_name = 'title_ratings'
                  AND column_name = 'fsk') THEN
        UPDATE tivio.title_ratings
           SET certification = fsk::text, country = 'DE'
         WHERE certification IS NULL;
        ALTER TABLE tivio.title_ratings DROP COLUMN fsk;
    END IF;
END $$;

ALTER TABLE tivio.title_ratings ALTER COLUMN certification SET NOT NULL;

ALTER TABLE tivio.title_ratings
    DROP CONSTRAINT IF EXISTS title_ratings_country_check,
    DROP CONSTRAINT IF EXISTS title_ratings_certification_check;
ALTER TABLE tivio.title_ratings
    ADD CONSTRAINT title_ratings_country_check CHECK (country ~ '^[A-Z]{2}$'),
    ADD CONSTRAINT title_ratings_certification_check CHECK (
        certification = btrim(certification)
        AND certification <> ''
        AND char_length(certification) <= 20
        AND certification !~ '[[:cntrl:]]'
        AND (country <> 'DE' OR certification IN ('0', '6', '12', '16', '18')));

UPDATE tivio.catalog_rows
   SET filters = (filters - 'max_fsk')
       || jsonb_build_object('max_rating',
              jsonb_build_object('country', 'DE', 'certification', filters->>'max_fsk'))
 WHERE filters ? 'max_fsk'
   AND NOT filters ? 'max_rating'
   AND jsonb_typeof(filters->'max_fsk') = 'number';

UPDATE tivio.central_collection_folders
   SET filters = (filters - 'max_fsk')
       || jsonb_build_object('max_rating',
              jsonb_build_object('country', 'DE', 'certification', filters->>'max_fsk'))
 WHERE filters ? 'max_fsk'
   AND NOT filters ? 'max_rating'
   AND jsonb_typeof(filters->'max_fsk') = 'number';

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000039')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

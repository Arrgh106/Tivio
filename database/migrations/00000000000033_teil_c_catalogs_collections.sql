BEGIN;

-- Tivio delivers the home-screen catalogs itself (part C). Each row is one
-- catalog of the add-on manifest (`tivio-row-<id>`):
--
--  - template: a TMDB list (trending, popular, now_playing, upcoming,
--    top_rated, airing_today, on_the_air) or a discover template with
--    parameters (year, language, provider, genre);
--  - params: the template's parameters, e.g. {"year_from": 1990,
--    "year_to": 1999}, {"language": "ko"}, {"providers": [8]} (region DE),
--    {"genres": [878]};
--  - name: the title shown in the apps;
--  - position: order in the manifest; builtin rows cannot be deleted by the
--    admin page, only switched off.
--
-- Instance-wide, one family. Only tivio_app reaches it.
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

CREATE TABLE IF NOT EXISTS tivio.catalog_rows (
    id text PRIMARY KEY CHECK (id ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    kind text NOT NULL CHECK (kind IN ('movie', 'series')),
    template text NOT NULL CHECK (template IN (
        'trending', 'popular', 'now_playing', 'upcoming', 'top_rated',
        'airing_today', 'on_the_air', 'year', 'language', 'provider', 'genre')),
    params jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(params) = 'object'),
    name text NOT NULL CHECK (btrim(name) <> '' AND char_length(name) <= 100),
    position int NOT NULL,
    enabled boolean NOT NULL DEFAULT true,
    builtin boolean NOT NULL
);

CREATE INDEX IF NOT EXISTS catalog_rows_position_idx ON tivio.catalog_rows (position, id);

INSERT INTO tivio.catalog_rows (id, kind, template, name, position, builtin) VALUES
    ('movie-trending', 'movie', 'trending', 'Im Trend', 1, true),
    ('movie-popular', 'movie', 'popular', 'Beliebte Filme', 2, true),
    ('movie-now-playing', 'movie', 'now_playing', 'Neu im Kino', 3, true),
    ('movie-upcoming', 'movie', 'upcoming', 'Demnächst', 4, true),
    ('movie-top-rated', 'movie', 'top_rated', 'Bestbewertete Filme', 5, true),
    ('series-trending', 'series', 'trending', 'Serien im Trend', 6, true),
    ('series-popular', 'series', 'popular', 'Beliebte Serien', 7, true),
    ('series-on-the-air', 'series', 'on_the_air', 'Neue und laufende Serien', 8, true),
    ('series-airing-today', 'series', 'airing_today', 'Heute im TV', 9, true),
    ('series-top-rated', 'series', 'top_rated', 'Bestbewertete Serien', 10, true)
ON CONFLICT (id) DO NOTHING;

GRANT SELECT, INSERT, UPDATE, DELETE ON tivio.catalog_rows TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000033')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

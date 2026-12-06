BEGIN;

-- Tivio delivers the catalogs itself (part C). The TMDB lists carry TMDB ids,
-- the apps and the add-on use the IMDb id (`tt...`) as the title's id.
--
-- tivio.tmdb_ids remembers the mapping TMDB id -> IMDb id (and for series the
-- TVDB id) once asked from TMDB (`external_ids`):
--
--  - imdb NULL: TMDB knows no IMDb id for the title (checked_at tells when
--    it was asked; Tivio asks again after 30 days);
--  - tvdb: the TVDB series id (series only), for the episode order.
--
-- Instance-wide, one family. Only tivio_app reaches it.
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

CREATE TABLE IF NOT EXISTS tivio.tmdb_ids (
    kind text NOT NULL CHECK (kind IN ('movie', 'series')),
    tmdb bigint NOT NULL CHECK (tmdb > 0),
    imdb text CHECK (imdb IS NULL OR imdb ~ '^tt[0-9]+$'),
    tvdb bigint CHECK (tvdb IS NULL OR tvdb > 0),
    checked_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, tmdb)
);

CREATE INDEX IF NOT EXISTS tmdb_ids_imdb_idx ON tivio.tmdb_ids (imdb);

GRANT SELECT, INSERT, UPDATE, DELETE ON tivio.tmdb_ids TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000031')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

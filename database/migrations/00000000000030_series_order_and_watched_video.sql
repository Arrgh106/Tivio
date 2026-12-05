BEGIN;

-- Tivio: episode order per series (TVDB step B). The add-on serves a
-- series' episodes in the order the household's library uses (aired, DVD,
-- absolute). Tivio detects it from the library; Root may set it per series.
--
--  - tivio.series_order.override: Root's choice, wins over the detection;
--    NULL = automatic;
--  - tivio.series_order.detected: what the last detection chose, with
--    detected_at (the detection is repeated after a day).
--
-- The row belongs to the TVDB series id; it is instance-wide (one family,
-- one library). Only tivio_app reaches it.
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

CREATE TABLE IF NOT EXISTS tivio.series_order (
    tvdb_series bigint PRIMARY KEY CHECK (tvdb_series > 0),
    override text CHECK (override IN ('aired', 'dvd', 'absolute')),
    detected text CHECK (detected IN ('aired', 'dvd', 'absolute')),
    detected_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now()
);

GRANT SELECT, INSERT, UPDATE, DELETE ON tivio.series_order TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000030')
ON CONFLICT (version) DO NOTHING;

COMMIT;

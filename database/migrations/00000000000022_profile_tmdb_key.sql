BEGIN;

-- Tivio: the TMDB key of a profile (plan "Services", 2026-12-02, task 1).
-- The apps sync it as provider_credentials provider 'tmdb',
-- credential_json {"api_key": "..."}. Tivio uses the profile's key, else the
-- one of profile 1 of the same account, else its own TMDB_API_KEY.
--
-- Additive only: tivio_app gets no grant on provider_credentials, just this
-- function, which returns the key and nothing else.

-------------------------------------------------------------------------------
-- The TMDB key of one profile: its own (trimmed, blank counts as none), else
-- the one of profile 1, else NULL. Trimmed of every Unicode White_Space
-- character, like str::trim in Tivio (tmdb.rs, usable()): a key of only
-- tabs or line breaks counts as none here too.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio.profile_tmdb_key(p_user_id uuid, p_profile_id integer) RETURNS text
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    select k.api_key
    from (
        select
            nullif(btrim(
                pc.credential_json->>'api_key',
                E'\t\n\u000B\f\r \u0085      '
                || E'         '
                || E'  　'
            ), '') as api_key,
            pc.profile_id
        from public.provider_credentials as pc
        where pc.user_id = p_user_id
          and pc.provider = 'tmdb'
          and pc.profile_id in (p_profile_id, 1)
    ) as k
    where k.api_key is not null
    order by (k.profile_id = p_profile_id) desc
    limit 1;
$$;

REVOKE ALL ON FUNCTION tivio.profile_tmdb_key(uuid, integer) FROM PUBLIC, anon, authenticated;
GRANT EXECUTE ON FUNCTION tivio.profile_tmdb_key(uuid, integer) TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000022')
ON CONFLICT (version) DO NOTHING;

COMMIT;

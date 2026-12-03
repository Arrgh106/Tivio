BEGIN;

-- Tivio: the TMDB language of a profile (plan "Anfragen an Radarr und
-- Sonarr", 2026-12-03, task 3). The request entry in the add-on's stream
-- list and its clips speak the profile's language; the apps keep it in the
-- profile's settings (features.tmdb_settings.tmdb_language, per platform).
--
-- Additive only: tivio_app gets no grant on profile_settings_blobs, just this
-- function. Per platform ('mobile', 'tv') it returns the settings reduced to
-- that one value, in the shape of a settings blob
-- ({"features": {"tmdb_settings": {"tmdb_language": …}}}); no other setting
-- (not even the TMDB key next to it) leaves the function.

CREATE OR REPLACE FUNCTION tivio.profile_tmdb_language_settings(p_user_id uuid, p_profile_id integer)
RETURNS TABLE(platform text, settings jsonb)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
    select
        b.platform,
        jsonb_build_object('features', jsonb_build_object('tmdb_settings', jsonb_build_object(
            'tmdb_language', b.settings_json->'features'->'tmdb_settings'->'tmdb_language'
        )))
    from public.profile_settings_blobs as b
    where b.user_id = p_user_id
      and b.profile_id = p_profile_id
      and b.platform in ('mobile', 'tv');
$$;

REVOKE ALL ON FUNCTION tivio.profile_tmdb_language_settings(uuid, integer) FROM PUBLIC, anon, authenticated;
GRANT EXECUTE ON FUNCTION tivio.profile_tmdb_language_settings(uuid, integer) TO tivio_app;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000025')
ON CONFLICT (version) DO NOTHING;

COMMIT;

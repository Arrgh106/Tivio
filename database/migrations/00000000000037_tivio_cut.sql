BEGIN;

-- Tivio: the clear cut from Nuvio (operator decision, no transition period,
-- docs/superpowers/specs/2026-12-06-tivio-cut-design.md). The apps are
-- updated together with this migration.
--
-- 1. Sessions: only the Tivio apps register a session ('Tivio Web',
--    'Tivio Mobile', 'Tivio TV', 'Tivio Desktop'); the Nuvio names are
--    refused ('Unsupported Tivio client'). Stored rows with a Nuvio name are
--    renamed (Nuvio X -> Tivio X) before the check constraint allows only the
--    Tivio names. register_current_session's installation ids start with
--    'tivio-session-'; stored 'nuvio-session-' ids are renamed the same way.
-- 2. Default add-ons: a new account or profile gets no third-party add-on
--    any more (Nuvio Catalog, OpenSubtitles v3). The two insert triggers,
--    their functions and public.tivio_default_catalog_url() go, and so does
--    the instance setting default_catalog_url. Tivio's own add-on row comes
--    from the service as before (services/tivio/src/addon_rows.rs).
-- 3. Account backup: sync_export_account_backup writes the format
--    'tivio_account_backup'; sync_restore_account_backup accepts it and
--    Nuvio's 'nuvio_account_backup' (a file format, so that an account from
--    the official Nuvio service or an older Tivio still comes over).
-- 4. Texts: the error messages say Tivio.
--
-- Every function keeps its signature, SECURITY DEFINER, search_path and
-- other settings; CREATE OR REPLACE keeps its grants and comment (the two
-- backup comments are rewritten below). The bodies are those of the current
-- definitions (migrations 23, 30, 35 and the baseline) with only the changes
-- above.

-- auth.sessions belongs to GoTrue; like migration 23, the bodies are not
-- checked against it at creation time.
SET LOCAL check_function_bodies = off;

-- 1. Sessions -------------------------------------------------------------

ALTER TABLE public.user_session_devices
    DROP CONSTRAINT user_session_devices_official_client;

UPDATE public.user_session_devices
SET client_name = 'Tivio ' || substr(client_name, char_length('Nuvio ') + 1)
WHERE client_name IN ('Nuvio Web', 'Nuvio Mobile', 'Nuvio TV', 'Nuvio Desktop');

UPDATE public.user_session_devices
SET installation_id = 'tivio-session-' || substr(installation_id, char_length('nuvio-session-') + 1)
WHERE installation_id LIKE 'nuvio-session-%';

ALTER TABLE public.user_session_devices
    ADD CONSTRAINT user_session_devices_official_client CHECK (
        client_name = ANY (ARRAY['Tivio Web'::text, 'Tivio Mobile'::text, 'Tivio TV'::text, 'Tivio Desktop'::text])
    );

CREATE OR REPLACE FUNCTION public.list_my_sessions()
 RETURNS TABLE(session_id uuid, created_at timestamp with time zone, last_active_at timestamp with time zone, client_name text, client_version text, platform text, device_name text, user_agent text, is_current boolean)
 LANGUAGE sql
 STABLE SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'public', 'auth', 'extensions', 'pg_temp'
AS $function$
    select
        sessions.id,
        sessions.created_at,
        greatest(
            devices.last_seen_at,
            sessions.refreshed_at at time zone 'UTC',
            sessions.updated_at,
            sessions.created_at
        ),
        devices.client_name,
        devices.client_version,
        devices.platform,
        devices.device_name,
        left(sessions.user_agent, 512),
        sessions.id = nullif(auth.jwt() ->> 'session_id', '')::uuid
    from public.user_session_devices as devices
    join auth.sessions as sessions
      on sessions.id = devices.session_id
     and sessions.user_id = devices.user_id
    where devices.user_id = auth.uid()
      and devices.client_name in (
          'Tivio Web',
          'Tivio Mobile',
          'Tivio TV',
          'Tivio Desktop'
      )
      and (sessions.not_after is null or sessions.not_after > now())
    order by
        sessions.id = nullif(auth.jwt() ->> 'session_id', '')::uuid desc,
        greatest(
            devices.last_seen_at,
            sessions.refreshed_at at time zone 'UTC',
            sessions.updated_at,
            sessions.created_at
        ) desc;
$function$;

CREATE OR REPLACE FUNCTION public.register_current_device(p_installation_id text, p_client_name text, p_client_version text DEFAULT NULL::text, p_platform text DEFAULT NULL::text, p_device_name text DEFAULT NULL::text)
 RETURNS boolean
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'public', 'auth', 'extensions', 'pg_temp'
AS $function$
declare
    v_user_id uuid := auth.uid();
    v_session_id uuid := nullif(auth.jwt() ->> 'session_id', '')::uuid;
    v_installation_id text := nullif(btrim(p_installation_id), '');
    v_client_name text := nullif(btrim(p_client_name), '');
    v_previous_session_id uuid;
begin
    if v_user_id is null or v_session_id is null then
        raise exception using errcode = '42501', message = 'Authentication required';
    end if;

    if (
        v_installation_id is null
        or char_length(v_installation_id) not between 16 and 96
        or v_installation_id !~ '^[A-Za-z0-9_-]+$'
    ) then
        raise exception using errcode = '22023', message = 'Invalid installation identifier';
    end if;

    if v_client_name not in (
        'Tivio Web',
        'Tivio Mobile',
        'Tivio TV',
        'Tivio Desktop'
    ) then
        raise exception using errcode = '22023', message = 'Unsupported Tivio client';
    end if;

    if not exists (
        select 1
        from auth.sessions
        where id = v_session_id
          and user_id = v_user_id
    ) then
        raise exception using errcode = '42501', message = 'Session is no longer active';
    end if;

    perform pg_catalog.pg_advisory_xact_lock(
        pg_catalog.hashtextextended(
            v_user_id::text || ':' || v_installation_id,
            0
        )
    );

    delete from public.user_session_devices
    where session_id = v_session_id;

    select session_id
    into v_previous_session_id
    from public.user_session_devices
    where user_id = v_user_id
      and installation_id = v_installation_id
    for update;

    insert into public.user_session_devices (
        session_id,
        user_id,
        installation_id,
        client_name,
        client_version,
        platform,
        device_name,
        last_seen_at
    )
    values (
        v_session_id,
        v_user_id,
        v_installation_id,
        v_client_name,
        left(nullif(btrim(p_client_version), ''), 40),
        left(coalesce(nullif(btrim(p_platform), ''), 'Unknown'), 80),
        left(nullif(btrim(p_device_name), ''), 160),
        now()
    )
    on conflict (user_id, installation_id) do update
    set session_id = excluded.session_id,
        client_name = excluded.client_name,
        client_version = excluded.client_version,
        platform = excluded.platform,
        device_name = excluded.device_name,
        last_seen_at = excluded.last_seen_at;

    if (
        v_previous_session_id is not null
        and v_previous_session_id <> v_session_id
    ) then
        delete from auth.sessions
        where id = v_previous_session_id
          and user_id = v_user_id;
    end if;

    return true;
end;
$function$;

CREATE OR REPLACE FUNCTION public.register_current_session(p_client_name text, p_client_version text DEFAULT NULL::text, p_platform text DEFAULT NULL::text, p_device_name text DEFAULT NULL::text)
 RETURNS boolean
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'public', 'auth', 'extensions', 'pg_temp'
AS $function$
declare
    v_session_id uuid := nullif(auth.jwt() ->> 'session_id', '')::uuid;
begin
    if v_session_id is null then
        raise exception using errcode = '42501', message = 'Authentication required';
    end if;

    return public.register_current_device(
        'tivio-session-' || replace(v_session_id::text, '-', ''),
        p_client_name,
        p_client_version,
        p_platform,
        p_device_name
    );
end;
$function$;

-- 2. Default add-ons ------------------------------------------------------

DROP TRIGGER IF EXISTS on_auth_user_created_addons ON auth.users;
DROP TRIGGER IF EXISTS on_profile_created_addons ON public.profiles;
DROP FUNCTION IF EXISTS public.handle_new_user_default_addons();
DROP FUNCTION IF EXISTS public.handle_new_profile_default_addons();
DROP FUNCTION IF EXISTS public.tivio_default_catalog_url();

DELETE FROM tivio_private.instance_settings
WHERE key = 'default_catalog_url';

-- 3. Account backup and 4. texts -----------------------------------------

CREATE OR REPLACE FUNCTION public.sync_export_account_backup()
 RETURNS jsonb
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'public', 'auth', 'extensions', 'pg_temp'
AS $function$
DECLARE
    v_owner uuid;
    v_data jsonb;
BEGIN
    v_owner := public.get_sync_owner();

    IF v_owner IS NULL THEN
        RAISE EXCEPTION 'Not authenticated' USING ERRCODE = '28000';
    END IF;

    v_data := jsonb_build_object(
        'profiles', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_index), '[]'::jsonb)
            FROM (
                SELECT
                    profile_index,
                    profile_id,
                    name,
                    avatar_color_hex,
                    uses_primary_addons,
                    avatar_id,
                    avatar_url,
                    created_at,
                    updated_at
                FROM public.profiles
                WHERE user_id = v_owner
                ORDER BY profile_index
            ) AS src
        ),
        'addons', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.sort_order, src.created_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    url,
                    name,
                    enabled,
                    sort_order,
                    created_at,
                    updated_at
                FROM public.addons
                WHERE user_id = v_owner
                ORDER BY profile_id, sort_order, created_at
            ) AS src
        ),
        'library_items', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.added_at DESC, src.created_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    content_id,
                    content_type,
                    name,
                    poster,
                    poster_shape,
                    background,
                    description,
                    release_info,
                    imdb_rating,
                    genres,
                    addon_base_url,
                    added_at,
                    created_at,
                    updated_at
                FROM public.library_items
                WHERE user_id = v_owner
                ORDER BY profile_id, added_at DESC, created_at
            ) AS src
        ),
        'watch_progress', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.last_watched DESC, src.progress_key), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    content_id,
                    content_type,
                    video_id,
                    season,
                    episode,
                    position,
                    duration,
                    last_watched,
                    progress_key
                FROM public.watch_progress
                WHERE user_id = v_owner
                ORDER BY profile_id, last_watched DESC, progress_key
            ) AS src
        ),
        'watched_items', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.watched_at DESC, src.content_id), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    content_id,
                    content_type,
                    title,
                    season,
                    episode,
                    watched_at,
                    created_at,
                    video_id
                FROM public.watched_items
                WHERE user_id = v_owner
                ORDER BY profile_id, watched_at DESC, content_id
            ) AS src
        ),
        'profile_settings_blobs', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.platform, src.updated_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    platform,
                    settings_json,
                    created_at,
                    updated_at
                FROM public.profile_settings_blobs
                WHERE user_id = v_owner
                ORDER BY profile_id, platform, updated_at
            ) AS src
        ),
        'home_catalog_settings', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.platform, src.updated_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    platform,
                    settings_json,
                    updated_at
                FROM public.home_catalog_settings
                WHERE user_id = v_owner
                ORDER BY profile_id, platform, updated_at
            ) AS src
        ),
        'collections', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.updated_at), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    collections_json,
                    created_at,
                    updated_at
                FROM public.collections
                WHERE user_id = v_owner
                ORDER BY profile_id, updated_at
            ) AS src
        ),
        'profile_tracker_settings', (
            SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.profile_id, src.tracker), '[]'::jsonb)
            FROM (
                SELECT
                    profile_id,
                    tracker,
                    enabled_statuses,
                    row_order,
                    send_progress,
                    updated_at
                FROM public.profile_tracker_settings
                WHERE user_id = v_owner
                ORDER BY profile_id, tracker
            ) AS src
        )
    );

    RETURN jsonb_build_object(
        'format', 'tivio_account_backup',
        'version', 1,
        'scope', 'account',
        'exported_at', to_jsonb(now()),
        'sensitive_data_excluded', jsonb_build_array(
            'auth_sessions',
            'linked_devices',
            'profile_pin_hashes',
            'tracker_tokens',
            'provider_credentials',
            'audit_logs',
            'login_sessions'
        ),
        'counts', jsonb_build_object(
            'profiles', jsonb_array_length(v_data->'profiles'),
            'addons', jsonb_array_length(v_data->'addons'),
            'library_items', jsonb_array_length(v_data->'library_items'),
            'watch_progress', jsonb_array_length(v_data->'watch_progress'),
            'watched_items', jsonb_array_length(v_data->'watched_items'),
            'profile_settings_blobs', jsonb_array_length(v_data->'profile_settings_blobs'),
            'home_catalog_settings', jsonb_array_length(v_data->'home_catalog_settings'),
            'collections', jsonb_array_length(v_data->'collections'),
            'profile_tracker_settings', jsonb_array_length(v_data->'profile_tracker_settings')
        ),
        'data', v_data
    );
END;
$function$;

CREATE OR REPLACE FUNCTION public.sync_restore_account_backup(p_backup jsonb, p_mode text DEFAULT 'replace'::text)
 RETURNS jsonb
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'public', 'auth', 'extensions', 'pg_temp'
 SET "tivio.skip_profile_defaults" TO 'on'
 SET "tivio.restore_keeps_tivio" TO 'on'
AS $function$
DECLARE
    v_owner uuid;
    v_mode text;
    v_version integer;
    v_data jsonb;
    v_key text;
    v_counts jsonb;
BEGIN
    v_owner := public.get_sync_owner();

    IF v_owner IS NULL THEN
        RAISE EXCEPTION 'Not authenticated' USING ERRCODE = '28000';
    END IF;

    v_mode := lower(COALESCE(NULLIF(btrim(p_mode), ''), 'replace'));

    IF v_mode <> 'replace' THEN
        RAISE EXCEPTION 'Unsupported restore mode: %. Only replace is supported.', v_mode
            USING ERRCODE = '22023';
    END IF;

    IF p_backup IS NULL OR jsonb_typeof(p_backup) IS DISTINCT FROM 'object' THEN
        RAISE EXCEPTION 'Invalid Tivio backup file' USING ERRCODE = '22023';
    END IF;

    -- Tivio's own format, and Nuvio's, so that an account moves over.
    IF COALESCE(p_backup->>'format', '') NOT IN ('tivio_account_backup', 'nuvio_account_backup') THEN
        RAISE EXCEPTION 'Unsupported Tivio backup format' USING ERRCODE = '22023';
    END IF;

    IF COALESCE(p_backup->>'version', '') !~ '^[0-9]+$' THEN
        RAISE EXCEPTION 'Unsupported Tivio backup version' USING ERRCODE = '22023';
    END IF;

    v_version := (p_backup->>'version')::integer;

    IF v_version <> 1 THEN
        RAISE EXCEPTION 'Unsupported Tivio backup version: %', v_version
            USING ERRCODE = '22023';
    END IF;

    v_data := COALESCE(p_backup->'data', '{}'::jsonb);

    IF jsonb_typeof(v_data) IS DISTINCT FROM 'object' THEN
        RAISE EXCEPTION 'Invalid Tivio backup data' USING ERRCODE = '22023';
    END IF;

    FOREACH v_key IN ARRAY ARRAY[
        'profiles',
        'addons',
        'library_items',
        'watch_progress',
        'watched_items',
        'profile_settings_blobs',
        'home_catalog_settings',
        'collections',
        'profile_tracker_settings'
    ]
    LOOP
        IF v_data ? v_key AND jsonb_typeof(v_data->v_key) IS DISTINCT FROM 'array' THEN
            RAISE EXCEPTION 'Invalid Tivio backup data section: %', v_key
                USING ERRCODE = '22023';
        END IF;
    END LOOP;

    INSERT INTO public.watch_progress_events (
        user_id,
        profile_id,
        operation,
        progress_key,
        content_id,
        content_type,
        video_id,
        season,
        episode,
        position,
        duration,
        last_watched
    )
    SELECT
        user_id,
        profile_id,
        'delete',
        progress_key,
        content_id,
        content_type,
        COALESCE(video_id, ''),
        season,
        episode,
        COALESCE(position, 0),
        COALESCE(duration, 0),
        COALESCE(last_watched, 0)
    FROM public.watch_progress
    WHERE user_id = v_owner;

    INSERT INTO public.watched_item_events (
        user_id,
        profile_id,
        operation,
        content_id,
        content_type,
        title,
        season,
        episode,
        watched_at,
        video_id
    )
    SELECT
        user_id,
        profile_id,
        'delete',
        content_id,
        content_type,
        COALESCE(title, ''),
        season,
        episode,
        COALESCE(watched_at, 0),
        video_id
    FROM public.watched_items
    WHERE user_id = v_owner;

    DELETE FROM public.profile_tracker_settings WHERE user_id = v_owner;
    DELETE FROM public.home_catalog_settings WHERE user_id = v_owner;
    DELETE FROM public.profile_settings_blobs WHERE user_id = v_owner;
    DELETE FROM public.collections WHERE user_id = v_owner;
    DELETE FROM public.library_items WHERE user_id = v_owner;
    DELETE FROM public.watch_progress WHERE user_id = v_owner;
    DELETE FROM public.watched_items WHERE user_id = v_owner;
    -- tivio: Tivio's managed rows stay (migration 35; the profile deletion
    -- below keeps them too, see tivio.restore_keeps_tivio).
    DELETE FROM public.addons WHERE user_id = v_owner AND managed_by IS NULL;
    DELETE FROM public.profiles WHERE user_id = v_owner;

    INSERT INTO public.profiles (
        user_id,
        profile_index,
        profile_id,
        name,
        avatar_color_hex,
        uses_primary_addons,
        avatar_id,
        avatar_url,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_index', '')::integer, 1),
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, NULLIF(item.value->>'profile_index', '')::integer, 1),
        COALESCE(item.value->>'name', ''),
        COALESCE(NULLIF(item.value->>'avatar_color_hex', ''), '#1E88E5'),
        CASE
            WHEN COALESCE(NULLIF(item.value->>'profile_index', '')::integer, 1) = 1 THEN false
            ELSE COALESCE((item.value->>'uses_primary_addons')::boolean, false)
        END,
        avatar.id,
        NULLIF(item.value->>'avatar_url', ''),
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'profiles', '[]'::jsonb)) AS item(value)
    LEFT JOIN public.avatar_catalog AS avatar
        ON avatar.id = NULLIF(item.value->>'avatar_id', '')
    WHERE jsonb_typeof(item.value) = 'object';

    INSERT INTO public.addons (
        user_id,
        profile_id,
        url,
        name,
        enabled,
        sort_order,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'url', ''),
        NULLIF(item.value->>'name', ''),
        COALESCE((item.value->>'enabled')::boolean, true),
        COALESCE(NULLIF(item.value->>'sort_order', '')::integer, 0),
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'addons', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'url', '') IS NOT NULL
        -- tivio: not over a kept managed row (same URL in the profile).
        AND NOT EXISTS (
            SELECT 1
            FROM public.addons AS m
            WHERE m.user_id = v_owner
              AND m.profile_id = COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1)
              AND m.managed_by IS NOT NULL
              AND md5(m.url) = md5(item.value->>'url')
        );

    -- tivio: profiles the backup does not have lose what was kept for them
    -- (profile 1 always exists, with or without its row).
    DELETE FROM public.addons AS a
    WHERE a.user_id = v_owner AND a.managed_by IS NOT NULL AND a.profile_id > 1
      AND NOT EXISTS (SELECT 1 FROM public.profiles AS p
                      WHERE p.user_id = v_owner AND p.profile_index = a.profile_id);
    DELETE FROM tivio.profile_sources AS t
    WHERE t.user_id = v_owner AND t.profile_index > 1
      AND NOT EXISTS (SELECT 1 FROM public.profiles AS p
                      WHERE p.user_id = v_owner AND p.profile_index = t.profile_index);
    DELETE FROM tivio.profile_addon_keys AS t
    WHERE t.user_id = v_owner AND t.profile_index > 1
      AND NOT EXISTS (SELECT 1 FROM public.profiles AS p
                      WHERE p.user_id = v_owner AND p.profile_index = t.profile_index);
    DELETE FROM tivio.profile_request_rights AS t
    WHERE t.user_id = v_owner AND t.profile_index > 1
      AND NOT EXISTS (SELECT 1 FROM public.profiles AS p
                      WHERE p.user_id = v_owner AND p.profile_index = t.profile_index);

    -- tivio: the kept managed rows first again (migration 21).
    PERFORM tivio.order_profile_addons(v_owner, m.profile_id)
    FROM (
        SELECT DISTINCT profile_id
        FROM public.addons
        WHERE user_id = v_owner AND managed_by IS NOT NULL
    ) AS m;


    INSERT INTO public.library_items (
        user_id,
        profile_id,
        content_id,
        content_type,
        name,
        poster,
        poster_shape,
        background,
        description,
        release_info,
        imdb_rating,
        genres,
        addon_base_url,
        added_at,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'content_id', ''),
        NULLIF(item.value->>'content_type', ''),
        COALESCE(item.value->>'name', ''),
        NULLIF(item.value->>'poster', ''),
        COALESCE(NULLIF(item.value->>'poster_shape', ''), 'POSTER'),
        NULLIF(item.value->>'background', ''),
        NULLIF(item.value->>'description', ''),
        NULLIF(item.value->>'release_info', ''),
        NULLIF(item.value->>'imdb_rating', '')::real,
        CASE
            WHEN jsonb_typeof(item.value->'genres') = 'array'
                THEN ARRAY(SELECT jsonb_array_elements_text(item.value->'genres'))
            ELSE '{}'::text[]
        END,
        NULLIF(item.value->>'addon_base_url', ''),
        COALESCE(NULLIF(item.value->>'added_at', '')::bigint, 0),
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'library_items', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'content_id', '') IS NOT NULL
        AND NULLIF(item.value->>'content_type', '') IS NOT NULL;

    INSERT INTO public.watch_progress (
        user_id,
        profile_id,
        content_id,
        content_type,
        video_id,
        season,
        episode,
        position,
        duration,
        last_watched,
        progress_key
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'content_id', ''),
        NULLIF(item.value->>'content_type', ''),
        COALESCE(item.value->>'video_id', ''),
        NULLIF(item.value->>'season', '')::integer,
        NULLIF(item.value->>'episode', '')::integer,
        COALESCE(NULLIF(item.value->>'position', '')::bigint, 0),
        COALESCE(NULLIF(item.value->>'duration', '')::bigint, 0),
        COALESCE(NULLIF(item.value->>'last_watched', '')::bigint, 0),
        NULLIF(item.value->>'progress_key', '')
    FROM jsonb_array_elements(COALESCE(v_data->'watch_progress', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'content_id', '') IS NOT NULL
        AND NULLIF(item.value->>'content_type', '') IS NOT NULL
        AND NULLIF(item.value->>'progress_key', '') IS NOT NULL;

    INSERT INTO public.watched_items (
        user_id,
        profile_id,
        content_id,
        content_type,
        title,
        season,
        episode,
        watched_at,
        created_at,
        video_id
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'content_id', ''),
        COALESCE(NULLIF(item.value->>'content_type', ''), 'movie'),
        COALESCE(item.value->>'title', ''),
        NULLIF(item.value->>'season', '')::integer,
        NULLIF(item.value->>'episode', '')::integer,
        COALESCE(NULLIF(item.value->>'watched_at', '')::bigint, 0),
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        -- Backups made before migration 30 have none: NULL.
        NULLIF(item.value->>'video_id', '')
    FROM jsonb_array_elements(COALESCE(v_data->'watched_items', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'content_id', '') IS NOT NULL;

    INSERT INTO public.profile_settings_blobs (
        user_id,
        profile_id,
        platform,
        settings_json,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        COALESCE(NULLIF(item.value->>'platform', ''), 'tv'),
        CASE
            WHEN item.value ? 'settings_json' AND jsonb_typeof(item.value->'settings_json') <> 'null'
                THEN item.value->'settings_json'
            ELSE '{}'::jsonb
        END,
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'profile_settings_blobs', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object';

    INSERT INTO public.home_catalog_settings (
        user_id,
        profile_id,
        platform,
        settings_json,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        COALESCE(NULLIF(item.value->>'platform', ''), 'tv'),
        CASE
            WHEN item.value ? 'settings_json' AND jsonb_typeof(item.value->'settings_json') <> 'null'
                THEN item.value->'settings_json'
            ELSE '{}'::jsonb
        END,
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'home_catalog_settings', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object';

    INSERT INTO public.collections (
        user_id,
        profile_id,
        collections_json,
        created_at,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        CASE
            WHEN jsonb_typeof(item.value->'collections_json') = 'array'
                THEN item.value->'collections_json'
            ELSE '[]'::jsonb
        END,
        COALESCE(NULLIF(item.value->>'created_at', '')::timestamptz, now()),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'collections', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object';

    INSERT INTO public.profile_tracker_settings (
        user_id,
        profile_id,
        tracker,
        enabled_statuses,
        row_order,
        send_progress,
        updated_at
    )
    SELECT
        v_owner,
        COALESCE(NULLIF(item.value->>'profile_id', '')::integer, 1),
        NULLIF(item.value->>'tracker', ''),
        CASE
            WHEN jsonb_typeof(item.value->'enabled_statuses') = 'array'
                THEN ARRAY(SELECT jsonb_array_elements_text(item.value->'enabled_statuses'))
            ELSE '{}'::text[]
        END,
        CASE
            WHEN jsonb_typeof(item.value->'row_order') = 'array'
                THEN ARRAY(SELECT jsonb_array_elements_text(item.value->'row_order'))
            ELSE '{}'::text[]
        END,
        COALESCE((item.value->>'send_progress')::boolean, true),
        COALESCE(NULLIF(item.value->>'updated_at', '')::timestamptz, now())
    FROM jsonb_array_elements(COALESCE(v_data->'profile_tracker_settings', '[]'::jsonb)) AS item(value)
    WHERE jsonb_typeof(item.value) = 'object'
        AND NULLIF(item.value->>'tracker', '') IS NOT NULL;

    INSERT INTO public.watch_progress_events (
        user_id,
        profile_id,
        operation,
        progress_key,
        content_id,
        content_type,
        video_id,
        season,
        episode,
        position,
        duration,
        last_watched
    )
    SELECT
        user_id,
        profile_id,
        'upsert',
        progress_key,
        content_id,
        content_type,
        COALESCE(video_id, ''),
        season,
        episode,
        COALESCE(position, 0),
        COALESCE(duration, 0),
        COALESCE(last_watched, 0)
    FROM public.watch_progress
    WHERE user_id = v_owner;

    INSERT INTO public.watched_item_events (
        user_id,
        profile_id,
        operation,
        content_id,
        content_type,
        title,
        season,
        episode,
        watched_at,
        video_id
    )
    SELECT
        user_id,
        profile_id,
        'upsert',
        content_id,
        content_type,
        COALESCE(title, ''),
        season,
        episode,
        COALESCE(watched_at, 0),
        video_id
    FROM public.watched_items
    WHERE user_id = v_owner;

    v_counts := jsonb_build_object(
        'profiles', (SELECT COUNT(*) FROM public.profiles WHERE user_id = v_owner),
        'addons', (SELECT COUNT(*) FROM public.addons WHERE user_id = v_owner),
        'library_items', (SELECT COUNT(*) FROM public.library_items WHERE user_id = v_owner),
        'watch_progress', (SELECT COUNT(*) FROM public.watch_progress WHERE user_id = v_owner),
        'watched_items', (SELECT COUNT(*) FROM public.watched_items WHERE user_id = v_owner),
        'profile_settings_blobs', (SELECT COUNT(*) FROM public.profile_settings_blobs WHERE user_id = v_owner),
        'home_catalog_settings', (SELECT COUNT(*) FROM public.home_catalog_settings WHERE user_id = v_owner),
        'collections', (SELECT COUNT(*) FROM public.collections WHERE user_id = v_owner),
        'profile_tracker_settings', (SELECT COUNT(*) FROM public.profile_tracker_settings WHERE user_id = v_owner)
    );

    RETURN jsonb_build_object(
        'restored_at', to_jsonb(now()),
        'mode', v_mode,
        'counts', v_counts,
        'sensitive_data_excluded', COALESCE(p_backup->'sensitive_data_excluded', '[]'::jsonb)
    );
END;
$function$;

CREATE OR REPLACE FUNCTION public.sync_patch_profile(p_profile_id integer, p_name text DEFAULT NULL::text, p_avatar_color_hex text DEFAULT NULL::text, p_uses_primary_addons boolean DEFAULT NULL::boolean, p_uses_primary_plugins boolean DEFAULT NULL::boolean, p_avatar_url text DEFAULT NULL::text, p_avatar_url_provided boolean DEFAULT false, p_avatar_id text DEFAULT NULL::text, p_avatar_id_provided boolean DEFAULT false, p_profile_background_id text DEFAULT NULL::text, p_profile_background_id_provided boolean DEFAULT false, p_profile_background_url text DEFAULT NULL::text, p_profile_background_url_provided boolean DEFAULT false)
 RETURNS TABLE(id uuid, user_id uuid, profile_index integer, name text, avatar_color_hex text, uses_primary_addons boolean, uses_primary_plugins boolean, avatar_id text, avatar_url text, profile_background_id text, profile_background_url text, created_at timestamp with time zone, updated_at timestamp with time zone)
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'public', 'auth', 'extensions', 'pg_temp'
AS $function$
DECLARE
    v_user_id uuid := public.get_sync_owner();
    v_avatar_id text := NULLIF(btrim(COALESCE(p_avatar_id, '')), '');
    v_avatar_url text := NULLIF(btrim(COALESCE(p_avatar_url, '')), '');
    v_background_id text := NULLIF(btrim(COALESCE(p_profile_background_id, '')), '');
    v_background_url text := NULLIF(btrim(COALESCE(p_profile_background_url, '')), '');
BEGIN
    IF p_profile_id < 1 OR p_profile_id > 6 THEN
        RAISE EXCEPTION 'Invalid profile id' USING ERRCODE = '22023';
    END IF;

    IF p_name IS NOT NULL AND btrim(p_name) = '' THEN
        RAISE EXCEPTION 'Profile name cannot be empty' USING ERRCODE = '22023';
    END IF;

    IF p_avatar_url_provided
       AND v_avatar_url IS NOT NULL
       AND (
           char_length(v_avatar_url) > 2048
           OR v_avatar_url !~* '^https?://\S+$'
       ) THEN
        RAISE EXCEPTION 'Enter a valid http:// or https:// avatar image URL'
            USING ERRCODE = '22023';
    END IF;

    IF p_avatar_id_provided
       AND v_avatar_id IS NOT NULL
       AND NOT EXISTS (
           SELECT 1
           FROM public.avatar_catalog AS avatar
           WHERE avatar.id = v_avatar_id
             AND avatar.is_active
       ) THEN
        RAISE EXCEPTION 'This profile avatar is not available on this server'
            USING ERRCODE = '42501';
    END IF;

    IF p_profile_background_url_provided
       AND v_background_url IS NOT NULL
       AND (
           char_length(v_background_url) > 2048
           OR v_background_url !~* '^https?://\S+$'
       ) THEN
        RAISE EXCEPTION 'Enter a valid http:// or https:// profile background image URL'
            USING ERRCODE = '22023';
    END IF;

    IF (p_profile_background_id_provided AND v_background_id IS NOT NULL)
       OR (p_profile_background_url_provided AND v_background_url IS NOT NULL) THEN
        RAISE EXCEPTION 'Profile backgrounds are not available on self-hosted Tivio'
            USING ERRCODE = '0A000';
    END IF;

    IF p_name IS NULL
       AND p_avatar_color_hex IS NULL
       AND p_uses_primary_addons IS NULL
       AND p_uses_primary_plugins IS NULL
       AND NOT p_avatar_url_provided
       AND NOT p_avatar_id_provided THEN
        RETURN QUERY
        SELECT
            profile.id,
            profile.user_id,
            profile.profile_index,
            profile.name,
            profile.avatar_color_hex,
            profile.uses_primary_addons,
            profile.uses_primary_plugins,
            profile.avatar_id,
            profile.avatar_url,
            NULL::text,
            NULL::text,
            profile.created_at,
            profile.updated_at
        FROM public.profiles AS profile
        WHERE profile.user_id = v_user_id
          AND profile.profile_index = p_profile_id;

        IF NOT FOUND THEN
            RAISE EXCEPTION 'Profile not found' USING ERRCODE = 'P0002';
        END IF;
        RETURN;
    END IF;

    RETURN QUERY
    UPDATE public.profiles AS profile
    SET
        name = CASE
            WHEN p_name IS NULL THEN profile.name
            ELSE btrim(p_name)
        END,
        avatar_color_hex = CASE
            WHEN p_avatar_color_hex IS NULL THEN profile.avatar_color_hex
            ELSE btrim(p_avatar_color_hex)
        END,
        uses_primary_addons = CASE
            WHEN profile.profile_index = 1 THEN false
            ELSE COALESCE(p_uses_primary_addons, profile.uses_primary_addons)
        END,
        uses_primary_plugins = CASE
            WHEN profile.profile_index = 1 THEN false
            ELSE COALESCE(p_uses_primary_plugins, profile.uses_primary_plugins)
        END,
        avatar_id = CASE
            WHEN p_avatar_url_provided AND v_avatar_url IS NOT NULL THEN NULL
            WHEN p_avatar_id_provided THEN v_avatar_id
            WHEN p_avatar_url_provided THEN NULL
            ELSE profile.avatar_id
        END,
        avatar_url = CASE
            WHEN p_avatar_url_provided THEN v_avatar_url
            WHEN p_avatar_id_provided THEN NULL
            ELSE profile.avatar_url
        END,
        updated_at = now()
    WHERE profile.user_id = v_user_id
      AND profile.profile_index = p_profile_id
    RETURNING
        profile.id,
        profile.user_id,
        profile.profile_index,
        profile.name,
        profile.avatar_color_hex,
        profile.uses_primary_addons,
        profile.uses_primary_plugins,
        profile.avatar_id,
        profile.avatar_url,
        NULL::text,
        NULL::text,
        profile.created_at,
        profile.updated_at;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'Profile not found' USING ERRCODE = 'P0002';
    END IF;
END;
$function$;

COMMENT ON FUNCTION public.sync_export_account_backup() IS 'Exports a versioned Tivio account backup (format tivio_account_backup) for the authenticated sync owner. Sensitive auth, credential, token, session, device, and audit data are intentionally excluded.';

COMMENT ON FUNCTION public.sync_restore_account_backup(jsonb, text) IS 'Restores a versioned account backup (format tivio_account_backup or nuvio_account_backup) for the authenticated sync owner in replace mode. Sensitive auth, credential, token, session, device, and audit data are not restored.';

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000037')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

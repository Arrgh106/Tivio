BEGIN;

-- Tivio: Tivio's own clients on the devices page (spec "Geräte und
-- Kopieren", 2026-12-02, part 6). register_current_device (and through it
-- register_current_session) accepts 'Tivio Web' (the Tivio backend's own
-- browser sessions) and 'Tivio TV' (the tvOS app) besides the four Nuvio
-- clients, list_my_sessions lists them, and the CHECK of
-- public.user_session_devices allows them. Everything else is unchanged:
-- same signatures, SECURITY DEFINER, the search_path of migration 4 and the
-- grants of migration 8 (repeated here, CREATE OR REPLACE keeps them anyway).
--
-- auth.sessions belongs to GoTrue; like the baseline (pg_dump), the bodies are
-- not checked against it at creation time.
SET LOCAL check_function_bodies = off;

-------------------------------------------------------------------------------
-- The table's own list of clients (CHECK of the baseline), the same six names.
-------------------------------------------------------------------------------
ALTER TABLE public.user_session_devices
    DROP CONSTRAINT IF EXISTS user_session_devices_official_client;
ALTER TABLE public.user_session_devices
    ADD CONSTRAINT user_session_devices_official_client CHECK (client_name = ANY (ARRAY[
        'Nuvio Web'::text, 'Nuvio Mobile'::text, 'Nuvio TV'::text, 'Nuvio Desktop'::text,
        'Tivio Web'::text, 'Tivio TV'::text
    ]));

-------------------------------------------------------------------------------
-- list_my_sessions: the baseline's function with the two Tivio names.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.list_my_sessions() RETURNS TABLE(session_id uuid, created_at timestamp with time zone, last_active_at timestamp with time zone, client_name text, client_version text, platform text, device_name text, user_agent text, is_current boolean)
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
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
          'Nuvio Web',
          'Nuvio Mobile',
          'Nuvio TV',
          'Nuvio Desktop',
          'Tivio Web',
          'Tivio TV'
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
$$;

-------------------------------------------------------------------------------
-- register_current_device: the baseline's function with the two Tivio names
-- (the error text stays 'Unsupported Nuvio client').
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.register_current_device(p_installation_id text, p_client_name text, p_client_version text DEFAULT NULL::text, p_platform text DEFAULT NULL::text, p_device_name text DEFAULT NULL::text) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $_$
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
        'Nuvio Web',
        'Nuvio Mobile',
        'Nuvio TV',
        'Nuvio Desktop',
        'Tivio Web',
        'Tivio TV'
    ) then
        raise exception using errcode = '22023', message = 'Unsupported Nuvio client';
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
$_$;

REVOKE ALL ON FUNCTION public.list_my_sessions() FROM PUBLIC, anon;
REVOKE ALL ON FUNCTION public.register_current_device(text, text, text, text, text) FROM PUBLIC, anon;
GRANT EXECUTE ON FUNCTION public.list_my_sessions() TO authenticated;
GRANT EXECUTE ON FUNCTION public.register_current_device(text, text, text, text, text) TO authenticated;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000023')
ON CONFLICT (version) DO NOTHING;

COMMIT;

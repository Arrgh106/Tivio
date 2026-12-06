BEGIN;

-- Tivio: "Nur das Tivio-Add-on" (part C). While Tivio serves its catalogs
-- and search (Root's switches `serve_series_meta` "Infos liefern" and
-- `serve_catalogs` "Kataloge und Suche liefern" in tivio.tivio_settings,
-- both JSON true), the apps (role authenticated: PostgREST and the sync
-- RPCs) see only the managed Tivio row (managed_by = 'tivio') of
-- public.addons. Their writes change nothing and raise nothing an app could
-- crash on:
--
--  - sync_push_addons returns at once (no audit row, no change);
--  - an INSERT is dropped by a BEFORE trigger (an RLS check would raise),
--    also inside the SECURITY DEFINER functions (default add-ons of a new
--    account or profile, backup restore); UPDATE and DELETE find no row
--    (restrictive policies);
--  - even the managed row is not writable by an app then (it could
--    otherwise be pointed at another URL); Tivio writes it as tivio_app.
--
-- When Root switches "Kataloge und Suche liefern" on, Tivio deletes every
-- other add-on row of every profile in the same transaction
-- (services/tivio/src/addon_rows.rs, delete_foreign_in; not here: until
-- then the apps need their catalog add-ons for the home screen). While the
-- rule holds, none can come back through the apps; the read policy is only
-- a safety net. Switching off restores nothing; the apps can add add-ons
-- again from then on, exactly as before this migration.
--
-- sync_push_addons takes ROW EXCLUSIVE on public.addons before it checks the
-- rule, and the deletion takes SHARE ROW EXCLUSIVE first: a push either
-- finishes before the deletion or sees the rule on. The service role and
-- tivio_app (BYPASSRLS) are not filtered; the SECURITY DEFINER functions
-- owned by supabase_admin bypass the policies, only the insert trigger
-- applies to them.
--
-- The policies call the helper through `(SELECT ...)`, so it runs once per
-- statement; while the rule is off the first operand is true and nothing
-- else is needed. Policies run as the app's role, so authenticated needs
-- the helper: it lives in its own schema tivio_rls (USAGE for
-- authenticated, nothing else in it). Schema tivio stays closed to
-- authenticated: per-schema default privileges cannot take PUBLIC's
-- EXECUTE away from future functions, so opening tivio would expose every
-- function a later migration forgets to revoke. Neither schema is exposed
-- through PostgREST.
--
-- Also here (operator decision): the profile option "Add-ons von Profil 1
-- nutzen" (public.profiles.uses_primary_addons) is gone. It stays a column
-- of the rows the apps sync (removing it would change the sync RPCs' row
-- shape) but is always false from now on, whoever writes it (trigger, like
-- uses_primary_plugins in migration 26).
--
-- And the backup restore keeps Tivio's managed rows (it deleted every
-- add-on row of the account and inserted the backup's without
-- managed_by; with the rule on, the insert trigger drops those, which left
-- the account without any add-on).
--
-- Idempotent: every step can run again (e.g. after an interrupted start).

-------------------------------------------------------------------------------
-- The rule: "Infos liefern" and "Kataloge und Suche liefern" both on.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio.only_tivio_addon() RETURNS boolean
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, pg_temp
    AS $$
    select count(*) = 2
      from tivio.tivio_settings as s
     where s.name in ('serve_series_meta', 'serve_catalogs')
       and s.value = 'true'::jsonb;
$$;

REVOKE ALL ON FUNCTION tivio.only_tivio_addon() FROM PUBLIC, anon, authenticated;
GRANT EXECUTE ON FUNCTION tivio.only_tivio_addon() TO tivio_app;
-- Schema tivio stays closed to the apps (an earlier draft of this
-- migration opened it).
REVOKE USAGE ON SCHEMA tivio FROM authenticated;

-- The same for the apps' policies (see the header).
CREATE SCHEMA IF NOT EXISTS tivio_rls;
REVOKE ALL ON SCHEMA tivio_rls FROM PUBLIC;
GRANT USAGE ON SCHEMA tivio_rls TO authenticated;

CREATE OR REPLACE FUNCTION tivio_rls.only_tivio_addon() RETURNS boolean
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, pg_temp
    AS $$
    select tivio.only_tivio_addon();
$$;

REVOKE ALL ON FUNCTION tivio_rls.only_tivio_addon() FROM PUBLIC, anon;
GRANT EXECUTE ON FUNCTION tivio_rls.only_tivio_addon() TO authenticated;

-------------------------------------------------------------------------------
-- Row-level security for the apps (restrictive: combined with "Users can
-- manage own addons" by AND).
-------------------------------------------------------------------------------
DROP POLICY IF EXISTS "Tivio only: read" ON public.addons;
CREATE POLICY "Tivio only: read" ON public.addons
    AS RESTRICTIVE FOR SELECT TO authenticated
    USING (NOT (SELECT tivio_rls.only_tivio_addon()) OR managed_by = 'tivio');

DROP POLICY IF EXISTS "Tivio only: insert" ON public.addons;
CREATE POLICY "Tivio only: insert" ON public.addons
    AS RESTRICTIVE FOR INSERT TO authenticated
    WITH CHECK (NOT (SELECT tivio_rls.only_tivio_addon()));

DROP POLICY IF EXISTS "Tivio only: update" ON public.addons;
CREATE POLICY "Tivio only: update" ON public.addons
    AS RESTRICTIVE FOR UPDATE TO authenticated
    USING (NOT (SELECT tivio_rls.only_tivio_addon()))
    WITH CHECK (NOT (SELECT tivio_rls.only_tivio_addon()));

DROP POLICY IF EXISTS "Tivio only: delete" ON public.addons;
CREATE POLICY "Tivio only: delete" ON public.addons
    AS RESTRICTIVE FOR DELETE TO authenticated
    USING (NOT (SELECT tivio_rls.only_tivio_addon()));

-------------------------------------------------------------------------------
-- While the rule is on, an INSERT that would bring back another add-on is
-- dropped without an error (the insert policy above would raise). Only
-- Tivio (tivio_app) inserts then; a managed Tivio row also from anyone but
-- an app (maintenance). That covers the SECURITY DEFINER paths, which
-- bypass the policies: the default add-ons of a new account (GoTrue) or
-- profile, a backup restore.
--
-- SECURITY DEFINER, so it works for every role that inserts (service_role,
-- postgres, GoTrue), whether or not the rule is on. The caller is told by
-- the session user and the `role` setting (SET ROLE, as PostgREST does):
-- unlike current_user, neither changes inside SECURITY DEFINER functions.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio.drop_app_addon_insert() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, pg_temp
    AS $$
declare
    v_role text := current_setting('role', true);
begin
    if session_user = 'tivio_app' or v_role = 'tivio_app' then
        return new;
    end if;
    if new.managed_by = 'tivio' and v_role is distinct from 'authenticated' then
        return new;
    end if;
    if tivio.only_tivio_addon() then
        return null;
    end if;
    return new;
end;
$$;

REVOKE ALL ON FUNCTION tivio.drop_app_addon_insert() FROM PUBLIC, anon, authenticated;

DROP TRIGGER IF EXISTS tivio_only_tivio_addon ON public.addons;
CREATE TRIGGER tivio_only_tivio_addon
    BEFORE INSERT ON public.addons
    FOR EACH ROW EXECUTE FUNCTION tivio.drop_app_addon_insert();

-------------------------------------------------------------------------------
-- The apps' push. Body copied from migration 21; the tivio change returns
-- at once while Tivio serves its catalogs.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.sync_push_addons(p_addons jsonb, p_profile_id integer DEFAULT 1) RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
declare
    v_user_id uuid := get_sync_owner();
    v_headers jsonb := coalesce(
        nullif(current_setting('request.headers', true), '')::jsonb,
        '{}'::jsonb
    );
    v_urls text[];
    v_names text[];
    v_enabled_values boolean[];
    v_sort_orders integer[];
    v_url_hashes text[];
    v_old_count integer := 0;
    v_incoming_count integer := 0;
    v_deleted_count integer := 0;
    v_old_hash text;
    v_incoming_hash text;
    v_deleted_hashes jsonb := '[]'::jsonb;
    v_has_managed boolean;
begin
    -- tivio: while Tivio serves its catalogs, an app's push changes nothing
    -- and still succeeds (migration 35). The lock first, so a push cannot
    -- slip past Root switching the catalogs on (see the header).
    lock table public.addons in row exclusive mode;
    if tivio.only_tivio_addon() then
        return;
    end if;

    -- tivio: with a managed row in this profile, the order is fixed (migration 21).
    v_has_managed := exists (
        select 1
        from public.addons as m
        where m.user_id = v_user_id
          and m.profile_id = p_profile_id
          and m.managed_by is not null
    );

    -- Expand and type the incoming JSON exactly once. The aligned arrays are
    -- reused by the hash comparison, upsert, and delete.
    select
        coalesce(array_agg(i.url order by i.ordinality), array[]::text[]),
        coalesce(array_agg(i.name order by i.ordinality), array[]::text[]),
        coalesce(array_agg(i.enabled order by i.ordinality), array[]::boolean[]),
        coalesce(array_agg(i.sort_order order by i.ordinality), array[]::integer[]),
        coalesce(array_agg(i.url_hash order by i.ordinality), array[]::text[]),
        count(*)::integer,
        encode(
            extensions.digest(
                coalesce(
                    string_agg(
                        jsonb_build_array(
                            i.url,
                            i.name,
                            i.enabled,
                            i.sort_order
                        )::text,
                        E'\n'
                        order by i.url_hash, i.url
                    ),
                    ''
                ),
                'sha256'
            ),
            'hex'
        )
    into
        v_urls,
        v_names,
        v_enabled_values,
        v_sort_orders,
        v_url_hashes,
        v_incoming_count,
        v_incoming_hash
    from (
        -- tivio: normalize the incoming list before hashing. What the app sends
        -- for a managed row is ignored: it stays enabled at sort_order 0 with
        -- its stored name. With a managed row in the profile, all other rows
        -- are numbered 1..n by (sort_order, array position).
        select
            r.ordinality,
            r.url,
            case when r.managed then r.managed_name else r.name end as name,
            case when r.managed then true else r.enabled end as enabled,
            case
                when r.managed then 0
                when v_has_managed then (row_number() over (
                    partition by r.managed
                    order by r.sort_order, r.ordinality
                ))::integer
                else r.sort_order
            end as sort_order,
            r.url_hash
        from (
            select
                e.ordinality,
                (e.item->>'url')::text as url,
                (e.item->>'name')::text as name,
                coalesce((e.item->>'enabled')::boolean, true) as enabled,
                coalesce((e.item->>'sort_order')::integer, 0) as sort_order,
                md5((e.item->>'url')::text) as url_hash,
                m.id is not null as managed,
                m.name as managed_name
            from jsonb_array_elements(coalesce(p_addons, '[]'::jsonb))
                with ordinality as e(item, ordinality)
            left join public.addons as m
              on m.user_id = v_user_id
             and m.profile_id = p_profile_id
             and m.managed_by is not null
             and md5(m.url) = md5((e.item->>'url')::text)
        ) as r
    ) as i;

    -- Read the existing profile once, producing both its normalized state hash
    -- and the deletion audit data.
    select
        count(*)::integer,
        encode(
            extensions.digest(
                coalesce(
                    string_agg(
                        jsonb_build_array(
                            a.url,
                            a.name,
                            a.enabled,
                            a.sort_order
                        )::text,
                        E'\n'
                        order by md5(a.url), a.url
                    ),
                    ''
                ),
                'sha256'
            ),
            'hex'
        ),
        count(*) filter (
            -- tivio: managed rows are never counted as deleted.
            where a.managed_by is null
              and not coalesce(md5(a.url) = any(v_url_hashes), false)
        ),
        coalesce(
            jsonb_agg(md5(a.url) order by md5(a.url)) filter (
                where a.managed_by is null
                  and not coalesce(md5(a.url) = any(v_url_hashes), false)
            ),
            '[]'::jsonb
        )
    into
        v_old_count,
        v_old_hash,
        v_deleted_count,
        v_deleted_hashes
    from public.addons as a
    where a.user_id = v_user_id
      and a.profile_id = p_profile_id;

    -- Identical retries perform no audit insert, upsert, or delete.
    if v_old_count = v_incoming_count
       and v_old_hash = v_incoming_hash then
        return;
    end if;

    insert into public.sync_push_audit_logs (
        surface,
        user_id,
        auth_uid,
        profile_id,
        request_user_agent,
        request_ip,
        request_method,
        request_path,
        old_row_count,
        incoming_row_count,
        deleted_row_count,
        old_payload_hash,
        incoming_payload_hash,
        deleted_item_hashes,
        metadata
    ) values (
        'addons',
        v_user_id,
        auth.uid(),
        p_profile_id,
        coalesce(v_headers->>'user-agent', v_headers->>'User-Agent'),
        nullif(
            split_part(
                coalesce(
                    v_headers->>'x-forwarded-for',
                    v_headers->>'X-Forwarded-For',
                    ''
                ),
                ',',
                1
            ),
            ''
        ),
        current_setting('request.method', true),
        current_setting('request.path', true),
        v_old_count,
        v_incoming_count,
        v_deleted_count,
        v_old_hash,
        v_incoming_hash,
        v_deleted_hashes,
        jsonb_build_object('would_delete_existing_rows', v_deleted_count > 0)
    );

    insert into public.addons (
        user_id,
        url,
        name,
        enabled,
        sort_order,
        profile_id
    )
    select
        v_user_id,
        i.url,
        i.name,
        i.enabled,
        i.sort_order,
        p_profile_id
    from unnest(
        v_urls,
        v_names,
        v_enabled_values,
        v_sort_orders
    ) as i(url, name, enabled, sort_order)
    on conflict (user_id, md5(url), profile_id)
    do update set
        -- tivio: a managed row keeps its name; its enabled and sort_order are
        -- already fixed by the normalization above.
        name = case when addons.managed_by is null then excluded.name else addons.name end,
        enabled = excluded.enabled,
        sort_order = excluded.sort_order
    where (addons.managed_by is null and addons.name is distinct from excluded.name)
       or addons.enabled is distinct from excluded.enabled
       or addons.sort_order is distinct from excluded.sort_order;

    delete from public.addons as a
    where a.user_id = v_user_id
      and a.profile_id = p_profile_id
      -- tivio: managed rows are never deleted.
      and a.managed_by is null
      and not coalesce(md5(a.url) = any(v_url_hashes), false);

    -- tivio: also covers a push without the managed row.
    perform tivio.order_profile_addons(v_user_id, p_profile_id);
end;
$$;

-------------------------------------------------------------------------------
-- "Add-ons von Profil 1 nutzen" is gone: the flag stays false.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio_private.drop_primary_addons()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    NEW.uses_primary_addons := false;
    RETURN NEW;
END;
$$;

REVOKE ALL ON FUNCTION tivio_private.drop_primary_addons() FROM PUBLIC;

DROP TRIGGER IF EXISTS drop_primary_addons ON public.profiles;
CREATE TRIGGER drop_primary_addons
    BEFORE INSERT OR UPDATE ON public.profiles
    FOR EACH ROW
    WHEN (NEW.uses_primary_addons)
    EXECUTE FUNCTION tivio_private.drop_primary_addons();

UPDATE public.profiles SET uses_primary_addons = false WHERE uses_primary_addons;

-------------------------------------------------------------------------------
-- Profile deletion. Body copied from migration 29; the tivio change keeps
-- Tivio's per-profile rows while the restore re-creates the profiles.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.delete_profile_scoped_data(
    p_user_id uuid,
    p_profile_id integer
)
RETURNS void
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, auth, extensions, pg_temp
AS $function$
declare
    -- tivio: set by the backup restore, which deletes and re-creates every
    -- profile of the account: Tivio's assignments, add-on key, request
    -- right and managed add-on row stay (migration 35).
    v_keep_tivio boolean := coalesce(current_setting('tivio.restore_keeps_tivio', true), '') = 'on';
begin
    if p_user_id is null or p_profile_id is null then
        return;
    end if;

    -- Delete source rows before their delta-event rows. Source-row triggers may
    -- emit tombstones, which are removed by the event-table deletes below.
    delete from public.addons
    where user_id = p_user_id and profile_id = p_profile_id
      and (not v_keep_tivio or managed_by is null);

    delete from public.collections
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.home_catalog_settings
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.media_servers
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.profile_settings_blobs
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.profile_tracker_settings
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.provider_credentials
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.user_tracker_tokens
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.watch_progress
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.library_items
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.watched_items
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.library_item_events
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.watch_progress_events
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.watched_item_events
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.sync_push_audit_logs
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from public.user_activity_events
    where user_id = p_user_id and profile_id = p_profile_id;

    if not v_keep_tivio then
        -- tivio: assignments and add-on key of the deleted profile.
        delete from tivio.profile_sources
        where user_id = p_user_id and profile_index = p_profile_id;

        -- tivio:
        delete from tivio.profile_addon_keys
        where user_id = p_user_id and profile_index = p_profile_id;

        -- tivio: the request right of the deleted profile.
        delete from tivio.profile_request_rights
        where user_id = p_user_id and profile_index = p_profile_id;
    end if;

    -- tivio: what Tivio distributed to the profile and its seen device states
    -- (a new profile with this number starts over).
    delete from tivio.integration_ledger
    where user_id = p_user_id and profile_id = p_profile_id;

    delete from tivio.integration_seen
    where user_id = p_user_id and profile_id = p_profile_id;

    -- tivio: the versions delivered to the profile (migration 29).
    delete from tivio.integration_delivered
    where user_id = p_user_id and profile_id = p_profile_id;
end;
$function$;

-------------------------------------------------------------------------------
-- The backup restore. Body copied from migration 30; the tivio changes keep
-- Tivio's per-profile rows (managed add-on rows, assignments, add-on keys,
-- request rights) of the profiles the backup has, skip backup rows over a
-- kept managed row, drop those of profiles the backup does not have and
-- order the profiles.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.sync_restore_account_backup(p_backup jsonb, p_mode text DEFAULT 'replace'::text) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    SET tivio.skip_profile_defaults = 'on'
    SET tivio.restore_keeps_tivio = 'on'
    AS $_$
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
        RAISE EXCEPTION 'Invalid Nuvio backup file' USING ERRCODE = '22023';
    END IF;

    IF p_backup->>'format' IS DISTINCT FROM 'nuvio_account_backup' THEN
        RAISE EXCEPTION 'Unsupported Nuvio backup format' USING ERRCODE = '22023';
    END IF;

    IF COALESCE(p_backup->>'version', '') !~ '^[0-9]+$' THEN
        RAISE EXCEPTION 'Unsupported Nuvio backup version' USING ERRCODE = '22023';
    END IF;

    v_version := (p_backup->>'version')::integer;

    IF v_version <> 1 THEN
        RAISE EXCEPTION 'Unsupported Nuvio backup version: %', v_version
            USING ERRCODE = '22023';
    END IF;

    v_data := COALESCE(p_backup->'data', '{}'::jsonb);

    IF jsonb_typeof(v_data) IS DISTINCT FROM 'object' THEN
        RAISE EXCEPTION 'Invalid Nuvio backup data' USING ERRCODE = '22023';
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
            RAISE EXCEPTION 'Invalid Nuvio backup data section: %', v_key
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
$_$;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000035')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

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
-- else is needed. authenticated gets USAGE on schema tivio for the helper
-- only: it has EXECUTE on nothing else there and no table privilege
-- (checked in tests/assert-tivio-schema.sh); the schema is not exposed
-- through PostgREST.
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
GRANT EXECUTE ON FUNCTION tivio.only_tivio_addon() TO authenticated, tivio_app;
GRANT USAGE ON SCHEMA tivio TO authenticated;

-------------------------------------------------------------------------------
-- Row-level security for the apps (restrictive: combined with "Users can
-- manage own addons" by AND).
-------------------------------------------------------------------------------
DROP POLICY IF EXISTS "Tivio only: read" ON public.addons;
CREATE POLICY "Tivio only: read" ON public.addons
    AS RESTRICTIVE FOR SELECT TO authenticated
    USING (NOT (SELECT tivio.only_tivio_addon()) OR managed_by = 'tivio');

DROP POLICY IF EXISTS "Tivio only: insert" ON public.addons;
CREATE POLICY "Tivio only: insert" ON public.addons
    AS RESTRICTIVE FOR INSERT TO authenticated
    WITH CHECK (NOT (SELECT tivio.only_tivio_addon()));

DROP POLICY IF EXISTS "Tivio only: update" ON public.addons;
CREATE POLICY "Tivio only: update" ON public.addons
    AS RESTRICTIVE FOR UPDATE TO authenticated
    USING (NOT (SELECT tivio.only_tivio_addon()))
    WITH CHECK (NOT (SELECT tivio.only_tivio_addon()));

DROP POLICY IF EXISTS "Tivio only: delete" ON public.addons;
CREATE POLICY "Tivio only: delete" ON public.addons
    AS RESTRICTIVE FOR DELETE TO authenticated
    USING (NOT (SELECT tivio.only_tivio_addon()));

-------------------------------------------------------------------------------
-- While the rule is on, an INSERT that would bring back another add-on is
-- dropped without an error (the insert policy above would raise):
--  - directly as authenticated (PostgREST): every row;
--  - from anyone but Tivio (tivio_app): every row but a managed Tivio one.
--    That covers the SECURITY DEFINER paths, which bypass the policies: the
--    default add-ons of a new account (GoTrue) or profile, a backup
--    restore.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio.drop_app_addon_insert() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path = pg_catalog, pg_temp
    AS $$
begin
    if (current_user = 'authenticated'
        or (current_user <> 'tivio_app'
            and session_user <> 'tivio_app'
            and new.managed_by is distinct from 'tivio'))
       and tivio.only_tivio_addon() then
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

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000035')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

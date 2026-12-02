BEGIN;

-- Tivio: the managed Tivio add-on row is fixed (spec "Services und festes
-- Tivio-Addon", 2026-12-02, part A). It is always enabled and always first
-- (sort_order 0); the other rows of the profile follow from 1 without gaps.
-- Whatever an app pushes for the managed row (enabled, sort_order, name) is
-- ignored, and identical retries of a push still write no audit row.
--
-- Additive only: sync_push_addons keeps its signature and grants; a profile
-- without a managed row behaves as before.

-------------------------------------------------------------------------------
-- Put the managed row of one profile first and renumber the others.
-- Called by sync_push_addons and by the tivio service after it creates the
-- managed row.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio.order_profile_addons(p_user_id uuid, p_profile_id integer) RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
begin
    if not exists (
        select 1
        from public.addons
        where user_id = p_user_id
          and profile_id = p_profile_id
          and managed_by is not null
    ) then
        return;
    end if;

    update public.addons as a
    set enabled = t.enabled,
        sort_order = t.sort_order
    from (
        select id, true as enabled, 0 as sort_order
        from public.addons
        where user_id = p_user_id
          and profile_id = p_profile_id
          and managed_by is not null
        union all
        select
            id,
            enabled,
            (row_number() over (order by sort_order, created_at, id))::integer
        from public.addons
        where user_id = p_user_id
          and profile_id = p_profile_id
          and managed_by is null
    ) as t
    where a.id = t.id
      and (a.enabled is distinct from t.enabled
           or a.sort_order is distinct from t.sort_order);
end;
$$;

REVOKE ALL ON FUNCTION tivio.order_profile_addons(uuid, integer) FROM PUBLIC, anon, authenticated;
GRANT EXECUTE ON FUNCTION tivio.order_profile_addons(uuid, integer) TO tivio_app;

-------------------------------------------------------------------------------
-- The apps' push. Body copied from migration 13; the tivio changes normalize
-- the incoming list and order the profile after the delete.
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
-- Existing data: order every profile that has a managed row.
-------------------------------------------------------------------------------
SELECT tivio.order_profile_addons(user_id, profile_id)
FROM (
    SELECT DISTINCT user_id, profile_id
    FROM public.addons
    WHERE managed_by IS NOT NULL
) AS s;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000021')
ON CONFLICT (version) DO NOTHING;

COMMIT;

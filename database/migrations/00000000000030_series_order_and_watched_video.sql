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
-- tivio.tivio_settings: Tivio's own switches set by Root (name → JSON
-- value), never handed out to profiles or apps; a missing row is the
-- switch's default. First one: `serve_series_meta` (the add-on offers its
-- episode lists, `meta`; default off until the apps are updated).
--
-- Part 2 (below): watched episodes with their fixed id.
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

CREATE TABLE IF NOT EXISTS tivio.tivio_settings (
    name text PRIMARY KEY CHECK (name ~ '^[a-z0-9_]+$'),
    value jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

GRANT SELECT, INSERT, UPDATE, DELETE ON tivio.tivio_settings TO tivio_app;

-------------------------------------------------------------------------------
-- Part 2: watched episodes with their fixed id (TVDB step B, "Gesehen").
--
-- Newer apps send the episode's fixed id `<series>:tvdb:<TVDB episode>` as
-- video_id with each watched record; season/episode stay as the numbers
-- the app showed. Numbers alone are ambiguous when orders differ (aired,
-- DVD, absolute), the fixed id is not:
--
--  - watched_items.video_id and watched_item_events.video_id: text, NULL
--    for old apps;
--  - uniqueness: a record with video_id per (user, profile, content_id,
--    video_id); one without it per numbers exactly as before
--    (idx_watched_items_unique, now limited to video_id IS NULL);
--  - sync_push_watched_items takes video_id from each item when it is a
--    fixed episode id (`^(tt…|tvdb:…):tvdb:…$` after trimming; missing,
--    empty or anything else: NULL, everything as before);
--    sync_pull_watched_items returns
--    the new column (SETOF watched_items, last column);
--    sync_pull_watched_items_delta returns it as last column (same
--    arguments, so old apps keep working); sync_delete_watched_items
--    deletes exactly the record of a key with a valid video_id; a key
--    without one (or with anything else) deletes by numbers only records
--    without video_id; it records video_id in the event;
--  - sync_push_watch_progress: a completed episode with a fixed id as its
--    progress video_id is marked watched under that id; without one its
--    conflict target follows the limited index and an episode already
--    watched under its fixed id gets no second record by numbers;
--  - sync_export_account_backup / sync_restore_account_backup carry
--    video_id (older backups without it restore with NULL).
--
-- Security as before (migration 4): SECURITY DEFINER, the pinned
-- search_path, execute for postgres, authenticated and service_role only.
-- Existing records are not converted (spec: Root can clear test data).
-------------------------------------------------------------------------------
ALTER TABLE public.watched_items ADD COLUMN IF NOT EXISTS video_id text;
ALTER TABLE public.watched_item_events ADD COLUMN IF NOT EXISTS video_id text;

DROP INDEX IF EXISTS public.idx_watched_items_unique;
CREATE UNIQUE INDEX idx_watched_items_unique ON public.watched_items
    USING btree (user_id, content_id, COALESCE(season, '-1'::integer), COALESCE(episode, '-1'::integer), profile_id)
    WHERE (video_id IS NULL);
CREATE UNIQUE INDEX IF NOT EXISTS idx_watched_items_video ON public.watched_items
    USING btree (user_id, profile_id, content_id, video_id)
    WHERE (video_id IS NOT NULL);

CREATE OR REPLACE FUNCTION public.sync_push_watched_items(p_items jsonb, p_profile_id integer DEFAULT 1)
 RETURNS void
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path = pg_catalog, public, auth, extensions, pg_temp
AS $function$
declare
  v_user_id uuid := public.get_sync_owner();
begin
  with normalized as (
    select
      (e->>'content_id')::text as content_id,
      coalesce((e->>'content_type')::text, 'movie') as content_type,
      coalesce((e->>'title')::text, '') as title,
      (e->>'season')::integer as season,
      (e->>'episode')::integer as episode,
      coalesce((e->>'watched_at')::bigint, 0) as watched_at,
      -- Only a fixed episode id (after trimming); anything else: NULL.
      case
        when btrim(e->>'video_id') ~ '^(tt[0-9]+|tvdb:[0-9]+):tvdb:[0-9]+$'
        then btrim(e->>'video_id')
      end as video_id
    from jsonb_array_elements(coalesce(p_items, '[]'::jsonb)) as e
    where coalesce((e->>'content_id')::text, '') <> ''
  ), dedup as (
    -- One item per record: by video_id when given, else by numbers.
    select distinct on (
      content_id,
      coalesce(video_id, ''),
      case when video_id is null then coalesce(season, -1) end,
      case when video_id is null then coalesce(episode, -1) end
    )
      content_id,
      content_type,
      title,
      season,
      episode,
      watched_at,
      video_id
    from normalized
    order by
      content_id,
      coalesce(video_id, ''),
      case when video_id is null then coalesce(season, -1) end,
      case when video_id is null then coalesce(episode, -1) end,
      watched_at desc
  ), upserted_by_numbers as (
    insert into public.watched_items (
      user_id,
      content_id,
      content_type,
      title,
      season,
      episode,
      watched_at,
      profile_id
    )
    select
      v_user_id,
      d.content_id,
      d.content_type,
      d.title,
      d.season,
      d.episode,
      d.watched_at,
      p_profile_id
    from dedup d
    where d.video_id is null
    on conflict (user_id, content_id, coalesce(season, -1), coalesce(episode, -1), profile_id)
      where video_id is null
    do update set
      content_type = excluded.content_type,
      title = excluded.title,
      watched_at = excluded.watched_at
    where public.watched_items.content_type is distinct from excluded.content_type
       or public.watched_items.title is distinct from excluded.title
       or public.watched_items.watched_at is distinct from excluded.watched_at
    returning user_id, profile_id, content_id, content_type, title, season, episode, watched_at, video_id
  ), upserted_by_video as (
    insert into public.watched_items (
      user_id,
      content_id,
      content_type,
      title,
      season,
      episode,
      watched_at,
      profile_id,
      video_id
    )
    select
      v_user_id,
      d.content_id,
      d.content_type,
      d.title,
      d.season,
      d.episode,
      d.watched_at,
      p_profile_id,
      d.video_id
    from dedup d
    where d.video_id is not null
    on conflict (user_id, profile_id, content_id, video_id)
      where video_id is not null
    do update set
      content_type = excluded.content_type,
      title = excluded.title,
      season = excluded.season,
      episode = excluded.episode,
      watched_at = excluded.watched_at
    where public.watched_items.content_type is distinct from excluded.content_type
       or public.watched_items.title is distinct from excluded.title
       or public.watched_items.season is distinct from excluded.season
       or public.watched_items.episode is distinct from excluded.episode
       or public.watched_items.watched_at is distinct from excluded.watched_at
    returning user_id, profile_id, content_id, content_type, title, season, episode, watched_at, video_id
  )
  insert into public.watched_item_events (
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
  select
    u.user_id,
    u.profile_id,
    'upsert',
    u.content_id,
    u.content_type,
    u.title,
    u.season,
    u.episode,
    u.watched_at,
    u.video_id
  from (
    select * from upserted_by_numbers
    union all
    select * from upserted_by_video
  ) u;
end;
$function$;

-- The delta result gains a column, which CREATE OR REPLACE cannot change.
DROP FUNCTION IF EXISTS public.sync_pull_watched_items_delta(integer, bigint, integer);

CREATE FUNCTION public.sync_pull_watched_items_delta(
    p_profile_id integer DEFAULT 1,
    p_since_event_id bigint DEFAULT 0,
    p_limit integer DEFAULT 1000
)
RETURNS TABLE (
    event_id bigint,
    operation text,
    content_id text,
    content_type text,
    title text,
    season integer,
    episode integer,
    watched_at bigint,
    video_id text
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, auth, extensions, pg_temp
AS $function$
declare
  v_user_id uuid := public.get_sync_owner();
  v_limit integer := least(greatest(coalesce(p_limit, 1000), 1), 1000);
begin
  return query
  select
    e.event_id,
    e.operation,
    e.content_id,
    e.content_type,
    e.title,
    e.season,
    e.episode,
    e.watched_at,
    e.video_id
  from public.watched_item_events e
  where e.user_id = v_user_id
    and e.profile_id = p_profile_id
    and e.event_id > greatest(coalesce(p_since_event_id, 0), 0)
  order by e.event_id asc
  limit v_limit;
end;
$function$;

REVOKE ALL ON FUNCTION public.sync_pull_watched_items_delta(integer, bigint, integer) FROM PUBLIC, anon;
GRANT EXECUTE ON FUNCTION public.sync_pull_watched_items_delta(integer, bigint, integer) TO postgres, authenticated, service_role;

CREATE OR REPLACE FUNCTION public.sync_delete_watched_items(p_keys jsonb, p_profile_id integer DEFAULT 0)
 RETURNS void
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path = pg_catalog, public, auth, extensions, pg_temp
AS $function$
declare
  v_user_id uuid := public.get_sync_owner();
begin
  with keys as (
    select
      (k->>'content_id')::text as content_id,
      coalesce((k->>'season')::integer, -1) as season_key,
      coalesce((k->>'episode')::integer, -1) as episode_key,
      -- Only a fixed episode id (after trimming); anything else counts
      -- as not given.
      case
        when btrim(k->>'video_id') ~ '^(tt[0-9]+|tvdb:[0-9]+):tvdb:[0-9]+$'
        then btrim(k->>'video_id')
      end as video_id
    from jsonb_array_elements(coalesce(p_keys, '[]'::jsonb)) as k
    where coalesce((k->>'content_id')::text, '') <> ''
  ), deleted as (
    delete from public.watched_items w
    using keys k
    where w.user_id = v_user_id
      and w.profile_id = p_profile_id
      and w.content_id = k.content_id
      and (
        (k.video_id is not null and w.video_id = k.video_id)
        or (
          -- Without a fixed id only records without one: numbers may name
          -- another episode in another order.
          k.video_id is null
          and w.video_id is null
          and coalesce(w.season, -1) = k.season_key
          and coalesce(w.episode, -1) = k.episode_key
        )
      )
    returning w.user_id, w.profile_id, w.content_id, w.content_type, w.title, w.season, w.episode, w.watched_at, w.video_id
  )
  insert into public.watched_item_events (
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
  select
    user_id,
    profile_id,
    'delete',
    content_id,
    content_type,
    title,
    season,
    episode,
    watched_at,
    video_id
  from deleted;
end;
$function$;

-- Copy of migration 11's function; changed in the watched part only: a
-- fixed episode id of the progress (`<series>:tvdb:<episode>`) becomes the
-- record's video_id (conflict on idx_watched_items_video, update by it);
-- without one, the conflict target names the limited index and an episode
-- already watched under its fixed id gets no second record by numbers.
-- Events carry video_id.
CREATE OR REPLACE FUNCTION public.sync_push_watch_progress(p_entries jsonb, p_profile_id integer DEFAULT 1)
 RETURNS void
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path = pg_catalog, public, auth, extensions, pg_temp
AS $function$
declare
  v_uid uuid := (select auth.uid());
  v_owner uuid;
  v_headers jsonb := coalesce(nullif(current_setting('request.headers', true), '')::jsonb, '{}'::jsonb);
  v_min_position_delta_ms constant bigint := 15000;
  v_min_progress_update_interval_ms constant bigint := 30000;
  v_min_watched_update_interval_ms constant bigint := 60000;
  v_incoming_count integer := 0;
  v_normalized_count integer := 0;
  v_inserted_progress_count integer := 0;
  v_updated_progress_count integer := 0;
  v_inserted_watched_count integer := 0;
  v_updated_watched_count integer := 0;
  v_inserted_watched_event_count integer := 0;
  v_payload_hash text;
begin
  set local statement_timeout = '30s';

  v_owner := public.get_sync_owner();

  with normalized as (
    select
      incoming.content_id,
      incoming.content_type,
      incoming.video_id,
      incoming.season,
      incoming.episode,
      incoming.position,
      incoming.duration,
      incoming.last_watched,
      coalesce(
        nullif(incoming.payload_progress_key, ''),
        case
          when incoming.season is not null and incoming.episode is not null
            then incoming.content_id || '_s' || incoming.season || 'e' || incoming.episode
          else incoming.content_id
        end
      ) as progress_key
    from (
      select
        (e->>'content_id')::text as content_id,
        coalesce((e->>'content_type')::text, '') as content_type,
        coalesce((e->>'video_id')::text, '') as video_id,
        nullif(e->>'season', '')::integer as season,
        nullif(e->>'episode', '')::integer as episode,
        coalesce(nullif(e->>'position', '')::bigint, 0) as position,
        coalesce(nullif(e->>'duration', '')::bigint, 0) as duration,
        coalesce(nullif(e->>'last_watched', '')::bigint, 0) as last_watched,
        nullif((e->>'progress_key')::text, '') as payload_progress_key
      from jsonb_array_elements(coalesce(p_entries, '[]'::jsonb)) as e
      where coalesce((e->>'content_id')::text, '') <> ''
    ) incoming
  ), dedup as (
    select distinct on (progress_key)
      content_id,
      content_type,
      video_id,
      season,
      episode,
      position,
      duration,
      last_watched,
      progress_key
    from normalized
    where coalesce(progress_key, '') <> ''
    order by progress_key, last_watched desc
  ), dedup_count as (
    select count(*)::integer as count from dedup
  ), eligible as (
    select d.*
    from dedup d
    cross join lateral (
      select case
        when d.content_id in ('tmdb', 'kitsu')
          and d.content_type = 'movie'
          and d.video_id ~ '^\d+$'
          then d.content_id || ':' || d.video_id
        else d.content_id
      end as content_id
    ) identity
    cross join lateral (
      select case
        when d.season is not null and d.episode is not null
          then identity.content_id || '_s' || d.season || 'e' || d.episode
        else identity.content_id
      end as progress_key
    ) canonical
    left join public.watch_progress current_progress
      on current_progress.user_id = v_owner
      and current_progress.profile_id = p_profile_id
      and current_progress.progress_key = canonical.progress_key
    where (
      current_progress.progress_key is null
      or d.last_watched >= current_progress.last_watched
    )
      and (
        (d.duration > 0 and d.position >= d.duration * 0.9)
        or not exists (
          select 1
          from public.watched_items watched
          where watched.user_id = v_owner
            and watched.profile_id = p_profile_id
            and watched.content_id = identity.content_id
            and coalesce(watched.season, -1) = coalesce(d.season, -1)
            and coalesce(watched.episode, -1) = coalesce(d.episode, -1)
            and watched.watched_at >= d.last_watched
        )
      )
      and case
        when current_progress.progress_key is not null then true
        else not exists (
          select 1
          from public.watch_progress_events event
          where event.user_id = v_owner
            and event.profile_id = p_profile_id
            and event.progress_key = canonical.progress_key
            and event.operation = 'delete'
            and event.created_at >= to_timestamp(d.last_watched / 1000.0)
        )
      end
  ), inserted_progress as (
    insert into public.watch_progress (
      user_id,
      content_id,
      content_type,
      video_id,
      season,
      episode,
      position,
      duration,
      last_watched,
      progress_key,
      profile_id
    )
    select
      v_owner,
      d.content_id,
      d.content_type,
      d.video_id,
      d.season,
      d.episode,
      d.position,
      d.duration,
      d.last_watched,
      d.progress_key,
      p_profile_id
    from eligible d
    on conflict (user_id, profile_id, progress_key) do nothing
    returning 1
  ), updated_progress as (
    update public.watch_progress wp
    set
      content_id = d.content_id,
      content_type = d.content_type,
      video_id = d.video_id,
      season = d.season,
      episode = d.episode,
      position = d.position,
      duration = d.duration,
      last_watched = d.last_watched
    from eligible d
    where wp.user_id = v_owner
      and wp.profile_id = p_profile_id
      and wp.progress_key = d.progress_key
      and d.last_watched >= wp.last_watched
      and (
        wp.content_id is distinct from d.content_id
        or wp.content_type is distinct from d.content_type
        or wp.video_id is distinct from d.video_id
        or wp.season is distinct from d.season
        or wp.episode is distinct from d.episode
        or wp.duration is distinct from d.duration
        or (
          (
            wp.position is distinct from d.position
            or wp.last_watched is distinct from d.last_watched
          )
          and (
            abs(wp.position - d.position) >= v_min_position_delta_ms
            or d.last_watched >= wp.last_watched + v_min_progress_update_interval_ms
            or (
              d.duration >= 60000
              and d.position >= (d.duration * 0.9)
              and not (
                wp.duration >= 60000
                and wp.position >= (wp.duration * 0.9)
              )
            )
          )
        )
      )
    returning 1
  ), completed_all as (
    select
      content_id,
      case
        when coalesce(nullif(content_type, ''), '') <> '' then content_type
        when season is not null and episode is not null then 'series'
        else 'movie'
      end as content_type,
      season,
      episode,
      case
        when last_watched between 946684800000
          and (extract(epoch from (now() + interval '1 day')) * 1000)::bigint
          then last_watched
        else (extract(epoch from now()) * 1000)::bigint
      end as watched_at,
      last_watched,
      -- The progress' fixed episode id (`<series>:tvdb:<episode>`, newer
      -- apps) becomes the watched record's video_id; other ids do not.
      case
        when video_id ~ '^(tt[0-9]+|tvdb:[0-9]+):tvdb:[0-9]+$' then video_id
      end as video_id
    from eligible
    where duration >= 60000
      and position >= (duration * 0.9)
  ), completed as (
    -- One per record, keyed like sync_push_watched_items.
    select distinct on (
      content_id,
      coalesce(video_id, ''),
      case when video_id is null then coalesce(season, -1) end,
      case when video_id is null then coalesce(episode, -1) end
    )
      content_id,
      content_type,
      season,
      episode,
      watched_at,
      video_id
    from completed_all
    order by
      content_id,
      coalesce(video_id, ''),
      case when video_id is null then coalesce(season, -1) end,
      case when video_id is null then coalesce(episode, -1) end,
      last_watched desc
  ), inserted_watched as (
    insert into public.watched_items (
      user_id,
      content_id,
      content_type,
      title,
      season,
      episode,
      watched_at,
      profile_id
    )
    select
      v_owner,
      c.content_id,
      c.content_type,
      '',
      c.season,
      c.episode,
      c.watched_at,
      p_profile_id
    from completed c
    where c.video_id is null
      -- An episode already marked watched under its fixed id (newer apps)
      -- gets no second record by numbers; updated_watched moves its time.
      and not exists (
        select 1
        from public.watched_items marked
        where marked.user_id = v_owner
          and marked.profile_id = p_profile_id
          and marked.content_id = c.content_id
          and coalesce(marked.season, -1) = coalesce(c.season, -1)
          and coalesce(marked.episode, -1) = coalesce(c.episode, -1)
          and marked.video_id is not null
      )
    on conflict (user_id, content_id, coalesce(season, -1), coalesce(episode, -1), profile_id)
      where video_id is null
      do nothing
    returning
      user_id,
      profile_id,
      content_id,
      content_type,
      title,
      season,
      episode,
      watched_at,
      video_id
  ), inserted_watched_by_video as (
    insert into public.watched_items (
      user_id,
      content_id,
      content_type,
      title,
      season,
      episode,
      watched_at,
      profile_id,
      video_id
    )
    select
      v_owner,
      c.content_id,
      c.content_type,
      '',
      c.season,
      c.episode,
      c.watched_at,
      p_profile_id,
      c.video_id
    from completed c
    where c.video_id is not null
    on conflict (user_id, profile_id, content_id, video_id)
      where video_id is not null
      do nothing
    returning
      user_id,
      profile_id,
      content_id,
      content_type,
      title,
      season,
      episode,
      watched_at,
      video_id
  ), updated_watched as (
    update public.watched_items wi
    set
      content_type = c.content_type,
      watched_at = greatest(wi.watched_at, c.watched_at)
    from completed c
    where wi.user_id = v_owner
      and wi.profile_id = p_profile_id
      and wi.content_id = c.content_id
      and (
        (c.video_id is not null and wi.video_id = c.video_id)
        or (
          c.video_id is null
          and coalesce(wi.season, -1) = coalesce(c.season, -1)
          and coalesce(wi.episode, -1) = coalesce(c.episode, -1)
        )
      )
      and (
        wi.content_type is distinct from c.content_type
        or c.watched_at >= wi.watched_at + v_min_watched_update_interval_ms
      )
    returning
      wi.user_id,
      wi.profile_id,
      wi.content_id,
      wi.content_type,
      wi.title,
      wi.season,
      wi.episode,
      wi.watched_at,
      wi.video_id
  ), watched_changes as (
    select * from inserted_watched
    union all
    select * from inserted_watched_by_video
    union all
    select * from updated_watched
  ), inserted_watched_events as (
    insert into public.watched_item_events (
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
    select
      w.user_id,
      w.profile_id,
      'upsert',
      w.content_id,
      w.content_type,
      w.title,
      w.season,
      w.episode,
      w.watched_at,
      w.video_id
    from watched_changes w
    returning 1
  )
  select
    (select count from dedup_count),
    (select count(*)::integer from inserted_progress),
    (select count(*)::integer from updated_progress),
    (select count(*)::integer from inserted_watched)
      + (select count(*)::integer from inserted_watched_by_video),
    (select count(*)::integer from updated_watched),
    (select count(*)::integer from inserted_watched_events)
  into
    v_normalized_count,
    v_inserted_progress_count,
    v_updated_progress_count,
    v_inserted_watched_count,
    v_updated_watched_count,
    v_inserted_watched_event_count;
end;
$function$;

-- Account backup and restore carry video_id of watched records (copies of
-- migration 26's functions; changed: the watched_items export lists
-- video_id, the restore takes it (missing in older backups: NULL) and the
-- watched events it records carry it).
CREATE OR REPLACE FUNCTION public.sync_export_account_backup() RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    AS $$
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
        'format', 'nuvio_account_backup',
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
$$;

CREATE OR REPLACE FUNCTION public.sync_restore_account_backup(p_backup jsonb, p_mode text DEFAULT 'replace'::text) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path = pg_catalog, public, auth, extensions, pg_temp
    SET tivio.skip_profile_defaults = 'on'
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
    DELETE FROM public.addons WHERE user_id = v_owner;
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
        AND NULLIF(item.value->>'url', '') IS NOT NULL;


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
VALUES ('00000000000030')
ON CONFLICT (version) DO NOTHING;

-- PostgREST reads the changed functions (the delta's new result column)
-- at once, not only at its next restart.
NOTIFY pgrst, 'reload schema';

COMMIT;

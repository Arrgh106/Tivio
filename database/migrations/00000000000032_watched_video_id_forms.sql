BEGIN;

-- Tivio delivers episode lists of its own (part C), so watched records carry
-- more fixed episode ids than migration 30 knew:
--
--  - `<series>:tvdb:<TVDB episode>` (migration 30), now also with a
--    `tmdb:<id>` series (a series Tivio knows by its TMDB id only);
--  - `<series>:tmdb:<TMDB episode>`: an episode of TMDB's list (series
--    without TVDB data), series `tt…`, `tvdb:…` or `tmdb:…`.
--
-- So a fixed episode id is `^(tt…|tvdb:…|tmdb:…):(tvdb|tmdb):…$` (after
-- trimming) everywhere migration 30 checked one: sync_push_watched_items,
-- sync_delete_watched_items and sync_push_watch_progress (the three
-- functions below are copies of migration 30's, changed in that pattern
-- only). The account backup restore takes video_id unchecked (unchanged),
-- the indexes have no pattern.
--
-- CREATE OR REPLACE keeps owner, grants, SECURITY DEFINER and the pinned
-- search_path given below (as in migration 30).
--
-- Idempotent: every step can run again.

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
        when btrim(e->>'video_id') ~ '^(tt[0-9]+|tvdb:[0-9]+|tmdb:[0-9]+):(tvdb|tmdb):[0-9]+$'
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
        when btrim(k->>'video_id') ~ '^(tt[0-9]+|tvdb:[0-9]+|tmdb:[0-9]+):(tvdb|tmdb):[0-9]+$'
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
      -- The progress' fixed episode id (`<series>:tvdb:<episode>` or
      -- `<series>:tmdb:<episode>`, newer apps) becomes the watched
      -- record's video_id; other ids do not.
      case
        when video_id ~ '^(tt[0-9]+|tvdb:[0-9]+|tmdb:[0-9]+):(tvdb|tmdb):[0-9]+$' then video_id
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

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000032')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

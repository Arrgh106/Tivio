BEGIN;

-- Tivio: catalogs and search always come with "Infos liefern" (part C,
-- operator decision). Root's switch "Kataloge und Suche liefern"
-- (`serve_catalogs` in tivio.tivio_settings) is gone: Tivio serves its
-- catalogs, search and collections whenever `serve_series_meta` ("Infos
-- liefern") is on, because they need its infos. So "Nur das Tivio-Add-on"
-- (migration 35) now holds exactly while "Infos liefern" is on; the
-- policies, the insert trigger, sync_push_addons and the backup restore of
-- migration 35 call the helpers below and need no change.
--
-- The stored `serve_catalogs` row is removed (nothing reads it any more).
--
-- Where "Infos liefern" is on already, the rule holds from this migration
-- on, so the other add-ons go now, as the switch on the Integrationen page
-- did until now (services/tivio/src/addon_rows.rs, delete_foreign_in):
-- every row of public.addons that is not Tivio's own (managed_by other
-- than 'tivio'), of every profile of every account, with an audit entry
-- (actor Root, as the page's save). Tivio's round every minute then gives
-- every profile that lacks it its Tivio row (ensure_all_rows; the keys are
-- made by the service, not here). Where "Infos liefern" is off nothing is
-- deleted; switching it on later deletes them in the page's save.
--
-- The deletion takes SHARE ROW EXCLUSIVE on public.addons first, as the
-- service does: an app's sync_push_addons (ROW EXCLUSIVE, then the rule
-- check) either finishes before it or sees the rule on.
--
-- Idempotent: a second run finds no other add-on (the rule keeps the apps
-- from adding one) and writes no second audit entry.

-------------------------------------------------------------------------------
-- The rule: "Infos liefern" on.
-------------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION tivio.only_tivio_addon() RETURNS boolean
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, pg_temp
    AS $$
    select exists (
        select 1
          from tivio.tivio_settings as s
         where s.name = 'serve_series_meta'
           and s.value = 'true'::jsonb
    );
$$;

REVOKE ALL ON FUNCTION tivio.only_tivio_addon() FROM PUBLIC, anon, authenticated;
GRANT EXECUTE ON FUNCTION tivio.only_tivio_addon() TO tivio_app;

CREATE OR REPLACE FUNCTION tivio_rls.only_tivio_addon() RETURNS boolean
    LANGUAGE sql STABLE SECURITY DEFINER
    SET search_path = pg_catalog, pg_temp
    AS $$
    select tivio.only_tivio_addon();
$$;

REVOKE ALL ON FUNCTION tivio_rls.only_tivio_addon() FROM PUBLIC, anon;
GRANT EXECUTE ON FUNCTION tivio_rls.only_tivio_addon() TO authenticated;

-------------------------------------------------------------------------------
-- The former switch.
-------------------------------------------------------------------------------
DELETE FROM tivio.tivio_settings WHERE name = 'serve_catalogs';

-------------------------------------------------------------------------------
-- "Infos liefern" on: the other add-ons go now.
-------------------------------------------------------------------------------
DO $$
DECLARE
    v_deleted bigint;
BEGIN
    IF NOT tivio.only_tivio_addon() THEN
        RAISE NOTICE 'tivio: "Infos liefern" is off, no add-on deleted';
        RETURN;
    END IF;
    LOCK TABLE public.addons IN SHARE ROW EXCLUSIVE MODE;
    DELETE FROM public.addons WHERE managed_by IS DISTINCT FROM 'tivio';
    GET DIAGNOSTICS v_deleted = ROW_COUNT;
    IF v_deleted > 0 THEN
        INSERT INTO tivio.audit_log (actor_user_id, actor_kind, action, target, details)
        VALUES (NULL, 'root', 'integrations.update', 'integrations',
                jsonb_build_object('migration', '00000000000036',
                                   'addons_deleted', v_deleted));
    END IF;
    RAISE NOTICE 'tivio: "Infos liefern" is on, % other add-on rows deleted', v_deleted;
END $$;

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000036')
ON CONFLICT (version) DO NOTHING;

NOTIFY pgrst, 'reload schema';

COMMIT;

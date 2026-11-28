BEGIN;

-- Tivio: the avatar catalog keeps only the seven neutral "Linear" avatars.
-- The character avatars from the upstream Nuvio seed depict third-party
-- characters and are no longer shipped. Profiles that used one fall back to
-- their initials (avatar_url is left alone); the images stop being served.

CREATE TEMPORARY TABLE removed_avatars (id text PRIMARY KEY, storage_path text NOT NULL) ON COMMIT DROP;
INSERT INTO removed_avatars (id, storage_path) VALUES
    ('avatar_aang', 'avatar_aang_1772809370453.png'),
    ('avatar_arthur_morgan', 'avatar_arthur_morgan_1772786328141.png'),
    ('avatar_ash', 'avatar_ash_1772809405294.png'),
    ('avatar_chihiro', 'avatar_chihiro_1772809422792.png'),
    ('avatar_daenerys', 'avatar_daenerys_1772786201651.png'),
    ('avatar_dexter', 'avatar_dexter_1772808898372.png'),
    ('avatar_eleven', 'avatar_eleven_1772785893766.png'),
    ('avatar_eren', 'avatar_eren_1772808836514.png'),
    ('avatar_furiosa', 'avatar_furiosa_1772827439561.png'),
    ('avatar_geralt', 'avatar_geralt_1772826884310.png'),
    ('avatar_gojo', 'avatar_gojo_1772826847969.png'),
    ('avatar_goku', 'avatar_goku_1772786622108.png'),
    ('avatar_harry_potter', 'avatar_harry_potter_1772786358133.png'),
    ('avatar_jack_sparrow', 'avatar_jack_sparrow_1772786396797.png'),
    ('avatar_jinwoo', 'avatar_jinwoo_1772808878532.png'),
    ('avatar_joel', 'avatar_joel_1772827212455.png'),
    ('avatar_jon_snow', 'avatar_jon_snow_1772786050374.png'),
    ('avatar_katara', 'avatar_katara_1772809386366.png'),
    ('avatar_killua', 'avatar_killua_1772826924033.png'),
    ('avatar_kratos', 'avatar_kratos_1772826869090.png'),
    ('avatar_lalo', 'avatar_lalo_1772808914536.png'),
    ('avatar_lara', 'avatar_lara_1772826963671.png'),
    ('avatar_levi', 'avatar_levi_1772826833149.png'),
    ('avatar_mikasa', 'avatar_mikasa_1772808997012.png'),
    ('avatar_naruto', 'avatar_naruto_1772786640402.png'),
    ('avatar_negan', 'avatar_negan_1772808934794.png'),
    ('avatar_neo', 'avatar_neo_1772786377143.png'),
    ('avatar_rick_grimes', 'avatar_rick_grimes_1772786275264.png'),
    ('avatar_saitama', 'avatar_saitama_1772826938248.png'),
    ('avatar_saul_goodman', 'avatar_saul_goodman_1772786019049.png'),
    ('avatar_tommy_shelby', 'avatar_tommy_shelby_1772786000275.png'),
    ('avatar_v', 'avatar_v_1772827227584.png'),
    ('avatar_walter_white', 'avatar_walter_white_1772785927308.png'),
    ('avatar_wednesday', 'avatar_wednesday_1772786225606.png');

UPDATE public.profiles
SET avatar_id = NULL,
    updated_at = now()
WHERE avatar_id IN (SELECT id FROM removed_avatars);

DELETE FROM public.avatar_catalog
WHERE id IN (SELECT id FROM removed_avatars);

INSERT INTO public.avatar_catalog (
    id,
    display_name,
    storage_path,
    category,
    sort_order,
    is_active,
    created_at,
    bg_color
)
VALUES
    ('avatar_linear_woman_teal', 'Lin', 'avatar_linear_teal_v3.png', 'linear', 35, true, '2026-03-24 05:39:36.371988+00', '#008080'),
    ('avatar_linear_man_purple', 'Max', 'avatar_linear_purple_v3.png', 'linear', 36, true, '2026-03-24 05:39:36.952927+00', '#6B21A8'),
    ('avatar_linear_woman_red', 'Ava', 'avatar_linear_red_v3.png', 'linear', 37, true, '2026-03-24 05:39:37.69426+00', '#E11D48'),
    ('avatar_linear_man_navy', 'Theo', 'avatar_linear_navy_v3.png', 'linear', 38, true, '2026-03-24 05:39:38.258116+00', '#1E3A5F'),
    ('avatar_linear_woman_yellow', 'Zara', 'avatar_linear_yellow_v3.png', 'linear', 39, true, '2026-03-24 05:39:38.792255+00', '#D97706'),
    ('avatar_linear_man_green', 'Kai', 'avatar_linear_green_v3.png', 'linear', 40, true, '2026-03-24 05:39:39.368491+00', '#065F46'),
    ('avatar_linear_woman_pink', 'Nova', 'avatar_linear_pink_v3.png', 'linear', 41, true, '2026-03-24 05:39:39.932199+00', '#BE185D')
ON CONFLICT (id) DO UPDATE
SET display_name = excluded.display_name,
    storage_path = excluded.storage_path,
    category = excluded.category,
    sort_order = excluded.sort_order,
    is_active = excluded.is_active,
    bg_color = excluded.bg_color;

-- Without its storage.objects row the Storage API answers 404 for the image.
-- Storage forbids direct deletes unless the session allows them (storage
-- migration 0055). The file backend's files in the storage-data volume stay
-- behind as orphans; nothing serves them any more.
SET LOCAL storage.allow_delete_query = 'true';
DELETE FROM storage.objects
WHERE bucket_id = 'avatars'
  AND name IN (SELECT storage_path FROM removed_avatars);

-- Apps that still hold a removed id locally push it back with their profile
-- list; the foreign key would reject the whole push. An id that is not in the
-- catalog becomes NULL instead, so the profile shows its initials.
CREATE OR REPLACE FUNCTION tivio_private.drop_unknown_avatar_id()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    IF NEW.avatar_id IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM public.avatar_catalog WHERE id = NEW.avatar_id) THEN
        NEW.avatar_id := NULL;
    END IF;
    RETURN NEW;
END;
$$;

REVOKE ALL ON FUNCTION tivio_private.drop_unknown_avatar_id() FROM PUBLIC;

DROP TRIGGER IF EXISTS drop_unknown_avatar_id ON public.profiles;
CREATE TRIGGER drop_unknown_avatar_id
    BEFORE INSERT OR UPDATE OF avatar_id ON public.profiles
    FOR EACH ROW
    EXECUTE FUNCTION tivio_private.drop_unknown_avatar_id();

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000016')
ON CONFLICT (version) DO NOTHING;

COMMIT;

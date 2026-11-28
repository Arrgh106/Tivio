BEGIN;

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

INSERT INTO tivio_migrations.schema_migrations (version)
VALUES ('00000000000005')
ON CONFLICT (version) DO NOTHING;

COMMIT;

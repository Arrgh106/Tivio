# Settings schema generator

Generates `src/settings_schema/{tv,mobile,languages}.json`, the definitions
behind the TV and mobile settings pages (`/manage/tv-einstellungen`,
`/manage/mobil-einstellungen`). The JSON files are committed and are the
source of truth at build time. These scripts exist so the files can be
rebuilt when Nuvio's dashboard changes.

## Sources

- **Nuvio account dashboard bundle** (primary, it is exactly what the dashboard
  edits). The schema was generated on 2026-11-28 from the `/account` page of
  a self-hosted Nuvio dashboard of that date, chunk `/_next/static/chunks/app/account/page-c1ee01489eb1548f.js`.
  The tables read from it:
  - `ti` / `tw`: TV and mobile sections, groups and fields,
  - `tr`: colour themes, `tn`: language list, `tf`: Any/Hide/Only filter,
  - `tx`: mobile payload features and their default objects,
  - `ty` / `tk`: iOS video output presets,
  - `ts` / `tg`: keys the dashboard never writes,
  - `tC`: provider credentials (provider, field, settings key, aliases).
  The RPC layer (`sync_pull_profile_settings_blob`,
  `sync_push_profile_settings_blob_guarded`, `sync_*_provider_credentials`)
  is in chunk `3817-77af3cb1eb47b0e7.js`.
- **Client sources** (GPL, read for cross-checking only, nothing copied):
  - NuvioMobile, branch `cmp-rewrite`:
    `composeApp/src/commonMain/kotlin/com/nuvio/app/core/sync/ProfileSettingsSync.kt`
    (blob layout: `version`, payload features as JSON strings, platform
    `"mobile"`).
  - NuvioTV, branch `dev`:
    `app/src/main/java/com/nuvio/tv/core/sync/ProfileSettingsSyncService.kt`,
    `app/src/main/java/com/nuvio/tv/data/local/ThemeDataStore.kt`.
- **Database:** `database/migrations/00000000000009_guard_profile_settings_writes.sql`,
  `…11_hosted_sync_updates.sql` (guard semantics),
  `…00_baseline.sql` (`sync_*_provider_credentials`,
  `sync_normalize_non_tracker_provider_credential`).

## Regenerating

The scripts only read local files and write local files: no network access,
and the bundle is parsed as data, never executed. Download the inputs
yourself into an empty directory first, for example:

```sh
mkdir -p /tmp/nuvio-bundle && cd /tmp/nuvio-bundle
curl -sO https://<your-nuvio-dashboard>/account   # find the page-*.js chunk name in it
curl -sO https://<your-nuvio-dashboard>/_next/static/chunks/app/account/page-<hash>.js
```

Then, from `services/tivio/tools/settings_schema`:

```sh
python -I parse_defs.py /tmp/nuvio-bundle /tmp/defs.json
python -I convert.py /tmp/defs.json de.json /tmp/schema-out
# review the diff, then copy:
cp /tmp/schema-out/{tv,mobile,languages}.json ../../src/settings_schema/
```

Afterwards run `cargo test --lib settings_schema`. The unit tests check every
field: defaults must be valid, paths unique, and conditions must point at
existing fields.

`parse_defs.py` finds the tables by their minified names (`ti`, `tw`, …)
between offsets 160000 and 260000 of the chunk. A new dashboard build may
rename them. Look for `key:"appearance"` (TV) and `key:"layout",title:"Layout",subtitle:"Theme`
(mobile) and adjust the names in the script. `convert.py` hand-codes the
nine `.map()`-generated field lists and the option expressions it knows.
Anything new raises an error rather than being guessed.

Tivio has no plugins (migration 26): `convert.py` leaves out the dashboard's
plugin field, its auto-play source option and conditions on it, and replaces
two help texts that mention plugins (`REPLACED_EN`).

## Translations

`de.json` maps every English dashboard text (section, group, field, help,
option, language name) to its German UI text. Use the informal "du" form,
consistent with the rest of Tivio. If a text has no translation, `convert.py`
writes `de_todo.json` next to the output and stops. Add the missing entries
to `de.json` and run it again. English labels come straight from the
dashboard. Small corrections can be made directly in the generated JSON, but
they are lost on the next regeneration unless they are also made in `de.json`.

The apps' own `values-de/strings.xml` files were consulted while writing
`de.json`. They use the formal "Sie" form and some are mismatched, so they are
not used automatically.

# Zentrale Integrationen (Root) und Tracking unter Sync-Daten – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Root legt Standardwerte und -schlüssel der Integrationen (TMDB, MDBList, Anime Skip, IntroDB) fest; Tivio verteilt sie an alle Profile aller Konten, lässt eigene Anpassungen stehen; *Services* entfällt, *Tracking* wird Sync-Daten-Punkt.

**Architecture:** Neue Migration 27 mit Standards-, Schlüssel- und Buchführungstabellen im Schema `tivio` plus SECURITY-DEFINER-Funktionen für `tivio_app` (lesen/schreiben fremder Gerätestände und Schlüssel). Ein reines Rust-Modul `src/integrations/` entscheidet je Profil/Gerät/Wert „folgt / eigene Anpassung / neu“; ein Abgleicher läuft beim Start, alle 60 s und direkt nach Root-Speichern. Die Root-Seite nutzt die vorhandene Darstellungslogik aus `web/services.rs` und `settings_schema/services.rs`.

**Tech Stack:** Rust (axum, askama, htmx, sqlx), Postgres/Supabase, Tailwind v4.

**Spec:** `docs/superpowers/specs/2026-12-04-zentrale-integrationen-design.md`

## Global Constraints

- Weg B: ein Wert wird nur verteilt, wenn das Profil ihm folgt; nie eine eigene Anpassung überschreiben.
- „Folgt“ = Wert steht in der Buchführung (irgendein je an dieses Profil/Gerät verteilter Wert) ODER Gerätestand ist neu (nach der Migration erstmals gesehen) ODER Wert leer bzw. gleich `default` aus `tv.json`/`mobile.json`. Sonst eigene Anpassung.
- „Nicht festgelegt“ ist der Grundzustand je Wert; nur festgelegte Werte werden verteilt; zurück auf „nicht festgelegt“ setzt nichts zurück.
- Schlüssel: fehlt er im Profil → Standard hinlegen; Hash in der Buchführung → folgt; anderer Schlüssel → eigene Anpassung. Root löscht Standard → bei Profilen mit Hash in der Buchführung löschen.
- Schlüssel versiegelt mit `crate::crypto::seal`, AAD `integration_key:{provider}`; nie im Klartext in HTML, Logs, Fehlern, Audit.
- TMDB-Kette für Tivio: Profil → zentraler Standard → Profil 1 desselben Kontos → `TMDB_API_KEY`.
- Sync-Daten-Reihenfolge: Add-ons, Fortschritt, Gesehen, Bibliothek, Sammlungen, Tracking. `/manage/services` → 303 auf `/manage/tracking`.
- Bestehende Migrationen 0–26 nicht ändern. Image generisch. Texte de + en. Commits deutsch mit Trailern (`Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, `Claude-Session: https://claude.ai/code/session_012APdKeEKzRnFSa4Dvk85jC`).
- Gate: `cd services/tivio && set -o pipefail && CARGO_BUILD_JOBS=2 cargo fmt --check && CARGO_BUILD_JOBS=2 cargo clippy --all-targets -- -D warnings && CARGO_BUILD_JOBS=2 cargo test -- --test-threads=3` mit `TEST_DATABASE_URL="$(bash scripts/test-db.sh url)"`.

## Review Focus

1. App schickt nach Root-Speichern ihren alten Stand zurück → Profil folgt weiter und bekommt den neuen Standard erneut (keine Einstufung als eigene Anpassung, keine Endlosschleife). Test in Task 2 und Task 3.
2. Konflikt beim Schreiben (App schreibt zwischen Lesen und Schreiben) → Profil wird übersprungen und in der nächsten Runde erneut versucht; anderer Inhalt des Gerätestands bleibt unverändert. Test in Task 3.
3. Profil ohne Gerätestand (App nie gestartet) → nur Schlüssel werden verteilt; sobald ein Stand kommt, folgt er der Regel „neu“. Test in Task 3.
4. Ein entschlüsselbarer Standardschlüssel fehlt (Server-Secret gewechselt) → Seite zeigt „nicht lesbar“, Abgleich verteilt keinen Schlüssel und loggt ohne Inhalt. Test in Task 4.
5. Profil/Konto wird gelöscht → Buchführung verschwindet mit (keine Waisen, keine Fehler im Abgleich). Test in Task 1.

---

### Task 1: Migration 27 – Tabellen und Datenbankfunktionen

**Files:**
- Create: `database/migrations/00000000000027_central_integrations.sql`
- Create: `tests/assert-central-integrations-migration.sh` (wie `tests/assert-plugins-removal-migration.sh`; in `.github/workflows/validate.yml` mit `sh -n` eintragen)
- Modify: `tests/assert-tivio-schema.sh` (neuer Abschnitt), `tests/assert-schema.sh` (Zähler, falls betroffen)
- Modify: `services/tivio/src/db.rs` (`profile_tmdb_key` → neue Signatur, s. u.)

**Interfaces – Produces (alle `SECURITY DEFINER`, `search_path` gesetzt, nur `tivio_app` EXECUTE):**
- Tabellen: `tivio.integration_standards(setting_id text PK, value jsonb NOT NULL, updated_at)`, `tivio.integration_standard_keys(provider text PK, sealed bytea NOT NULL, key_hash text NOT NULL, updated_at)`, `tivio.integration_ledger(user_id uuid, profile_id int, platform text CHECK (platform IN ('tv','mobile','keys')), setting_id text, value_hash text, PRIMARY KEY (alle fünf), FK user_id → auth.users ON DELETE CASCADE)`, `tivio.integration_seen(user_id, profile_id, platform, PRIMARY KEY, introduced boolean NOT NULL)`.
- Migration füllt `integration_seen` mit allen bestehenden `profile_settings_blobs` (`introduced = true`).
- `tivio.integration_blobs() RETURNS TABLE(user_id uuid, profile_id int, platform text, settings_json jsonb, updated_at timestamptz, seen boolean)` – alle Gerätestände mit `platform IN ('tv','mobile')`.
- `tivio.integration_write_blob(p_user uuid, p_profile int, p_platform text, p_settings jsonb, p_expected timestamptz) RETURNS timestamptz` – wie `sync_push_profile_settings_blob_guarded`, aber für einen genannten Nutzer; Konflikt → SQLSTATE `40001`.
- `tivio.integration_mark_seen(p_user, p_profile, p_platform)`.
- `tivio.integration_record(p_user, p_profile, p_platform, p_setting, p_value_hash)` (Insert, Konflikt ignorieren) und `tivio.integration_ledger_for(p_user, p_profile) RETURNS TABLE(platform, setting_id, value_hash)`.
- `tivio.integration_profiles() RETURNS TABLE(user_id uuid, profile_id int, email text, profile_name text)` – alle Profile aller Konten außer Root.
- `tivio.integration_key_hashes(p_user, p_profile) RETURNS TABLE(provider text, field text, value_hash text)` – Hash (sha256 hex) je Schlüsselfeld aus `provider_credentials.credential_json`, nie der Klartext.
- `tivio.integration_put_key(p_user, p_profile, p_provider, p_field, p_value text)` / `tivio.integration_delete_key(p_user, p_profile, p_provider, p_field)` – schreiben in `provider_credentials` wie `sync_push_provider_credentials` (andere Felder der Zeile bleiben).
- `tivio.profile_tmdb_key(p_user uuid, p_profile int)` wird ersetzt durch `tivio.profile_tmdb_keys(p_user uuid, p_profile int) RETURNS TABLE(own text, primary_key text)`; alte Funktion per `DROP FUNCTION IF EXISTS`.
- `delete_profile_scoped_data` (Stand Migration 26) löscht zusätzlich Buchführung und `integration_seen` des Profils (CREATE OR REPLACE, Kopf unverändert).

- [ ] **Step 1: Schema-Prüfung zuerst** – in `tests/assert-tivio-schema.sh` Abschnitt „central integrations“: Tabellen existieren; `tivio_app` darf die Funktionen ausführen, `anon`/`authenticated` nicht; `integration_write_blob` mit falschem `p_expected` → `40001`; `integration_key_hashes` liefert 64 Hex-Zeichen und nie den Schlüssel; Profil löschen (`delete_profile_scoped_data`) entfernt Ledger- und Seen-Zeilen; Konto löschen entfernt sie per Cascade.
- [ ] **Step 2: Migrationstest** – `tests/assert-central-integrations-migration.sh`: DB auf Stand 26 mit zwei Gerätestanden → Migration 27 → beide in `integration_seen` mit `introduced = true`; Migration zweimal ausführbar.
- [ ] **Step 3:** Beide Tests laufen lassen, erwartet: FAIL (Tabellen fehlen).
- [ ] **Step 4:** Migration schreiben; `db.rs`: `profile_tmdb_keys(db, user, index) -> Result<(Option<String>, Option<String>), Error>` statt `profile_tmdb_key` (Aufrufer in Task 6 umstellen; bis dahin eine Übergangsfunktion, die `own.or(primary)` liefert, damit alles baut).
- [ ] **Step 5:** Tests + Gate grün.
- [ ] **Step 6: Commit** `feat(integrationen): Migration 27 für zentrale Integrationen`

### Task 2: Entscheidungslogik (rein, ohne DB)

**Files:**
- Create: `services/tivio/src/integrations/mod.rs`, `services/tivio/src/integrations/decide.rs`
- Modify: `services/tivio/src/lib.rs` (`pub mod integrations;`)

**Interfaces – Produces:**
- `pub struct Standards { pub values: BTreeMap<String, Value>, pub keys: BTreeMap<String, KeyStandard> }`, `pub struct KeyStandard { pub provider: String, pub field: String, pub plain: Option<String> /* None = nicht lesbar */, pub hash: String }`.
- `pub fn value_hash(v: &Value) -> String` (sha256 hex der kanonischen JSON-Form).
- `pub enum Stance { Follows, Own }`.
- `pub fn stance(stored: Option<&Value>, default: Option<&Value>, ledger: &HashSet<String>, new_blob: bool) -> Stance` – Regel aus Global Constraints (leer = `None`, `Null`, `""`).
- `pub fn plan_blob(standards: &Standards, platform: Platform, blob: &Value, ledger: &HashSet<(String,String)> /* (setting_id, hash) */, new_blob: bool) -> BlobPlan` mit `pub struct BlobPlan { pub new_blob: Option<Value> /* None = nichts zu tun */, pub record: Vec<(String /*setting*/, String /*hash*/)>, pub own: Vec<String> /*setting ids*/ }`. Übersetzung je Gerät über `settings_schema::services::to_platform`; Werte, die das Gerät nicht kennt, auslassen; nur die betroffenen Pfade im Blob ändern (Pfadschreiben wie in `web/settings.rs`).
- `pub fn plan_key(standard: &KeyStandard, stored_hash: Option<&str>, ledger: &HashSet<String>) -> KeyAction` mit `pub enum KeyAction { Put, Keep, Own }`; `pub fn plan_key_removed(stored_hash: Option<&str>, ledger: &HashSet<String>) -> bool` (true = löschen).

- [ ] **Step 1: Tests zuerst** (`#[cfg(test)]` in `decide.rs`):
  - `follows_when_value_was_distributed_earlier` (Wert A verteilt, dann B verteilt; Blob enthält wieder A → Follows, Plan schreibt B) – Review Focus 1.
  - `own_when_value_never_distributed` (Blob C, Ledger {A,B}, nicht neu, C ≠ default → Own, kein Schreiben).
  - `new_blob_takes_all_standards` (new_blob=true, Blob mit beliebigen App-Grundwerten → alle Standards geschrieben, record enthält alle).
  - `empty_or_default_follows` (Introduced-Blob mit Default-Wert → Follows).
  - `unset_standard_is_not_written` (Wert nicht in `Standards.values` → Blob unverändert).
  - `unknown_on_platform_is_skipped` (Einstellung nur TV → Mobile-Blob unverändert).
  - `no_change_when_already_standard` (`new_blob == None`, aber `record` enthält den Hash).
  - `other_blob_content_untouched` (fremde Schlüssel im Blob bleiben byte-gleich).
  - `key_missing_is_put`, `key_from_ledger_is_replaced`, `key_other_is_own`, `key_removed_deletes_only_ledger_keys`.
- [ ] **Step 2:** `cargo test integrations::` → FAIL (nicht definiert).
- [ ] **Step 3:** Implementieren.
- [ ] **Step 4:** Tests + Gate grün.
- [ ] **Step 5: Commit** `feat(integrationen): Regeln Standard / eigene Anpassung`

### Task 3: Abgleicher (DB + Hintergrundaufgabe)

**Files:**
- Create: `services/tivio/src/integrations/store.rs` (Standards laden/speichern), `services/tivio/src/integrations/reconcile.rs`
- Modify: `services/tivio/src/lib.rs` / `src/main.rs` (Aufgabe starten, sauber beenden wie `spawn_index_warm_up`)
- Test: `services/tivio/tests/integrations.rs`

**Interfaces – Consumes:** Task 1 (DB-Funktionen), Task 2 (`plan_blob`, `plan_key`, `plan_key_removed`, `Standards`).
**Produces:**
- `store::load(db, secret: &[u8;32]) -> Result<Standards, Error>`; `store::save_values(db, changes: &[(String, Option<Value>)])` (None = nicht festgelegt); `store::save_key(db, secret, provider, field, Option<&str>)`.
- `reconcile::run_once(db, secret) -> Result<Report, Error>` mit `pub struct Report { pub written: usize, pub conflicts: usize, pub keys_put: usize, pub keys_deleted: usize }`. Je Profil: Schlüssel; je Gerätestand: `plan_blob` → `integration_write_blob` (Konflikt `40001` → `conflicts += 1`, weiter) → `integration_record` → `integration_mark_seen`. Gelöschter Standardschlüssel: `plan_key_removed` → `integration_delete_key`. Log nur Zahlen, nie Werte.
- `reconcile::deviations(db, secret) -> Result<Vec<Deviation>, Error>` mit `pub struct Deviation { pub user_id: Uuid, pub profile_id: i16, pub email: String, pub profile_name: String, pub settings: Vec<String>, pub keys: Vec<String> }` (nur Werte mit Standard, Stance Own und ≠ Standard).
- `reconcile::reset(db, secret, user: Option<(Uuid, i16)> /* None = alle */)` – schreibt den Standard für alle eigenen Abweichungen und bucht ihn.
- `AppState::spawn_integrations()` – Start + alle `INTEGRATIONS_EVERY = Duration::from_secs(60)`; endet bei Shutdown.

- [ ] **Step 1: Tests zuerst** (echte Test-DB, Muster `tests/web_services.rs`/`tests/sources_db.rs`): `distributes_to_all_profiles_of_all_accounts`; `keeps_own_adaptation`; `stale_writeback_follows_again` (Review Focus 1); `conflict_is_retried_next_round` (zwischen Lesen und Schreiben `updated_at` ändern → Report.conflicts = 1, nächster Lauf schreibt; anderer Blob-Inhalt unverändert – Review Focus 2); `profile_without_blob_gets_keys_then_blob_later` (Review Focus 3); `root_removes_key_deletes_only_followers`; `deviations_lists_own_values`; `reset_one_and_all`; `second_run_writes_nothing` (keine Schleife).
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** Grün + Gate.
- [ ] **Step 5: Commit** `feat(integrationen): Abgleicher verteilt Standards an alle Profile`

### Task 4: Root-Seite „Integrationen“

**Files:**
- Create: `services/tivio/src/web/admin_integrations.rs`, `services/tivio/templates/admin_integrations.html`
- Modify: `src/web/mod.rs` (Route), `src/web/layout.rs` (`Nav::AdminIntegrations`, `admin_links()` → 7 Einträge, nach `AdminRequests`), `src/i18n/{de,en,mod}.rs`, ggf. `tailwind.css` + `assets/app.css` neu bauen
- Test: `services/tivio/tests/web_admin_integrations.rs`

**Interfaces – Consumes:** Task 3 (`store::*`, `reconcile::run_once`, `deviations`, `reset`). Darstellung aus `settings_schema::services::sections()` (Abschnitt `Section` *integrationen*) und den Zeilen-/Bedingungshelfern aus `web/services.rs` bzw. `web/settings.rs` (in gemeinsame Funktionen ziehen, wenn nötig).
**Produces:** `pub const INTEGRATIONS_PATH: &str = "/manage/verwaltung/integrationen";` GET (Formular), POST (speichern → `run_once`), POST `…/zuruecksetzen` (`profil=<uuid>:<n>` oder `alle=1`, mit Bestätigungsdialog).

- Je Wert ein Zustand „nicht festgelegt (App entscheidet)“ zusätzlich zu den Werten; je Schlüssel „hinterlegt“ / „nicht lesbar“ / leer, Löschen möglich.
- Abschnitt „Abweichungen“: Anzahl je Integration, aufklappbar Konto · Profil · Werte, Knöpfe „Auf Standard zurücksetzen“ / „Alle auf Standard zurücksetzen“.
- Nur Root (sonst 404 wie andere Verwaltungsseiten); Audit-Eintrag je Speichern/Zurücksetzen ohne Schlüsselinhalt.

- [ ] **Step 1: Tests zuerst:** `non_root_gets_404`; `save_sets_and_unsets_standards`; `key_never_in_html` (gespeicherter Schlüssel nicht im Antworttext); `unreadable_key_shows_hint_and_is_not_distributed` (Review Focus 4: Standardschlüssel mit anderem Secret versiegelt); `deviations_and_reset`; `menu_has_integrations_after_requests`.
- [ ] **Step 2–4:** FAIL → implementieren → grün + Gate; Vorschau im Browser (Playwright, 1280 px und 390 px) ansehen.
- [ ] **Step 5: Commit** `feat(integrationen): Verwaltungsseite Integrationen für Root`

### Task 5: Tracking unter Sync-Daten, Services weg

**Files:**
- Modify: `src/web/services.rs` → umbenennen in `src/web/tracking.rs` (nur Abschnitt *tracking*, Schlüssel-Logik entfällt dort), `src/web/mod.rs`, `src/web/layout.rs` (`Nav::Services` → `Nav::Tracking`; Sync-Gruppe: Addons, Progress, Watched, Library, Collections, Tracking; System-Gruppe ohne Services), `templates/services.html` → `templates/tracking.html`, i18n
- Test: `tests/web_services.rs` → `tests/web_tracking.rs` (Tracking-Fälle übernehmen, Integrationen-Fälle wandern in Task 4/3)

**Produces:** `/manage/tracking` (GET/POST wie bisher für Tracking), `/manage/services` → 303 `/manage/tracking` (Query `profil` mitnehmen).

- [ ] **Step 1: Tests zuerst:** `sync_menu_order` (Reihenfolge exakt Add-ons, Fortschritt, Gesehen, Bibliothek, Sammlungen, Tracking); `no_services_in_menu`; `services_redirects_to_tracking`; `tracking_saves_trakt_options_to_both_devices`; `tracking_has_no_integrations`.
- [ ] **Step 2–4:** FAIL → implementieren → grün + Gate.
- [ ] **Step 5: Commit** `feat(menü): Tracking unter Sync-Daten, Services entfällt`

### Task 6: TMDB-Schlüsselkette für Tivio

**Files:**
- Modify: `src/tmdb.rs` (`Tmdb::scoped`), `src/db/requests.rs` (~456, Hinweis „ohne nutzbaren TMDB-Schlüssel“), `src/db.rs` (Übergangsfunktion aus Task 1 entfernen)
- Test: `tests/tmdb.rs` oder bestehende Tests der Anfragen

**Interfaces – Consumes:** `db::profile_tmdb_keys` (Task 1), `integrations::store::load` bzw. ein schlanker `store::tmdb_key(db, secret) -> Option<String>` (cachen wie bisherige Schlüssel, falls vorhanden).

- [ ] **Step 1: Tests zuerst:** `profile_key_wins`; `central_key_before_primary`; `primary_when_no_central`; `env_last`; `requests_hint_counts_central_key`.
- [ ] **Step 2–4:** FAIL → implementieren → grün + Gate.
- [ ] **Step 5: Commit** `feat(integrationen): Tivio nutzt den zentralen TMDB-Schlüssel`

### Task 7: Doku und Screenshots

**Files:**
- Modify: `docs-site/src/content/docs/{,de/}guides/administration.md` (neuer Abschnitt Integrationen: Standard / nicht festgelegt / eigene Anpassung / zurücksetzen / Schlüssel), Konto-Handbuch-Seite mit Services (`grep -rl services docs-site/src/content`), `README.md`, `README.de.md`; `scripts/screenshots/mock-gateway.js` + neu aufgenommene Screenshots, die das Menü zeigen (nur betroffene Bilder committen).

- [ ] **Step 1:** Texte anpassen; `grep -rni "services" docs-site/src/content README*.md` → nur noch gewollte Treffer.
- [ ] **Step 2:** `npm run build` in `docs-site` grün; Screenshots neu, ansehen.
- [ ] **Step 3: Commit** `docs: zentrale Integrationen und Tracking`

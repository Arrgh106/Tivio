# Anfragen aus der App an Radarr und Sonarr – Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fehlt im Tivio-Add-on ein Stream, bekommen berechtigte Profile Anfrage- bzw. Statuseinträge, deren Antippen (oder `POST` aus künftigen Tivio-Apps) den Titel in Radarr/Sonarr anlegt bzw. ergänzt und die Suche startet.

**Architecture:** Neues Modul `src/requests/` (versiegelte Anfrage-Links, Sperre/Autoplay-Schutz/Ratenbegrenzung im Speicher, Bestätigungs-Clips, Radarr-/Sonarr-Client, Stand-Ermittlung, Add-on-Einträge, Handler). `addon.rs` unterscheidet künftig „nichts gefunden“ von „Quelle ausgefallen“ und hängt die Einträge an. Root richtet die Dienste und das Recht „darf anfragen“ auf einer neuen Verwaltungsseite ein (zwei neue Tabellen, Schlüssel versiegelt wie Quellen-Zugänge).

**Tech Stack:** Rust 2024, axum 0.8, askama 0.14, htmx, sqlx/Postgres, reqwest (über `net::Clients`), wiremock 0.6, ffmpeg (nur zum einmaligen Erzeugen der Clips), Astro Starlight (docs-site).

**Spec:** `docs/superpowers/specs/2026-12-03-anfragen-radarr-sonarr-design.md` (verbindlich; Recherche dazu im Spec-Kopf genannt).

## Global Constraints

- Arbeitsverzeichnis `services/tivio`; Zweig `ci/anfragen-entwurf`. Jede Task endet mit `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (DB-Tests mit `TEST_DATABASE_URL="$(scripts/test-db.sh url)"` nach `scripts/test-db.sh up`).
- Commit-Trailer jeder Task: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` und `Claude-Session: https://claude.ai/code/session_012APdKeEKzRnFSa4Dvk85jC`.
- Radarr-/Sonarr-Schlüssel, Add-on-Schlüssel, Anfrage-Links und Dienst-URLs mit Schlüssel erscheinen nie in Logs, Seiten, Fehlermeldungen oder Audit-Details; `Debug` schwärzt (`"***"`), reqwest-Fehler nur als Klasse loggen (wie `addon.rs::lookup`).
- Externe Aufrufe nur über `net::Clients` (keine Weiterleitungen). Radarr/Sonarr mit `NetPolicy::AllowPrivate` – nur die von Root eingetragene Adresse.
- Nichts Radarr-/Sonarr-Spezifisches fest einbauen (Adressen, Profile, Ordner wählt Root). Image bleibt generisch.
- Einträge: `name` `"Tivio"`, **kein** `bingeGroup`, **kein** `filename`.
- Anfrage-Link-Gültigkeit 24 h, Uhrabweichung 5 min; Autoplay-Schwelle 3 s (Konstante); Sperrfenster 10 min; Ratenbegrenzung 20 ausgeführte Anfragen je Profil und Stunde; Stand-Abfrage höchstens 2 s gesamt; Auslöser wartet höchstens 5 s; Schreibaufrufe an Radarr/Sonarr 30 s Timeout.
- `HEAD` und `GET` mit `Range`, das nicht bei 0 beginnt, lösen nie etwas aus.
- Profil-Tag: `tivio-<erste 8 Zeichen der Konto-ID>-p<Profilnummer>`; Tags werden immer ergänzt, nie ersetzt; Qualitätsprofil/Ordner vorhandener Titel nie geändert; Sonarr-`POST /series` ohne `addOptions.monitor`.
- Sprache der Einträge/Clips: TMDB-Sprache des Profils (`tmdb_settings.tmdb_language`) → `de*` Deutsch, `en*` Englisch; sonst `Accept-Language` (nur `de`/`en` zählen); sonst Englisch.
- App-Vertrag nur abwärtskompatibel ändern; `behaviorHints.tivioRequest.version` = `1`.
- Keine Änderungen an TivioMobile/NuvioTVOSxIPTV.

## Review Focus

- Die App ruft die Streamliste vorab ab (Vorschau/Prefetch) und der Nutzer tippt binnen 3 s: er bekommt den Clip „bitte … anfragen auswählen“ und beim zweiten Tippen die Anfrage – nicht eine Anfrage beim Vorabruf (Task 3: `autoplay_window_slides_and_expires`, `get_right_after_the_list_is_autoplay`).
- Ein Player holt nach dem Autoplay-Clip in Abständen < 3 s weitere Teile/Wiederholungen (Probe-GET, Retry): alle bleiben ohne Aktion (gleitendes Fenster; Task 3 `autoplay_window_slides_and_expires`).
- Ein Profil wird gelöscht und mit gleicher Nummer neu angelegt: es erbt das Recht „darf anfragen“ nicht (Task 2: `deleting_a_profile_drops_its_request_right`).
- Eine vorhandene Sonarr-Serie ist auf Serienebene nicht überwacht: die angefragte Staffel wird trotzdem gesucht, ohne andere Staffeln, Tags oder Qualitätsprofil anzufassen (Task 4: `sonarr_existing_series_adds_season_without_touching_others`).
- Radarr/Sonarr antworten langsam oder gar nicht: die Streamliste kommt trotzdem binnen ~2 s und zeigt Anfrage-Einträge; die laufende Anfrage endet im Hintergrund und spätere Aufrufe sehen ihr Ergebnis (Task 5: `slow_radarr_keeps_the_list_fast`, `slow_add_finishes_in_background`).

---

### Task 1: Radarr-/Sonarr-Client – Verbindung und Auswahllisten

**Files:**
- Create: `services/tivio/src/requests/mod.rs` (`pub mod arr;`), `services/tivio/src/requests/arr.rs`
- Modify: `services/tivio/src/lib.rs` (`pub mod requests;`), `services/tivio/src/providers/mod.rs` (`Probe::from_response` → `pub(crate)`)
- Test: `services/tivio/tests/arr.rs`

**Interfaces:**
- Consumes: nichts aus diesem Plan (nur `net::Clients`, `providers::Probe`).
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub enum ServiceKind { Radarr, Sonarr }` mit `pub fn as_str(self) -> &'static str` (`"radarr"`/`"sonarr"`), `pub fn parse(s: &str) -> Option<ServiceKind>`, `fn app_name(self) -> &'static str` (`"Radarr"`/`"Sonarr"`).
  - `#[derive(Clone)] pub struct Arr { pub kind: ServiceKind, pub base: Url, pub api_key: String }` – `Debug` mit `api_key: "***"`; Konstruktor `pub fn new(kind, base: Url, api_key: String) -> Arr`.
  - `#[derive(Debug)] pub enum ArrError { Unreachable, Timeout, AuthFailed, Blocked, Unexpected, Validation(Vec<ValidationFailure>) }` (`Display` ohne URL/Schlüssel); `#[derive(Debug, Deserialize)] pub struct ValidationFailure { #[serde(rename = "errorCode")] pub error_code: Option<String>, #[serde(rename = "propertyName")] pub property_name: Option<String> }`.
  - `pub struct Choice { pub id: i32, pub name: String }`, `pub struct RootFolder { pub path: String }`
  - `impl Arr { pub async fn probe(&self) -> Probe; pub async fn quality_profiles(&self) -> Result<Vec<Choice>, ArrError>; pub async fn root_folders(&self) -> Result<Vec<RootFolder>, ArrError>; pub(crate) async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)], timeout: Duration) -> Result<T, ArrError>; pub(crate) async fn send<T: DeserializeOwned>(&self, method: Method, path: &str, body: &Value, timeout: Duration) -> Result<T, ArrError> }`
  - Konstanten: `pub const READ_TIMEOUT: Duration = Duration::from_secs(10); pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);`
- Alle Aufrufe: `{base}/api/v3/{path}`, Header `X-Api-Key`, Client `static CLIENTS: net::Clients = net::Clients::new(WRITE_TIMEOUT)` mit `NetPolicy::AllowPrivate`, Timeout je Aufruf über `RequestBuilder::timeout`. 401/403 → `AuthFailed`, 3xx → `Unreachable`, 400 mit JSON-Array → `Validation`, Timeout → `Timeout`.

- [ ] **Step 1: Failing Tests in `tests/arr.rs`** (wiremock, `header("X-Api-Key", "k")`, Pfad-Matcher):
  - `probe_connected_for_matching_app`: `GET /api/v3/system/status` → `{"appName":"Radarr","version":"7.0.3"}` → `Probe::Connected`; dieselbe Antwort für `ServiceKind::Sonarr` → `Probe::Unexpected`.
  - `probe_auth_failed_and_redirect`: 401 → `AuthFailed`; 302 → `Unreachable`; nichts lauscht (`http://127.0.0.1:9`) → `Unreachable`.
  - `lists_quality_profiles_and_root_folders`: `[{"id":4,"name":"1080p eigen"}]` → `Choice{id:4,name:"1080p eigen"}`; `[{"path":"/movies","freeSpace":1}]` → `["/movies"]`.
  - `validation_errors_are_parsed`: `POST` mit 400 `[{"propertyName":"TmdbId","errorCode":"MovieExistsValidator"}]` → `ArrError::Validation` mit `error_code == Some("MovieExistsValidator")`.
  - `secrets_never_in_debug_or_errors`: `format!("{arr:?}")` und `format!("{err} {err:?}")` aller Fehlerarten enthalten weder `"geheim-123"` noch die Mock-Adresse.
- [ ] **Step 2:** Run `cargo test --test arr` – Expected: FAIL (Modul fehlt).
- [ ] **Step 3:** `arr.rs` implementieren (Signaturen oben; `probe` nutzt `Probe::from_response` mit Prüfung `appName == kind.app_name()`).
- [ ] **Step 4:** Run `cargo test --test arr` – Expected: PASS.
- [ ] **Step 5:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`, dann
```bash
git add services/tivio && git commit -m "feat(requests): Radarr-/Sonarr-Client für Verbindungstest und Auswahllisten"
```

---

### Task 2: Einrichtung und Rechte (Verwaltung → „Anfragen“)

**Files:**
- Create: `database/migrations/00000000000024_tivio_requests.sql`
- Create: `services/tivio/src/db/requests.rs` (in `db.rs`: `pub mod requests;`)
- Create: `services/tivio/src/web/admin_requests.rs`, `services/tivio/templates/admin_requests.html`, `services/tivio/templates/admin_request_test.html` (htmx-Teil)
- Modify: `services/tivio/src/web/mod.rs` (Routen mergen), `src/web/layout.rs` (`Nav::AdminRequests`, `admin_links()` → 6 Einträge, nach „Quellen“), `src/i18n/{mod,de,en}.rs`, `src/addon_rows.rs`, `tailwind.css`/`assets/app.css` nur falls neue Klassen nötig (build.rs erzeugt `app.css`, mit einchecken)
- Test: `services/tivio/tests/web_admin_requests.rs`, `services/tivio/tests/addon_rows.rs` (neue Fälle)

**Interfaces:**
- Consumes: `requests::arr::{Arr, ServiceKind, Choice, RootFolder}`, `Arr::probe/quality_profiles/root_folders` (Task 1).
- Produces (`db::requests`):
  - `pub struct RequestService { pub kind: ServiceKind, pub url: String, pub api_key: String, pub quality_profile_id: Option<i32>, pub root_folder_path: Option<String>, pub minimum_availability: Option<String> }` (`Debug` schwärzt `api_key`), `pub fn is_complete(&self) -> bool` (URL, Profil, Ordner gesetzt; Radarr zusätzlich `minimum_availability`), `pub fn arr(&self) -> Option<Arr>`.
  - `pub struct ServiceUpdate { pub url: String, pub api_key: Option<String> /* None = unverändert */, pub quality_profile_id: Option<i32>, pub root_folder_path: Option<String>, pub minimum_availability: Option<String> }`
  - `pub async fn request_service(db: &PgPool, secret: &[u8; 32], kind: ServiceKind) -> Result<Option<RequestService>, Error>`
  - `pub async fn save_request_service(db: &PgPool, secret: &[u8; 32], public_url: &str, actor: &Actor, kind: ServiceKind, update: ServiceUpdate) -> Result<(), Error>` (Transaktion: speichern, Audit `request_service.update`, Details `{"kind","url_changed","key_changed","quality_profile_id","root_folder_path","minimum_availability"}`, dann Add-on-Zeilen aller Rechte-Inhaber abgleichen). Neuer Dienst ohne Schlüssel → `Error::Invalid`-artiger Fehler (vorhandene Fehlerart aus `db::Error` nutzen).
  - `pub async fn delete_request_service(db, public_url, actor, kind) -> Result<(), Error>` (Audit `request_service.delete`, Zeilen abgleichen)
  - `pub async fn may_request(db: &PgPool, p: ProfileRef) -> Result<bool, Error>`
  - `pub async fn set_may_request(db: &PgPool, public_url: &str, actor: &Actor, p: ProfileRef, on: bool) -> Result<(), Error>` (Audit `profile.request_right`, Ziel `profile_audit_target`, Details `{"on": on}`; `sync_profile_addon_in`)
  - `pub struct RightRow { pub user_id: UserId, pub account: String /* Anzeigename, sonst E-Mail */, pub profile_index: i16, pub profile_name: String, pub on: bool }`, `pub async fn request_rights(db: &PgPool) -> Result<Vec<RightRow>, Error>` (alle nicht gelöschten Konten; Profil 1 immer, auch ohne `public.profiles`-Zeile, Name dann leer → Seite zeigt „Profil 1“).
  - `pub async fn any_service_complete<'e>(db: impl sqlx::PgExecutor<'e>) -> Result<bool, Error>` (von `addon_rows` und vom Test-Eintrag in Task 3 genutzt).
  - AAD des Schlüssels: `request_service:{kind}`.
- Routen (`web::admin_requests`): `pub const REQUESTS_PATH: &str = "/manage/verwaltung/anfragen";` `GET REQUESTS_PATH`; `POST /manage/verwaltung/anfragen/{kind}` (speichern); `POST /manage/verwaltung/anfragen/{kind}/test` (htmx-Teil); `POST /manage/verwaltung/anfragen/{kind}/loeschen`; `POST /manage/verwaltung/anfragen/recht/{id}/{index}` (Feld `on` = `"1"`/`"0"`, Muster `admin::home_network`). Alle über `Admin` (Benutzer-Sitzung → 404), CSRF wie alle `/manage`-Formulare.

- [ ] **Step 1: Migration schreiben**

```sql
CREATE TABLE IF NOT EXISTS tivio.request_services (
    kind text PRIMARY KEY CHECK (kind IN ('radarr', 'sonarr')),
    url text NOT NULL,
    api_key_enc bytea NOT NULL,
    quality_profile_id integer CHECK (quality_profile_id > 0),
    root_folder_path text,
    minimum_availability text CHECK (minimum_availability IN ('announced', 'inCinemas', 'released')),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS tivio.profile_request_rights (
    user_id uuid NOT NULL REFERENCES auth.users(id) ON DELETE CASCADE,
    profile_index smallint NOT NULL CHECK (profile_index BETWEEN 1 AND 6),
    granted_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, profile_index)
);
```
Dazu `public.delete_profile_scoped_data` neu anlegen: Rumpf aus `00000000000012_tivio.sql` übernehmen, zusätzlich `delete from tivio.profile_request_rights where user_id = p_user_id and profile_index = p_profile_id;`. Grants kommen über die Default-Privilegien des Schemas `tivio` (Migration 12); Eintrag in `schema_migrations`.

- [ ] **Step 2: Failing Tests schreiben** (`tests/web_admin_requests.rs`, Helfer aus `tests/common`: `state`, `root_browser`, `create_user`):
  - `user_sessions_get_404` auf alle fünf Routen.
  - `save_seals_the_key_and_never_shows_it`: Speichern mit `api_key=geheim-123` → `api_key_enc` ≠ Klartext, `request_service()` liefert `"geheim-123"`; Seite und Audit-Details enthalten `geheim-123` nicht; erneutes Speichern mit leerem Schlüssel lässt ihn unverändert (`key_changed: false`).
  - `test_partial_offers_profiles_and_folders`: wiremock-Radarr (`system/status`, `qualityprofile`, `rootfolder`) → Teil enthält `<option value="4">1080p eigen</option>` und `/movies` sowie die drei Werte `announced`/`inCinemas`/`released` mit Vorauswahl `released`; Schlüssel aus dem Formular hat Vorrang vor dem gespeicherten; falscher Schlüssel (401) → Text `test_auth_failed`.
  - `rights_list_shows_every_profile_and_toggles`: Konto mit Profilen 1 und 2 → zwei Zeilen; Schalten → `may_request` true, Audit `profile.request_right` `{"on":true}`.
  - `deleting_a_profile_drops_its_request_right`: Recht für Profil 2 setzen, `SELECT public.delete_profile_scoped_data($1, 2)` → `may_request` false.
  - `delete_service_writes_audit`.
- In `tests/addon_rows.rs`:
  - `request_right_with_complete_service_gets_addon_row`: Profil ohne Quelle, Recht an, Radarr vollständig → genau eine `managed_by = 'tivio'`-Zeile; Recht aus → Zeile weg.
  - `incomplete_service_gives_no_row` (Radarr ohne `minimum_availability`).
  - `deleting_the_service_removes_rights_only_rows` (Profil mit Quelle behält seine Zeile).
- [ ] **Step 3:** Run `cargo test --test web_admin_requests --test addon_rows` – Expected: FAIL.
- [ ] **Step 4: Implementieren.**
  - `addon_rows::sync_profile_addon_in`: `assigned` wird zu `assigned || (may_request && any_service_complete)` (beides in derselben Transaktion abfragen); Modul-Doku anpassen.
  - Seite `admin_requests.html` im Stil von `admin_source.html`: je Dienst eine Karte (Adresse, Schlüsselfeld `type=password`, Platzhalter „gespeichert – leer lassen = unverändert“, Knopf „Verbindung testen“ mit `hx-post` auf `…/test`, Ziel = Auswahlbereich; gespeicherte Auswahl wird ohne Test als feste Werte angezeigt), darunter Tabelle der Rechte (Konto, Profil, Schalter). URL-Prüfung: `http`/`https`, parsbar, ohne Benutzer/Passwort.
  - i18n (de / en): `nav_admin_requests` „Anfragen“/“Requests”; `requests_title` „Anfragen an Radarr und Sonarr“/“Requests to Radarr and Sonarr”; `requests_intro` „Profile mit Recht sehen in den Apps bei fehlenden Titeln Anfrage-Einträge.“/“Profiles with the right see request entries for missing titles in the apps.”; `requests_quality_profile` „Qualitätsprofil“/“Quality profile”; `requests_root_folder` „Ordner“/“Root folder”; `requests_min_availability` „Verfügbar ab“/“Available from”; `requests_avail_announced` „angekündigt“/“announced”; `requests_avail_in_cinemas` „im Kino“/“in cinemas”; `requests_avail_released` „veröffentlicht“/“released”; `requests_key_keep` „gespeichert – leer lassen = unverändert“/“stored – leave empty to keep”; `requests_incomplete` „Nicht vollständig eingerichtet – keine Anfragen dieses Typs.“/“Not fully set up – no requests of this type.”; `requests_rights` „Wer darf anfragen?“/“Who may request?”; `requests_may_request` „darf anfragen“/“may request”; `requests_delete` „Anbindung entfernen“/“Remove connection”. Verbindungstest-Texte: vorhandene `test_*`.
- [ ] **Step 5:** Run `cargo test --test web_admin_requests --test addon_rows --test web_admin` – Expected: PASS (Navigation in `web_admin` ggf. um den sechsten Link erweitern).
- [ ] **Step 6:** Seite lokal ansehen (`run`-Skill bzw. lokaler Start mit Test-DB), Hell/Dunkel. Dann `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` und
```bash
git add database/migrations/00000000000024_tivio_requests.sql services/tivio
git commit -m "feat(admin): Seite Anfragen – Radarr-/Sonarr-Anbindung und Recht je Profil"
```

---

### Task 3: Gerätetest – Test-Anfrage-Eintrag, Rückfall-Clip, Autoplay-Schutz

Einzeln auslieferbar (auf Task 2). Keine neue Umgebungsvariable: Profile mit dem Recht „darf anfragen“ sehen, solange mindestens ein Dienst (Radarr oder Sonarr) vollständig eingerichtet ist, bei „alle Quellen haben geantwortet, nichts gefunden“ einen Eintrag „Test-Anfrage“ (für Filme und Folgen). Antippen löst noch **nichts** in Radarr/Sonarr aus: es schreibt nur einen Audit-Eintrag `request.test` (Zählung im Protokoll) und spielt den Clip „✓ Angefragt“; Autoplay bekommt „bitte auswählen“. Damit prüft der Betreiber Schwelle und Verhalten auf Handy, Apple TV, Android TV (Recht nur dem eigenen Testprofil geben). Task 5 ersetzt den Test-Eintrag durch die echten Einträge.

**Files:**
- Modify: `services/tivio/src/requests/mod.rs` (`pub mod clips; pub mod guard; pub mod lang; pub mod link; pub mod web;`, `pub struct Requests { pub guard: guard::Guard }` mit `Default`)
- Create: `services/tivio/src/requests/link.rs`, `guard.rs`, `clips.rs`, `lang.rs`, `web.rs`
- Create: `services/tivio/scripts/make-request-clips.sh`
- Create: `services/tivio/assets/clips/{de,en}/{requested,choose,downloading,available,error,rate-limited,running,status}.mp4` (16 Dateien, mit dem Skript erzeugt, eingecheckt)
- Create: `database/migrations/00000000000025_profile_tmdb_language.sql`
- Modify: `services/tivio/src/lib.rs` (`AppState.requests: Arc<requests::Requests>`)
- Modify: `services/tivio/src/addon.rs` (`lookup`, `streams_for_key`, `profile_for_key`/`KeyProfile`, `routes`)
- Modify: `services/tivio/src/i18n/{mod,de,en}.rs` (`Lang::accepted`, Feld `request_test_entry`)
- Modify: `services/tivio/src/web/sync_data.rs` (`stored_language` → `pub(crate)`)
- Test: `services/tivio/tests/addon_requests.rs` (neu; Plex-Helfer `plex_source`/`assign`/`addon_key`/`streams`/`request` aus `tests/addon.rs` übernehmen), Unit-Tests in den neuen Modulen

**Interfaces:**
- Consumes: `db::requests::{may_request, any_service_complete, save_request_service, set_may_request, ServiceUpdate}` (Task 2), `requests::arr::ServiceKind` (Task 1).
- Produces (`addon.rs`):
  - `enum SourceAnswer { Streams(Vec<StreamCandidate>), Failed }` – `lookup()` gibt das statt `Vec` zurück; `Failed` bei `provider_for` → `Err`, Provider-Fehler, Timeout. `Ok(None)` aus `provider_for` = `Streams(vec![])`.
  - `pub(crate) struct SourceSearch { pub hits: Vec<(Assignment, Vec<StreamCandidate>)>, pub all_answered: bool }` und `pub(crate) async fn search_sources(state: &AppState, profile: ProfileRef, media: &MediaRef) -> Result<SourceSearch, crate::db::Error>` (Zuordnungen laden, TMDB des Profils, `join_all(lookup)`), von `streams_for_key` genutzt; `SourceSearch::found(&self) -> bool`.
  - `pub(crate) struct KeyProfile { pub profile: ProfileRef, pub home_network: bool }` und `pub(crate) async fn profile_for_key(db, key) -> sqlx::Result<Option<KeyProfile>>` (nur Sichtbarkeit erweitert, Abfrage unverändert).
- Produces (`requests::link`):
  - `#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)] #[serde(rename_all = "snake_case")] pub enum RequestKind { Test, Movie, Season, Series, Status }`
  - `pub struct RequestTarget { pub k: RequestKind, pub i: String /* "movie/tt123" bzw. "series/tmdb:1399:1:2", Stremio-Art/-ID der geöffneten Seite */, pub m: Option<u64> /* TMDB */, pub s: Option<u32> /* Staffel */, pub u: uuid::Uuid, pub p: i16, pub l: String /* "de"|"en" */, pub t: i64 }`
  - `pub const REQUEST_MAX_AGE_SECS: i64 = 24 * 60 * 60;` `const CLOCK_SKEW_SECS: i64 = 5 * 60;`
  - `pub fn seal_request(secret: &[u8; 32], key: &str, target: &RequestTarget) -> String` (base64url, AAD `tivio-request:{hash_addon_key(key)}`, analog `addon::seal_play`)
  - `pub fn open_request(secret: &[u8; 32], key: &str, blob: &str, now: i64) -> Option<RequestTarget>` (`None` bei fremdem Schlüssel, Manipulation, Alter)
  - `pub fn request_link(public_url: &str, key: &str, blob: &str) -> String` → `{public_url}/addon/{key}/anfrage/{blob}.mp4`
  - `impl RequestTarget { pub fn scope(&self) -> String }` → `test:{i}` | `movie:{m}` | `season:{m}:{s}` | `series:{m}` | `status:{i}`
- Produces (`requests::guard`):
  - `pub const AUTOPLAY_GUARD: Duration = Duration::from_secs(3); pub const LOCK_WINDOW: Duration = Duration::from_secs(600); pub const RATE_LIMIT: usize = 20; pub const RATE_WINDOW: Duration = Duration::from_secs(3600);`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Outcome { Requested, AlreadyDownloading, AlreadyAvailable, Failed, RateLimited }`
  - `pub enum Claim { Fresh(tokio::sync::watch::Sender<Option<Outcome>>), Existing(tokio::sync::watch::Receiver<Option<Outcome>>) }`
  - `impl Guard { pub fn list_served(&self, key_hash: &str, title: &str, now: Instant); pub fn is_autoplay(&self, key_hash: &str, title: &str, now: Instant) -> bool; pub fn claim(&self, profile: ProfileRef, scope: &str, now: Instant) -> Claim; pub fn release(&self, profile: ProfileRef, scope: &str); pub fn take_rate_slot(&self, profile: ProfileRef, now: Instant) -> bool; pub fn last_clip(&self, profile: ProfileRef, scope: &str) -> Option<Clip>; pub fn set_last_clip(&self, profile: ProfileRef, scope: &str, clip: Clip, now: Instant) }` (letzter Clip lebt `LOCK_WINDOW`)
- Produces (`requests::clips`): `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Clip { Requested, ChooseToRequest, AlreadyDownloading, AlreadyAvailable, Failed, RateLimited, Running, Status }`; `pub fn bytes(clip: Clip, lang: Lang) -> &'static [u8]`; `pub fn respond(clip: Clip, lang: Lang, head: bool, range: Option<&HeaderValue>) -> Response`; `pub fn range_start(range: Option<&HeaderValue>) -> Option<u64>` (`None` = kein Range-Header; Suffix-Range `bytes=-n` → `Some(u64::MAX)`).
- Produces (`requests::lang`): `pub async fn entry_lang(db: &PgPool, profile: ProfileRef, headers: &HeaderMap) -> Lang`; `pub fn lang_code(lang: Lang) -> &'static str` / `pub fn lang_from_code(code: &str) -> Lang`.
- Produces (`requests::web`): `pub async fn trigger(State, Path((key, blob)), Method, HeaderMap) -> Response` für `GET`/`HEAD /addon/{key}/anfrage/{blob}`; intern `async fn decide(state, key_profile, target, now) -> Clip` (in Task 5 erweitert); `pub(crate) async fn may_see_entries(state: &AppState, profile: ProfileRef) -> bool` (`may_request` und `any_service_complete`; DB-Fehler → `false`, Log nur Klasse) – in Task 5 je Dienst verfeinert.
- Produces (`i18n`): `impl Lang { pub fn accepted(value: &str) -> Option<Lang> }` (`from_accept_language` = `accepted(..).unwrap_or(Lang::De)`, Verhalten unverändert).

- [ ] **Step 1: Clips erzeugen**

`scripts/make-request-clips.sh` (bash, `set -eu`): entpackt `tools/inter/inter.zip` in ein Temp-Verzeichnis, nimmt die `InterVariable.ttf` (bzw. `Inter-*.ttf`) und erzeugt je Sprache/Clip mit ffmpeg: `-f lavfi -i color=c=0x0b0b0f:s=1280x720:d=4:r=25`, zwei `drawtext`-Zeilen (Überschrift 72 px weiß, Unterzeile 40 px `#b4b4c0`, zentriert), `-c:v libx264 -profile:v main -level 3.1 -tune stillimage -crf 30 -pix_fmt yuv420p -movflags +faststart -an`, Ausgabe `assets/clips/{lang}/{name}.mp4`. Texte (Überschrift / Unterzeile), genau so:

| Datei | de | en |
|---|---|---|
| requested | „✓ Angefragt“ / „Erscheint hier, sobald der Titel geladen ist.“ | “✓ Requested” / “It will show up here once it has been downloaded.” |
| choose | „Noch nicht angefragt“ / „Zum Anfragen bitte „… anfragen“ auswählen.“ | “Not requested yet” / “To request it, choose “Request …”.” |
| downloading | „Wird schon geladen“ / „Erscheint hier, sobald der Titel da ist.“ | “Already downloading” / “It will show up here once it is ready.” |
| available | „Schon vorhanden“ / „Erscheint in Kürze.“ | “Already there” / “It will show up shortly.” |
| error | „Anfrage fehlgeschlagen“ / „Bitte später erneut versuchen.“ | “Request failed” / “Please try again later.” |
| rate-limited | „Zu viele Anfragen“ / „Bitte später erneut versuchen.“ | “Too many requests” / “Please try again later.” |
| running | „Anfrage läuft …“ / „Der Stand steht gleich in der Liste.“ | “Request in progress …” / “Check the list for its status in a moment.” |
| status | „Noch nicht da“ / „Der Stand steht in der Liste.“ | “Not there yet” / “The list shows its status.” |

Fehlt `✓` in der Schrift (Standbild ansehen), das Zeichen weglassen. Run: `bash scripts/make-request-clips.sh && ls -l assets/clips/*/` – Expected: 16 Dateien, je < 100 KB; ein Clip in einem Player ansehen (4 s, Text lesbar).

- [ ] **Step 2: Failing Unit-Tests schreiben**

In `requests/clips.rs`:
```rust
#[test] fn every_clip_exists_small_and_is_mp4() {
    for lang in [Lang::De, Lang::En] { for clip in ALL_CLIPS {
        let b = bytes(clip, lang);
        assert!(b.len() > 1_000 && b.len() < 100_000, "{clip:?} {lang:?}");
        assert_eq!(&b[4..8], b"ftyp");
    }}
}
#[test] fn ranges() {
    // 200 ohne Range, 206 + Content-Range "bytes 0-9/{len}" für bytes=0-9,
    // 206 für bytes=10-, 206 für bytes=-5 (letzte 5), 416 + "bytes */{len}" für bytes={len}-,
    // 200 voll bei Mehrfach-Range "bytes=0-1,5-6"; HEAD: gleiche Header, leerer Body;
    // immer Content-Type video/mp4, Accept-Ranges bytes, Content-Length.
}
#[test] fn range_start_values() {
    assert_eq!(range_start(None), None);
    assert_eq!(range_start(Some(&hv("bytes=0-"))), Some(0));
    assert_eq!(range_start(Some(&hv("bytes=100-"))), Some(100));
    assert_eq!(range_start(Some(&hv("bytes=-500"))), Some(u64::MAX));
    assert_eq!(range_start(Some(&hv("items=0-1"))), Some(u64::MAX)); // unbekannt = keine Aktion
}
```
In `requests/link.rs`: `seal_open_roundtrip`, `other_key_cannot_open` (gleicher Blob, anderer Add-on-Schlüssel → `None`), `expiry` (`t = now - REQUEST_MAX_AGE_SECS` → `Some`, `-1` mehr → `None`; `t = now + CLOCK_SKEW_SECS + 1` → `None`), `scope_forms` (alle fünf Formen wie oben).
In `requests/guard.rs` (alle mit explizitem `now: Instant`):
```rust
#[test] fn autoplay_window_slides_and_expires() {
    g.list_served("h", "movie/tt1", t0);
    assert!(g.is_autoplay("h", "movie/tt1", t0 + ms(2900)));
    assert!(g.is_autoplay("h", "movie/tt1", t0 + ms(5800)));   // gleitet mit jedem Treffer
    assert!(!g.is_autoplay("h", "movie/tt1", t0 + ms(8900)));  // 3,1 s Ruhe → bewusstes Tippen
    assert!(!g.is_autoplay("h", "movie/tt2", t0));             // anderer Titel
    assert!(!g.is_autoplay("x", "movie/tt1", t0));             // anderer Schlüssel
}
#[test] fn lock_returns_first_outcome_for_ten_minutes() {
    // claim → Fresh(tx); tx.send(Some(Requested)); claim → Existing(rx) mit Some(Requested);
    // bei t0 + LOCK_WINDOW + 1 s wieder Fresh; anderes Profil oder anderer scope → Fresh; release → Fresh.
}
#[test] fn twenty_executions_per_profile_and_hour() {
    // 20× take_rate_slot == true, 21. == false, anderes Profil true, nach RATE_WINDOW wieder true.
}
```
In `requests/lang.rs` (reine Funktion `fn pick(profile: Option<&str>, accept: Option<&str>) -> Lang`): `("de-DE", _) → De`, `("en-US", Some("de")) → En`, `("fr-FR", Some("de-DE,en;q=0.5")) → De`, `(None, Some("fr")) → En`, `(None, None) → En`.
In `i18n/mod.rs`: `Lang::accepted("fr") == None`, `Lang::accepted("en-GB,de;q=0.9") == Some(Lang::En)`.

Run: `cargo test --lib requests` – Expected: FAIL (Module/Funktionen fehlen).

- [ ] **Step 3: Module implementieren**

`link.rs` nach dem Muster `addon::seal_play`/`play_location` (serde-JSON, `crypto::seal/open`). `guard.rs`: drei `std::sync::Mutex<HashMap<…>>`; beim Einfügen abgelaufene Einträge entfernen, wenn mehr als 10 000; `is_autoplay` setzt bei Treffer den Zeitpunkt auf `now`. `clips.rs`: `include_bytes!("../../assets/clips/de/requested.mp4")` usw.; `respond` setzt `Content-Type: video/mp4`, `Accept-Ranges: bytes`, `Content-Length`, ggf. `Content-Range` (`Cache-Control: no-store` kommt aus `addon_headers`). `lang.rs`: Migration-Funktion abfragen (Step 4), Ergebnis mit `web::sync_data::stored_language` auswerten, dann `pick`. `Lang::accepted` aus dem bestehenden Rumpf von `from_accept_language` ziehen.

- [ ] **Step 4: Migration `00000000000025_profile_tmdb_language.sql`**

Stil wie `00000000000022_profile_tmdb_key.sql` (BEGIN/COMMIT, `SECURITY DEFINER`, gleicher `search_path`, `REVOKE … FROM PUBLIC, anon, authenticated`, `GRANT EXECUTE … TO tivio_app`, Eintrag in `tivio_migrations.schema_migrations`):
```sql
CREATE OR REPLACE FUNCTION tivio.profile_tmdb_language_settings(p_user_id uuid, p_profile_id integer)
RETURNS TABLE(platform text, settings jsonb) ...
-- je Plattform ('mobile','tv') nur
-- jsonb_build_object('features', jsonb_build_object('tmdb_settings', b.settings_json->'features'->'tmdb_settings'))
-- aus public.profile_settings_blobs; keine anderen Einstellungen verlassen die Funktion.
```
`lang.rs` baut daraus die zwei `Value`s (mobile, tv) für `stored_language`.

- [ ] **Step 5: Unit-Tests laufen lassen**

Run: `cargo test --lib requests && cargo test --lib i18n` – Expected: PASS.

- [ ] **Step 6: Failing Integrationstests in `tests/addon_requests.rs` schreiben**

Helfer `setup(test)` wie in `tests/addon.rs`; Dienst über `db::requests::save_request_service` (Radarr vollständig: Adresse `http://127.0.0.1:9`, Schlüssel, Profil 4, `/movies`, `released` – es wird nie aufgerufen), Recht über `db::requests::set_may_request`; Add-on-Schlüssel des Profils wie `addon_key` in `tests/addon.rs`. Plex-Mock wie dort (`plex_source`, `assign`):
- `test_entry_only_with_right_and_service_when_nothing_found`: Profil mit Recht **ohne** Quelle, `tt999` → genau 1 Eintrag, `name == "Tivio"`, `title` == „Test request – tap to try“ (kein Accept-Language, Profil ohne Sprache → Englisch), `url` beginnt mit `https://tivio.example/addon/{key}/anfrage/` und endet auf `.mp4`, `behaviorHints` ohne `bingeGroup`/`filename`; Serienfolge `tt999:1:2` ebenso 1 Eintrag; Profil ohne Recht (mit Quelle, Plex kennt den Titel nicht): `[]`.
- `no_test_entry_without_complete_service` (Radarr ohne `minimum_availability`, kein Sonarr) → `[]`.
- `no_test_entry_when_a_source_fails` (Profil mit Recht und Plex-Quelle, Plex antwortet 500) und `no_test_entry_when_streams_found`.
- `head_and_late_range_never_trigger`: `HEAD` → 200, `content-type: video/mp4`, leerer Body; `GET` mit `Range: bytes=100-` → 206; danach 0 Audit-Zeilen `action = 'request.test'`.
- `get_right_after_the_list_is_autoplay`: Liste holen, sofort `GET` → Body == `clips::bytes(Clip::ChooseToRequest, Lang::En)`, 0 Audit-Zeilen.
- `deliberate_get_triggers_once`: Liste holen, `tokio::time::sleep(AUTOPLAY_GUARD + 200 ms)`, `GET` → Body == `Requested`-Clip, genau 1 Audit-Zeile `request.test` (Ziel `profile:{user}:{index}`, Details ohne Schlüssel/URL); zweites `GET` → gleicher Clip, weiterhin 1 Zeile.
- `foreign_expired_or_revoked_links_are_404`: Blob mit Schlüssel A an Pfad von Schlüssel B → 404; `seal_request` mit `t = now - 25 h` → 404; Recht entzogen → 404; Dienst gelöscht → 404.
- `test_entry_uses_profile_language`: `profile_settings_blobs` (mobile) mit `tmdb_settings.tmdb_language = "de-DE"` → Titel „Test-Anfrage – zum Ausprobieren antippen“.

Run: `cargo test --test addon_requests` – Expected: FAIL.

- [ ] **Step 7: Add-on und Handler implementieren**

`addon.rs`: `lookup` → `SourceAnswer`; `search_sources` herausziehen; `streams_for_key` hängt nach den normalen Streams **nur** bei `all_answered && !found()` und `may_see_entries(profile)` den Test-Eintrag an und ruft `guard.list_served(hash_addon_key(key), "{kind}/{id}", now)`. Eintrag:
```json
{"name":"Tivio","title":"<request_test_entry>","url":"<request_link>","behaviorHints":{}}
```
Texte: de `request_test_entry: "Test-Anfrage – zum Ausprobieren antippen"`, en `"Test request – tap to try"`. Blob: `k: Test, i: "{kind}/{id}", m: media.tmdb, s: None, u/p: Profil, l: lang_code(entry_lang(..))`. Route `.route("/addon/{key}/anfrage/{blob}", get(requests::web::trigger))` in `addon::routes()` (axum beantwortet `HEAD` über `get`).
`requests::web::trigger`: `.mp4` abschneiden → `open_request` → `profile_for_key` (muss `u`/`p` gleichen) → `may_see_entries(profile)`, sonst 404. `head || range_start(..).is_some_and(|s| s != 0)` → `respond(letzter Clip des scope oder Status-Clip)`. Sonst: `is_autoplay` → `ChooseToRequest`; `claim` → `Existing(rx)` → Clip aus `rx.borrow()` (`None` → `Running`); `Fresh(tx)` → `take_rate_slot` (nein → `release`, `RateLimited`) → Aktion: `db::audit(&state.db, &Actor::User(u), "request.test", &profile_audit_target(u, p), json!({"title_id": i}))`, `tx.send(Some(Outcome::Requested))`. Den zuletzt gelieferten Clip je (Profil, scope) im `Guard` merken, damit Folge-Ranges dieselbe Datei bekommen. Mapping `Outcome → Clip`: Requested→Requested, AlreadyDownloading→AlreadyDownloading, AlreadyAvailable→AlreadyAvailable, Failed→Failed, RateLimited→RateLimited.

- [ ] **Step 8: Tests laufen lassen**

Run: `cargo test --test addon_requests --test addon && cargo test --lib` – Expected: PASS (alte Add-on-Tests unverändert grün).

- [ ] **Step 9: Prüfen und committen**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` – Expected: alles grün.
```bash
git add services/tivio database/migrations/00000000000025_profile_tmdb_language.sql
git commit -m "feat(addon): Test-Anfrage-Eintrag für den Gerätetest (Rückfall-Clip, Autoplay-Schutz)"
```

---

### Task 4: Radarr-/Sonarr-Client – Stand lesen und anfragen

**Files:**
- Create: `services/tivio/src/requests/radarr.rs`, `services/tivio/src/requests/sonarr.rs`
- Modify: `services/tivio/src/requests/arr.rs` (Tags, Warteschlange, Befehle), `requests/mod.rs`
- Test: `services/tivio/tests/arr_requests.rs`

**Interfaces:**
- Consumes: `Arr`, `ArrError`, `ServiceKind`, `Arr::get/send` (Task 1); `RequestService` (Task 2).
- Produces (`arr.rs`):
  - `pub fn profile_tag(user: UserId, profile_index: i16) -> String` → `tivio-{erste 8 Zeichen der UUID}-p{index}`.
  - `impl Arr { pub async fn ensure_tag(&self, label: &str) -> Result<i32, ArrError> /* GET /tag, sonst POST /tag {"label"} */; pub async fn command(&self, body: Value) -> Result<(), ArrError> /* POST /command */ }`
  - `#[derive(Debug, Deserialize)] pub struct QueueItem { pub size: f64, pub sizeleft: f64, pub timeleft: Option<String>, #[serde(rename = "estimatedCompletionTime")] pub eta: Option<String>, #[serde(rename = "trackedDownloadState")] pub state: Option<String>, #[serde(rename = "episodeId")] pub episode_id: Option<i64>, #[serde(rename = "seasonNumber")] pub season_number: Option<u32> }`, `impl QueueItem { pub fn progress(&self) -> u8 /* (size-sizeleft)/size*100, gerundet, 0..=100; size 0 → 0 */; pub fn importing(&self) -> bool /* importPending|importing */ }`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum RequestResult { Requested, AlreadyDownloading, AlreadyAvailable }`
- Produces (`radarr.rs`):
  - `pub struct Movie { pub id: i64, pub title: String, pub has_file: bool, pub monitored: bool, pub is_available: bool, pub minimum_availability: String, pub in_cinemas: Option<String>, pub digital_release: Option<String>, pub physical_release: Option<String> }`
  - `pub async fn movie(arr: &Arr, tmdb: u64, timeout: Duration) -> Result<Option<Movie>, ArrError>` (`GET /movie?tmdbId=`)
  - `pub async fn queue(arr: &Arr, movie_id: i64, timeout: Duration) -> Result<Vec<QueueItem>, ArrError>` (`GET /queue/details?movieId=`)
  - `pub fn release_date(m: &Movie) -> Option<String>` (`YYYY-MM-DD`: `released` → früheres von digital/physical, `inCinemas` → in_cinemas, sonst `None`)
  - `pub async fn request_movie(arr: &Arr, svc: &RequestService, tmdb: u64, tag: &str) -> Result<RequestResult, ArrError>`
- Produces (`sonarr.rs`):
  - `pub struct Series { pub id: i64, pub raw: Value, pub seasons: Vec<(u32, bool)> /* Nummer, überwacht */ }`, `pub struct Episode { pub id: i64, pub season: u32, pub number: u32, pub has_file: bool, pub monitored: bool, pub air_date_utc: Option<String> }`
  - `pub async fn series(arr: &Arr, tvdb: u64, timeout: Duration) -> Result<Option<Series>, ArrError>`; `pub async fn episodes(arr: &Arr, series_id: i64, season: u32, timeout: Duration) -> Result<Vec<Episode>, ArrError>`; `pub async fn queue(arr: &Arr, series_id: i64, timeout: Duration) -> Result<Vec<QueueItem>, ArrError>` (`/queue/details?seriesId=&includeEpisode=false`)
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum SeasonScope { One(u32), AllRegular }`
  - `pub async fn request_seasons(arr: &Arr, svc: &RequestService, tvdb: u64, scope: SeasonScope, tag: &str) -> Result<RequestResult, ArrError>`

Ablauf (Spec „Anfrage an Radarr/Sonarr“, mit diesen Festlegungen):
- Radarr vorhanden ohne Datei: `PUT /movie/editor {"movieIds":[id],"monitored":true,"tags":[tag],"applyTags":"add"}` (ändert weder Profil noch Ordner, Tags nur ergänzt); `MoviesSearch` nur bei `isAvailable`. Ergebnis: Warteschlange nicht leer → `AlreadyDownloading`, sonst `Requested`. Nicht vorhanden: `GET /movie/lookup/tmdb?tmdbId=` → `POST /movie` mit Lookup-Feldern + `qualityProfileId`, `rootFolderPath`, `minimumAvailability`, `monitored: true`, `tags: [tag]`, `addOptions: {"monitor":"movieOnly","searchForMovie":true}`; 400 `MovieExistsValidator` → `AlreadyDownloading`.
- Sonarr nicht vorhanden: `GET /series/lookup?term=tvdb:{tvdb}` → `POST /series` mit allen Staffeln aus dem Lookup, `monitored` nur für `scope` (`AllRegular` = alle außer 0), `monitored: true`, `qualityProfileId`, `rootFolderPath`, `seasonFolder: true`, `seriesType: "standard"`, `tags: [tag]`, `addOptions: {"ignoreEpisodesWithFiles":true,"searchForMissingEpisodes":true}` – **ohne** `monitor`. 400 `SeriesExistsValidator` → neu lesen und wie „vorhanden“.
- Sonarr vorhanden: `PUT /series` mit dem vollständigen `raw`, geändert nur `seasons[n].monitored = true` für `scope`, `tags` = Vereinigung, `monitored = true` (Serie selbst; sonst sucht Sonarr nichts – siehe Spec-Lücke 1); danach je Staffel `GET /episode?seriesId=&seasonNumber=` und `PUT /episode/monitor {"episodeIds":[nicht überwachte],"monitored":true}` (nur wenn nicht leer); dann `SeasonSearch {seriesId, seasonNumber}` bzw. `MissingEpisodeSearch {seriesId}`. Ergebnis: alle ausgestrahlten Folgen des Umfangs haben Datei → `AlreadyAvailable`; Warteschlange für den Umfang → `AlreadyDownloading`; sonst `Requested`.

- [ ] **Step 1: Failing Tests in `tests/arr_requests.rs`** (wiremock; `body_partial_json` für Bodies, `.expect(n)` für „nicht aufgerufen“):
  - `profile_tag_format`: UUID `1234abcd-0000-…`, Profil 2 → `"tivio-1234abcd-p2"`.
  - `queue_progress`: size 1000, sizeleft 550 → 45; size 0 → 0; `importPending` → `importing()`.
  - `radarr_adds_new_movie`: `/movie?tmdbId=603` → `[]`, `/tag` → `[]`, `POST /tag {"label":"tivio-1234abcd-p2"}` → `{"id":7}`, Lookup → Objekt, `POST /movie` Body enthält `{"qualityProfileId":4,"rootFolderPath":"/movies","minimumAvailability":"released","monitored":true,"tags":[7],"addOptions":{"monitor":"movieOnly","searchForMovie":true}}` → `Requested`.
  - `radarr_exists_race_counts_as_success`: `POST /movie` → 400 `MovieExistsValidator` → `AlreadyDownloading`.
  - `radarr_with_file_changes_nothing`: `hasFile: true` → `AlreadyAvailable`; `PUT`/`POST /movie`/`/command` je `.expect(0)`.
  - `radarr_existing_unmonitored_is_monitored_and_tag_added`: `PUT /movie/editor` Body `{"movieIds":[11],"monitored":true,"tags":[7],"applyTags":"add"}`; `isAvailable: false` → `/command` `.expect(0)`; `isAvailable: true` → `{"name":"MoviesSearch","movieIds":[11]}` `.expect(1)`.
  - `radarr_release_date`: `released` mit digital `2027-01-15T00:00:00Z`, physical `2027-02-01…` → `"2027-01-15"`; `inCinemas` → in_cinemas-Datum; `announced` → `None`.
  - `sonarr_adds_new_series_with_one_season`: Lookup mit Staffeln 0,1,2; `SeasonScope::One(2)` → `POST /series` Body enthält `"seasons":[{"seasonNumber":0,"monitored":false},{"seasonNumber":1,"monitored":false},{"seasonNumber":2,"monitored":true}]`, `"seasonFolder":true`, `"seriesType":"standard"`, `"addOptions":{"ignoreEpisodesWithFiles":true,"searchForMissingEpisodes":true}`; Test prüft zusätzlich am empfangenen Request, dass `addOptions` **keinen** Schlüssel `monitor` hat.
  - `sonarr_whole_series_skips_specials` (`AllRegular` → 0 false, 1/2 true) und `sonarr_specials_only_when_asked` (`One(0)` → nur 0 true).
  - `sonarr_existing_series_adds_season_without_touching_others`: vorhandene Serie `monitored:false`, `qualityProfileId:9`, `tags:[5]`, Staffel 1 überwacht, 2 nicht → `PUT /series` mit `qualityProfileId:9`, Staffel 1 weiterhin `true`, Staffel 2 `true`, `tags:[5,7]`, `monitored:true`, alle anderen Felder von `raw` unverändert; `PUT /episode/monitor {"episodeIds":[21,22],"monitored":true}` nur für nicht überwachte Folgen der Staffel 2; `/command {"name":"SeasonSearch","seriesId":3,"seasonNumber":2}`.
  - `sonarr_exists_race_continues_as_existing`: `POST /series` 400 `SeriesExistsValidator` → zweites `GET /series?tvdbId=` liefert die Serie → `PUT /series` `.expect(1)`.
  - `errors_carry_no_secrets`: Fehlerpfade (500, Timeout) → `format!("{e:?}")` ohne Schlüssel und Adresse.
- [ ] **Step 2:** Run `cargo test --test arr_requests` – Expected: FAIL.
- [ ] **Step 3:** Implementieren (Signaturen und Ablauf oben).
- [ ] **Step 4:** Run `cargo test --test arr_requests --test arr` – Expected: PASS.
- [ ] **Step 5:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`, dann
```bash
git add services/tivio && git commit -m "feat(requests): Radarr-/Sonarr-Anfragen und Stand (Tags ergänzt, nichts überschrieben)"
```

---

### Task 5: Anfrage- und Statuseinträge im Add-on, Auslöser für Filme/Staffeln/Serien

**Files:**
- Create: `services/tivio/src/requests/status.rs`, `services/tivio/src/requests/entries.rs`, `services/tivio/src/requests/execute.rs`
- Modify: `services/tivio/src/requests/{mod,web,guard}.rs`, `services/tivio/src/addon.rs`, `services/tivio/src/tmdb.rs` (`tvdb_id`), `services/tivio/src/i18n/{mod,de,en}.rs`
- Test: `services/tivio/tests/addon_requests.rs` (Test-Eintrag-Tests aus Task 3 auf die echten Einträge umschreiben, Helfer weiterverwenden), Unit-Tests in `status.rs`/`entries.rs`

**Interfaces:**
- Consumes: Task 2 (`request_service`, `may_request`, `RequestService::is_complete/arr`), Task 3 (`SourceSearch`, `search_sources`, `KeyProfile`, `RequestTarget`, `seal_request`, `request_link`, `Guard`, `Outcome`, `Claim`, `Clip`, `entry_lang`, `may_see_entries`), Task 4 (`radarr::*`, `sonarr::*`, `profile_tag`, `RequestResult`).
- Entfernt: Test-Eintrag aus Task 3 (`RequestKind::Test`, Scope `test:{i}`, Audit `request.test`, i18n-Feld `request_test_entry`); alte Test-Links laufen danach in 404 (Blob lässt sich nicht mehr lesen). `may_see_entries` wird zu `pub(crate) async fn service_for(state: &AppState, profile: ProfileRef, kind: ServiceKind) -> Option<RequestService>` (Recht vorhanden und dieser Dienst `is_complete()`, sonst `None`).
- Produces:
  - `tmdb.rs`: `impl ScopedTmdb { pub async fn tvdb_id(&self, tmdb: u64) -> Option<u64> }` (`GET /3/tv/{id}/external_ids`, Feld `tvdb_id`; gecacht im vorhandenen Id-Cache unter Schlüssel `("tvdb:{id}", MediaKind::Series)`; Tests in `tests/tmdb.rs`: Treffer, `null` → `None`, zweiter Aufruf ohne Request).
  - `status.rs`:
    ```rust
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum RequestStatus {
        Requestable { whole_series: bool },          // whole_series nur für Serien relevant
        Requested,
        Downloading { progress: u8, eta: Option<String> },
        Importing,
        WaitingRelease { available_from: Option<String> },
        AvailableSoon,
        Available,
        Error,
        RateLimited,
    }
    pub const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
    pub const STATUS_CACHE_TTL: Duration = Duration::from_secs(15);
    pub fn movie_status(movie: Option<&Movie>, queue: &[QueueItem]) -> RequestStatus;
    pub fn episode_status(series: Option<&Series>, season: u32, episode: Option<&Episode>, queue: &[QueueItem], now: jiff::Timestamp) -> RequestStatus;
    pub async fn current_status(state: &AppState, svc: &RequestService, title: &TitleRef) -> RequestStatus; // Cache + STATUS_TIMEOUT; Fehler/Timeout → Requestable{whole_series: true}
    pub struct TitleRef { pub tmdb: u64, pub tvdb: Option<u64>, pub season: Option<u32>, pub episode: Option<u32> }
    ```
    Cache im `Requests`-Zustand (`Mutex<HashMap<(ServiceKind, u64, Option<u32>, Option<u32>), (Instant, RequestStatus)>>`), `pub fn forget(&self, kind, tmdb)` nach jeder ausgeführten Anfrage.
  - `status.rs` zusätzlich: `pub fn state_name(s: &RequestStatus) -> &'static str` (`requestable`, `requested`, `downloading`, `importing`, `waiting_release`, `available_soon`, `available`, `error`, `rate_limited`) und `pub fn status_json(s: &RequestStatus, label: &str) -> Value` (`state`, `label`, optional `progress`, `eta`, `availableFrom` – camelCase wie im Vertrag; von Marker und Task-6-Endpunkten gemeinsam genutzt).
  - `entries.rs`: `pub fn entries(ctx: &EntryContext, status: &RequestStatus) -> Vec<Value>`; `pub struct EntryContext<'a> { pub public_url: &'a str, pub key: &'a str, pub secret: &'a [u8; 32], pub profile: ProfileRef, pub lang: Lang, pub stremio_id: &'a str, pub tmdb: u64, pub season: Option<u32>, pub title_name: Option<&'a str>, pub now: i64 }`; `pub fn label(lang: Lang, kind: RequestKind, status: &RequestStatus, season: Option<u32>) -> String`.
  - `execute.rs`: `pub const TRIGGER_WAIT: Duration = Duration::from_secs(5);` `pub async fn run(state: &AppState, target: &RequestTarget, tx: watch::Sender<Option<Outcome>>) -> Option<Outcome>` (startet die Anfrage per `tokio::spawn`, wartet höchstens `TRIGGER_WAIT`; `None` = läuft noch; der Task setzt `tx`, schreibt den Audit-Eintrag und leert den Stand-Cache).

Regeln:
- `streams_for_key`: nach den normalen Streams, nur wenn `all_answered && !found()`, Art `movie`/`series` und `service_for(profile, Radarr|Sonarr)` liefert einen Dienst: TMDB-ID (`media.tmdb` bzw. `imdb_to_tmdb`; ohne → keine Einträge), bei Serien `tvdb_id`; `current_status` und `ScopedTmdb::meta(.., lang-TMDB-Code)` parallel unter `STATUS_TIMEOUT`; `entries(..)` anhängen (an der Stelle des bisherigen Test-Eintrags); `guard.list_served(..)`.
- Einträge je Stand (Tabelle der Spec): `Requestable` → Film: 1 Eintrag Art `Movie`; Serie: `Season` (geöffnete Staffel) und, wenn `whole_series`, `Series`. Sonst ein Statuseintrag Art `Status`. Jeder Eintrag: `{"name":"Tivio","title":"{label}" + ("\n{title_name}" falls bekannt),"url": request_link(..),"behaviorHints":{"tivioRequest":{…}}}`; Marker in dieser Task: `version: 1`, `kind` (`movie` | `season` | `series`; Statuseintrag einer Folge = `season`), `state`, optional `progress`, `eta`, `availableFrom`, `label` (ohne Titelname). `requestUrl`/`statusUrl` folgen in Task 6.
- `episode_status`-Reihenfolge: keine Serie → `Requestable{whole_series:true}`; Staffel nicht überwacht → `Requestable{whole_series: !alle Staffeln außer 0 überwacht}`; Warteschlangen-Eintrag mit `episode_id == ep.id` → `Importing`/`Downloading`; `has_file` → `AvailableSoon`; Ausstrahlung fehlt oder in der Zukunft → überwacht: `WaitingRelease{available_from: Datum}`, sonst `Requestable{whole_series:false}`; überwacht → `Requested`; sonst `Requestable{whole_series:false}`; Folge in Sonarr unbekannt → `Requestable{whole_series:false}`.
- `movie_status`: nicht vorhanden → `Requestable`; Warteschlange → `Importing`/`Downloading{progress, eta}`; `has_file` → `AvailableSoon`; überwacht und `!is_available` → `WaitingRelease{release_date}` (ohne Datum → `Requested`); überwacht → `Requested`; sonst `Requestable`.
- Texte (i18n, `{n}`/`{p}`/`{date}`/`{eta}` per `replace`): `request_movie` „Film anfragen“/“Request movie”; `request_season` „Staffel {n} anfragen“/“Request season {n}”; `request_series` „Ganze Serie anfragen“/“Request whole series”; `request_downloading` „Wird geladen – {p} %“/“Downloading – {p} %”; `request_eta` „ · noch {eta}“/“ · {eta} left” (`timeleft` „HH:MM:SS“ → unter 1 h „{m} min“, sonst „{h} h {mm} min“); `request_importing` „Wird übernommen“/“Importing”; `request_requested` „Angefragt – wird gesucht“/“Requested – searching”; `request_waiting` „Angefragt – erscheint am {date}“/“Requested – releases on {date}” (de `15.01.2027`, en `2027-01-15`); `request_available_soon` „Vorhanden – erscheint in Kürze“/“Available – shows up shortly”.
- Auslöser (`requests::web::trigger`) für `Movie`/`Season`/`Series`: `service_for` des passenden Dienstes (sonst 404), sonst Ablauf aus Task 3 (HEAD/Range, Autoplay, Sperre, Rate, letzter Clip); Aktion = `execute::run` statt `request.test`. `Status` → nie Aktion, Clip `Status`. Audit je ausgeführter Anfrage: Aktion `request.movie` | `request.season` | `request.series`, Ziel `profile_audit_target`, Details `{"service":"radarr|sonarr","tmdb_id":…,"title":…?,"scope":"movie"|"season N"|"series","result":"requested|already_downloading|already_available|error"}`. Fehler (`ArrError`, keine tvdb-ID) → `Outcome::Failed`, Log nur Klasse.

- [ ] **Step 1: Failing Unit-Tests** in `status.rs` (Tabelle oben, je Zweig ein Fall, u. a. `episode_unaired_and_monitored_waits`, `season_monitored_episode_not_is_requestable_without_whole_series`, `all_seasons_monitored_drops_whole_series`) und `entries.rs` (`requestable_series_gives_two_entries_without_binge_group`, `status_entry_has_progress_and_label` – Titel `"Wird geladen – 45 % · noch 12 min\nThe Matrix"`, Marker `{"version":1,"kind":"movie","state":"downloading","progress":45,"label":"Wird geladen – 45 % · noch 12 min"}`, `waiting_release_formats_date_per_language`).
- [ ] **Step 2: Failing Integrationstests** in `tests/addon_requests.rs` (Profil mit Recht, **ohne** Quelle; Radarr/Sonarr als wiremock, Dienst per `db::requests::save_request_service` angelegt; TMDB-Mock über `Tmdb::with_base_url` im State und `common::set_tmdb_key`):
  - `movie_not_in_radarr_gives_request_entry` (genau 1 Eintrag „Request movie“, kein Test-Eintrag mehr); `no_entries_without_right`; `no_entries_with_incomplete_service`; `series_needs_sonarr` (nur Radarr eingerichtet → Folge ohne Einträge); `no_entries_when_a_source_fails` (Profil zusätzlich mit Plex-Quelle, die 500 liefert).
  - `old_test_links_are_404` (Blob mit `{"k":"test",…}` per `crypto::seal` mit der Link-AAD → 404).
  - Die HEAD-/Range-/Autoplay-/Fremdschlüssel-Tests aus Task 3 auf einen Film-Link umstellen (Radarr-Mock `.expect(0)` für HEAD, späte Range und Autoplay).
  - `downloading_movie_shows_progress` (Queue size 1000 / sizeleft 550 → „Wird geladen – 45 %“).
  - `series_episode_offers_season_and_whole_series`; `episode_unaired_shows_release_date`.
  - `slow_radarr_keeps_the_list_fast`: Radarr antwortet mit 5 s Verzögerung → Antwort in < 2,5 s, Eintrag „Film anfragen“.
  - `deliberate_get_requests_once`: Liste, `sleep(AUTOPLAY_GUARD + 200 ms)`, `GET` → `Requested`-Clip, `POST /movie` `.expect(1)`, Audit `request.movie` mit `"result":"requested"`; zweites `GET` → gleicher Clip; Recht entziehen → `GET` 404.
  - `slow_add_finishes_in_background`: `POST /movie` 7 s verzögert → erstes `GET` liefert nach ≤ 5,5 s den `Running`-Clip; nach 8 s liefert ein weiteres `GET` den `Requested`-Clip; genau ein `POST /movie`; Audit erst nach Abschluss.
  - `english_profile_gets_english_entries` (Profil-Snapshot `tmdb_language = "en-US"` → „Request movie“).
- [ ] **Step 3:** Run `cargo test --lib requests && cargo test --test addon_requests --test tmdb` – Expected: FAIL.
- [ ] **Step 4:** Implementieren.
- [ ] **Step 5:** Run `cargo test --lib requests && cargo test --test addon_requests --test tmdb --test addon` – Expected: PASS.
- [ ] **Step 6:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`, dann
```bash
git add services/tivio && git commit -m "feat(addon): Anfrage- und Statuseinträge, Auslöser für Radarr/Sonarr"
```

---

### Task 6: App-Vertrag – `requestUrl`, `statusUrl`, CORS, Vertragsdoku

**Files:**
- Modify: `services/tivio/src/requests/{web,entries,status}.rs`, `services/tivio/src/addon.rs` (`routes`, `addon_headers`)
- Create: `docs/app-request-contract.md`
- Test: `services/tivio/tests/addon_requests.rs` (neue Fälle)

**Interfaces:**
- Consumes: Task 5 (`execute::run`, `current_status`, `entries`, `RequestStatus`, `status_json`, `service_for`), Task 3 (`search_sources`, `open_request`, `Guard`).
- Produces:
  - Routen: `POST /addon/{key}/anfrage/{blob}` → `requests::web::request_now` (Blob wie Rückfall-Link, `.mp4`-Endung optional); `GET /addon/{key}/anfrage-stand/{blob}` → `requests::web::status_now`; beide mit `.options(preflight)`. `addon_headers`: `Access-Control-Allow-Methods: GET, POST, OPTIONS`.
  - `pub fn status_link(public_url: &str, key: &str, blob: &str) -> String` → `{public_url}/addon/{key}/anfrage-stand/{blob}`; `requestUrl` = `{public_url}/addon/{key}/anfrage/{blob}` (ohne `.mp4`).
  - Antwort-JSON beider Endpunkte: `{"state": …, "label": …, "progress"?: u8, "eta"?: ISO, "availableFrom"?: "YYYY-MM-DD"}` (200; ungültiger Blob/Schlüssel/Recht weg → 404 ohne Body).
- Regeln:
  - Marker bekommt `statusUrl` (immer; Blob Art `Status`) und `requestUrl` (nur bei `state == "requestable"`, Blob der jeweiligen Anfrage-Art).
  - `request_now`: gleiche Prüfungen, Sperre, Ratenbegrenzung und Audit wie der Rückfall-Weg, **ohne** Autoplay-Schutz; `Status`-Blob → 404. Ergebnis → `state`: `Requested` → `requested`; `AlreadyDownloading` → frischer Stand (Cache vorher geleert); `AlreadyAvailable` → `available_soon`; `Failed` → `error` + Label „Anfrage fehlgeschlagen – bitte später erneut versuchen“/“Request failed – please try again later”; `RateLimited` → `rate_limited` + „Zu viele Anfragen – bitte später erneut versuchen“/“Too many requests – please try again later”; nach `TRIGGER_WAIT` noch offen → `requested`. Gesperrt (zweites `POST` im Fenster) → Ergebnis der ersten Anfrage.
  - `status_now`: zuerst `search_sources` für die Stremio-ID aus dem Blob; `found()` → `available` (Label „Jetzt verfügbar“/“Available now”); sonst `current_status` (Cache 15 s). Eine ausgefallene Quelle ändert daran nichts (Stand aus Radarr/Sonarr).
  - `Cache-Control: no-store` kommt aus `addon_headers`.

- [ ] **Step 1: Failing Tests** (`tests/addon_requests.rs`):
  - `markers_carry_request_and_status_urls`: anfragbarer Film → `requestUrl` = `https://tivio.example/addon/{key}/anfrage/…` ohne `.mp4`, `statusUrl` = `…/anfrage-stand/…`; Statuseintrag → kein `requestUrl`.
  - `post_requests_without_autoplay_guard`: direkt nach der Liste `POST requestUrl` → 200 `{"state":"requested",…}`, `POST /movie` `.expect(1)`; zweites `POST` → gleiches Ergebnis, kein zweites `POST /movie`.
  - `post_rate_limited_after_twenty`: 21 verschiedene TMDB-IDs (Radarr-Mock antwortet für alle) → 21. Antwort `{"state":"rate_limited",…}`.
  - `status_reports_downloading_then_available`: Queue → `{"state":"downloading","progress":45}`; danach liefert die zugeordnete Plex-Quelle den Titel → `{"state":"available"}`.
  - `post_on_status_blob_is_404`; `revoked_right_is_404_for_post_and_status`.
  - `preflight_allows_post`: `OPTIONS` auf beide Pfade → 204, `access-control-allow-methods` enthält `POST`.
  - `get_on_request_url_still_plays_the_fallback_clip` (gleicher Pfad mit `GET` → `video/mp4`).
- [ ] **Step 2:** Run `cargo test --test addon_requests` – Expected: FAIL.
- [ ] **Step 3:** Implementieren.
- [ ] **Step 4: Vertragsdoku `docs/app-request-contract.md`** (Englisch oder Deutsch wie `docs/client-configuration.md`): Zweck, Erkennung (`behaviorHints.tivioRequest`, `version`), Feldtabelle, Regeln für Apps (Eintrag als Knopf, `url` nie abspielen, markierte Einträge von Autoplay ausschließen, `statusUrl` alle 10–30 s solange die Seite offen ist, bei `available` Streamliste neu laden und ggf. Autoplay), `POST requestUrl` ohne Body, Antworten und 404-Fall, CORS, Kompatibilitätsregel, je Zustand (`requestable`, `requested`, `downloading`, `importing`, `waiting_release`, `available_soon`, `available`, `error`, `rate_limited`) ein Beispiel-JSON sowohl als Marker als auch als Endpunkt-Antwort.
- [ ] **Step 5:** Run `cargo test --test addon_requests --test addon` – Expected: PASS.
- [ ] **Step 6:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`, dann
```bash
git add services/tivio docs/app-request-contract.md
git commit -m "feat(addon): App-Vertrag für Anfragen (requestUrl, statusUrl, CORS) mit Doku"
```

---

### Task 7: Dokumentation (docs-site de/en, README)

**Files:**
- Create: `docs-site/src/content/docs/guides/requests.md`, `docs-site/src/content/docs/de/guides/requests.md`
- Modify: `docs-site/astro.config.mjs` (Sidebar: `'guides/requests'` nach `'guides/sources'`), `docs-site/src/content/docs/{,de/}guides/sources.md` (Abschnitt „How streams appear in the apps“: Hinweis auf Anfrage-Einträge), `docs-site/src/content/docs/{,de/}guides/administration.md` (Root-Rollentabelle + Seite „Anfragen“, Protokoll-Aktionen `request.*`, `request_service.*`, `profile.request_right`; Abschnitt zum verwalteten Add-on: auch Profile mit Recht ohne Quelle), `README.md`, `README.de.md` (Feature-Punkt „Requests to Radarr and Sonarr“)

- [ ] **Step 1:** Anleitung „Anfragen“/“Requests” schreiben: Einrichtung (Adresse, Schlüssel, Verbindung testen, Profil/Ordner/„Verfügbar ab“), Rechte, wie es in den Apps aussieht (Einträge und Stände aus der Tabelle der Spec, Clip-Rückfall, Autoplay-Hinweis: kurz nach dem Öffnen kommt „bitte auswählen“), Grenzen (Staffel kleinste Einheit, kein Anime-Typ, keine Freigabe, Bestätigungsvideo kann in „Weiterschauen“ auftauchen, Seerr wird nicht gebraucht), Sicherheit (Schlüssel verschlüsselt, Links 24 h, an Add-on-Schlüssel gebunden).
- [ ] **Step 2:** Run `cd docs-site && npm run build` – Expected: Build ohne Fehler, keine kaputten Links (Starlight-Linkprüfung, falls konfiguriert).
- [ ] **Step 3:** `cd services/tivio && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` (unverändert grün), dann
```bash
git add docs-site README.md README.de.md
git commit -m "docs: Anfragen an Radarr und Sonarr"
```

---

## Self-Review (erledigt)

- Spec-Abdeckung: Ziele → Tasks 2, 3, 5, 6; Einrichtung/Rechte → 1, 2; Wann Einträge (alle Quellen geantwortet, Recht, Add-on ohne Quelle, TMDB-/tvdb-ID, Stand, Sprache) → 2, 3, 5; Auslöser (24 h, Neuprüfung, HEAD/Range, Autoplay, Sperre, Rate, 5 s, Clips, Audit) → 3, 5; App-Vertrag + CORS + Doku → 6; Radarr/Sonarr-Ablauf, Profil-Tag → 4; Fehler/Sicherheit → Global Constraints + Tests in 1, 2, 4; Doku → 7. Reihenfolge nach Freigabe: Gerätetest (Task 3) nach der Einrichtung, sichtbar nur über das Recht „darf anfragen“ bei eingerichtetem Dienst, ohne neue Umgebungsvariable.
- Festlegungen, die die Spec dem Builder überlässt: Seriensuche über `tvdb:` (tvdbId aus TMDB `external_ids`), Stand-Cache 15 s, Routen `/anfrage/{blob}` und `/anfrage-stand/{blob}`, Tabellen `tivio.request_services`/`tivio.profile_request_rights`, Clips per ffmpeg-Skript.

# Tivio Konten-Verwaltung und gemeinsame Medienquellen — Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ein Rust-Dienst `tivio` im Tivio-Stack, der Super-Admin- und Kontoverwaltung, zentrale Jellyfin/Plex/Xtream-Quellen mit Angeboten zwischen Konten und ein verwaltetes Stremio-Add-on pro Profil bereitstellt.

**Architecture:** Neues Schema `tivio` in der vorhandenen Postgres (Migration 12) plus kleiner Eingriff in `public.addons`/`sync_push_addons`. Ein axum-Dienst (`services/tivio`) liefert unter `/manage` eine serverseitig gerenderte Weboberfläche (askama + Tailwind + htmx) und unter `/addon` die Stremio-Endpunkte; Login über GoTrue, Konto-Operationen über die GoTrue-Admin-API. Caddy-Gateway leitet beide Pfade an den neuen Compose-Dienst.

**Tech Stack:** Rust (Edition 2024, rustc ≥ 1.85), tokio, axum 0.8, sqlx 0.8 (postgres, kein Compile-Time-Check gegen DB nötig: `query_as` zur Laufzeit), askama, tower-http, reqwest (rustls), serde/serde_json, aes-gcm, sha2, rand, base64, jsonwebtoken, tracing, wiremock (Tests), Tailwind v4 Standalone-CLI (kein Node), htmx 2 (vendored).

**Spec:** `docs/superpowers/specs/2026-11-27-haushaltsquellen-design.md`

## Global Constraints

- Kein Code, kein Name, kein Logo „Nuvio“ in der neuen Oberfläche; Schriftzug „Tivio“. NOTICE bleibt.
- Oberfläche auf Deutsch; alle UI-Texte in `services/tivio/src/i18n/de.rs` (ein Englisch-Pendant `en.rs` mit denselben Schlüsseln, Auswahl per `Accept-Language`).
- Gestaltung wie das Nuvio-Account-Dashboard: heller Hintergrund, große fette Überschriften, schwarze Pillen-Buttons, hellgraue Eingabefelder mit runden Ecken, schwebende dunkle Navigationspille oben mittig, Hell/Dunkel-Umschalter. Kein „Konto erstellen“-Link.
- Zugangsdaten (Quell-, Angebots-, Profil-Zugänge) nur verschlüsselt in der DB (AES-256-GCM, Schlüssel `TIVIO_SECRET_KEY`), nie in Logs, nie in Antworten an andere Konten.
- Streams nie durch den Server leiten; Stream-URLs immer mit `public_url`, Abfragen mit `internal_url` (Fallback `public_url`).
- Zeitlimit pro Quelle bei Stream-Anfragen: 3 s.
- Xtream-Titel ohne TMDB-/IMDb-Kennung werden ausgelassen.
- `public.media_servers` und dessen RPCs bleiben unverändert.
- Schema `tivio` nie in `PGRST_DB_SCHEMAS`. DB-Zugang des Dienstes nur als Rolle `tivio_app`.
- Bestehende Migrationen 0–11 werden nicht verändert; alles Neue in `database/migrations/00000000000012_tivio.sql` (und ggf. 13 für den Add-on-Eingriff).
- Ziel-RAM des Dienstes im Leerlauf < 50 MB.

## Review Focus

1. **Gelöschtes Profil oder gesperrtes Konto, Gerät hat die Add-on-URL noch** → `/stream` liefert `{"streams":[]}` mit HTTP 200, kein Fehler, keine Info, warum. Test in Task 9.
2. **Eine Quelle hängt oder ist offline** → Antwort kommt trotzdem nach höchstens ~3,5 s mit den Streams der übrigen Quellen. Test in Task 9.
3. **Eigentümer zieht Angebot zurück oder löscht Quelle** → Zuweisungen beim Empfänger sind sofort weg; hat ein Profil danach keine Quelle mehr, verschwindet auch seine verwaltete Add-on-Zeile. Tests in Task 4 und Task 5.
4. **Gefälschte Formularanfrage auf fremde Quelle** (Kontoinhaber ändert `source_id` im Formular auf eine Quelle eines anderen Kontos, oder ruft die Bearbeiten-Seite einer nur angenommenen Quelle auf) → 404, keine Zugangsdaten in der Antwort. Tests in Task 4 und Task 12.
5. **Abgelaufene Sitzung mitten im Formular** (Access-Token abgelaufen, Refresh-Token gültig) → stiller Refresh, Aktion wird ausgeführt; Refresh ungültig → Weiterleitung zum Login ohne 500. Test in Task 3.

---

## Dateistruktur

```text
database/migrations/00000000000012_tivio.sql        Schema tivio, Rolle tivio_app, Rechte, Profil-Löschung
database/migrations/00000000000013_managed_addons.sql addons.managed_by + sync_push_addons-Schutz
tests/assert-tivio-schema.sh                          SQL-Prüfungen gegen Wegwerf-DB
services/tivio/
  Cargo.toml
  Dockerfile
  tailwind.css                                         Design-Tokens + Komponenten
  assets/htmx.min.js  assets/tivio-wordmark.svg
  scripts/test-db.sh                                   Wegwerf-Postgres mit allen Migrationen
  src/main.rs            Start, Router, Bootstrap-Admin
  src/config.rs          Umgebungsvariablen
  src/crypto.rs          seal/open, Add-on-Schlüssel
  src/db.rs              Pool + Abfragen nach Bereich (accounts, sources, offers, assignments, addon_keys, audit)
  src/authz.rs           Rechteprüfung (reine Funktionen)
  src/gotrue.rs          GoTrue-Client (Login, Refresh, Admin-API, Verify)
  src/session.rs         Cookie-Sitzung, CSRF, Login-Rate-Limit, Extraktor CurrentUser
  src/addon_rows.rs      verwaltete Zeilen in public.addons pflegen
  src/providers/mod.rs   Trait StreamProvider, StreamCandidate, Label-Bau
  src/providers/jellyfin.rs  src/providers/plex.rs  src/providers/xtream.rs
  src/tmdb.rs            IMDb↔TMDB-Zuordnung mit Cache
  src/redact.rs          Schwärzen von Geheimnissen in URLs
  src/addon.rs           /addon-Endpunkte, parallele Abfrage
  src/web/mod.rs  src/web/layout.rs  src/web/login.rs  src/web/profiles.rs
  src/web/sources.rs  src/web/offers.rs  src/web/admin.rs  src/web/invite.rs
  src/i18n/mod.rs  src/i18n/de.rs  src/i18n/en.rs
  templates/*.html
  tests/*.rs             Integrationstests (DB über TEST_DATABASE_URL, HTTP über wiremock)
compose.yml, volumes/proxy/caddy/Caddyfile, nuvio, scripts/generate-secrets.sh,
.env.example, docs/tivio.md, .github/workflows/publish-tivio.yml
```

Gemeinsame Typen (in `src/db.rs`, von allen Tasks genutzt):

```rust
pub type UserId = uuid::Uuid;
pub struct ProfileRef { pub user_id: UserId, pub profile_index: i16 }   // 1..=6
#[derive(sqlx::Type)] #[sqlx(type_name = "tivio.source_type", rename_all = "lowercase")]
pub enum SourceType { Jellyfin, Plex, Xtream, M3u }
pub struct Source { pub id: uuid::Uuid, pub owner_user_id: UserId, pub kind: SourceType,
  pub name: String, pub internal_url: Option<String>, pub public_url: String,
  pub config: serde_json::Value }               // secret_enc nie in diesem Struct
#[derive(sqlx::Type)] #[sqlx(type_name = "tivio.offer_state", rename_all = "lowercase")]
pub enum OfferState { Offered, Accepted, Declined }
pub struct Actor { pub user_id: UserId, pub is_admin: bool }
```

---

### Task 1: Migration 12 — Schema `tivio`, Rolle, Test-Datenbank

**Files:**
- Create: `database/migrations/00000000000012_tivio.sql`
- Create: `services/tivio/scripts/test-db.sh`
- Create: `tests/assert-tivio-schema.sh`

**Interfaces:**
- Produces: Schema `tivio` mit Typen `tivio.source_type` (`jellyfin|plex|xtream|m3u`), `tivio.offer_state` (`offered|accepted|declined`) und Tabellen exakt nach Spec 7.3: `instance_admins`, `accounts_meta`, `sources` (inkl. `internal_url text NULL`, `public_url text NOT NULL`, `secret_enc bytea NULL`), `source_offers` (PK `(source_id,to_user_id)`, `credential_enc bytea NOT NULL`), `profile_sources` (PK `(source_id,user_id,profile_index)`, `profile_index smallint CHECK 1..6`), `profile_addon_keys` (PK `(user_id,profile_index)`, `key_hash text UNIQUE`), `audit_log`. Alle FKs auf `auth.users(id) ON DELETE CASCADE`, `source_id … ON DELETE CASCADE`.
- Produces: Rolle `tivio_app` (`LOGIN`, ohne Passwort in der Migration), Rechte: ALL auf Schema `tivio`; SELECT auf `auth.users(id,email,banned_until,created_at)`; SELECT/INSERT/UPDATE/DELETE auf `public.profiles`; SELECT/INSERT/UPDATE/DELETE auf `public.addons`.
- Produces: `scripts/test-db.sh up|down|url` — startet `supabase/postgres:17.6.1.084` als Container `tivio-testdb` auf `127.0.0.1:55432` mit denselben Init-Skripten wie `compose.yml` (`volumes/db/*.sql`) und spielt danach alle `database/migrations/*.sql` der Reihe nach ein; `url` gibt `postgres://tivio_app:test@127.0.0.1:55432/postgres` aus (setzt Passwort `test`).

- [ ] **Step 1: Prüfskript schreiben** `tests/assert-tivio-schema.sh` (psql gegen `$TEST_DATABASE_ADMIN_URL`), das prüft und bei Abweichung mit Exit ≠ 0 endet:
  - alle 7 Tabellen existieren in `tivio`,
  - `tivio` steht nicht in PostgREST-Schemas (`.env.example` `PGRST_DB_SCHEMAS` enthält kein `tivio`),
  - `INSERT INTO tivio.profile_sources(... profile_index => 7 ...)` scheitert am CHECK,
  - Löschen eines `auth.users`-Eintrags löscht dessen `sources`, `source_offers`, `profile_sources`, `profile_addon_keys`,
  - `SET ROLE tivio_app; SELECT * FROM public.watch_progress` scheitert (keine Rechte außerhalb des Zugelassenen),
  - Löschen eines Profils über `public.delete_profile_scoped_data(user, 3)` entfernt `tivio.profile_sources` und `tivio.profile_addon_keys` für Profil 3, andere Profile bleiben.
- [ ] **Step 2:** `bash services/tivio/scripts/test-db.sh up && bash tests/assert-tivio-schema.sh` → FAIL (Schema fehlt).
- [ ] **Step 3: Migration schreiben.** Profil-Löschung: `delete_profile_scoped_data` per `CREATE OR REPLACE` um zwei `DELETE`s auf `tivio.profile_sources`/`tivio.profile_addon_keys` ergänzen — vorhandenen Körper aus Migration 11 übernehmen, Änderung mit `-- tivio:`-Kommentar markieren. Migration in `BEGIN; … COMMIT;` wie die bestehenden.
- [ ] **Step 4:** `bash services/tivio/scripts/test-db.sh down && bash services/tivio/scripts/test-db.sh up && bash tests/assert-tivio-schema.sh` → PASS.
- [ ] **Step 5: Commit** `feat(db): Schema tivio, Rolle tivio_app, Test-Datenbank`

### Task 2: Migration 13 — verwaltete Add-on-Zeilen schützen

**Files:**
- Create: `database/migrations/00000000000013_managed_addons.sql`
- Modify: `tests/assert-tivio-schema.sh`

**Interfaces:**
- Produces: Spalte `public.addons.managed_by text NULL`. `public.sync_push_addons(p_addons jsonb, p_profile_id int)` löscht und überschreibt keine Zeilen mit `managed_by IS NOT NULL`; kommt die URL einer verwalteten Zeile im Push vor, werden nur `enabled` und `sort_order` übernommen. Rückgabetyp, Rechte und sonstiges Verhalten unverändert.

- [ ] **Step 1: Prüfungen ergänzen** (als authentifizierter Benutzer via `set_config('request.jwt.claims', …)` wie in `tests/smoke-workflows.sh`):
  - verwaltete Zeile `managed_by='tivio'` für Profil 2 anlegen; `sync_push_addons('[{"url":"https://a/manifest.json"}]', 2)` → verwaltete Zeile existiert noch, `a` auch;
  - Push mit der verwalteten URL und `enabled=false, sort_order=9, name='x'` → `enabled=false`, `sort_order=9`, `name` unverändert;
  - nicht verwaltete Zeilen verhalten sich wie vorher (werden gelöscht, wenn nicht im Push).
- [ ] **Step 2:** Prüfung laufen lassen → FAIL.
- [ ] **Step 3: Migration schreiben.** Funktionskörper aus der jüngsten Definition (`grep -n "sync_push_addons" database/migrations/*.sql`, letzte gewinnt) übernehmen; Änderungen nur am Delete-/Upsert-Teil, jede mit `-- tivio:` markiert.
- [ ] **Step 4:** `test-db.sh down && up && assert-tivio-schema.sh` → PASS.
- [ ] **Step 5: Commit** `feat(db): verwaltete Add-on-Zeilen vor App-Sync schützen`

### Task 3: Dienst-Grundgerüst, Konfiguration, Krypto, Sitzung

**Files:**
- Create: `services/tivio/Cargo.toml`, `src/main.rs`, `src/config.rs`, `src/crypto.rs`, `src/gotrue.rs`, `src/session.rs`, `src/db.rs` (nur Pool + gemeinsame Typen), `tests/session.rs`

**Interfaces:**
- Produces: `Config::from_env() -> anyhow::Result<Config>` mit Feldern `database_url, jwt_secret, gotrue_url, anon_key, service_role_key, secret_key: [u8;32] (aus TIVIO_SECRET_KEY, 64 Hex-Zeichen), public_url, tmdb_api_key: Option<String>, bootstrap_admin_email: Option<String>, listen: SocketAddr (TIVIO_LISTEN, Standard 0.0.0.0:8080)`.
- Produces: `crypto::seal(key:&[u8;32], aad:&str, plain:&[u8]) -> Vec<u8>` (12-Byte-Nonce vorangestellt) und `crypto::open(key, aad, sealed) -> Result<Vec<u8>, CryptoError>`. AAD-Konventionen: `source:{id}`, `offer:{source_id}:{to_user_id}`, `profile_source:{source_id}:{user_id}:{profile_index}`.
- Produces: `crypto::new_addon_key() -> (String /*43 Zeichen base64url*/, String /*sha256 hex*/)`, `crypto::hash_addon_key(&str) -> String`.
- Produces: `GoTrue { password_login(email,pw) -> Result<Tokens>, refresh(rt) -> Result<Tokens>, admin_create_user(email) -> Result<UserId>, admin_generate_recovery(email) -> Result<String /*hashed_token*/>, admin_ban(id, bool) -> Result<()>, admin_delete(id) -> Result<()>, verify_recovery(token_hash) -> Result<Tokens>, set_password(access_token, pw) -> Result<()> }`, `Tokens { access_token, refresh_token, expires_at: i64 }`.
- Produces: Extraktor `CurrentUser(Actor)` — liest Cookie `tivio_session` (mit `secret_key`, AAD `session`, versiegelt: `Tokens`), prüft das Access-Token (HS256, `jwt_secret`, `aud=authenticated`), erneuert bei Ablauf still per Refresh und setzt das Cookie neu, sonst Redirect `303 /manage/anmelden`. `is_admin` aus `tivio.instance_admins`. Cookie: `HttpOnly; Secure; SameSite=Lax; Path=/manage`.
- Produces: CSRF: `session::csrf_token(&Tokens) -> String` (HMAC-SHA256 über refresh_token mit secret_key), Prüf-Middleware für alle Nicht-GET unter `/manage`, Formularfeld `csrf`, htmx-Header `X-CSRF-Token`.
- Produces: `LoginLimiter::check(ip, email) -> bool` — max. 5 Fehlversuche je (IP,E-Mail) in 5 min, im Speicher.
- Produces: `GET /manage/healthz` → `200 ok` (prüft DB-Verbindung).
- Produces: beim Start: ist `bootstrap_admin_email` gesetzt und existiert der Benutzer, wird er (idempotent) in `instance_admins` eingetragen.

- [ ] **Step 1: Tests schreiben**
  - `crypto_roundtrip`: `open(k,"source:1",&seal(k,"source:1",b"x")) == b"x"`; `open` mit AAD `"source:2"` → `Err`.
  - `addon_key_shape`: Schlüssel 43 Zeichen, nur `[A-Za-z0-9_-]`; `hash_addon_key(key) == hash` des Erzeugers.
  - `expired_access_refreshes_silently` (wiremock für GoTrue `/token?grant_type=refresh_token`): Anfrage mit abgelaufenem Access- und gültigem Refresh-Token auf eine geschützte Test-Route → 200 und `Set-Cookie: tivio_session=…`.
  - `invalid_refresh_redirects_to_login`: GoTrue antwortet 400 → `303` nach `/manage/anmelden`, kein 500.
  - `post_without_csrf_is_rejected`: POST ohne `csrf` → 403.
  - `login_rate_limit`: 6. Fehlversuch innerhalb 5 min → `false`.
- [ ] **Step 2:** `cargo test --manifest-path services/tivio/Cargo.toml` → FAIL (nicht kompiliert).
- [ ] **Step 3:** Implementieren wie in Interfaces.
- [ ] **Step 4:** `cargo test …` → PASS; `cargo clippy -- -D warnings` sauber.
- [ ] **Step 5: Commit** `feat(tivio): Grundgerüst, Konfiguration, Krypto, Sitzung`

### Task 4: Rechteprüfung und Datenzugriff für Quellen, Angebote, Zuweisungen

**Files:**
- Create: `src/authz.rs`, Bereichsabfragen in `src/db.rs`, `tests/sources_db.rs`

**Interfaces:**
- Consumes: `Actor`, `crypto::seal/open`, Pool aus Task 3; `TEST_DATABASE_URL` aus `test-db.sh url`.
- Produces (reine Funktionen in `authz.rs`): `can_manage_source(actor:&Actor, source:&Source) -> bool` (Admin oder Eigentümer); `can_assign(actor, source, target:&ProfileRef, accepted_offer:bool) -> bool` (Admin, oder `target.user_id == actor.user_id` und (Eigentümer oder `accepted_offer`)); `can_decide_offer(actor, to_user_id) -> bool`.
- Produces (`db.rs`): `create_source(pool, key, owner, NewSource{kind,name,internal_url,public_url,config,secret:Option<Vec<u8>>}) -> Source`; `update_source`, `delete_source(pool, id)`; `get_source_for(pool, actor, id) -> Option<Source>` (liefert nur, wenn `can_manage_source`); `source_secret(pool, key, id) -> Option<Vec<u8>>`; `offer_source(pool,key,source_id,to_user,credential:&[u8])`; `decide_offer(pool, source_id, to_user, accept:bool)` (Ablehnen/Zurückziehen löscht zugehörige `profile_sources` des Empfängers); `revoke_offer(pool, source_id, to_user)` (löscht Angebot + Zuweisungen des Empfängers); `assign(pool,key,source_id,ProfileRef,credential:Option<&[u8]>,sort_order:i32)`; `unassign`; `assignments_for_profile(pool, ProfileRef) -> Vec<Assignment>`; `Assignment { source: Source, credential: Credential }`, `enum Credential { Profile(Vec<u8>), Offer(Vec<u8>), SourceWide(Vec<u8>), None }` (bereits entschlüsselt; Reihenfolge Profil > Angebot > quellenweit); `audit(pool, actor, action:&str, target:&str, details: serde_json::Value)`.
- Regel: `assign` auf fremdes Konto ohne `accepted`-Angebot → `Err(Forbidden)`.
- Klartext-Format aller verschlüsselten Felder ist JSON (UTF-8), vor `seal` serialisiert:
  - `sources.secret_enc`: Jellyfin `{"admin_key":"…"}`, Xtream `{"username":"…","password":"…"}`, Plex `null`/leer.
  - `source_offers.credential_enc` und `profile_sources.credential_enc`: Jellyfin `{"user_id":"…","token":"…"}`, Plex `{"token":"…"}`, Xtream `{"username":"…","password":"…"}`.
  - Typen dafür in `db.rs`: `SourceSecret` und `AccessCredential` (serde, `#[serde(untagged)]` nicht verwenden — Typ ergibt sich aus `SourceType`).

- [ ] **Step 1: Tests (gegen Wegwerf-DB)**
  - `owner_sees_own_source_other_gets_none`: Konto B ruft `get_source_for` auf Quelle von A → `None`.
  - `admin_sees_all`.
  - `assign_foreign_without_offer_forbidden`; nach `offer_source` + `decide_offer(accept)` erlaubt.
  - `revoke_removes_recipient_assignments`: A bietet B an, B weist Profil 2 und 3 zu, A zieht zurück → `assignments_for_profile(B,2)` leer.
  - `delete_source_cascades`.
  - `credential_precedence`: Profil-Zugang vorhanden → `Credential::Profile`; nur Angebot → `Offer`; nur quellenweit → `SourceWide`.
  - `secrets_not_in_source_struct`: `serde_json::to_string(&source)` enthält den Klartext des Geheimnisses nicht.
- [ ] **Step 2:** `TEST_DATABASE_URL=$(bash services/tivio/scripts/test-db.sh url) cargo test --test sources_db` → FAIL.
- [ ] **Step 3:** Implementieren.
- [ ] **Step 4:** Tests → PASS.
- [ ] **Step 5: Commit** `feat(tivio): Quellen, Angebote, Zuweisungen mit Rechteprüfung`

### Task 5: Verwaltete Add-on-Zeilen und Profil-Schlüssel

**Files:**
- Create: `src/addon_rows.rs`, `tests/addon_rows.rs`

**Interfaces:**
- Consumes: `assignments_for_profile`, `crypto::new_addon_key`, Spalte `public.addons.managed_by` (Task 2).
- Produces: `sync_profile_addon(pool, public_url:&str, p: ProfileRef) -> Result<Option<String /*Klartext-Schlüssel nur bei Neuanlage*/>>`:
  - Hat das Profil ≥ 1 Zuweisung und keinen Schlüssel → Schlüssel erzeugen, Hash in `tivio.profile_addon_keys`, Zeile in `public.addons` mit `url = {public_url}/addon/{key}/manifest.json`, `name='Tivio'`, `managed_by='tivio'`, `sort_order=0`.
  - Ist `profiles.uses_primary_addons = true` (Profil 2–6): nicht verwaltete Add-ons von Profil 1 in das Profil kopieren (gleiche URL/Name/Reihenfolge), Schalter auf `false`, dann wie oben.
  - Hat das Profil keine Zuweisung mehr → verwaltete Zeile und Schlüssel löschen.
- Produces: `rotate_profile_key(pool, public_url, p) -> String` (neuer Schlüssel, Zeile aktualisiert).
- Aufrufpflicht: jede schreibende Funktion aus Task 4, die Zuweisungen ändert (`assign`, `unassign`, `decide_offer`, `revoke_offer`, `delete_source`), ruft danach `sync_profile_addon` für alle betroffenen Profile auf (in Task 5 nachrüsten).

- [ ] **Step 1: Tests**
  - `first_assignment_creates_row_and_key`; `last_unassign_removes_row_and_key`.
  - `uses_primary_addons_is_resolved`: Profil 3 mit `uses_primary_addons=true`, Profil 1 hat Add-ons X,Y → nach Zuweisung hat Profil 3 X,Y,Tivio und `uses_primary_addons=false`.
  - `revoke_removes_managed_row`: Review Focus 3.
  - `key_is_stored_hashed`: `profile_addon_keys.key_hash != key`.
- [ ] **Step 2:** Tests → FAIL. **Step 3:** Implementieren. **Step 4:** Tests → PASS.
- [ ] **Step 5: Commit** `feat(tivio): verwaltetes Add-on pro Profil`

### Task 6: Jellyfin-Anbieter

**Files:**
- Create: `src/providers/mod.rs`, `src/providers/jellyfin.rs`, `tests/jellyfin.rs` (+ JSON-Fixtures unter `tests/fixtures/jellyfin/`)

**Interfaces:**
- Produces (`providers/mod.rs`):
  ```rust
  pub enum MediaRef { Movie { imdb: Option<String>, tmdb: Option<u64> },
                      Episode { imdb: Option<String>, tmdb: Option<u64>, season: u32, episode: u32 } }
  pub struct StreamCandidate { pub url: String, pub height: Option<u32>, pub hdr: Option<&'static str> /*"HDR"|"DV"*/,
                               pub languages: Vec<String>, pub size_bytes: Option<u64>, pub filename: Option<String> }
  #[async_trait] pub trait StreamProvider { async fn streams(&self, m:&MediaRef) -> anyhow::Result<Vec<StreamCandidate>>; }
  pub fn label(source_name:&str, c:&StreamCandidate) -> String  // "<Quelle> · <2160p|1080p|720p|SD> <HDR|DV> · <DE, EN>"
  ```
- Produces: `Jellyfin { internal: Url, public: Url, token: String }` impl `StreamProvider`: Film per Provider-ID (IMDb bevorzugt, sonst TMDB) über `/Items` (rekursiv, `Fields=MediaSources,ProviderIds`), Folge über Serie → `/Shows/{id}/Episodes?season=N` → `IndexNumber`. Ein Kandidat je `MediaSource`; URL `{public}/Videos/{itemId}/stream?static=true&mediaSourceId={msId}&api_key={token}`.
- Produces: `jellyfin::list_users(internal, admin_key) -> Vec<(String /*id*/, String /*name*/)>`, `jellyfin::user_token(internal, username, password) -> String` (AuthenticateByName; Passwort wird nicht gespeichert).
- Hinweis an den Implementierer: Exakten Filter-Parameter für Provider-IDs gegen die Jellyfin-10.10-API-Doku prüfen; Fixtures aus echten Antworten ableiten.

- [ ] **Step 1: Tests (wiremock)**
  - `movie_by_imdb_returns_direct_url`: URL beginnt mit `public`, enthält `static=true` und `api_key=TOKEN`, Host ist **nicht** der von `internal`.
  - `episode_lookup`: `tt…:2:5` → Kandidat für S02E05.
  - `two_media_sources_two_candidates`, Höhe/HDR/Sprachen aus `MediaStreams`.
  - `label_format`: `label("Jellyfin", 2160p+DV+[de,en]) == "Jellyfin · 2160p DV · DE, EN"`; ohne Sprachen/HDR: `"Jellyfin · 1080p"`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Commit** `feat(tivio): Jellyfin-Anbieter`

### Task 7: Plex-Anbieter

**Files:**
- Create: `src/providers/plex.rs`, `tests/plex.rs`, Fixtures `tests/fixtures/plex/`

**Interfaces:**
- Consumes: `MediaRef`, `StreamCandidate`, `StreamProvider`.
- Produces: `Plex { internal: Url, public: Url, token: String }` impl `StreamProvider`: Suche über externe GUIDs (`imdb://…`, `tmdb://…`) in allen Film- bzw. Serien-Bibliotheken, die der Token sieht; Folge über `grandparent`→Staffel→Folge. Ein Kandidat je `Part`; URL `{public}{part.key}?X-Plex-Token={token}`.
- Produces: `plex::is_owner_token(internal, token) -> bool` (für die Warnung in der Oberfläche, Spec 7.6).
- Hinweis: Den unterstützten GUID-Filter gegen eine aktuelle PMS-Version prüfen; Header `Accept: application/json`.

- [ ] **Step 1: Tests**: `movie_by_imdb_guid`, `episode_lookup`, `url_uses_public_and_profile_token`, `owner_token_detected`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Commit** `feat(tivio): Plex-Anbieter`

### Task 8: TMDB-Zuordnung und Xtream-Anbieter

**Files:**
- Create: `src/tmdb.rs`, `src/providers/xtream.rs`, `tests/xtream.rs`

**Interfaces:**
- Produces: `Tmdb::imdb_to_tmdb(&self, imdb:&str, kind: MediaKind) -> Option<u64>` über `/3/find/{imdb}?external_source=imdb_id`, Cache im Speicher (max. 10 000 Einträge, 7 Tage, auch negative Ergebnisse 1 Tag). Ohne `TMDB_API_KEY` → immer `None`.
- Produces: `XtreamIndex` je Quelle: `refresh(&self)` lädt `get_vod_streams` und `get_series` und baut `HashMap<u64 /*tmdb*/, Vec<…>>`; Einträge ohne verwertbare `tmdb` werden ausgelassen. Auffrischen beim ersten Zugriff und dann alle 6 h im Hintergrund.
- Produces: `Xtream { index: Arc<XtreamIndex>, public: Url, user: String, pass: String, tmdb: Arc<Tmdb> }` impl `StreamProvider`. Film-URL `{public}/movie/{user}/{pass}/{stream_id}.{container_extension}`, Folge über `get_series_info` → `{public}/series/{user}/{pass}/{episode_id}.{ext}`.

- [ ] **Step 1: Tests**: `items_without_tmdb_are_skipped`, `movie_by_tmdb`, `imdb_request_maps_via_tmdb` (wiremock für TMDB), `no_tmdb_key_means_no_imdb_mapping`, `episode_url`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Commit** `feat(tivio): Xtream-VOD-Anbieter und TMDB-Zuordnung`

### Task 9: Add-on-Endpunkte

**Files:**
- Create: `src/addon.rs`, `src/redact.rs`, `tests/addon.rs`

**Interfaces:**
- Consumes: `hash_addon_key`, `assignments_for_profile`, Anbieter aus Task 6–8, `label`.
- Produces: `GET /addon/{key}/manifest.json` → `{"id":"org.tivio.sources","version":<crate-Version>,"name":"Tivio","description":"…","resources":["stream"],"types":["movie","series"],"idPrefixes":["tt","tmdb:"],"catalogs":[]}`. Unbekannter Schlüssel → trotzdem 200 mit Manifest (keine Auskunft über Gültigkeit).
- Produces: `GET /addon/{key}/stream/{type}/{id}.json` → `{"streams":[{"name":"Tivio","title":<label>,"url":…,"behaviorHints":{"notWebReady":true,"bingeGroup":"tivio-<source_id>","filename":…,"videoSize":…}}]}`. ID-Parsing: `tt123`, `tt123:1:2`, `tmdb:603`, `tmdb:1399:1:2`; sonst leere Liste.
- Ablauf: Schlüssel → Profil; Profil existiert nicht, Konto gesperrt (`auth.users.banned_until > now()` oder `accounts_meta.disabled_at`) → `{"streams":[]}`. Alle Zuweisungen parallel (`futures::join_all`), je `tokio::time::timeout(3s)`; Fehler/Timeout einer Quelle → still ausgelassen, `tracing::warn!` mit Quellen-ID, nie mit URL. Sortierung: `profile_sources.sort_order`, dann Höhe absteigend.
- Produces: `redact::redact_url(&str) -> String` ersetzt Werte von `api_key`, `X-Plex-Token`, `token`, `password` sowie bei `/movie/|/series/|/live/`-Pfaden die zwei Segmente danach durch `***`.
- Antwort-Header: `Cache-Control: no-store`, CORS `*` (Stremio-Konvention).

- [ ] **Step 1: Tests**
  - `unknown_key_empty_streams` und `deleted_profile_empty_streams` (Review Focus 1); `banned_account_empty_streams`.
  - `slow_source_does_not_block` (Review Focus 2): Quelle A antwortet nach 10 s, Quelle B sofort → Antwort < 3,6 s, enthält nur B.
  - `streams_sorted_by_assignment_then_quality`.
  - `other_profile_credentials_never_returned`: zwei Profile mit unterschiedlichen Plex-Tokens auf derselben Quelle → Antwort von Profil 2 enthält nur Token 2.
  - `redact_examples`: `redact_url("https://x/Videos/1/stream?static=true&api_key=abc")` enthält kein `abc`; `redact_url("http://p/movie/u/pw/5.mkv") == "http://p/movie/***/***/5.mkv"`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Commit** `feat(tivio): Stremio-Add-on-Endpunkte`

### Task 10: Oberflächen-Grundlage und Anmeldung

**Files:**
- Create: `tailwind.css`, `assets/*`, `templates/base.html`, `templates/login.html`, `src/web/mod.rs`, `src/web/layout.rs`, `src/web/login.rs`, `src/i18n/*`, `tests/web_login.rs`
- Modify: `services/tivio/Cargo.toml` (build.rs ruft Tailwind-Standalone-CLI auf, wenn vorhanden; sonst nutzt der Debug-Build eine eingecheckte `assets/app.css`)

**Interfaces:**
- Produces: `layout::page(title, actor:Option<&Actor>, body) -> Html` — schwebende dunkle Navigationspille oben mittig mit Tivio-Schriftzug, Einträgen „Übersicht“, „Profile“, „Quellen“, „Angebote“, für Admins „Verwaltung“, rechts Abmelden und Hell/Dunkel-Umschalter (Zustand in `localStorage`, Standard = System).
- Design-Tokens in `tailwind.css` (`@theme`): Hintergrund hell `#FAFAFB` / dunkel `#0B0B0D`, Text `#0A0A0A` / `#F5F5F7`, gedämpft `#6B6B73`, Feld `#F2F2F4` mit Rand `#E4E4E7`, Radius Felder `0.75rem`, Buttons Pille `9999px` schwarz/weiß invertiert im Dunkelmodus. Schrift: frei lizenzierte Sans (Inter oder vergleichbar), außer die Lizenzprüfung erlaubt JetBrains Sans.
- Produces: `GET/POST /manage/anmelden` (Überschrift „Willkommen zurück.“, E-Mail, Passwort, Knopf „Anmelden“; kein Registrierungslink; Rate-Limit aus Task 3; Fehlermeldung generisch „E-Mail oder Passwort falsch.“), `POST /manage/abmelden`.
- Statische Dateien unter `/manage/static/…` mit Cache-Busting über Crate-Version.

- [ ] **Step 1: Tests**: `login_page_has_no_signup_link` (kein `registr`, kein `Konto erstellen`), `wrong_password_generic_message`, `successful_login_sets_cookie_and_redirects_to_overview`, `nav_shows_admin_only_for_admins`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Sichtprüfung:** Dienst lokal gegen die Wegwerf-DB starten (für die Login-Seite genügt eine beliebige `GOTRUE_URL`), Login-Seite hell und dunkel bei 1440 px und 390 px Breite screenshotten und neben den Screenshot des Nuvio-Dashboards (`.playwright-mcp/dash-login.png` im Unraid-Ordner) legen; Abweichungen im Stil beheben.
- [ ] **Step 6: Commit** `feat(tivio): Oberflächen-Grundlage und Anmeldung`

### Task 11: Übersicht und Profile

**Files:**
- Create: `templates/overview.html`, `templates/profiles.html`, `src/web/profiles.rs`, `tests/web_profiles.rs`

**Interfaces:**
- Produces: `GET /manage` (Übersicht: Profile des Kontos als Karten mit Namen, Avatarfarbe, zugewiesenen Quellen; Kasten „Offene Angebote“ mit Anzahl), `GET /manage/profile`, `POST /manage/profile` (anlegen, nächster freier Index 1–6), `POST /manage/profile/{index}` (Name, Avatarfarbe), `POST /manage/profile/{index}/pin-zuruecksetzen`, `POST /manage/profile/{index}/loeschen` (ruft `public.delete_profile_scoped_data` und löscht das Profil; Profil 1 nicht löschbar).
- Admin-Variante: dieselben Routen mit Präfix `/manage/konten/{user_id}/…` (Task 14 nutzt sie).

- [ ] **Step 1: Tests**: `seventh_profile_rejected`, `profile_1_cannot_be_deleted`, `delete_profile_removes_tivio_assignments`, `foreign_account_profile_route_404_for_non_admin`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Commit** `feat(tivio): Übersicht und Profilverwaltung`

### Task 12: Quellen-Seiten

**Files:**
- Create: `templates/sources*.html`, `src/web/sources.rs`, `tests/web_sources.rs`

**Interfaces:**
- Consumes: Task 4–8 (`create_source`, `assign`, `jellyfin::list_users`, `jellyfin::user_token`, `plex::is_owner_token`), Task 5 (`sync_profile_addon` wird über Task-4-Funktionen ausgelöst).
- Produces:
  - `GET /manage/quellen` — eigene Quellen und angenommene Angebote (letztere nur Name, Typ, Eigentümer-Anzeigename).
  - `GET/POST /manage/quellen/neu` — Typ wählen (Jellyfin, Plex, Xtream; M3U erst in Phase 2, nicht auswählbar, POST mit `m3u` → 400), Name, öffentliche + optionale interne Adresse; je Typ: Jellyfin Admin-API-Schlüssel, Plex nichts (Tokens pro Profil), Xtream Benutzer/Passwort.
  - `POST /manage/quellen/{id}/test` (htmx) — Verbindungstest über `internal_url`, Ergebnis „Verbunden“ / Fehlertext ohne Geheimnisse.
  - `GET/POST /manage/quellen/{id}` — bearbeiten; Geheimnis-Felder nie vorbefüllt („unverändert lassen“).
  - `POST /manage/quellen/{id}/profile/{index}` — Zuweisung an eigenes Profil; bei Jellyfin Auswahl des Jellyfin-Benutzers + einmalige Passworteingabe → `user_token`; bei Plex Token-Feld mit Warnung, wenn `is_owner_token`.
  - `POST /manage/quellen/{id}/loeschen`.
  - Angenommene Quellen: nur `…/profile/{index}` (zuweisen/entfernen) erlaubt; Bearbeiten-Routen → 404.
- Jede Änderung schreibt `audit`.

- [ ] **Step 1: Tests**
  - `edit_page_never_prefills_secrets`.
  - `forged_source_id_returns_404` (Review Focus 4): Konto B postet auf `/manage/quellen/{id_von_A}` → 404, Antwortkörper enthält weder URL noch Geheimnis von A.
  - `accepted_source_edit_404_assign_ok`.
  - `plex_owner_token_warning_shown`.
  - `connection_test_reports_without_secrets`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Commit** `feat(tivio): Quellen anlegen, testen, zuweisen`

### Task 13: Angebote

**Files:**
- Create: `templates/offers.html`, `src/web/offers.rs`, `tests/web_offers.rs`

**Interfaces:**
- Produces:
  - Auf der Quellenseite (Eigentümer): `POST /manage/quellen/{id}/anbieten` mit Zielkonto (Auswahl aus Anzeigenamen aller nicht gesperrten Konten außer dem eigenen) und Angebots-Zugang (Jellyfin: Benutzer + Passwort → Token; Plex: Token; Xtream: optional eigener Zugang, sonst quellenweit) — ohne Zugang kein Absenden. `POST /manage/quellen/{id}/angebote/{to_user}/zurueckziehen`.
  - Empfänger: `GET /manage/angebote` (offen/angenommen), `POST /manage/angebote/{source_id}/annehmen` (mit Profilauswahl), `…/ablehnen`.
- Empfänger sieht: Quellenname, Typ, Anzeigename des Eigentümers — nie Adresse oder Zugang.

- [ ] **Step 1: Tests**: `offer_requires_credential`, `recipient_page_shows_no_url_or_secret`, `accept_assigns_selected_profiles_and_creates_addon_rows`, `revoke_removes_from_recipient_overview`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Commit** `feat(tivio): Angebote zwischen Konten`

### Task 14: Super-Admin und Einladungen

**Files:**
- Create: `templates/admin*.html`, `templates/invite.html`, `src/web/admin.rs`, `src/web/invite.rs`, `tests/web_admin.rs`

**Interfaces:**
- Consumes: `GoTrue::admin_*`, `verify_recovery`, `set_password`; Profilrouten mit Präfix aus Task 11.
- Produces (nur `is_admin`, sonst 404):
  - `GET /manage/verwaltung` — Kontenliste (Anzeigename, E-Mail, Profile, Quellen, gesperrt?).
  - `POST /manage/verwaltung/konten` — E-Mail + Anzeigename → `admin_create_user` (E-Mail bestätigt, Zufallspasswort), `accounts_meta` anlegen, `admin_generate_recovery` → zeigt einmalig den Link `{public_url}/manage/einladung?token={hashed_token}` zum Kopieren.
  - `POST /manage/verwaltung/konten/{id}/reset-link`, `…/sperren`, `…/entsperren` (`admin_ban` + `accounts_meta.disabled_at`), `…/loeschen` (eigenes Konto nicht löschbar, letzter Admin nicht löschbar).
  - `GET /manage/verwaltung/quellen` (alle Quellen, ohne Geheimnisse), `GET /manage/verwaltung/protokoll` (Audit-Log, neueste zuerst, 200 je Seite).
  - `POST /manage/verwaltung/admins/{id}` / `…/entziehen`.
- Produces (öffentlich): `GET/POST /manage/einladung?token=…` — „Passwort festlegen“; `verify_recovery` → `set_password` → angemeldet weiter zu `/manage`. Ungültiger/abgelaufener Token → freundliche Meldung, kein 500.

- [ ] **Step 1: Tests**: `non_admin_gets_404_on_admin_routes`, `create_account_returns_invite_link_once`, `ban_makes_addon_return_empty` (über Task 9), `cannot_delete_last_admin`, `invite_with_bad_token_friendly_error`.
- [ ] **Step 2:** FAIL. **Step 3:** Implementieren. **Step 4:** PASS.
- [ ] **Step 5: Commit** `feat(tivio): Super-Admin und Einladungen`

### Task 14a: Nuvio-Schnittstelle als Nutzer, Add-ons und Plugins

Spec 7.9. Grundlage für alle Nuvio-Datenbereiche.

**Files:**
- Create: `src/nuvio.rs` (Client), `src/web/addons.rs`, `src/web/plugins.rs`, `templates/addons.html`, `templates/plugins.html`, `tests/web_addons.rs`
- Modify: `src/config.rs` (`KONG_URL`, Standard `http://kong:8000`), `src/web/mod.rs`, `src/web/layout.rs` (Seitenleiste: Gruppe SYNC-DATEN)

**Interfaces:**
- Produces: `NuvioClient { kong_url, anon_key }` mit `rpc<T: DeserializeOwned>(&self, access_token: &str, name: &str, args: serde_json::Value) -> Result<T, NuvioError>` (POST `{kong}/rest/v1/rpc/{name}`, Header `apikey: anon`, `Authorization: Bearer <user access token>`), `function(&self, access_token, name, body)` für Edge-Functions (`/functions/v1/{name}`). Access-Token aus der Sitzung (`CurrentUser`/Session liefert es). Fehler ohne Token/Body im Text.
- Welche RPCs und Argumente das Nuvio-Dashboard nutzt, ermittelt der Implementierer aus den Migrationen (`database/migrations/*.sql`: `sync_pull_addons`/`sync_push_addons`, `sync_pull_plugins`/`sync_push_plugins` usw.) und den öffentlich ausgelieferten JS-Bündeln des Dashboards (`https://uni-tivio.duckdns.org/_next/static/...`, nur lesen).
- Seitenleiste erhält Gruppe „SYNC-DATEN“: Plugins, Add-ons, Fortschritt, Bibliothek, Sammlungen, Gesehen; Gruppe „SYSTEM“: TV-Einstellungen, Mobile-Einstellungen; Gruppe „KONTO“: Geräte, Erweitert (Reihenfolge wie im Nuvio-Dashboard).
- Profilauswahl oben auf jeder Sync-Seite (Profil 1–6 des eigenen Kontos).
- `GET/POST /manage/addons?profil=N`: Liste (Name aus Manifest, URL), hinzufügen (URL, Manifest wird serverseitig mit Zeitlimit geladen und geprüft, nur `https://` oder `http://` LAN), bearbeiten, löschen, alle löschen, hoch/runter. Schreiben = vollständige Liste über `sync_push_addons`; die verwaltete Tivio-Zeile wird angezeigt („von Tivio verwaltet“), ist nicht lösch-/editierbar.
- `GET/POST /manage/plugins?profil=N`: entsprechend für Plugins.

- [ ] Tests (wiremock für Kong/PostgREST): Liste rendert; Hinzufügen ruft `sync_push_addons` mit der erweiterten Liste und dem Nutzer-Token; Tivio-Zeile ohne Löschknopf; Reihenfolge; Manifest-Fehler → Meldung ohne Absturz; fremdes Profil-Index außerhalb 1..6 → 400.
- [ ] Implementieren, Tests grün, Commit `feat(tivio): Add-ons und Plugins im Dashboard`

### Task 14b: Fortschritt, Bibliothek, Gesehen, Übersicht-Zähler

**Files:** `src/web/sync_data.rs`, `templates/progress.html`, `templates/library.html`, `templates/watched.html`, `tests/web_sync_data.rs`; Modify `templates/overview.html`

**Interfaces:**
- Seiten `/manage/fortschritt`, `/manage/bibliothek`, `/manage/gesehen` (je `?profil=N`, seitenweise wie Nuvio): Liste, „Abgeschlossene ausblenden“ (Fortschritt), hinzufügen (Formular mit Typ, ID, Staffel/Folge, Position/Dauer wo nötig), löschen, alle löschen — ausschließlich über die vorhandenen RPCs (`sync_pull_watch_progress`, `sync_push_watch_progress`, `sync_delete_watch_progress`, `sync_pull_library`, `sync_push_library_items`, `sync_delete_library_items`, `sync_pull_watched_items`, `sync_push_watched_items`, `sync_delete_watched_items` …; exakte Signaturen aus den Migrationen).
- Übersicht: Zählerkarten wie Nuvio (Plugins, Add-ons, Fortschritt, Bibliothek, Sammlungen, Gesehen) über `get_sync_overview` (oder gleichwertige RPC), letzte Synchronisation.

- [ ] Tests je Seite (Liste, Hinzufügen, Löschen, Alle löschen → richtige RPC mit Nutzer-Token), Zähler in der Übersicht.
- [ ] Commit `feat(tivio): Fortschritt, Bibliothek und Gesehen im Dashboard`

### Task 14c: Sammlungen

**Files:** `src/web/collections.rs`, `templates/collections*.html`, `tests/web_collections.rs`

**Interfaces:**
- `/manage/sammlungen?profil=N`: Liste (Sammlungen, Ordner, Quellen-Zähler, „Aktualisiert“), anlegen aus Vorlage (TMDB, Trakt, Add-on, leer), bearbeiten (Titel, Ordner, Quellen: Add-on-Katalog / TMDB-Feed / öffentliche Trakt-Liste, Artwork-URL), löschen, alle löschen, Export (JSON-Download), Import (JSON-Upload, Größenlimit 1 MB, Schema-Prüfung). Lesen/Schreiben über `sync_pull_collections`/`sync_push_collections`; das JSON-Format der Sammlungen wird aus dem Nuvio-Client-Code (NuvioTV/NuvioMobile, GPL, öffentlich) bzw. dem Dashboard-Bündel übernommen und in `src/collections_model.rs` als serde-Typen abgebildet (unbekannte Felder bleiben beim Speichern erhalten).

- [ ] Tests: Roundtrip Export→Import ändert nichts; unbekannte Felder bleiben erhalten; Import mit kaputtem JSON → Meldung; Speichern ruft `sync_push_collections`.
- [ ] Commit `feat(tivio): Sammlungen im Dashboard`

### Task 14d: TV- und Mobile-Einstellungen

**Files:** `src/settings_schema/` (Definitionen), `src/web/settings.rs`, `templates/settings.html`, `tests/web_settings.rs`

**Interfaces:**
- Einstellungs-Editor pro Profil für TV (`/manage/tv-einstellungen`) und Mobil (`/manage/mobil-einstellungen`): Kategorien-Reiter wie Nuvio (TV: Darstellung, Erlebnis, Layout, Wiedergabe, Integrationen, Erweitert; Mobil: Layout, Wiedergabe, Streams, Inhalte & Entdecken, Integrationen, Trakt, Benachrichtigungen), Suche, Neu laden / Verwerfen / Speichern, „Aktualisiert“.
- Datenquelle: `sync_pull_profile_settings_blob` / `sync_push_profile_settings_blob_guarded` (Signaturen aus den Migrationen). Das Blob wird als JSON gelesen; **nur bekannte Schlüssel werden im Formular gezeigt, alle anderen bleiben beim Speichern unverändert erhalten**; gespeichert wird mit Konfliktschutz (guarded, mit dem gelesenen Stand), Konflikt → Meldung „Inzwischen geändert, bitte neu laden“.
- Die Definitionen (Schlüssel, Typ, Optionen, Standardwert, deutsche Bezeichnung, Kategorie) liegen als Daten in `src/settings_schema/{tv,mobile}.json`, abgeleitet aus dem Client-Code (NuvioTV, NuvioMobile; GPL, öffentlich) bzw. dem Dashboard-Bündel. Feldtypen: Schalter, Auswahl (Kacheln wie Nuvio), Zahl mit Grenzen, Text.

- [ ] Tests: unbekannte Schlüssel bleiben erhalten; Speichern sendet nur geänderte Werte im Gesamt-Blob; Konflikt wird angezeigt; Suche filtert Felder; Werte außerhalb der Grenzen → Fehlermeldung.
- [ ] Commit `feat(tivio): TV- und Mobile-Einstellungen im Dashboard`

### Task 14e: Geräte, Erweitert, Passwort

**Files:** `src/web/devices.rs`, `src/web/account.rs`, `templates/devices.html`, `templates/advanced.html`, `tests/web_account.rs`

**Interfaces:**
- `/manage/geraete`: angemeldete Geräte/Browser wie Nuvio („Dieses Gerät“, zuletzt aktiv, angemeldet seit, App/Version/System), „Abmelden“ je Gerät, „Alle anderen Geräte abmelden“ — über `list_my_sessions` / `revoke_my_session` (bzw. was das Dashboard nutzt); Hinweis wie Nuvio, dass ein Gerät bis zum Ablauf seines kurzlebigen Tokens aktiv bleiben kann.
- `/manage/erweitert`: Gefahrenzone „Konto endgültig löschen“ mit Bestätigung (E-Mail eintippen) → Edge-Function `delete-account` als Nutzer; der letzte Super-Admin kann sein Konto hier nicht löschen.
- `/manage/konto/passwort`: aktuelles + neues Passwort (zweimal), Mindestlänge 10; Prüfung des aktuellen Passworts per GoTrue-Login, Änderung per `set_password`; danach bleibt die Sitzung gültig.

- [ ] Tests: Geräte-Liste und Abmelden rufen die richtigen RPCs; Konto löschen verlangt korrekte E-Mail; letzter Admin blockiert; Passwortwechsel mit falschem aktuellem Passwort → Fehler, kein `set_password`-Aufruf.
- [ ] Commit `feat(tivio): Geräte, Konto löschen und Passwort ändern`

### Task 15: Einbau in den Stack, Image, Doku

**Files:**
- Create: `services/tivio/Dockerfile`, `.github/workflows/publish-tivio.yml`, `docs/tivio.md`
- Modify: `compose.yml`, `volumes/proxy/caddy/Caddyfile`, `nuvio`, `scripts/generate-secrets.sh`, `.env.example`, `tests/smoke-workflows.sh` (oder neues `tests/smoke-tivio.sh`)

**Interfaces:**
- Dockerfile: mehrstufig, Build mit `rust:1-bookworm` + Tailwind-Standalone-CLI, Laufzeit `gcr.io/distroless/cc-debian12:nonroot`; `HEALTHCHECK` über `tivio healthcheck` (Unterbefehl, ruft `/manage/healthz`).
- `compose.yml`: Dienst `tivio` (Image `${TIVIO_IMAGE:-ghcr.io/arrgh106/tivio:latest}`, `depends_on: db healthy, auth healthy`, Umgebung `DATABASE_URL=postgres://tivio_app:${TIVIO_DB_PASSWORD}@db:5432/${POSTGRES_DB}`, `JWT_SECRET`, `GOTRUE_URL=http://auth:9999`, `ANON_KEY`, `SERVICE_ROLE_KEY`, `TIVIO_SECRET_KEY`, `TIVIO_PUBLIC_URL=${SUPABASE_PUBLIC_URL}`, `TMDB_API_KEY`, `TIVIO_BOOTSTRAP_ADMIN_EMAIL`), Logging wie die anderen Dienste, kein veröffentlichter Port.
- Caddyfile: vor `handle @backend` ein `@tivio path /manage /manage/* /addon/*` → `reverse_proxy tivio:8080`. Spec 7.9: der bisherige Fallback `handle { reverse_proxy account-dashboard:8080 }` wird zu einer Weiterleitung `/` → `/manage` (303) und `reverse_proxy tivio:8080` für alles Übrige; der Dienst `account-dashboard` wird aus `compose.yml` entfernt (inkl. `depends_on`/Healthchecks, die auf ihn zeigen, und `nuvio`-Skriptprüfungen wie `check_services`/`doctor`). `SITE_URL`/`ADDITIONAL_REDIRECT_URLS` so setzen, dass GoTrue-Recovery-Links auf `{public}/manage/einladung` führen; `KONG_URL=http://kong:8000` für den tivio-Dienst.
- `nuvio`: neue Funktion `ensure_tivio_secrets` (setzt `TIVIO_SECRET_KEY` = 64 Hex, `TIVIO_DB_PASSWORD` = 48 Hex nur, wenn fehlend), aufgerufen in `up` vor `docker compose up`; in `configure_instance` `ALTER ROLE tivio_app PASSWORD …`; `check_services` prüft `/manage/healthz`; `create_backup` nimmt `--schema=tivio` mit auf.
- `generate-secrets.sh`: dieselben zwei Variablen für Neuinstallationen. `.env.example`: neue Variablen mit Kommentar; `TMDB_API_KEY=` und `TIVIO_BOOTSTRAP_ADMIN_EMAIL=` leer.
- `publish-tivio.yml`: baut bei Push auf `main` (Pfad `services/tivio/**`) für `linux/amd64,linux/arm64` nach `ghcr.io/arrgh106/tivio`.
- `docs/tivio.md`: Zweck, Einrichtung (erster Admin), Rollen, Quellen, Angebote, Datenschutzhinweis zum direkten Abspielen (Spec 7.2 Grenze).

- [ ] **Step 1: Smoke-Test schreiben** (`tests/smoke-tivio.sh`, im Stil der vorhandenen Smoke-Tests, lokaler Modus): nach `./nuvio up` liefern `http://localhost:8000`… bzw. Gateway `/manage/anmelden` 200, `/addon/x/manifest.json` 200 mit `"name":"Tivio"`, `./nuvio doctor` meldet „OK  Tivio“, `./nuvio backup` erzeugt einen Dump, der `tivio.sources` enthält (`pg_restore -l | grep "tivio"`).
- [ ] **Step 2:** Smoke-Test → FAIL.
- [ ] **Step 3:** Implementieren.
- [ ] **Step 4:** `docker build -t tivio:dev services/tivio`, dann `TIVIO_IMAGE=tivio:dev bash tests/smoke-tivio.sh` → PASS; RAM des Containers im Leerlauf mit `docker stats --no-stream` < 50 MB.
- [ ] **Step 5: Commit** `feat: tivio-Dienst in Stack, Image und Doku eingebunden`

### Task 16: Inbetriebnahme auf dem Unraid-Server (nach Freigabe durch den Nutzer)

Kein Code. Jeder Neustart wird dem Nutzer unmittelbar vorher angekündigt.

- [ ] **Step 1:** Branch auf GitHub pushen, Image bauen lassen (oder lokal bauen und per `docker save | ssh … docker load` übertragen).
- [ ] **Step 2:** Auf dem Server `cd /mnt/cache/appdata/tivio && git fetch && git checkout <branch>`; `.env` um `TIVIO_BOOTSTRAP_ADMIN_EMAIL` (Konto des Nutzers) und `TMDB_API_KEY` ergänzen.
- [ ] **Step 3 (ankündigen):** `./nuvio backup`, dann `./nuvio up` → Migrationen 12/13, neuer Container `tivio`.
- [ ] **Step 4:** `./nuvio doctor` grün; `https://uni-tivio.duckdns.org/manage` im Browser: Anmeldung, Jellyfin-Quelle `http://192.168.3.28:8096` (intern) / `https://uni-jelly.duckdns.org` (öffentlich) anlegen, einem Profil mit einem Jellyfin-Benutzer zuweisen.
- [ ] **Step 5:** In einer Nuvio-App mit diesem Profil einen Film öffnen, der in Jellyfin liegt → Stream „Jellyfin · …“ erscheint und spielt. Danach in der App das Add-on-Sync auslösen und prüfen, dass das Tivio-Add-on erhalten bleibt.

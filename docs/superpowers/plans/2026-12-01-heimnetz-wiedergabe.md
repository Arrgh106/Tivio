# Heimnetz-Wiedergabe Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Root markiert Konten als „Heimnetz“ und gibt Root-Quellen eine optionale Heimnetz-Adresse; Heimnetz-Konten spielen zu Hause darüber ab und unterwegs über die öffentliche Adresse (entschieden beim Abspielen), öffentliche Konten immer öffentlich.

**Architecture:** Neue Spalten `sources.home_url` (nur Root-Quellen) und `accounts_meta.home_network` (Konto-Einstellung von Root). Nur für Heimnetz-Konten und Quellen mit Heimnetz-Adresse ersetzt das Add-on jede Stream-URL durch einen Tivio-Abspiel-Link `/addon/{key}/play/{blob}` (verschlüsselt: Quelle, Pfad relativ zur öffentlichen Adresse, Zeitpunkt). Der Abspiel-Endpunkt bestimmt die Geräte-Adresse streng aus `X-Forwarded-For`, prüft „Heimnetz“ (private Adresse, eigene öffentliche IP aus dem DNS von `TIVIO_PUBLIC_URL`, optional `TIVIO_HOME_NETWORKS`) und leitet per 302 auf Heimnetz- oder öffentliche Basis weiter. Provider bleiben unverändert.

**Tech Stack:** Rust (axum, sqlx, askama), Postgres-Migration, AIO-Shell (Umgebungsliste), Astro-Doku EN/DE.

**Spec:** `docs/superpowers/specs/2026-11-30-heimnetz-wiedergabe-design.md`

## Global Constraints

- Heimnetz-Adresse nur für Root-Quellen (`owner_user_id IS NULL`); leer = Automatik aus, alles wie heute.
- Konto-Einstellung `home_network` (Standard `false` = öffentlich) setzt nur Root; sie gilt für alle Profile des Kontos. Öffentliche Konten bekommen nie Abspiel-Links mit Heimnetz-Weiche und nie die Heimnetz-Adresse; ihre Stream-URLs bleiben byte-gleich wie heute.
- Der Abspiel-Endpunkt prüft die Konto-Einstellung beim Abspielen (aktueller DB-Stand); nicht mehr Heimnetz → öffentliche Basis.
- Der Tivio-Server ruft die Heimnetz-Adresse nie selbst auf; `NetPolicy`/`net::check_url` bleiben unverändert.
- Im Zweifel öffentlich: keine sicher bestimmbare Geräte-Adresse → öffentliche Basis.
- Heimnetz = private Adresse (IPv4 RFC1918, IPv6 ULA `fc00::/7`) **oder** eine der eigenen öffentlichen IPs (DNS-Auflösung des Hosts von `TIVIO_PUBLIC_URL`) **oder** ein Netz aus `TIVIO_HOME_NETWORKS` (ergänzt, schränkt nicht ein).
- Kein externer Dienst zur IP-Ermittlung.
- `http://` und `https://` als Heimnetz-Adresse erlaubt.
- Abspiel-Antworten: `Cache-Control: no-store`, `Referrer-Policy: no-referrer`; keine Client-Adressen in Logs oder Protokoll.
- Bestehende Tests grün; alle neuen Texte DE und EN.

## Review Focus

1. Ein Gerät benutzt unterwegs einen Abspiel-Link, den es zu Hause bekommen hat → Weiterleitung auf die öffentliche Adresse (Test in Task 3: `play_redirect_follows_the_device_not_the_listing`).
2. Ein Angreifer setzt selbst `X-Forwarded-For: 192.168.1.5` → zählt nicht als Heimnetz (Task 2: `forged_leading_forwarded_for_is_ignored`).
3. Anfrage erreicht Tivio ohne die erwarteten Proxy-Einträge (z. B. direkt über LAN-Port bei `TIVIO_PROXY_HOPS=2`) → öffentlich, kein Fehler (Task 2: `missing_forwarded_entry_is_not_home`).
4. Eigene öffentliche IP nicht auflösbar (DNS-Ausfall) → letzte bekannte IPs bleiben; nie aufgelöst → nur private Netze und `TIVIO_HOME_NETWORKS` (Task 2: `refresh_failure_keeps_last_known_ips`).
5. Root ändert/leert die Heimnetz-Adresse, stellt das Konto auf „öffentlich“ oder entzieht die Zuweisung, während Apps alte Links halten → es gilt der Stand beim Abspielen; öffentlich → öffentliche Basis; entzogen → 404 (Task 3: `play_uses_current_home_url`, `play_after_account_set_public_goes_public`, `play_after_revoked_assignment_is_404`).
6. Ein öffentliches Konto spielt aus dem Heimnetz des Servers ab (Freund zu Besuch im WLAN) → trotzdem öffentliche URL, kein Abspiel-Link (Task 3: `public_account_never_gets_play_links`).

---

### Task 1: Heimnetz-Adresse an Root-Quellen und Konto-Einstellung „Heimnetz“ (Datenmodell + Root-Formulare)

**Files:**
- Create: `database/migrations/00000000000020_home_network.sql`
- Modify: `services/tivio/src/db.rs` (`Source`, `NewSource`/`create_source(_in)`, `UpdateSource`/`update_source(_in)`, alle `SELECT`s auf `tivio.sources`)
- Modify: `services/tivio/src/web/admin_sources.rs` (Anlegen/Bearbeiten), Templates `admin_source*.html`, `src/i18n/{de,en}.rs`
- Modify: `services/tivio/src/db/admin.rs` (Kontenliste/-detail liest `home_network`; `set_account_home_network`), Root-Kontoseite (Handler + Template, nach dem Muster „Konto sperren“)
- Test: `services/tivio/tests/web_admin.rs`, `services/tivio/tests/sources_db.rs`

**Interfaces:**
- Produces: `pub async fn set_account_home_network(pool, actor: &Actor, user_id: Uuid, on: bool) -> Result<(), DbError>` in `db/admin.rs` (nur `Actor::Root`; Upsert in `accounts_meta` wie bei `disabled_at`; Audit `account_home_network` mit `on`); Konto-Zeilen tragen `home_network: bool`; `Source.home_url: Option<String>`; `NewSource.home_url: Option<String>`; `UpdateSource.home_url: Option<String>`; `pub fn parse_home_url(raw: &str) -> Result<Option<Url>, HomeUrlError>` in `services/tivio/src/web/sources.rs` (leer → `Ok(None)`).

- [ ] **Step 1: Failing tests**
  - `sources_db.rs::home_url_only_on_root_sources`: Insert einer Nutzer-Quelle mit `home_url` → DB-Fehler (CHECK); Root-Quelle mit `home_url = 'http://192.168.3.28:8096'` → ok, `Source.home_url == Some(..)`.
  - `web_admin.rs::root_sets_and_clears_home_url`: Root legt Jellyfin mit `home_url=http://192.168.3.28:8096` an → gespeichert; Bearbeiten mit leerem Feld → `None`; Audit-Eintrag enthält `home_url_changed: true` und **keine** Adresse.
  - `web_admin.rs::home_url_is_validated`: `ftp://x`, `http://`, `http://user:pw@host`, `javascript:…` → 422 mit Meldung; `https://jelly.lan/base` → ok.
  - `web_admin.rs::home_url_suggested_from_private_internal_url`: Bearbeiten-Formular einer Root-Quelle ohne `home_url` mit `internal_url=http://192.168.3.28:8096` → Feld `home_url` hat `placeholder="http://192.168.3.28:8096"` und leeren `value`; bei `internal_url=http://jellyfin:8096` → kein solcher Platzhalter.
  - `web_sources.rs::user_form_has_no_home_url_field`: Nutzer-Quellenformular enthält kein Feld `home_url`; gepostetes `home_url` wird ignoriert.
  - `web_admin.rs::root_marks_account_as_home_network`: neues Konto → öffentlich; Root schaltet auf „Heimnetz“ → `home_network == true`, Kontenliste zeigt Kennzeichen „Heimnetz“; zurück → `false`; Audit-Einträge vorhanden. Konto ohne `accounts_meta`-Zeile → gilt als öffentlich und lässt sich umschalten.
  - `web_admin.rs::only_root_sets_home_network`: Nutzer-Sitzung postet an den Endpunkt → 404; ohne CSRF-Token → abgelehnt.
- [ ] **Step 2:** `cargo test --locked -p tivio --test web_admin --test sources_db --test web_sources` → FAIL.
- [ ] **Step 3: Migration** `00000000000020_home_network.sql`: `ALTER TABLE tivio.accounts_meta ADD COLUMN IF NOT EXISTS home_network boolean NOT NULL DEFAULT false;` und `ALTER TABLE tivio.sources ADD COLUMN IF NOT EXISTS home_url text;` plus `CHECK (home_url IS NULL OR owner_user_id IS NULL)` und `CHECK (home_url IS NULL OR length(home_url) <= 2048)` (Constraints idempotent über `DO`-Block wie in Migration 19). Ältere Images lesen die Spalte nicht (explizite Spaltenlisten) – im Bericht bestätigen.
- [ ] **Step 4: Code** – Feld durch `db.rs` reichen; `parse_home_url`: nur `http`/`https`, Host Pflicht, keine Zugangsdaten, kein Fragment; Pfad erlaubt; abschließender `/` normalisiert. Formularfeld „Adresse im Heimnetz (für Geräte, optional)“ / „Home network address (for devices, optional)“, Hilfetext: „Geräte im Heimnetz spielen über diese Adresse ab, alle anderen über die öffentliche. Tivio selbst ruft sie nie auf. Leer: immer öffentlich.“ Platzhalter = interne Adresse, wenn deren Host eine private IP ist. Audit: `home_url_changed`. Root-Kontoseite: Schalter „Heimnetz-Konto (eigener Haushalt)“ / „Home network account (own household)“, Hilfetext: „Geräte dieses Kontos spielen zu Hause über die Heimnetz-Adressen der Quellen ab, unterwegs über die öffentlichen. Aus: immer öffentlich.“ / „Devices of this account play via the sources' home network addresses at home and via the public ones elsewhere. Off: always public.“
- [ ] **Step 5:** Tests aus Step 2 → PASS; `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`.
- [ ] **Step 6: Commit** `feat(tivio): Heimnetz-Adresse für Root-Quellen und Heimnetz-Konten`.

### Task 2: Heimnetz-Erkennung

**Files:**
- Create: `services/tivio/src/home.rs`
- Modify: `services/tivio/src/session.rs` (strenge Geräte-Adresse), `src/config.rs` (`TIVIO_HOME_NETWORKS`), `src/lib.rs` (`AppState.home`), `src/main.rs` (Auffrischung starten)
- Modify: `aio/defaults.env`, AIO-Service-Skript der Tivio-Umgebung, `tests/unit-aio-env.expected`, `unraid/tivio-aio.xml` (optionales Feld, `Display="advanced"`)
- Test: Unit-Tests in `home.rs`, `session.rs`, `config.rs`

**Interfaces:**
- Produces:
  - `pub fn device_ip(headers: &HeaderMap, peer: SocketAddr, hops: u8) -> Option<IpAddr>` in `session.rs`: wie `client_ip`, aber `None`, wenn der Peer intern ist, `hops > 0` und der Eintrag an Position `hops-1` von rechts fehlt oder ungültig ist; `hops == 0` → `Some(peer)`.
  - `pub struct HomeNet` in `home.rs` mit `pub fn new(extra: Vec<ipnet::IpNet>) -> HomeNet`, `pub fn is_home(&self, ip: Option<IpAddr>) -> bool`, `pub fn set_own_ips(&self, ips: Vec<IpAddr>)`, `pub fn own_ips_known(&self) -> bool`, `pub fn spawn_refresh(self: Arc<Self>, host: String, every: Duration)`.
  - `Config.home_networks: Vec<ipnet::IpNet>` (leer, wenn nicht gesetzt); `AppState.home: Arc<HomeNet>`.

- [ ] **Step 1: Failing tests**
  - `session::tests::forged_leading_forwarded_for_is_ignored`: hops=2, Peer `172.17.0.5`, XFF `192.168.1.5, 84.1.2.3, 172.17.0.1` → `Some(84.1.2.3)`.
  - `session::tests::missing_forwarded_entry_is_not_home`: hops=2, Peer intern, XFF `172.17.0.1` (ein Eintrag) → `None`; ohne XFF → `None`; Peer extern `8.8.8.8` → `Some(8.8.8.8)`.
  - `home::tests::private_and_ula_are_home`: `192.168.1.5`, `10.0.0.1`, `172.16.3.4`, `fd00::1` → true; `100.64.0.1`, `8.8.8.8`, `2001:db8::1`, `127.0.0.1`, `None` → false.
  - `home::tests::own_public_ip_is_home`: nach `set_own_ips(vec![84.158.78.217])` → `is_home(Some(84.158.78.217))` true, `84.158.78.218` false.
  - `home::tests::extra_networks_add`: `TIVIO_HOME_NETWORKS=2a02:8070::/32` → `2a02:8070::5` true; private bleibt true.
  - `home::tests::refresh_failure_keeps_last_known_ips`: Auflöser-Funktion als Parameter (`refresh_once(resolve: impl Fn(&str) -> io::Result<Vec<IpAddr>>)`): erst Erfolg, dann Fehler → eigene IPs unverändert.
  - `config::tests::home_networks_parse`: `"192.168.0.0/16, fd00::/8"` → 2 Netze; `"kaputt"` → Fehler mit Variablenname in der Meldung.
- [ ] **Step 2:** `cargo test --locked -p tivio --lib` → FAIL.
- [ ] **Step 3: Implementieren.** `ipnet` als Abhängigkeit (falls nicht vorhanden). Auflösung über `tokio::net::lookup_host((host, 443))`, Intervall 300 s, erste Auflösung beim Start; Erfolg ersetzt die Liste, Fehler behält sie. `TIVIO_HOME_NETWORKS` (komma-getrennte CIDR) in Config und AIO-Umgebungsliste durchreichen; Unraid-Vorlage: optionales Feld „Home networks (optional)“, Beschreibung „Weitere Netze, die als Heimnetz gelten (CIDR, komma-getrennt), z. B. ein IPv6-Präfix“.
- [ ] **Step 4:** Tests → PASS; `sh tests/unit-aio-env.sh` → PASS; fmt/clippy.
- [ ] **Step 5: Commit** `feat(tivio): Heimnetz-Erkennung für Geräte`.

### Task 3: Abspiel-Links mit Weiterleitung

**Files:**
- Modify: `services/tivio/src/addon.rs` (Stream-Antwort, neue Route `/addon/{key}/play/{blob}`)
- Modify: `services/tivio/src/db.rs` (`Assignment` trägt `source.home_url`; der Abruf zum Add-on-Schlüssel liefert zusätzlich `home_network` des Kontos; Prüfung „Profil hat Zuweisung zur Quelle“)
- Test: `services/tivio/tests/addon.rs`

**Interfaces:**
- Consumes: `Source.home_url`, Konto-`home_network` (Task 1); `session::device_ip`, `AppState.home.is_home` (Task 2); `crypto::seal/open`.
- Produces: `fn play_link(state: &AppState, key: &str, source: &Source, candidate_url: &str) -> Option<String>` (nur aufgerufen, wenn das Konto `home_network` ist); Route `GET`/`HEAD /addon/{key}/play/{blob}`.

- [ ] **Step 1: Failing tests** (Mock-Jellyfin wie in den bestehenden `addon.rs`-Tests; Konto mit `home_network = true`, sofern nicht anders genannt; Root-Quelle mit `public_url=https://jelly.example`, `home_url=http://192.168.3.28:8096`; Anfragen mit Peer intern und `X-Forwarded-For` passend zu `TIVIO_PROXY_HOPS`):
  - `stream_urls_of_home_sources_are_play_links`: Stream-Antwort enthält `url` mit Präfix `{TIVIO_PUBLIC_URL}/addon/{key}/play/` und **nicht** `api_key=`; Quelle ohne `home_url` → URL unverändert `https://jelly.example/Videos/…`.
  - `play_redirect_follows_the_device_not_the_listing`: Liste von `192.168.1.5` holen, Link von `8.8.8.8` aufrufen → 302 `Location: https://jelly.example/Videos/…api_key=…`; denselben Link von `192.168.1.5` → `Location: http://192.168.3.28:8096/Videos/…`; von eigener öffentlicher IP (über `home.set_own_ips`) → Heimnetz.
  - `public_account_never_gets_play_links`: Konto `home_network = false`, Quelle mit `home_url`, Anfrage von `192.168.1.5` → URL unverändert `https://jelly.example/Videos/…` (byte-gleich zur Antwort ohne `home_url`); Antworttext enthält `192.168.3.28` nicht.
  - `play_after_account_set_public_goes_public`: Abspiel-Link als Heimnetz-Konto holen, Konto auf öffentlich stellen, Link von `192.168.1.5` aufrufen → öffentliche `Location`.
  - `play_without_device_ip_goes_public`: Link ohne XFF bei hops=2 → öffentliche `Location`.
  - `play_uses_current_home_url`: nach Ändern von `home_url` auf `http://10.0.0.9:8096` → neue Basis; nach Leeren → öffentlich.
  - `play_after_revoked_assignment_is_404`: Zuweisung entfernt → 404; Konto gesperrt → 404.
  - `play_link_is_bound_to_key_and_untamperable`: Blob mit anderem Add-on-Schlüssel → 404; ein Byte verändert → 404; älter als 30 Tage (Zeit über Testhaken) → 404.
  - `play_response_headers`: `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, kein Body mit Adressen.
- [ ] **Step 2:** `cargo test --locked -p tivio --test addon` → FAIL.
- [ ] **Step 3: Implementieren.**
  - Blob: `base64url(seal(secret_key, aad = "tivio-play:" + hash_addon_key(key), json{ "s": source_id, "p": Pfad+Query relativ zur öffentlichen Basis, "t": unix_seconds }))`. Nur wenn `candidate_url` mit der normalisierten öffentlichen Basis beginnt; sonst Kandidat unverändert lassen.
  - Endpunkt: Blob öffnen, Alter ≤ 30 Tage, `profile_for_key(key)`, Profil hat Zuweisung zu `s` (aktueller DB-Stand), Basis = `home_url` wenn Konto `home_network` (aktueller Stand) **und** `home_url` gesetzt **und** `state.home.is_home(device_ip(..))`, sonst `public_url`; `Location = Basis + p`; 302. Jeder Fehler → 404 ohne Details.
  - Wiederholt `device_ip == None` am Abspiel-Endpunkt → höchstens eine WARN-Zeile pro Stunde („Heimnetz-Erkennung: Geräte-Adresse nicht bestimmbar – TIVIO_PROXY_HOPS prüfen“), ohne Adressen.
- [ ] **Step 4:** Tests → PASS; gesamte `cargo test --locked` → PASS; fmt/clippy.
- [ ] **Step 5: Commit** `feat(tivio): Abspiel-Links entscheiden beim Abspielen über Heimnetz oder öffentlich`.

### Task 4: Anzeige für Root und Doku

**Files:**
- Modify: Root-Quellenseite (`admin_source.html`, `admin_sources.rs`), `i18n/{de,en}.rs`
- Modify: Doku EN/DE: `guides/administration.md`, `reference/configuration.md` (`TIVIO_HOME_NETWORKS`), neue Seite `guides/home-network.md` (+ DE), Sidebar-Eintrag; README EN/DE (ein Satz + Link)
- Test: `services/tivio/tests/web_admin.rs`

- [ ] **Step 1: Failing test** `web_admin.rs::source_page_shows_home_playback_status`: Root-Quelle mit `home_url` → Seite zeigt „Heimnetz-Wiedergabe aktiv“ und, falls `home.own_ips_known()` false, den Hinweis „Eigene öffentliche Adresse noch nicht erkannt – Geräte zu Hause über die öffentliche Adresse gelten erst danach als im Heimnetz.“; ohne `home_url` → „Heimnetz-Wiedergabe aus“. Keine IP-Adresse im HTML.
- [ ] **Step 2:** Test → FAIL; **Step 3:** umsetzen; **Step 4:** PASS, fmt/clippy, Doku-Build (`npm run build` in `docs-site`) mit gültigen Links.
- [ ] Doku-Inhalt: Heimnetz-Konten vs. öffentliche Konten (Root entscheidet; Freunde bleiben öffentlich, auch zu Besuch im WLAN); was die Automatik tut; Erkennung (privat, eigene öffentliche IP, `TIVIO_HOME_NETWORKS`); Entscheidung beim Abspielen, kein Umschalten mitten im Film; IPv6 zu Hause → ggf. Präfix in `TIVIO_HOME_NETWORKS`; Apps müssen `http://` im lokalen Netz erlauben; Verbindung zu Tivio selbst bleibt öffentlich – Heimnetz-DNS (z. B. AdGuard-Rewrite) als Ergänzung, auch für Seerr & Co.; eigene Medienserver befreundeter Haushalte über die Medienserver der Apps.
- [ ] **Step 5: Commit** `docs: Heimnetz-Wiedergabe`.

### Task 5: Server

- [ ] Nach Merge und Image-Build: Betreiber aktualisiert in Unraid („Nach Updates suchen“ → Update; Neustart vorher ankündigen), trägt bei „Jarvis Jellyfin“ `http://192.168.3.28:8096` als Heimnetz-Adresse ein und markiert die Konten des eigenen Haushalts als „Heimnetz“.
- [ ] Prüfen: Abspielen zu Hause (Apple TV) → Jellyfin-Dashboard zeigt LAN-Client-IP statt Router/NPM; Abspielen über LTE (Handy) → funktioniert über `uni-jelly.duckdns.org`; ein öffentliches Konto im Heim-WLAN → Jellyfin-Dashboard zeigt den Weg über NPM (öffentlich).

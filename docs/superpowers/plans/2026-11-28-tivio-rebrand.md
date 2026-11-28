# Tivio-Umbenennung, README und Doku-Website – Implementierungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Repo, Befehl, Container und Einstellungen heißen Tivio. Bestehende Installationen ziehen verlustfrei um. Dazu kommen ein modernes zweisprachiges README und eine Starlight-Doku-Website auf GitHub Pages.

**Architecture:** Ein POSIX-Shell-Launcher `tivio` (früher `nuvio`). Darin übersetzt eine Übernahmefunktion alte `NUVIO_*`-Einstellungen einmalig in `TIVIO_*`. Compose bekommt den Projektnamen `tivio`. Volume-Präfix und Proxy-Netz sind über `.env` einstellbar, damit Altinstallationen ihre Volumes behalten. Die Nutzerdoku zieht in eine Astro-Starlight-Site (`docs-site/`, Englisch und Deutsch), die eine GitHub Action auf Pages veröffentlicht.

**Tech Stack:**
- POSIX sh, Docker Compose v2, Caddy
- Astro Starlight (Node 22 nur in CI und lokal zum Bauen), Pagefind (in Starlight enthalten), `starlight-links-validator`
- Playwright für die Screenshots

**Spec:** `docs/superpowers/specs/2026-11-28-tivio-rebrand-design.md`

## Global Constraints

- **Unverändert bleibt alles, was die Nuvio-Apps ansprechen:**
  - Supabase-Funktionen, Tabellen und Migrationsdateien in `database/`;
  - die Pfade und Namen der Edge Functions;
  - Werte wie `NUVIO_SYNC` in `services/tivio/src/settings_schema/*.json` und `NUVIO_CLIENTS` in `devices.rs`. Das sind App-Werte, keine Einstellungen.
- **Nuvio nur beschreibend nennen** („works with the Nuvio apps“, „based on Nuvio self-host“). Kein Nuvio-Logo, kein Anschein eines offiziellen Produkts. `LICENSE` (Apache-2.0) bleibt. `NOTICE` behält die Herkunftsangabe und ergänzt Tivio.
- **Alte Namen bleiben eine Version lang gültig:**
  - `./nuvio` (Weiterleitung mit Hinweis auf stderr);
  - `NUVIO_*` in `.env` (Übernahme);
  - Alias `nuvio-gateway`;
  - Backups `nuvio-*` (Restore).
- **Bestehende Installationen behalten ihre Volumes:** `TIVIO_VOLUME_PREFIX=nuvio`. Neuinstallationen bekommen `tivio`. Es werden keine Daten kopiert.
- **Neue Standardwerte:** Projektname `tivio`, Proxy-Netz `tivio-proxy`, Gateway-Alias `tivio-gateway`, Backup-Ordner `tivio-<zeit>-<id>`.
- **Sprache:** Englisch ist Standard (`README.md`, Site unter `/`), Deutsch die Zweitsprache (`README.de.md`, Site unter `/de/`).
- **Screenshots:** ausschließlich Beispieldaten (Konto `anna@example.com`, Profile „Anna“, „Ben“, „Kinder“; Quellen „Jellyfin“, „Plex“, „IPTV“). Keine echten Adressen, Namen oder Domains.
- **Pages-URL:** `https://arrgh106.github.io/Tivio/` (Astro `site` + `base: '/Tivio'`).
- **Commits:**
  - Autor über `git -c user.name=Arrgh106 -c user.email=eckhardt.n@mailbox.org commit`.
  - Trailer:
    ```
    Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
    Claude-Session: https://claude.ai/code/session_012APdKeEKzRnFSa4Dvk85jC
    ```
  - LF-Zeilenenden.
  - Kein Push, außer in Task 8 durch den Controller.
- Die Rust-Tests müssen weiter grün sein:
  ```
  cd services/tivio && TEST_DATABASE_URL=postgres://tivio_app:test@127.0.0.1:55432/postgres cargo test
  ```

## Review Focus

1. **Bestehende `.env` mit `NUVIO_*`:** Nach `./tivio up` stehen dieselben Werte unter `TIVIO_*`, und eine Sicherung `.env.bak-<zeit>` existiert. Ein zweiter Lauf ändert nichts mehr (idempotent).
2. **Altinstallation ohne `TIVIO_VOLUME_PREFIX`:** Die Migration erkennt sie (`.env` hatte `NUVIO_*` oder es gibt Docker-Volumes `nuvio_*`), setzt `nuvio` und hängt so dieselben Volumes ein. Eine Neuinstallation bekommt `tivio`.
3. **Externer Proxy auf einer Altinstallation:** Das Netz bleibt `nuvio-proxy`, NPM erreicht weiter `nuvio-gateway` und `tivio-gateway`.
4. **`./nuvio <befehl>`:** Funktioniert identisch wie `./tivio <befehl>` (Exit-Code und Argumente durchgereicht) und gibt einen Hinweis aus.
5. **Restore eines alten Backups `nuvio-…`:** Es wird akzeptiert und geprüft (sha256) wie ein neues.

---

### Task 1: Launcher `tivio`, Übernahme alter Einstellungen

**Files:**
- Rename: `nuvio` → `tivio` (`git mv`). Create: `nuvio` (Weiterleitung).
- Modify: `.env.example`, `scripts/generate-secrets.sh`, `scripts/import-account.sh` (nur Namen und Variablen)
- Create: `tests/unit-env-migration.sh` (ohne Docker lauffähig)

**Interfaces:**
- Produces:
  - `migrate_env()` in `tivio`: eine Shell-Funktion ohne Argumente, die auf `./.env` arbeitet.
  - Variablennamen `TIVIO_PROXY_PORT`, `TIVIO_PROXY_MODE`, `TIVIO_DOMAIN`, `TIVIO_CADDY_ADDRESS`, `TIVIO_PROXY_NETWORK`, `TIVIO_CADDY_CONFIG_VERSION`, `TIVIO_GATEWAY_CONFIG_VERSION`, `TIVIO_CLOUD_URL`, `TIVIO_CLOUD_PUBLISHABLE_KEY`, `TIVIO_PUBLIC_API_KEY`, `TIVIO_SUPABASE_URL`, `TIVIO_SUPABASE_FALLBACK_URL`, `TIVIO_SUPABASE_ANON_KEY` sowie `TIVIO_VOLUME_PREFIX`. Jede bisherige `NUVIO_X` wird zu `TIVIO_X`. Task 2 nutzt genau diese Namen.

- [ ] **Step 1: Test schreiben.** `tests/unit-env-migration.sh` legt in einem Temp-Ordner eine `.env` an und ruft dann `./tivio __migrate-env` auf. Dafür ruft ein versteckter Unterbefehl nur `migrate_env` auf, für Tests. Der Test prüft:
  - `NUVIO_PROXY_MODE=external` + `NUVIO_PROXY_PORT=8088` → danach `TIVIO_PROXY_MODE=external`, `TIVIO_PROXY_PORT=8088`; keine `NUVIO_`-Zeile mehr; eine Datei `.env.bak-*` existiert.
  - Die Altinstallation (es gab `NUVIO_*`) bekommt `TIVIO_VOLUME_PREFIX=nuvio`. Ist der externe Proxy-Modus aktiv und `NUVIO_PROXY_NETWORK` nicht gesetzt, bekommt sie `TIVIO_PROXY_NETWORK=nuvio-proxy`.
  - Eine `.env` ohne `NUVIO_*`-Zeilen bleibt byte-gleich, es entsteht keine Sicherung.
  - Ein zweiter Lauf ändert nichts.
  - Stehen `NUVIO_X` und `TIVIO_X` beide in der Datei, gewinnt `TIVIO_X`; die `NUVIO_X`-Zeile wird entfernt.
  - Werte mit `=` und Leerzeichen bleiben erhalten.
  - Kommentare und die Reihenfolge der übrigen Zeilen bleiben erhalten.
- [ ] **Step 2:** Ausführen. Erwartet: FAIL (Datei `tivio` und Unterbefehl fehlen).
- [ ] **Step 3: Umsetzen.**
  - `git mv nuvio tivio`.
  - Im ganzen Skript `NUVIO_` → `TIVIO_`; Texte, Hilfe und Meldungen „Nuvio backend“ → „Tivio“.
  - `migrate_env` aufrufen in `require_env`, damit jeder Befehl sie nutzt, außer `setup` auf einer neuen `.env`.
  - Die Altinstallation zusätzlich erkennen, wenn `TIVIO_VOLUME_PREFIX` fehlt und `docker volume ls -q` ein `nuvio_storage-data` zeigt. Nur wenn Docker verfügbar ist, sonst überspringen.
  - Die Meldung auf stderr lautet: `Migrated N settings from NUVIO_* to TIVIO_* (backup: .env.bak-…)`.
  - Neue Datei `nuvio`:
    ```sh
    #!/bin/sh
    echo "./nuvio is deprecated, use ./tivio" >&2
    exec "$(dirname "$0")/tivio" "$@"
    ```
    ausführbar (`git update-index --chmod=+x`).
  - `.env.example` und die Skripte auf `TIVIO_*` umstellen. `TIVIO_VOLUME_PREFIX=tivio` kommt mit Kommentar in `.env.example`.
- [ ] **Step 4:** `sh tests/unit-env-migration.sh` → PASS. `sh -n tivio nuvio` → ok.
- [ ] **Step 5:** Commit `feat: Launcher heißt tivio, alte NUVIO_-Einstellungen werden übernommen`.

### Task 2: Compose, Caddy, Volumes, Netz, Backups

**Files:**
- Modify:
  - `compose.yml`: `name: tivio`; `NUVIO_*` → `TIVIO_*`; die benannten Volumes `db-config`, `deno-cache`, `storage-data` mit `name: ${TIVIO_VOLUME_PREFIX:-tivio}_<volume>`; Gateway-Aliase `tivio-gateway` und `nuvio-gateway`.
  - `compose.external-proxy.yml`: Netz `${TIVIO_PROXY_NETWORK:-tivio-proxy}`, beide Aliase.
  - `compose.local.yml`, `compose.production.yml`.
  - `volumes/proxy/caddy/*`, `volumes/api/*`, `volumes/pooler/*`, `volumes/functions/*`: nur wo `NUVIO_`-Variablen oder `nuvio-`-Hostnamen stehen. Die API-Pfade bleiben.
  - `tivio`: Backup-Ordner `tivio-<zeit>-<id>`; `restore` akzeptiert `nuvio-*` und `tivio-*`; die Ausgabe `print_external_proxy_instructions` nennt `tivio-gateway`.
- Test: `tests/unit-compose-names.sh` (neu, ohne laufende Container, nutzt `docker compose config`).

**Interfaces:**
- Consumes: die Variablennamen aus Task 1.
- Produces:
  - Container `tivio-<dienst>-1`.
  - Volumes `${TIVIO_VOLUME_PREFIX}_storage-data`, `_db-config`, `_deno-cache`.
  - Netz-Alias `tivio-gateway`.

- [ ] **Step 1: Test.** `tests/unit-compose-names.sh` erzeugt zwei `.env`-Varianten (aus `.env.example` + `generate-secrets.sh`) und prüft mit `docker compose config --format json` und `jq`:
  - Neu: `.name == "tivio"`, das Volume `storage-data` heißt `tivio_storage-data`, das externe Netz heißt `tivio-proxy` (mit `COMPOSE_FILE` inklusive `compose.external-proxy.yml`), der Gateway-Dienst hat die Aliase `tivio-gateway` und `nuvio-gateway`.
  - Alt (`TIVIO_VOLUME_PREFIX=nuvio`, `TIVIO_PROXY_NETWORK=nuvio-proxy`): Das Volume heißt `nuvio_storage-data`, das Netz `nuvio-proxy`.
  - Keine aufgelöste Konfiguration enthält den Text `NUVIO_` als Variablennamen. Ausnahme sind Werte wie `NUVIO_SYNC`, falls sie vorkommen, die per Allowlist erlaubt sind.
- [ ] **Step 2:** Ausführen → FAIL.
- [ ] **Step 3:** Umsetzen wie unter Files.
  - `grep -rn "NUVIO_\|nuvio-gateway\|nuvio-proxy\|name: nuvio" compose* volumes tivio` darf danach nur noch die gewollten Kompatibilitätsstellen zeigen.
  - Die Hinweise in Kommentaren nennen den Grund.
- [ ] **Step 4:** Tests ausführen:
  - `sh tests/unit-compose-names.sh` → PASS
  - `sh tests/unit-env-migration.sh` → PASS
- [ ] **Step 5:** Commit `feat: Compose-Projekt tivio, Volumes und Proxy-Netz übernehmen Altinstallationen`.

### Task 3: Tests, CI und Smoke-Skripte auf die neuen Namen

**Files:**
- Modify: `.github/workflows/validate.yml`, `.github/workflows/publish-tivio.yml`, `tests/*.sh`. Der Ordner `services/tivio/scripts` wird nur angepasst, wo er `./nuvio` aufruft.
- Modify: `tests/smoke-tivio-upgrade.sh`. Es prüft jetzt das Upgrade einer Installation, die noch mit `./nuvio` und `NUVIO_*` lief. Danach müssen Volumes und Daten dieselben sein, das Netz alt bleiben, und `./nuvio` muss weiter funktionieren. Der Wächter gegen Läufe auf echten Hosts bleibt.

- [ ] **Step 1:** Überall `./nuvio` → `./tivio`, Containernamen `nuvio-…` → `tivio-…`, Backup-Pfad `nuvio-*` → `tivio-*`.
- [ ] **Step 2:** In `validate.yml` die neuen Tests ergänzen: `sh -n tivio nuvio tests/unit-*.sh`, dann `tests/unit-env-migration.sh` und `tests/unit-compose-names.sh` im Job `static`.
- [ ] **Step 3:** Lokal ausführen, was ohne vollen Stack geht: beide `unit-*`-Tests, `sh -n` aller Skripte, `docker compose config -q`. Den ganzen Stack nicht lokal starten. Die vollen Smoke-Tests laufen in CI.
- [ ] **Step 4:** Commit `test: Smoke-Tests und CI auf tivio umgestellt`.

### Task 4: Markenbilder und Screenshots

**Files:**
- Create:
  - `.github/assets/tivio-logo-light.svg`, `.github/assets/tivio-logo-dark.svg` (aus `services/tivio/assets/tivio-wordmark.svg`; dunkle Schrift für hellen Grund und umgekehrt, Akzentpunkt wie im Original)
  - `.github/assets/tivio-icon.svg`
  - `.github/assets/screenshots/{overview,sources,source-detail,addons,admin}-{desktop,mobile}-{light,dark}.png` (nur die sinnvollen Kombinationen, höchstens 12 Bilder, je unter 400 KB, PNG optimiert)
- Create: `scripts/screenshots/` mit `seed-demo.sql`, `mock-gotrue.js`, `mock-kong.js`, `capture.mjs` und `README.md`. Das ist das wiederholbare Verfahren: Beispieldaten in die Test-DB, Tivio lokal starten, Playwright nimmt auf.

- [ ] **Step 1:** Logos und Icon als SVG anlegen. Kontrolle im Browser, hell und dunkel.
- [ ] **Step 2:** Demo-Daten nach Global Constraints, so dass die Seiten gefüllt aussehen: 3 Profile, 3 Quellen, 1 Angebot, Add-ons, ein paar Einträge in Fortschritt und Bibliothek über den Mock-Kong. Danach Tivio lokal gegen `tivio-testdb` mit den Mocks starten (siehe `services/tivio/src/config.rs`).
- [ ] **Step 3:** `capture.mjs` ausführen: Desktop 1440×900 und Handy 390×844, hell und dunkel.
- [ ] **Step 4:** Die Bilder ansehen. Sie dürfen keine echten Daten, keine Fehlerseiten und keine leeren Zustände zeigen.
- [ ] **Step 5:** Commit `docs: Tivio-Logo, Icon und Screenshots mit Beispieldaten`.

### Task 5: README (en/de), NOTICE, SECURITY, CONTRIBUTING

**Files:**
- Rewrite: `README.md` (Englisch), Create: `README.de.md` (Deutsch, inhaltsgleich)
- Modify: `NOTICE`, `SECURITY.md`. Create: `CONTRIBUTING.md`, `.github/ISSUE_TEMPLATE/{bug_report.yml,feature_request.yml,config.yml}`, `.github/pull_request_template.md`

- [ ] **Step 1:** Das README wird in dieser Reihenfolge aufgebaut:
  1. zentriertes `<picture>`-Logo (hell/dunkel, `prefers-color-scheme`);
  2. ein Einzeiler: „Self-hosted household backend for the Nuvio apps – your own Jellyfin, Plex and IPTV, managed in one place.“;
  3. Badges: CI `validate.yml`, Lizenz, Image ghcr.io/arrgh106/tivio, Docs-Link;
  4. Sprachlink zu `README.de.md`;
  5. Screenshot-Paar Desktop und Handy (`<picture>` hell/dunkel);
  6. **Features** (Konten und bis zu 6 Profile, Quellen Jellyfin/Plex/Xtream, Angebote an andere Konten, Super-Admin, Sync-Daten der Apps, kein Debrid/Torrent/Usenet);
  7. **Quick start** (`git clone`, `./tivio setup`, `./tivio up`, sechs Zeilen);
  8. **How it works**: ein Mermaid-Diagramm. Apps → Caddy → Kong/GoTrue/PostgREST/Edge Functions → Postgres; Tivio `/manage` und `/addon` → Postgres; Tivio-Add-on → Jellyfin/Plex/IPTV; Streams gehen direkt zum Medienserver;
  9. **Upgrading from Nuvio self-host** (drei Sätze, Link zur Doku);
  10. **Documentation** (Link zur Site);
  11. **Credits & license**: basiert auf NuvioMedia/self-host, Apache-2.0, nicht mit Nuvio verbunden. Kein Nuvio-Logo.
- [ ] **Step 2:** `README.de.md` als vollständige Übersetzung anlegen.
- [ ] **Step 3:** `NOTICE` um „Tivio – Copyright 2026 Arrgh106“ ergänzen, die Upstream-Zeilen behalten. In `SECURITY.md` Namen und Befehle umstellen. `CONTRIBUTING.md` enthält: Entwicklung lokal (Test-DB-Skript, `cargo test`, Tailwind-Build), Commit-Stil und Doku-Site lokal bauen. Die Issue-Formulare sind kurz, auf Englisch, mit Feldern für Version, Installationsart und Logs.
- [ ] **Step 4:** Prüfen:
  - Die Mermaid-Syntax ist gültig (z. B. `npx -y @mermaid-js/mermaid-cli -i` auf einem Auszug, oder Vorschau).
  - Alle relativen Links und Bildpfade existieren (kleines Prüfskript oder `lychee --offline`, falls vorhanden).
- [ ] **Step 5:** Commit `docs: README auf Englisch und Deutsch, NOTICE, Mitwirken`.

### Task 6: Doku-Website (Starlight), englische Inhalte

**Files:**
- Create: `docs-site/` mit `package.json`, `package-lock.json`, `astro.config.mjs`, `src/content.config.ts`, `src/content/docs/**`, `src/styles/tivio.css`, `public/favicon.svg`. Verwendet werden die aktuellen stabilen Versionen von `astro`, `@astrojs/starlight` und `starlight-links-validator`, exakt gepinnt.
- Modify: `.gitignore` (`docs-site/node_modules`, `docs-site/dist`, `docs-site/.astro`)

Konfiguration:
- `site: 'https://arrgh106.github.io'`, `base: '/Tivio'`.
- `locales: { root: { label: 'English', lang: 'en' }, de: { label: 'Deutsch', lang: 'de' } }`.
- Logo hell/dunkel aus Task 4, `social` mit GitHub-Link, `editLink` auf `main`.
- Eigene Akzentfarbe passend zum Tivio-Punkt.

Seiten (englisch, `src/content/docs/`). Die Inhalte kommen fachlich aus `docs/self-hosting.md`, `external-proxy.md`, `client-configuration.md`, `architecture.md`, `tivio.md`, `SECURITY.md` und werden auf die neuen Namen umgeschrieben:
- `index.mdx`: Startseite (`template: splash`) mit Hero, Screenshots und Feature-Karten.
- `getting-started/what-is-tivio.md`, `getting-started/quick-start.md`
- `install/docker-compose.md`, `install/external-proxy.md` (NPM, Caddy, Traefik kurz), `install/unraid.md` (heutiger Weg mit Compose; Community Apps „planned“)
- `guides/accounts-and-profiles.md`, `guides/sources.md` (Jellyfin, Plex, Xtream; interne Adresse; Admin-Schlüssel), `guides/offers.md`, `guides/administration.md`, `guides/connect-apps.md` (eigener Server in der App, E-Mail-Login, QR-Login braucht anonyme Anmeldung)
- `operations/backup-restore.md`, `operations/updating.md` (Backup vor Checkout-Update, Image bauen, `./tivio up`), `operations/troubleshooting.md` (`./tivio doctor`, Logs, typische Fehler)
- `reference/configuration.md` (alle `TIVIO_*`-Variablen aus `.env.example` mit Bedeutung), `reference/architecture.md` (Mermaid wie im README, ausführlicher), `reference/security.md`
- `upgrade-from-nuvio.md` (was die Migration automatisch macht, was gleich bleibt, das Proxy-Netz, das NPM-Ziel)

- [ ] **Step 1:** Das Gerüst anlegen. `npm ci && npm run build` in `docs-site/` → Build ok.
- [ ] **Step 2:** Die Seiten schreiben.
- [ ] **Step 3:** `npm run build` (der Links-Validator ist aktiv) → keine kaputten Links. Mit `npm run preview` die Startseite und zwei Unterseiten ansehen (Playwright-Screenshot, hell/dunkel, 390 und 1440).
- [ ] **Step 4:** Commit `docs: Doku-Website mit Starlight (englisch)`.

### Task 7: Deutsche Doku, Pages-Workflow, alte Doku ablösen

**Files:**
- Create: `docs-site/src/content/docs/de/**` mit derselben Struktur und vollständiger deutscher Übersetzung.
- Create: `.github/workflows/docs.yml`:
  - Trigger: `push` auf `main` mit `paths: ['docs-site/**', '.github/workflows/docs.yml']` sowie `workflow_dispatch`.
  - Ablauf: `actions/checkout`, `actions/setup-node` (Node 22, npm-Cache auf `docs-site/package-lock.json`), `npm ci`, `npm run build`, `actions/upload-pages-artifact` (`docs-site/dist`), `actions/deploy-pages`.
  - `permissions: pages: write, id-token: write, contents: read`; `concurrency: pages`.
- Modify: `docs/self-hosting.md`, `external-proxy.md`, `client-configuration.md`, `tivio.md`. Jede Datei wird ersetzt durch einen kurzen Hinweis mit Link auf die Website-Seite (die Inhalte stehen jetzt dort). `docs/architecture.md` bleibt als Entwicklerdoku, mit neuen Namen.

- [ ] **Step 1:** Die deutschen Seiten schreiben. Fachbegriffe wie in der UI: Konto, Profil, Quelle, Angebot, Verwaltung.
- [ ] **Step 2:** `npm run build` → ok, keine kaputten Links in beiden Sprachen.
- [ ] **Step 3:** `docs.yml` mit `actionlint` prüfen, falls verfügbar, sonst Syntax per YAML-Parser. `validate.yml` muss weiter grün sein; seine Pfade schließen `docs-site/` nicht aus, das ist okay.
- [ ] **Step 4:** Commit `docs: deutsche Doku, Pages-Veröffentlichung, alte Doku verweist auf die Website`.

### Task 7b: Klarer Schnitt – Übergangslogik entfernen (Nutzerentscheidung, siehe Spec „Änderung 2026-11-28“)

**Files:** `tivio`, `nuvio` (löschen), `compose*.yml`, `.env.example`, `tests/unit-env-migration.sh` (löschen oder auf das reduzieren, was ohne Übernahme noch sinnvoll ist), `tests/unit-compose-names.sh`, `tests/smoke-tivio-upgrade.sh` (löschen), `tests/smoke-backup-restore.sh`, `.github/workflows/*.yml`, `README.md`, `README.de.md`, `SECURITY.md`, `CONTRIBUTING.md`, `docs/architecture.md`, `docs/*.md`-Verweise, `docs-site/**` (Seiten `upgrade-from-nuvio` EN/DE löschen, Sidebar, Querverweise, Startseiten-Karte).

- [ ] **Step 1:** Entfernen:
  - `migrate_env`, die Docker-Erkennung, `__migrate-env`;
  - `retire_legacy_project` mit Aufrufen und `__retire-legacy`;
  - die Datei `nuvio`;
  - `TIVIO_VOLUME_PREFIX` (Volumes ohne `name:`-Pin, also Compose-Standard `tivio_<vol>`, oder fest `tivio_<vol>`);
  - den Alias `nuvio-gateway`;
  - jede Erwähnung von `NUVIO_*`-Übernahme, `nuvio-proxy`, `nuvio_*`-Volumes und `nuvio-*`-Backups in Code, Tests, CI und Doku.
- [ ] **Step 2:** Nicht anfassen: App-Schnittstellen (siehe Global Constraints) und die Herkunftsangabe.
- [ ] **Step 3:** Prüfen:
  - `sh tests/unit-compose-names.sh` (angepasst: fest `tivio_`, Netz `tivio-proxy`, Alias nur `tivio-gateway`, kein `NUVIO_`);
  - `sh -n` aller Skripte, `docker compose config -q` in einer Temp-Kopie, `cd docs-site && npm run build` (Links-Validator);
  - `git grep -n -i nuvio`. Erlaubt sind nur noch App-Schnittstellen, Herkunftsangabe und Nicht-Verbunden-Hinweis, „works with the Nuvio apps“, und `docs/superpowers/**`. Zu jeder verbleibenden Gruppe einen Satz Begründung in den Bericht.
- [ ] **Step 4:** Commit `refactor: klarer Schnitt, keine Nuvio-Übergangslogik mehr`.

### Task 7c: So viel Tivio wie möglich, auch DB-Interna (Nutzerentscheidung, siehe Spec „Änderung 2026-11-28 (2)“)

**Grenzregel:** Umbenannt wird alles, was die Nuvio-Apps nicht selbst über das Netz ansprechen.

**Bleibt unverändert:**
- `/.well-known/nuvio` samt Antwortinhalt `"service":"nuvio"`;
- jede Funktion, Tabelle und View im Schema `public`, die über PostgREST/RPC erreichbar ist, samt Namen und Signatur;
- Edge-Function-Pfade und -Namen;
- Storage-API-Bucket-Namen, die Apps in URLs nutzen (z. B. `avatars`);
- App-Werte (`NUVIO_SYNC`, Client-Namen wie „Nuvio TV“);
- die nuvio.tv-Katalog- und Cloud-URLs (echter Fremddienst) und das `nuvio_account_backup`-Importformat;
- NOTICE, Nicht-Verbunden-Hinweise, „works with the Nuvio apps“;
- `docs/superpowers/**`.

**Umbenennen:**
- `GLOBAL_S3_BUCKET` und `STORAGE_TENANT_ID` → `tivio`;
- die Caddy-`/health`-Antwort → `tivio`;
- der Kong-Dienstname `nuvio-discovery` → `tivio-discovery` (der Pfad bleibt);
- die Schemata `nuvio_private` → `tivio_private` und `nuvio_migrations` → `tivio_migrations` in Grund-Migration, Migrationen 12/13, Launcher (`migrate`, backup/restore-Prüfungen), `scripts/test-db.sh`, Tests und Doku;
- die Datei `99999999990000-nuvio-baseline.sql` → `…-tivio-baseline.sql` mit allen Mounts und Verweisen;
- interne Funktionen und Einstellungen mit `nuvio`-Namen, die nicht in `public` per API erreichbar sind;
- interne Rust-Namen (`src/nuvio.rs`, `NuvioClient`, `NuvioError`, `AppState.nuvio`) auf neutrale Namen, z. B. `sync_api`/`SyncClient`;
- übrige Anzeigetexte.

**Prüfen:**
- `tivio-testdb` frisch aufsetzen (`scripts/test-db.sh down && up`);
- `cargo test` (alles grün), `tests/assert-schema.sh` bzw. `assert-tivio-schema.sh` gegen eine frische DB, soweit lokal möglich;
- `sh tests/unit-compose-names.sh`, `docker compose config -q`, docs-Build;
- `git grep -n -i nuvio` mit begründeten Restgruppen.

### Task 8: Veröffentlichen (Controller)

- [ ] **Step 1:** Ganzer Zweig grün:
  - `cargo test`
  - `sh tests/unit-*.sh`
  - `docs-site` Build
- [ ] **Step 2:** Push auf `main`. GitHub Pages wird auf „GitHub Actions“ als Quelle umgestellt, per `gh api -X POST repos/Arrgh106/Tivio/pages -f build_type=workflow` oder PUT, falls schon vorhanden. Danach prüfen, dass der Lauf von `docs.yml` grün ist und die URL antwortet.
- [ ] **Step 3:** Die Repo-Metadaten setzen:
  - Beschreibung: „Self-hosted household backend for the Nuvio apps – Jellyfin, Plex & IPTV sources, profiles and admin in one place“
  - Homepage: Pages-URL
  - Topics: `self-hosted`, `nuvio`, `jellyfin`, `plex`, `iptv`, `supabase`, `rust`, `unraid`, `docker-compose`
  - Befehl: `gh repo edit Arrgh106/Tivio --description … --homepage … --add-topic …`
- [ ] **Step 4:** `validate.yml` in CI beobachten, bis es durchgelaufen ist. Fehler beheben.

### Task 9: Umzug der eigenen Installation (Controller, Wartungsfenster nach Ankündigung)

Einmalige Handarbeit, weil es keine automatische Übernahme mehr gibt (Spec „Änderung 2026-11-28“):

- [ ] **Step 1:** Unmittelbar vorher ankündigen und das Go abwarten.
- [ ] **Step 2: Sichern.** `./nuvio backup` auf dem alten Checkout, dazu eine Kopie der `.env`.
- [ ] **Step 3: Alten Stack stoppen.** `docker compose -p nuvio down` (ohne `-v`).
- [ ] **Step 4: Volumes kopieren.** Volumes `tivio_storage-data` und `tivio_db-config` anlegen und die Daten aus `nuvio_*` per Hilfscontainer (`alpine`, `cp -a`) kopieren. Die alten Volumes bleiben als Rückfall stehen.
- [ ] **Step 5: Umstellen.**
  - `git pull`;
  - `.env`: `NUVIO_` → `TIVIO_`, Netz `tivio-proxy`;
  - `docker network create tivio-proxy`, NPM verbinden;
  - Image bauen, `./tivio up`.
- [ ] **Step 6: NPM und Skripte.**
  - Proxy-Host 21 → `http://tivio-gateway:80`;
  - `npm-bridge-connect.sh` auf `tivio-proxy` umstellen;
  - `tivio-backup.sh` auf `./tivio backup` und den Ordner `tivio-*` umstellen.
- [ ] **Step 7: Prüfen.** Doctor, Login, Übersicht mit Daten, App-Sync und Stream (Nutzer), `healthz`, Backup.
- [ ] **Step 8: Aufräumen.** Nach einigen Tagen Betrieb die alten `nuvio_*`-Volumes und das Netz `nuvio-proxy` nach Rückfrage löschen. Memory aktualisieren.

# All-in-One-Container – Implementierungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Tivio läuft wahlweise als ein Container (`ghcr.io/arrgh106/tivio-aio`, amd64 und arm64) mit identischem Verhalten nach außen, mit Unraid-Vorlage. Compose bleibt für Entwicklung und CI.

**Architecture:**
- Zuerst ersetzt Caddy im Compose-Stack Kong (Task 1). Der Nachweis der Verhaltensgleichheit kommt dann aus der bestehenden CI.
- Danach wird der Stack verschlankt (Task 2).
- Dann baut ein Multi-Stage-Dockerfile alle Original-Programme mit s6-overlay in ein Image (Task 3).
- Ein In-Container-Werkzeug übernimmt die Launcher-Aufgaben (Task 4).
- CI testet beide Varianten mit denselben Smoke-Tests (Task 5).
- Dazu kommen Vorlage und Doku (Task 6) und der Umzug des eigenen Servers (Task 7).

**Tech Stack:** Docker Buildx (amd64/arm64), s6-overlay v3, Caddy 2, supabase/postgres, GoTrue, PostgREST, Storage API, imgproxy, Edge Runtime, Tivio (Rust), POSIX sh, GitHub Actions, Renovate.

**Spec:** `docs/superpowers/specs/2026-11-28-all-in-one-container-design.md`. Bindend sind besonders „Ziele“, „Anti-Ziele“ und „Klärungen nach der Builder-Prüfung“.

## Global Constraints

- **Verhalten nach außen:** identisch zum heutigen Kong-Stack.
  - Gleich bleiben: Pfade, Statuscodes, Fehlerkörper bei 401/403, CORS-Header, die `apikey`-Regeln mit ACL, die Authorization-Umschreibung, das Entfernen leerer Authorization-Header für Storage und die `/.well-known/nuvio`-Antwort.
  - Maßstab ist `volumes/api/kong.yml` zusammen mit `volumes/api/kong-entrypoint.sh` und die bestehenden Smoke- und Sicherheitstests.
  - Kong-eigene Header (`Via`, `X-Kong-*`) zählen nicht dazu.
- **Unterstützte Schlüssel:** HS256 anon/service (wie von `scripts/generate-secrets.sh` erzeugt). Opake `sb_…`-Schlüssel und `JWT_KEYS`/JWKS gehören nicht zu v1.
- **Stack:**
  - Entfallen: Kong, Supavisor, Studio, Realtime.
  - Bleiben: imgproxy samt eingeschalteter Bildtransformation.
  - `/realtime/v1/*` antwortet wie heute bei abgeschaltetem Realtime.
- **Programmversionen:** Alle Programme laufen in genau den Versionen, die `compose.yml` pinnt. Es gibt genau eine Quelle für Versionen; Compose und AIO-Dockerfile lesen dieselben Pins.
- **`/config` ist die einzige Datenablage.**
  - Postgres läuft als eigener Benutzer, Datenverzeichnis mit Modus 0700.
  - Der pgsodium-Schlüssel liegt persistent.
  - `PUID`/`PGID` gelten für Backups, Exporte und lesbare Konfiguration.
- **Schlüssel:**
  - Der Erststart übernimmt Secrets aus `/config/import.env` oder aus Umgebungsvariablen und erzeugt nur fehlende.
  - `/config/overrides.env` und Container-Variablen dürfen jede `.env`-Variable der Compose-Variante setzen.
  - Secrets erscheinen nie in Logs, im Image oder in der Vorlage.
- **Interne Aufrufe:** Tivio und die Edge Functions erreichen das Gateway über einen nur auf Loopback lauschenden Listener mit denselben Regeln. Es gibt keinen Umweg über die öffentliche URL.
- **Backups:**
  - Das Backup-Format ist kompatibel zwischen Compose und AIO.
  - Restore verlangt die gleiche Migrationszahl (bestehende Regel R12).
  - Neu: Restore verlangt passende Schlüssel per Fingerprint im Manifest und bricht sonst mit Meldung ab.
- **Plattformen:** amd64 und arm64. armv7 wird nicht unterstützt.
- **Sprache:**
  - Doku auf Englisch und Deutsch.
  - Begriffe: Konto, Profil, Quelle, Zugang, Super-Admin. Kein „Haushalt“.
- **Tests:**
  - `cargo test` (Tivio) bleibt grün.
  - Die Smoke-Tests dürfen parametrisiert werden (Exec-Wrapper, Schlüsselquelle). Ihre Asserts bleiben unverändert und müssen gegen Compose und AIO grün sein. Ausnahme sind Tests, die nur Studio oder Realtime prüfen: Diese laufen gegen AIO nicht.
- **Commits:**
  - Commits mit `git -c user.name=Arrgh106 -c user.email=eckhardt.n@mailbox.org commit` und den Trailern:
    ```
    Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
    Claude-Session: https://claude.ai/code/session_012APdKeEKzRnFSa4Dvk85jC
    ```
  - LF-Zeilenenden.
  - Kein Push außer durch den Controller.

## Review Focus

1. **Requests ohne Schlüssel:** mit fehlendem, falschem oder Service-`apikey`. Jede einzelne Route antwortet exakt wie mit Kong.
2. **`docker stop` des AIO-Containers:** Postgres fährt sauber herunter, und der nächste Start läuft ohne Recovery-Warnung.
3. **Erster Start mit `import.env` von einer bestehenden Installation:** Anmelde-Tokens der alten Installation bleiben gültig, gespeicherte Zugänge lassen sich entschlüsseln.
4. **Restore eines Backups mit anderen Schlüsseln:** Abbruch mit Meldung, bevor Daten angefasst werden.
5. **`/config` auf einem Pfad mit PUID 99 / PGID 100** (Unraid-Standard): Erststart, Neustart und Backup funktionieren, Postgres startet.

---

### Task 1: Caddy ersetzt Kong im Compose-Stack

**Files:** `volumes/proxy/caddy/Caddyfile` (bzw. neue Gateway-Konfiguration), `compose*.yml`, `volumes/api/*` (entfernen, was nur Kong betrifft), `tivio` (Launcher), `.env.example`, Tests, wo Kong-Container angesprochen werden.

- [ ] **Step 1: Inventar.** Jede Kong-Route und jedes Plugin aus `kong.yml` und `kong-entrypoint.sh` mit dem beobachtbaren Verhalten als Tabelle in den Bericht schreiben.
- [ ] **Step 2: Bestehende Tests erweitern**, wo das Inventar Verhalten zeigt, das noch kein Test prüft (`tests/smoke-security.sh`, `smoke-discovery.sh`):
  - fehlender `apikey` je Routengruppe;
  - CORS-Preflight;
  - leerer Authorization-Header bei Storage.

  Diese Tests müssen gegen den heutigen Kong-Stack grün sein. Lokal geht das nicht mit vollem Stack, deshalb läuft das in CI auf einem Branch: der Controller pusht und meldet zurück.
- [ ] **Step 3: Umbauen.**
  - Das Gateway bilden zwei Caddy-Listener nach: öffentlich und intern auf Loopback bzw. im Compose-Netz als `gateway`.
  - `KONG_URL` bzw. `SUPABASE_URL` für Tivio und die Functions zeigen auf den internen Listener.
  - Kong verschwindet aus Compose.
- [ ] **Step 4: Prüfen.** Dieselben Tests gegen den neuen Stack in CI (über den Controller). Alle grün.
- [ ] **Step 5:** Commit.

### Task 2: Stack verschlanken

**Files:** `compose*.yml`, `tivio`, `.env.example`, Doku-Verweise, Tests.

- [ ] Supavisor entfernen. Vorher prüfen, ob Tivio, der Launcher oder Tests über den Pooler verbinden; gegebenenfalls auf direkte DB-Verbindung umstellen.
- [ ] Die Profile Studio und Realtime und die zugehörigen Launcher-Optionen (`--with-studio`, `--with-realtime`) entfernen. `/realtime/v1/*` antwortet wie heute bei abgeschaltetem Realtime.
- [ ] imgproxy bleibt.
- [ ] Die Versionen aller verbleibenden Images an **einer** Stelle pinnen (z. B. `versions.env`), die Compose und später das AIO-Dockerfile lesen.
- [ ] CI-Tests grün (über den Controller). Commit.

### Task 3: AIO-Image

**Files:** `aio/Dockerfile`, `aio/rootfs/**` (s6-Dienste, Entrypoint-Skripte, Caddy-Konfiguration für AIO), `aio/README.md` (Entwickler).

- [ ] **Multi-Stage-Build:**
  - Basis ist supabase/postgres.
  - Die Programme kommen aus den gepinnten offiziellen Images: GoTrue, PostgREST, Storage API (mit Node in passender Hauptversion), imgproxy, Edge Runtime samt `volumes/functions`, Caddy und Tivio.
  - s6-overlay v3.
  - Gebaut wird für amd64 und arm64 (`docker buildx`).
- [ ] **Erststart (cont-init):**
  - `/config`-Struktur anlegen;
  - Secrets aus `import.env` bzw. den Umgebungsvariablen übernehmen und nur fehlende erzeugen (Logik wie `scripts/generate-secrets.sh`);
  - `overrides.env` anwenden;
  - Rechte setzen (Postgres-Benutzer für die Daten, `PUID`/`PGID` für den Rest).
- [ ] **Start:** Die Reihenfolge ist db → Migrationen (Logik wie `migrate`/`configure_instance` im Launcher) → auth, rest, storage, imgproxy, functions → tivio → Avatar-Seeding → caddy.
  - Health-Check über `/manage/healthz` und die Dienste.
  - Sauberer Stopp: Postgres als letztes, mit `smart`/`fast` shutdown.
- [ ] **Betriebsarten:**
  - Proxy-Modus mit einem HTTP-Port, Standard 8080 → 80;
  - HTTPS-Modus mit 80/443, Domain und ACME;
  - `TIVIO_PROXY_HOPS` passend.
- [ ] **Lokale Prüfung (Docker Desktop):**
  1. Image bauen (amd64) und mit leerem `/config` starten.
  2. `curl` gegen `/manage/healthz`, `/.well-known/nuvio`, `/auth/v1/health` und `/rest/v1/` ohne und mit `apikey`.
  3. `docker stop` und Neustart: keine Recovery-Warnung im Postgres-Log (Review Focus 2).
  4. Den arm64-Build mindestens per `buildx` bauen.
- [ ] Commit.

### Task 4: Werkzeug im Container

**Files:** `aio/rootfs/usr/local/bin/tivio` (bzw. gemeinsame Skriptteile mit dem Launcher), Tests.

- [ ] **Befehle:**
  - `tivio doctor | backup | restore BACKUP --yes | credentials | import-account`;
  - Backup-Format wie im Compose-Launcher; zusätzlich ein Schlüssel-Fingerprint im Manifest (gesalzener Hash, kein Schlüssel im Klartext).
  - Restore prüft Migrationszahl und Fingerprint und bricht vor jeder Änderung ab (Review Focus 4).
  - Das Compose-Backup bekommt denselben Fingerprint, damit es in beide Richtungen funktioniert.
- [ ] **Doppelte Logik vermeiden:** Gemeinsame Teile von Launcher und AIO-Werkzeug leben an einer Stelle, z. B. `scripts/lib/*.sh`.
- [ ] **Tests:**
  - Unit-Tests für Fingerprint und Restore-Abbruch, ohne Docker wo möglich.
  - Ein Smoke-Test „Compose-Backup → AIO-Restore“ in CI.
- [ ] Commit.

### Task 5: CI und Veröffentlichung

**Files:** `.github/workflows/validate.yml` (neuer Job `aio`), `.github/workflows/publish-aio.yml`, `tests/*.sh` (Parametrisierung), `renovate.json`.

- [ ] **Smoke-Tests parametrisieren:** Exec-Wrapper (`TIVIO_EXEC`) und Schlüsselquelle. Die Asserts bleiben unverändert.
- [ ] **Job `aio`:**
  - AIO amd64 bauen, mit leerem `/config` starten und die gesamte Smoke-Suite laufen lassen, außer Studio/Realtime.
  - Zusätzlich die Review-Focus-Fälle 2–5 als Skript.
- [ ] **`publish-aio.yml`:** Multi-Arch-Build und Push nach `ghcr.io/arrgh106/tivio-aio` mit `latest` und Commit-Tag, nur auf `main` nach grünem Validate.
- [ ] **Renovate-Konfiguration** für die gepinnten Versionen.
- [ ] Commit.

### Task 6: Unraid-Vorlage und Doku

**Files:** `unraid/tivio-aio.xml`, `unraid/README.md`, `docs-site/src/content/docs/install/unraid.md` und `install/all-in-one.md` (EN/DE), README (EN/DE), Sidebar.

- [ ] **Vorlage:**
  - Name, Icon (aus `.github/assets`), Beschreibung (EN), Support- und Projekt-Links, WebUI `/manage`;
  - Port 8080, `/config` mit Vorschlag `/mnt/cache/appdata/tivio`;
  - Variablen: öffentliche URL/Domain, Proxy-Modus, Admin-E-Mail, TMDB-Key (optional), Zeitzone, `PUID` 99, `PGID` 100.
  - Keine Secrets.
- [ ] **Doku:**
  - Installation über die Community Apps (sobald gelistet) bzw. mit manuellem Template-Link;
  - Umzug von Compose zu AIO mit `import.env` und Backup/Restore;
  - der HTTPS-Modus;
  - alle Variablen (Verweis auf die Konfigurationsseite);
  - Hinweise zu ARM und Raspberry Pi (64-Bit-System nötig).
- [ ] **Weg zur Listung in den Community Apps beschreiben:** eigenes Template-Repo bzw. Ordner, Support-Thread im Unraid-Forum. Einreichen macht der Nutzer.
- [ ] Docs-Build grün. Commit.

### Task 7: Umzug des eigenen Servers (Controller, nach Ankündigung und Go)

- [ ] Backup im Compose-Stack. Die `.env` als `import.env` vorbereiten.
- [ ] Den Compose-Stack stoppen; die Daten bleiben als Rückfall, bis der Nutzer sie freigibt.
- [ ] Den AIO-Container über die Unraid-Vorlage anlegen. Die Vorlage wird in der WebUI angelegt, kein `docker run` (siehe Memory).
- [ ] Restore durchführen. NPM-Proxy-Host 21 auf den AIO-Container umstellen.
- [ ] Bridge- und Backup-Skript anpassen.
- [ ] Prüfen: doctor, Login, Quellen, Avatar-Bilder, App-Sync und Stream (macht der Nutzer).

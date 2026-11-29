# Compose entfernen – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Tivio gibt es nur noch als einen Container (`tivio`) aus einem Image (`ghcr.io/arrgh106/tivio`); alle Compose-Teile sind weg, alle echten Prüfungen laufen gegen den Container.

**Architecture:** Der bestehende All-in-One-Build (aio/, versions.env, docker buildx bake) bleibt die einzige Auslieferung. Compose-Smoke-Tests werden über den vorhandenen Ziel-Wrapper (tests/lib/target.sh) dauerhaft auf den Container umgestellt. Compose-Code, Launcher und das Dienst-Image entfallen.

**Tech Stack:** POSIX sh, s6-overlay, Docker buildx bake, GitHub Actions, Rust (services/tivio), Starlight-Doku.

**Spec:** `docs/superpowers/specs/2026-11-29-compose-entfernen-design.md`

## Global Constraints

- Image `ghcr.io/arrgh106/tivio`, Container-Name `tivio`; das alte Dienst-Image und `publish-tivio.yml` entfallen; kein Übergangs-Alias.
- Verhalten nach außen unverändert (Pfade, Statuscodes, Fehlerkörper, Discovery, Gateway-Regeln) – belegt durch dieselben Asserts wie bisher.
- Keine Prüfung, die heute etwas Echtes belegt, fällt ersatzlos weg (Gateway-Parität, Sicherheit, Discovery, Signup, Tivio, Workflows, Account-Import, Backup/Restore inkl. Storage-Metadaten, Schema-Asserts, Upgrade, Härtung, Review-Focus, cargo test/fmt/clippy, gitleaks).
- Sicherheits-Härtung aus Paket B und Folgepunkten bleibt unverändert wirksam.
- `versions.env` bleibt einzige Versionsquelle; Renovate-Regeln passen zu den verbleibenden Pins.
- Doku EN + DE; Begriffe Konto, Profil, Quelle, Zugang, Super-Admin; kein „Haushalt“.
- Secrets nie in Logs, Image oder Vorlage.
- Container-Änderungen auf dem Server des Nutzers nur über Vorlage + WebUI, nach Ankündigung und Go.

## Review Focus

1. Ein Smoke-Test lief bisher nur gegen Compose und wird beim Umstellen still entschärft (Assert geändert oder übersprungen) – jeder Assert muss gleich bleiben.
2. Der erste Veröffentlichungs-Lauf nach dem Merge legt unter `ghcr.io/arrgh106/tivio:latest` genau das AIO-Image ab (beide Architekturen), nichts anderes.
3. Eine Doku-Seite oder ein Link verweist noch auf `./tivio`, `compose`, `tivio-aio` als Container oder Image.
4. Der Entwicklermodus hebelt die Härtung aus (z. B. Einhängen als root-schreibbar ins Image) – er darf nur lokal und ausdrücklich aktiv sein.
5. Backup/Restore-Pfade, die bisher in `scripts/lib` für beide Varianten lagen, verlieren beim Zusammenziehen eine Prüfung.

---

### Task 1: Ein Image, ein Name

**Files:** `.github/workflows/publish-aio.yml`, `.github/workflows/publish-tivio.yml` (entfernen), `.github/workflows/validate.yml` (cargo test/fmt/clippy-Job aus publish-tivio übernehmen), `versions.env` (`TIVIO_IMAGE` entfällt, falls nur für Compose), `renovate.json`, `unraid/tivio-aio.xml` (Repository/Registry), Doku-Stellen mit Image-Namen, `aio/README.md`.

- [ ] Rust-Prüfungen (test mit Test-DB, fmt, clippy) als Validate-Job; publish-tivio.yml entfernen.
- [ ] publish-aio veröffentlicht nach `ghcr.io/arrgh106/tivio` (`latest` nur für die Spitze von main, `sha-<commit>`), imagetools-Prüfung angepasst.
- [ ] Vorlage und Doku auf den neuen Image-Namen; Renovate-Regel für das alte Dienst-Image entfernen.
- [ ] Bericht nennt die GHCR-Aufräumschritte (altes Paket `tivio-aio`, alte Dienst-Tags unter `tivio`) – nicht ausführen.
- [ ] actionlint, Commit.

### Task 2: Alle Prüfungen gegen den Container

**Files:** `tests/*.sh`, `tests/lib/*`, `.github/workflows/validate.yml`.

- [ ] Ziel-Wrapper standardmäßig auf den AIO-Container; jeder bisherige Compose-Smoke-Test läuft im `aio`-Job (bzw. aufgeteilten AIO-Jobs) mit unveränderten Asserts.
- [ ] Schema-Asserts (`assert-*.sh`) und Datenbank-Bootstrap gegen die Datenbank des Containers.
- [ ] Upgrade-Test: altes veröffentlichtes AIO-Image → neues Image mit vorhandenem /config (ersetzt den Compose-Upgrade-Test).
- [ ] Compose-Jobs (`full-stack`, `compose-upgrade`, Compose-Teil von `database-bootstrap`) entfernen; `unit-compose-names.sh` entfernen oder auf den Container umstellen.
- [ ] Liste im Bericht: alter Test → neuer Ort, Asserts unverändert. Commit.

### Task 3: Compose-Code entfernen

**Files:** `compose*.yml`, `tivio` (Launcher), `scripts/` (generate-secrets.sh, import-account.sh, lib/*), `volumes/` (api, db, proxy – nur was der AIO nicht braucht), `.env.example`, `aio/Dockerfile`/`aio/build.sh` (Pfade nachziehen), `tests/unit-*.sh`.

- [ ] Was der AIO nutzt, nach `aio/` (oder eine klare gemeinsame Stelle) ziehen; Compose-Zweige in Backup/Restore, Secrets, Import entfernen, ohne eine Prüfung zu verlieren (Review Focus 5).
- [ ] Kong-/Compose-Altlasten und tote Pfade entfernen; grep auf `compose`, `./tivio`, `kong`, `KONG_` – verbleibende Treffer im Bericht begründen.
- [ ] Unit-Tests angepasst, AIO-Build und -Tests grün. Commit.

### Task 4: Entwicklermodus

**Files:** `aio/dev/*` (neu, z. B. Skript + Hinweise), `CONTRIBUTING.md` (+ DE-Abschnitt), ggf. `aio/rootfs/...` (nur wenn nötig, nur hinter einer ausdrücklichen Dev-Variable).

- [ ] Ein Befehl startet den Container lokal mit Test-Daten und hängt das lokal gebaute Tivio-Binary sowie Templates/Assets ein; Neustart nur des Tivio-Dienstes (s6) nach Neubau.
- [ ] Dev-Modus ist im ausgelieferten Image wirkungslos ohne ausdrückliche Aktivierung; keine Schwächung der Härtung (Review Focus 4).
- [ ] Gemessen: Zeit von Code-Änderung bis sichtbar. Commit.

### Task 5: Doku

**Files:** `docs-site/src/content/docs/**` (EN/DE), `docs-site/astro.config.*` (Seitenleiste), `README.md`, `README.de.md`, `unraid/README.md`, `docs/*.md`.

- [ ] Compose-Installationsseite entfernen, Seitenleiste anpassen; Unraid-, Update-, Backup-, Konfigurations-, Proxy-, Fehlersuche-Seiten nur noch für den Container.
- [ ] Kurzes `docker run`- und Ein-Dienst-`compose.yml`-Beispiel für Nicht-Unraid-Hosts.
- [ ] Übernahme vorhandener Schlüssel (`import.env`, z. B. Umzug auf einen anderen Host): Anleitung legt die Datei als PUID an (`chown 99:100 …`), weil init root- oder dienst-eigene Nutzerdateien ablehnt; aio/README beschreibt diese Ablehnungsregel (aus Review der Folgepunkte, I1/M2).
- [ ] Docs-Build grün, keine toten Links, grep wie in Task 3. Commit.

### Task 6: Server des Nutzers umstellen

- [ ] Backup (`docker exec tivio-aio tivio backup`), Vorlage `my-tivio-aio.xml` → Name `tivio`, Image `ghcr.io/arrgh106/tivio:latest`, Netzwerk `bridge`, Port 8088→80, ohne Netz-Alias, WebUI `http://[IP]:[PORT:80]/manage`.
- [ ] Ankündigen, Go abwarten; Nutzer übernimmt in der WebUI; direkt danach NPM-Host 21 → `172.17.0.1:8088`.
- [ ] Nachtsicherungs-Skript auf Container `tivio`, `npm-bridge-connect.sh` ohne Tivio-Teil, Netz `tivio-proxy` entfernen, UptimeKuma prüfen.
- [ ] doctor --public, App-/TV-Anmeldung durch den Nutzer.

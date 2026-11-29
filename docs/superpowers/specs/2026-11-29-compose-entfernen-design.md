# Compose entfernen – Entwurf

Stand: 2026-11-29.

## Warum

Tivio läuft beim Nutzer als All-in-One-Container. Niemand sonst nutzt die Compose-Variante. Sie verdoppelt Pflege und Prüfung:
- zwei Images, deren Namen sich gegenseitig blockieren (der Nutzer will Container und Image `tivio` nennen);
- Backup/Restore, doctor und Härtung jeweils für Compose und AIO, mit Restpunkten, die nur Compose betreffen;
- längere CI.

Vorgabe des Nutzers: Compose fällt ganz weg („Dann gibt's das Problem nicht“). Qualität darf nicht leiden: Reviews und Testläufe bleiben.

## Ziele

1. **Ein Image** `ghcr.io/arrgh106/tivio` (bisher `tivio-aio`), amd64 + arm64. Das bisherige Dienst-Image `ghcr.io/arrgh106/tivio` (nur Tivio) und sein Veröffentlichungs-Ablauf entfallen.
2. **Ein Container-Name** `tivio` (Vorlage, Doku, Hinweise).
3. **Compose-Teile entfernen:** `compose*.yml`, Launcher `./tivio`, Compose-only-Tests (`full-stack`, `compose-upgrade`, `database-bootstrap`, sofern Compose-gebunden; `unit-compose-names.sh`), Kong-Altlasten, Compose-Doku (`install/docker-compose.md`, Compose-Abschnitte in Unraid-, Update-, Backup-, Konfigurations- und Proxy-Seiten), Compose-Zweige in `scripts/lib`.
4. **Bleibt und wird an den AIO gebunden:**
   - `database/migrations`, `volumes/functions`, Gateway-Regeln (heute `volumes/api`), das AIO-`init`/`tool`;
   - `scripts/lib` nur noch, was der AIO nutzt (Backup, Secrets, Import, storage-xattrs), am besten unter `aio/` zusammengezogen;
   - `versions.env` als einzige Versionsquelle; Renovate.
5. **Tests ohne Qualitätsverlust:** Jede Prüfung, die heute gegen Compose läuft und App-Verhalten oder Sicherheit belegt (Gateway-Parität, Sicherheit, Discovery, Signup, Tivio, Workflows, Account-Import, Backup/Restore, Schema-Asserts), läuft danach gegen den AIO-Container. Die Rust-Tests (`cargo test`, fmt, clippy) laufen in Validate.
6. **Entwicklermodus (Ansatz A, gewählt):** Ein laufender AIO-Container, in den ein lokal gebautes Tivio-Binary sowie Templates/Assets eingehängt werden, damit UI-Änderungen in Sekunden sichtbar sind; dokumentiert in CONTRIBUTING (EN/DE).
7. **Für Nicht-Unraid-Nutzer:** ein kurzes `docker run`- und ein Ein-Dienst-`compose.yml`-Beispiel in der Doku (nur das AIO-Image, kein Mehrcontainer-Stack).
8. **Umbenennung auf dem Server des Nutzers** wird gebündelt mit Netzwerk `bridge`, Port 8088→80, NPM-Host 21 → `172.17.0.1:8088`, über die Vorlage und die WebUI (nie `docker run`), mit Ankündigung und Backup vorher.

## Nicht-Ziele

- Änderungen am Verhalten nach außen (Pfade, Statuscodes, Discovery) – die Tests belegen Gleichheit.
- Neue Funktionen.
- Umbenennen des Ordners `/mnt/cache/appdata/tivio-aio` (später, separat).

## Anti-Ziele

- Ein Test, der heute etwas Echtes prüft, fällt ersatzlos weg.
- Ein Veröffentlichungs-Lauf, der während des Übergangs ein falsches Image unter `ghcr.io/arrgh106/tivio` legt.
- Toter Code oder tote Doku-Links auf Compose.

## Ansätze

- **A – Entwicklermodus durch Einhängen (gewählt):** schnelle UI-Iteration, ein Image.
- **B – Jedes Mal das ganze Image bauen:** einfacher, aber 5–10 Minuten pro Versuch; verworfen wegen des vereinbarten schnellen Ablaufs für kleine Änderungen.
- **C – Compose nur für Entwicklung behalten:** hält die Doppelpflege am Leben; verworfen.

## Dem Umsetzer überlassen

- Verzeichnisstruktur nach dem Umbau (was nach `aio/` zieht).
- Wie die bisherigen Compose-Smoke-Tests auf den AIO-Container umgestellt werden (der `TIVIO_EXEC`-Wrapper existiert schon).
- GHCR-Aufräumen (altes Paket `tivio-aio`, alte Dienst-Tags unter `tivio`): beschreiben, ausführen nur nach Rückfrage.

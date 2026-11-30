# Root-Konto – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ein einziges Tivio-eigenes Root-Konto (reine Verwaltung, keine Profile, keine App-Anmeldung), eingerichtet beim ersten Aufruf mit einem Einrichtungscode aus dem Container-Log; alle anderen Konten sind reine Nutzerkonten.

**Architecture:** Root lebt in `tivio_private`/`tivio` (Singleton-Tabelle mit Argon2id-Hash, serverseitige Sitzungen), nicht in GoTrue. `Actor` wird zu „Root oder Nutzer“; alle Admin-Pfade verlangen eine Root-Sitzung. Quellen können Root gehören (`owner_user_id` NULL = Root). Die AIO-Hülle stellt den Einrichtungscode und einen Passwort-Reset als `tivio`-Befehle bereit.

**Tech Stack:** Rust (axum, sqlx, askama, htmx), PostgreSQL-Migrationen in `database/migrations`, AIO-Container (`aio/`, s6, POSIX sh), Starlight-Doku EN/DE.

**Spec:** `docs/superpowers/specs/2026-11-30-root-konto-design.md`

## Global Constraints

- Genau ein Root-Konto; keine GoTrue-Identität; Root kann sich nicht in den Apps anmelden.
- Root-Benutzername ohne `@`; Anmeldeseite unterscheidet Root (kein `@`) und Nutzer (E-Mail).
- Einrichtungscode: nur solange kein Root existiert; im Container-Log und über `docker exec tivio tivio setup-code`; nicht in Backups; falsche Codes gebremst; „nur ein Root“ in der Datenbank erzwungen.
- Root-Passwort-Reset über `docker exec tivio tivio root-password`; meldet alle Root-Sitzungen ab. Root ist nicht löschbar und nicht sperrbar.
- Nutzerkonten haben keinerlei Verwaltungsrechte; Admin-Routen prüfen serverseitig die Root-Sitzung.
- Seiten, die Root nicht braucht (Profile, Sync-Seiten, eigene Quellen-Ansicht für Profile …), erscheinen in der Root-Oberfläche nicht; direkt aufgerufen: 404.
- Root-Quellen: sofort angenommen, Heimnetz erlaubt. Nutzer-Quellen wie heute (eigenes Konto/Profile, Einreichen, Heimnetz nur mit `TIVIO_ALLOW_PRIVATE_SOURCES`).
- Keine Übernahme bestehender Admin-Quellen; `instance_admins`/Admin-Kennzeichen entfällt; `TIVIO_BOOTSTRAP_ADMIN_EMAIL` entfällt überall. Einbahnstraße.
- Root- und Nutzer-Sitzung schließen sich im selben Browser aus.
- Secrets/Passwörter/Codes nie in Logs außer dem einen vorgesehenen Einrichtungscode-Eintrag; nie in Vorlage oder Backup (Code).
- Doku EN + DE; Begriffe Konto, Profil, Quelle, Zugang, Root/Super-Admin; kein „Haushalt“.
- Sicherheits-Härtung des Containers bleibt unverändert wirksam; alle bestehenden Tests bleiben grün oder werden mit Begründung angepasst.

## Review Focus

1. Zwei gleichzeitige Einrichtungs-Absendungen → genau ein Root, die zweite bekommt eine klare Meldung.
2. Durchprobieren des Einrichtungscodes oder des Root-Passworts → gebremst; gleiche Meldung/Zeit für falschen Namen und falsches Passwort.
3. Ein bisheriges Admin-Nutzerkonto (z. B. per altem Lesezeichen auf `/manage/konten`) → 403/404, keine Verwaltungsrechte über irgendeinen Pfad (Routen, htmx-Teilanfragen, Quellen-Status, Netzwerk-Richtlinie).
4. Root ruft direkt eine Nutzerseite auf (`/manage/fortschritt`, Profile, Sync-API) → 404, keine Sync-Aufrufe ohne Nutzer.
5. Passwort-Reset per Befehl, während Root im Browser angemeldet ist → alte Sitzung sofort ungültig.

---

### Task 1: Datenmodell und Akteur

**Files:** neue Migration `database/migrations/00000000000019_root_account.sql`; `services/tivio/src/db.rs` (Actor), `src/authz.rs`, `src/db/admin.rs`, `src/net.rs`, alle Aufrufer von `actor.user_id`/`is_admin`; Tests unter `services/tivio/tests/`, `tests/assert-tivio-schema.sh`.

**Interfaces – Produces:**
- Tabelle `tivio_private.root_account` (Singleton: `id boolean PRIMARY KEY DEFAULT true CHECK (id)`, `username text NOT NULL`, `password_hash text NOT NULL`, `created_at`, `password_changed_at`); Tabelle `tivio_private.root_sessions` (`token_hash bytea PRIMARY KEY`, `created_at`, `expires_at`, `last_seen_at`).
- `tivio.sources.owner_user_id` wird NULL-fähig; NULL = Root-Quelle (Kommentar + CHECK, dass Nutzerfelder konsistent sind); `tivio.instance_admins` und alle SQL-Stellen, die sie lesen (u. a. Migration 14, Zeile 24), werden ersetzt („Besitzer ist Root“ = `owner_user_id IS NULL`).
- Rust: `pub enum Actor { Root, User(UserId) }` mit `fn is_root(&self) -> bool`, `fn user_id(&self) -> Option<UserId>`; `authz::can_manage_source(&Actor, &Source)` = Root oder Besitzer; `NetPolicy::for_owner` nimmt „Root-Quelle“ statt „Besitzer ist Admin“.
- Audit-Einträge: `actor_user_id` NULL + neue Spalte `actor_kind text` (`root`/`user`).

- [ ] Tests: Migration läuft auf frischer DB und auf einer DB mit Daten im Stand 18 (Admin-Nutzer, Admin-Quelle) → keine Fehler, `instance_admins` weg, Quellen unverändert im Besitz ihres Kontos; Singleton erzwingt höchstens eine Zeile; Rust-Unit-Tests für `Actor`/`authz` (Root darf alles verwalten, Nutzer nur Eigenes, kein Nutzer ist mehr Admin).
- [ ] Implementieren, alle Aufrufer umstellen; `cargo fmt/clippy/test` grün; Commit.

### Task 2: Root-Anmeldedaten, Einrichtung und Sitzungen (Server)

**Files:** `services/tivio/src/web/setup.rs` (neu), `src/web/login.rs`, `src/session.rs` (+ Untermodule), `src/web/mod.rs` (Router/Middleware), `src/config.rs`, `src/main.rs`, Templates `setup.html` (neu), `login.html`; i18n DE/EN; Tests.

**Interfaces – Consumes:** Tabellen und `Actor` aus Task 1.
**Produces:**
- Env `TIVIO_SETUP_CODE_FILE` (Pfad); beim Start ohne Root erzeugt der Server einen zufälligen Code (≥ 128 Bit, lesbar gruppiert), schreibt ihn mit Modus 0600 in die Datei und loggt genau eine deutlich markierte Zeile mit dem Code; mit Root: Datei wird gelöscht.
- Solange kein Root existiert: jede Seite unter `/manage` (außer statischen Assets und Gesundheits-Check) zeigt die Einrichtung (`GET/POST /manage/einrichtung`): Code, Benutzername (Vorschlag `root`, ohne `@`, 3–32 Zeichen `[a-z0-9._-]`), Passwort (mind. 12 Zeichen) + Wiederholung; CSRF; Bremse pro Client und global für falsche Codes; atomar (Singleton-Insert, Konflikt → Meldung „bereits eingerichtet“); danach Code ungültig, Root ist angemeldet.
- Passwort-Hash Argon2id (Crate `argon2`, sichere Standardparameter).
- Anmeldung: Eingabe ohne `@` → Root-Prüfung (konstante Zeit, gleiche Meldung wie bei Nutzern), sonst wie heute GoTrue. Root-Sitzung: zufälliges Token im Cookie `tivio_root` (HttpOnly, Secure, SameSite=Lax), serverseitig gehasht gespeichert, Ablauf (z. B. 12 h absolut, 2 h Leerlauf); Anmeldung als Root löscht eine Nutzer-Sitzung im Browser und umgekehrt.
- Extractor `RootSession` (für Admin-Routen) und Nutzer-Extractor, der bei Root-Sitzung 404 liefert.
- Binär-Unterbefehl `root-password` (liest neues Passwort von stdin oder `--generate` gibt ein erzeugtes einmal aus; setzt Hash, löscht alle Root-Sitzungen; Fehler, wenn kein Root existiert).

- [ ] Tests: Einrichtung mit falschem/richtigem Code; zwei parallele Einrichtungen → genau ein Root (Review Focus 1); Bremse greift (Review Focus 2); Benutzername mit `@` abgelehnt; Root-Anmeldung, falscher Name vs. falsches Passwort gleiche Antwort; Abmelden; Ablauf; `root-password` macht bestehende Sitzung ungültig (Review Focus 5); Code-Datei 0600, verschwindet nach Einrichtung; Log enthält Code genau einmal, nie Passwort.
- [ ] Implementieren; `cargo fmt/clippy/test` grün; Commit.

### Task 3: Root-Oberfläche und Rechte

**Files:** `services/tivio/src/web/layout.rs`, `templates/base.html` (+ Menü-Partial), `src/web/admin.rs`, `src/web/admin_sources.rs`, `src/web/sources.rs`, `src/web/nav_count.rs`, alle Nutzerseiten-Handler (Profile, Sync-Seiten, Quellen der Nutzer); i18n; Tests.

**Interfaces – Consumes:** `RootSession`, `Actor` (Task 1–2).
**Produces:**
- Root-Layout: obere Leiste „tivio“, Mond, Knopf „Root“ mit Menü (Verwaltung-Einträge, GitHub `https://github.com/Arrgh106/Tivio`, Abmelden); Seitenleiste nur Verwaltung (Übersicht der Verwaltung, Konten, Einreichungen, Alle Quellen, Protokoll); Startseite nach Anmeldung: Verwaltungsübersicht.
- Nutzer-Layout wie heute, aber ohne „Verwaltung“ (für niemanden mehr).
- Alle Admin-Routen und htmx-Teile verlangen `RootSession`; für Nutzer 404 (Review Focus 3). Alle Nutzerseiten liefern für Root 404 (Review Focus 4).
- Root-Quellen: Root kann in „Alle Quellen“ Quellen anlegen, Zugänge pflegen und an Konten/Profile vergeben (bestehende Vergabe-Logik); Root-Quellen sofort angenommen, Heimnetz erlaubt. Nutzer behalten „Meine Quellen“ (eigene Quellen, Einreichen) unverändert.
- Konten anlegen/sperren/löschen/PIN zurücksetzen wie heute, nur durch Root; „letzter Admin“-Schutz entfällt.

- [ ] Tests: Menü/Seitenleiste für Root vs. Nutzer; jede Admin-Route mit Nutzer-Sitzung → 404; jede Nutzerseite mit Root-Sitzung → 404; Root legt Quelle an (angenommen, Heimnetz erlaubt), vergibt Zugang an Konto/Profil; Nutzerquelle bleibt privat/einreichbar; Protokoll zeigt Root-Aktionen.
- [ ] Implementieren; Screenshots (Harness `scripts/screenshots/`) von Einrichtung, Root-Anmeldung, Root-Verwaltung (PC hell/dunkel, Handy); `cargo fmt/clippy/test` grün; Commit.

### Task 4: Container, Werkzeug, Doku

**Files:** `aio/rootfs/usr/local/lib/tivio-aio/{service,tool,init}`, `aio/defaults.env`, `unraid/tivio-aio.xml`, `aio/README.md`, `docs-site/src/content/docs/**` (EN/DE), `README.md`, `README.de.md`, Tests unter `tests/` (`smoke-*.sh`, `aio-*.sh`), `.github/workflows/validate.yml` falls nötig.

**Interfaces – Consumes:** `TIVIO_SETUP_CODE_FILE`, Binär-Unterbefehl `root-password` (Task 2).
**Produces:**
- Service-Skript setzt `TIVIO_SETUP_CODE_FILE` auf eine Datei unter `/config` (nicht Teil des Backups; vom Hardening als Nutzerdatei erlaubt/geprüft).
- `tivio setup-code` gibt den aktuellen Code aus oder „bereits eingerichtet“; `tivio root-password [--generate]` ruft den Binär-Unterbefehl mit der Datenbankverbindung auf (Passwort nur über stdin, nie argv).
- `TIVIO_BOOTSTRAP_ADMIN_EMAIL` aus `defaults.env`, Vorlage, Doku, Tests entfernt.
- Smoke-Tests: frischer Container → Einrichtungsmodus, Code aus `tivio setup-code` und aus `docker logs` gleich, Einrichtung über HTTP, Root-Anmeldung, Nutzerkonto anlegen, Nutzer hat keine Verwaltung; Upgrade-Test vom Produktions-Image: danach kein Admin, Einrichtungsmodus, Daten/Profile/Quellen der Nutzer unverändert.
- Doku: Erste Einrichtung (Code im Log finden – Unraid: Log-Symbol), Root vs. Nutzerkonten, Passwort-Reset, Quellen anlegen und vergeben; Erwähnungen des alten Bootstrap-Admins entfernt.

- [ ] Tests wie oben; Docs-Build grün; gitleaks; Commit.

### Task 5: Server des Betreibers

- [ ] Backup, Update ankündigen, Nutzer spielt das Image ein, Einrichtungscode aus dem Log/`docker exec tivio tivio setup-code`, Betreiber richtet Root ein, legt „Jellyfin Zuhause“ als Root-Quelle neu an und vergibt sie an `eckmeck10` und seine Profile; `doctor --public`; App-Test durch den Betreiber; Backup danach.

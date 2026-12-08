# Land und Sprache – Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land und Sprache des Servers einstellbar; TMDB-Region, Erscheinungsstatus und Altersfreigabe richten sich danach statt fest nach Deutschland.

**Architecture:** Zwei neue Werte in `tivio.tivio_settings` (`country`, `content_language`) mit Lesefunktion samt Cache; alle festen `DE`/`de-DE`-Vorgaben lesen sie. Altersfreigaben werden zu `(country, certification)` mit Reihenfolge aus TMDBs Zertifizierungslisten; Migration 39 überführt FSK-Werte als `DE`.

**Tech Stack:** Rust (axum, sqlx, askama), PostgreSQL-Migration 39, wiremock-Tests, Astro-Doku.

**Spec:** `docs/superpowers/specs/2026-12-08-land-sprache-design.md`

## Global Constraints

- Für einen Server mit `DE`/`de-DE` (Standard, auch ohne gespeicherte Einstellung) verhält sich alles **genau wie vorher** (gleiche TMDB-Anfragen, gleiche Filterergebnisse, gleiche Cache-Schlüssel für ungefilterte Reihen).
- Migration `database/migrations/00000000000039_land_sprache.sql` (0–38 nie ändern), idempotent, endet mit `NOTIFY pgrst, 'reload schema'`.
- Kinderschutz: eine Freigabe, die nicht sicher bekannt und ≤ Grenze im **gleichen Land** ist, gilt als nicht bestanden (Titel ausgeblendet). Unbekannte Stufen, fremdes Land, Fehler beim Laden der Stufenliste → ausgeblendet.
- Wikidata nur bei Land `DE`.
- Wo die App ihre Sprache mitschickt (z. B. Meta-Anfragen mit Sprache), bleibt deren Sprache maßgeblich; die Einstellung ersetzt nur feste Vorgaben.
- Root-Oberfläche im bestehenden Integrationen-Stil (aufklappbare Karte, Leiste für ungespeicherte Änderungen, de/en, Protokoll), Validierung mit Meldung und erhaltener Eingabe.

## Review Focus

1. `DE`/`de-DE`: byte-gleiche TMDB-Anfragen und Ergebnisse wie vorher (Tests mit gespeicherten Erwartungen).
2. Migration 39 überführt `max_fsk` und `title_ratings` korrekt, idempotent; alte JSON-Form `max_fsk` wird weiter gelesen.
3. Landwechsel: kein Titel rutscht durch eine Altersgrenze eines anderen Landes.
4. Stufenliste von TMDB nicht erreichbar → letzter guter Stand, sonst Titel ausgeblendet (nie durchgelassen).

---

### Task 1: Einstellung Land und Sprache, TMDB-Region und Erscheinungsstatus

**Files:** Create `services/tivio/src/locale.rs`; Modify `src/tivio_settings.rs`, `src/tmdb_discover.rs` (REGION, DEFAULT_LANGUAGE), `src/title_facts.rs` (release country order), `src/web/admin_integrations.rs` + Templates, i18n; Test `tests/locale.rs`, betroffene Tests in `tests/web_admin_integrations.rs`.

**Interfaces – Produces:** `pub async fn country(state) -> String` (Standard `DE`), `pub async fn content_language(state) -> String` (Standard `de-DE`), gecacht (Invalidierung beim Speichern); `pub fn release_countries(country) -> [country, "US"]` (ohne Duplikat bei `US`); Karte „Land und Sprache“ (Auswahllisten aus TMDB `configuration/countries`/`configuration/primary_translations` mit festem Rückfall), Speichern validiert, Protokolleintrag, verwirft betroffene Kataloge/Listen-Caches (Region/Sprache im Cache-Schlüssel nur wenn ≠ `DE`/`de-DE`, damit Focus 1 hält – oder gesamten Katalog-Cache leeren beim Wechsel).

- [ ] Tests: Standard ohne Einstellung = DE/de-DE und unveränderte Discover-Parameter; `AT` → `watch_region=AT`, Anbieterliste für AT; Erscheinungsstatus mit Land AT (AT → US → beliebig); Speichern/Validieren/Ablehnen, Root-only, CSRF, Protokoll.
- [ ] Commit `feat(land): Land und Sprache des Servers`.

### Task 2: Altersfreigabe nach Land

**Files:** Create `database/migrations/00000000000039_land_sprache.sql`, `src/certifications.rs`; Modify `src/home_source.rs` (Filters: `max_rating {country, certification}`, liest altes `max_fsk`), `src/title_facts.rs` (Freigabe je Land: manuell > TMDB Land > Wikidata nur DE; manuelle Freigaben mit Land+Stufe), `src/catalog_list.rs` (Vergleich über Stufenreihenfolge), `src/web/admin_home/*` (Auswahl der Stufen des Landes; Hinweis bei Filtern/Freigaben eines anderen Landes), `tests/assert-tivio-schema.sh`; Tests `tests/certifications.rs`, betroffene in `home_filters`, `title_facts`, `web_admin_home`.

**Interfaces – Produces:** `pub async fn ladder(state, kind, country) -> Result<Vec<Cert{certification, meaning, order}>, …>` (TMDB `/3/certification/{movie|tv}/list`, Cache 7 Tage, letzter guter Stand), `pub fn allows(ladder, have, max) -> Option<bool>` (None = unbekannt); Migration 39: `title_ratings` + `country text not null default 'DE'`, `certification text` (aus `fsk`), Filter-JSON `max_fsk:n` → `max_rating:{country:"DE",certification:"n"}` in `catalog_rows.filters` und `central_collection_folders.filters`.

- [ ] Tests: DE-Verhalten unverändert (bestehende FSK-Tests grün nach Umstellung); US-Leiter (G < PG < PG-13 < R < NC-17) mit Mock; fremdes Land im Filter → ausgeblendet; Stufenliste nicht erreichbar → letzter guter Stand bzw. ausgeblendet; Wikidata nur bei DE; Migration 39 (Schema-Abschnitt, idempotent); Seite zeigt Stufen des Landes.
- [ ] Commit `feat(land): Altersfreigabe nach Land`.

### Task 3: Doku

- [ ] de/en: Einstellung „Land und Sprache“, Wirkung (Anbieter, Erscheinungsstatus, Freigaben, Wikidata nur DE), Landwechsel; Startseite-Abschnitt anpassen (FSK → Freigabe des Landes); `npm run build`. Commit `docs(land): Land und Sprache`.

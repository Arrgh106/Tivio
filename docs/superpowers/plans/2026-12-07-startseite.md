# Startseite (Reihen, Sammlungen, Listen, Filter) – Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Root steuert die Startseite auf einer Seite „Startseite“: Reihen und saisonale Sammlungen, Quellen aus TMDB oder fremden Listen (MDBList, Trakt, TMDB-Listen) und Filter je Reihe (Erscheinungsstatus, Bewertung, Jahre, Sprache, Genres, FSK, Sortierung, Größe).

**Architecture:** Reihen (`tivio.catalog_rows`) und Sammlungsordner (`tivio.central_collection_folders`) bekommen eine gemeinsame Quelle (`source` JSON) und Filter (`filters` JSON). Ein neues Modul baut aus Quelle + Filtern die geordnete Titelliste (TMDB-Discover mit Filterparametern bzw. Listen-Abruf + Nachfiltern über gecachte Titel-Fakten) und füllt nach bis zur Größe; die vorhandene lazy, append-only Liste (`catalog_list.rs`) mit Cache/last-good/Pacer/Bulk-Spur wird weiterverwendet. Altersfreigabe: TMDB DE → Wikidata P1981 → manuelle Freigabe von Root.

**Tech Stack:** Rust (axum, sqlx, askama, reqwest), PostgreSQL-Migration 38, wiremock-Tests, Astro-Doku.

**Spec:** `docs/superpowers/specs/2026-12-07-startseite-design.md` (inkl. „Nach der Prüfung entschieden“ 1–7).

## Global Constraints

- Bestehende Reihen und Sammlungen verhalten sich nach der Migration **genau wie vorher** (keine Filter, gleiche Quelle, gleiche Katalog-IDs `tivio-row-<id>`/`tivio-coll-<uuid>`).
- Migration `database/migrations/00000000000038_startseite.sql` (0–37 nie ändern), endet mit `NOTIFY pgrst, 'reload schema'`, neue Tabellen nur für `tivio_app`.
- Alle TMDB-/Listen-Abrufe über die vorhandenen Bausteine: Bulk-Spur + Pacer (`tmdb.rs`), Single-Flight (`flight.rs`), Begrenzung je Add-on-Schlüssel, letzter guter Stand 7 Tage, nie 5xx, keine Schlüssel in Logs/Antworten.
- Cache-Schlüssel jeder Liste enthalten Quelle **und** Filter.
- Auffüllen: höchstens 25 TMDB-Seiten bzw. 500 Listeneinträge je Liste.
- Altersfreigabe-Reihenfolge: manuell (Root) > TMDB DE > Wikidata (P1981 über IMDb P345). Ohne Freigabe bei aktivem FSK-Filter: Titel ausgeblendet und in „Ohne Freigabe“ gelistet.
- Erscheinungsstatus (nur Filme): `any` | `released` (digital 4, physisch 5, TV 6) | `released_or_cinema` (zusätzlich Kino 2/3 gestartet) | `cinema_only` (Kino gestartet, noch nicht 4/5/6). Länder: DE, sonst US, sonst frühestes beliebiges.
- Art einer Listen-Reihe: `movie` | `series` | `split` (zwei Reihen) | `mixed` (eine Reihe, Einträge mit eigenem `type`).
- Eingebaute Reihen: Quelle fest (TMDB), Filter einstellbar. Sammlungsordner: Filter nicht auf ergänzte Titel. Genre-Extra nur bei TMDB-Discover-Reihen.
- Root-Seiten im bestehenden Muster (Reiter, aufklappbare Karten wie Integrationen, Leiste für ungespeicherte Änderungen, ohne JS nutzbar, Ablehnungen mit Meldung und erhaltener Eingabe, Protokoll, de/en, 16 px auf Touch).

## Review Focus

1. Migration: eine bestehende Reihe/Sammlung liefert danach exakt dieselbe Seite (Test mit gespeicherten Seiten vorher/nachher).
2. Liste mit 0 Treffern nach Filtern → leere Reihe 200, kein Endlos-Nachladen (Obergrenzen greifen).
3. MDBList/Trakt/TMDB nicht erreichbar oder Liste gelöscht → letzter guter Stand, Seite zeigt Fehler beim Speichern verständlich.
4. FSK-Filter: Titel ohne jede Freigabe erscheinen nie; manuelle Freigabe wirkt sofort (Cache verworfen).
5. Gemischte Reihe: jeder Eintrag hat korrekten `type`; Öffnen per `meta` funktioniert für beide Arten.

---

### Task 1: Modell und Migration

**Files:** Create `database/migrations/00000000000038_startseite.sql`, `services/tivio/src/home_source.rs`; Modify `src/catalog.rs`, `src/central_collections.rs`, `tests/assert-tivio-schema.sh`; Test `tests/home_source.rs`.

**Interfaces – Produces:**
- Migration: `catalog_rows.source jsonb`, `catalog_rows.filters jsonb not null default '{}'`, `central_collection_folders.source jsonb`, `central_collection_folders.filters jsonb not null default '{}'`; `kind` erlaubt zusätzlich `mixed`; Tabelle `tivio.title_ratings(kind, stremio_id, fsk smallint, set_by text, set_at)` (manuelle Freigaben); Tabelle `tivio.title_facts(kind, tmdb, facts jsonb, fetched_at)` (dauerhafter Cache der Titel-Fakten, Neuabruf nach 30 Tagen). Bestehende Zeilen: `source` aus `template`/`params` bzw. `rule` abgeleitet, `filters='{}'`.
- `pub enum Source { Tmdb { template: String, params: Value }, List { provider: ListProvider, id: String, url: String, name: String } }`, `pub enum ListProvider { Mdblist, Trakt, Tmdb }`, `pub struct Filters { release: ReleaseStatus, min_rating: Option<f32>, min_votes: Option<u32>, year_from/year_to: Option<u16>, language: Option<String>, genres_in: Vec<u32>, genres_out: Vec<u32>, max_fsk: Option<u8>, sort: Sort, hide_without_poster: bool, limit: Option<u32> }`, `pub fn parse_list_url(url: &str) -> Option<(ListProvider, String)>`; serde für beide, Validierung (`Filters::validate`).

- [ ] Tests: `parse_list_url` (mdblist.com/lists/u/x, trakt.tv/users/u/lists/x, themoviedb.org/list/123, mit/ohne `www`, Query/Slash), Filters-Validierung (Jahr von > bis, FSK ∉ {0,6,12,16,18}), Serde-Rundweg; Schema-Abschnitt: Migration leitet `source` korrekt ab, idempotent.
- [ ] Implementieren, Tests grün, Commit `feat(startseite): Quelle und Filter im Modell (Migration 38)`.

### Task 2: Fremde Listen abrufen

**Files:** Create `src/lists.rs`; Modify `src/integrations` bzw. `tivio_keys` (Trakt-Client-ID lesen); Test `tests/lists.rs`.

**Interfaces – Produces:** `pub async fn fetch(state, provider, id, deadline) -> Result<ListPage { name, items: Vec<ListItem { kind: Kind, imdb: Option<String>, tmdb: Option<u64>, tvdb: Option<u64>, rank: u32 }> }, ListError>` (MDBList `GET https://api.mdblist.com/lists/{user}/{slug}/items?apikey=…` bzw. per ID; Trakt `GET https://api.trakt.tv/users/{user}/lists/{slug}/items` mit `trakt-api-key: <client id>`, `trakt-api-version: 2`; TMDB `GET /3/list/{id}` bzw. v4 falls nötig), höchstens 500 Einträge, Bulk-Spur/Pacer, 3 h Cache, last-good 7 Tage; `ListError::{NoAccess, NotFound, Unreachable}`.

- [ ] Tests mit wiremock je Anbieter (gemischte Liste, Seiten, 401/404, Zeitlimit), keine Schlüssel in Fehlern.
- [ ] Implementieren, Commit `feat(startseite): Listen von MDBList, Trakt und TMDB`.

### Task 3: Titel-Fakten und Altersfreigabe

**Files:** Create `src/title_facts.rs`; Test `tests/title_facts.rs`.

**Interfaces – Produces:** `pub async fn facts(state, kind, tmdb) -> Result<Facts { release: ReleaseDates (je Land Typen+Daten), rating, votes, genres, original_language, poster, year }, …>` (TMDB `movie/{id}?append_to_response=release_dates` bzw. `tv/{id}?append_to_response=content_ratings`, Tabelle `tivio.title_facts`), `pub async fn fsk(state, kind, stremio_id, tmdb) -> Option<u8>` (manuell > TMDB DE > Wikidata SPARQL `P345`→`P1981`, Wikidata-Ergebnis in `title_facts` speichern; User-Agent „Tivio (+https://github.com/Arrgh106/Tivio)“), `pub fn release_status(facts, today) -> {Released, Cinema, Upcoming}` nach DE→US→beliebig.

- [ ] Tests: Freigabe-Reihenfolge, Wikidata gemockt (Treffer, kein Treffer, Fehler → None, nicht gespeichert), Erscheinungsstatus-Matrix, Länder-Rückfall.
- [ ] Implementieren, Commit `feat(startseite): Titel-Fakten und Altersfreigabe`.

### Task 4: Filter und Auffüllen

**Files:** Modify `src/catalog.rs`, `src/catalog_list.rs`, `src/central_collections.rs`, `src/tmdb_discover.rs`; Test `tests/home_filters.rs`.

**Interfaces:** TMDB-Discover-Reihen setzen Filter als Parameter (`with_release_type`+`region`, `primary_release_date.lte`, `vote_average.gte`, `vote_count.gte`, `with_original_language`, `with_genres`/`without_genres`, `certification_country=DE`+`certification.lte` bei Filmen); feste TMDB-Listen (Trending, Now Playing …) und Listen-Quellen filtern nach über `title_facts`/`fsk`; Auffüllen bis `limit`/Seite (Obergrenzen siehe Constraints); `split` erzeugt zwei Reihen beim Speichern (Task 6), `mixed` liefert Einträge mit eigenem `type`; Cache-Schlüssel mit Quelle+Filtern. Ergänzte Titel in Ordnern ungefiltert.

- [ ] Tests: Review-Focus 1, 2, 4, 5; Erscheinungsstatus über Discover-Parameter; Nachfilter für Trending; FSK-Ausblenden.
- [ ] Implementieren, Commit `feat(startseite): Filter und Auffüllen`.

### Task 5: Trakt-Client-ID

**Files:** Modify `src/web/admin_integrations.rs` + Template, `tivio_keys`, i18n; Test `tests/web_admin_integrations.rs` (nur betroffene Tests).

- [ ] Feld „Trakt (Listen)“ auf Zugänge: Client-ID versiegelt, nur Tivio, „Verbindung testen“ (`GET https://api.trakt.tv/lists/trending?limit=1` mit Header).
- [ ] Commit `feat(startseite): Trakt-Client-ID für Listen`.

### Task 6: Seite „Startseite“

**Files:** Create `src/web/admin_home.rs` + Templates; Remove/redirect `admin_catalogs.rs`, `admin_central_collections.rs` Routen (Adressen leiten auf die neuen Reiter); Modify `layout.rs` (ein Menüpunkt „Startseite“), i18n, CSS; Test `tests/web_admin_home.rs` (übernimmt die Tests der alten Seiten).

- Reiter „Reihen“ (Filme/Serien/Gemischt), „Sammlungen“, „Ohne Freigabe“ (Titel ohne FSK mit Eingabefeld, speichert in `title_ratings`, verwirft betroffene Caches).
- Je Reihe/Ordner aufklappbare Karte: Name, an/aus, Reihenfolge, Quelle (Vorlage oder Listen-Adresse mit erkanntem Anbieter + Listenname), Art (Filme/Serien/beides getrennt/gemischt), Filterfelder, Vorschau erste 20; Hinweise bei fehlendem MDBList-Schlüssel / Trakt-Client-ID; Hinweis bei „gemischt“ bis App-Bestätigung.
- [ ] Tests: Speichern/Validieren/Ablehnen mit Meldung, Liste prüfen beim Speichern, `split` erzeugt zwei Reihen, alte Adressen leiten weiter, Root-only, CSRF.
- [ ] Statische Vorschau (390/1280 px) erzeugen; Commit `feat(startseite): Seite Startseite`.

### Task 7: Doku und App-Vertrag

- [ ] Verwaltungs-Anleitung de/en (Startseite statt Kataloge/Sammlungen, Listen, Filter, Freigaben, Trakt-Client-ID), App-Vertrag Teil C: gemischte Reihen (`type` je Eintrag), Kataloge können leer sein; `npm run build`. Commit `docs(startseite): Anleitung und Vertrag`.

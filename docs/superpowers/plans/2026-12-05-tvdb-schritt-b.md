# TVDB Schritt B – Tivio liefert Serien-Folgenlisten – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Das Tivio-Add-on liefert `meta` für Serien (TVDB-Folgenliste in der Reihenfolge der Bibliothek, feste Folgen-Kennung `…:tvdb:<id>`, „vorhanden“), löst diese Kennung in allen Quellen auf und speichert Gesehen mit Folgen-Kennung.

**Architecture:** Neues Modul `series_meta` baut die `meta`-Antwort aus `tvdb.rs` (+ zentraler TMDB-Schlüssel), `series_order` bestimmt/speichert die Reihenfolge je Serie (instanzweit, Root-Override), `addon.rs` bekommt die `meta`-Route und das Kennungsformat, die Provider lösen `tvdb_episode` direkt bzw. über die Reihenfolge ihrer Quelle auf, Xtream über eine TVDB→TMDB-Zuordnung.

**Tech Stack:** Rust (axum, reqwest, sqlx, tokio, wiremock, jiff), Postgres-Migration, askama-Templates, Astro-Doku.

**Spec:** `docs/superpowers/specs/2026-12-05-tvdb-schritt-b-design.md`

## Global Constraints

- Folgen-Kennung exakt `"<serienkennung>:tvdb:<TVDB-Folgen-Id>"`, Serienkennung `tt…` oder `tvdb:<Serien-Id>`.
- Manifest `resources`: `["stream", {"name":"meta","types":["series"],"idPrefixes":["tt","tvdb:"]}]`; `idPrefixes` des Streams zusätzlich `tvdb:`; `types` enthält `series`.
- `meta` ohne lesbaren TVDB-Zugang, bei unbekanntem/gesperrtem Schlüssel, bei TVDB-Fehler oder nach **4 s** → 404; Fehlschläge/„nicht gefunden“ **2 min** merken; Folgenlisten/Serieninfos **1 Tag**.
- „Ausstrahlung“ = TVDB `default`; DVD = `dvd`; absolut = `absolute`. Reihenfolge-Werte in DB/JSON: `aired|dvd|absolute`.
- Sprache: zentraler TMDB-Sprach-Standard (Root), sonst `deu`; Rückfall `eng`.
- `tt…:S:E` bleibt Ausstrahlung (Schritt A unverändert).
- Keine Schlüssel/Tokens/Credential-URLs in Logs oder Antworten. Texte/Doku de + en. Image generisch (ohne TVDB-Zugang alles wie heute).
- Commits deutsch mit Trailern `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` und `Claude-Session: https://claude.ai/code/session_012APdKeEKzRnFSa4Dvk85jC`.
- Gate (Speicher knapp): `CARGO_BUILD_JOBS=2 cargo fmt --check`, `CARGO_BUILD_JOBS=2 cargo clippy --all-targets -- -D warnings`, betroffene Test-Binaries mit `-- --test-threads=2`; volle Suite in CI. DB-Tests: `bash scripts/test-db.sh up`.

## Review Focus

1. Serie, die TVDB nicht kennt / ohne IMDb-Treffer → `meta` 404 schnell, App fällt auf Cinemeta zurück (Test in Task 3).
2. Bibliothek in Ausstrahlung, TVDB-Liste hat Doppelfolge-Teile → Teil 2 spielt die Doppelfolge (Schritt-A-Regeln greifen auch für `…:tvdb:`-Anfragen) (Test in Task 4).
3. Zwei Bibliotheksquellen mit unterschiedlicher Reihenfolge → Anzeige nach der Quelle mit mehr Folgen, Streams aus beiden richtig (Test in Task 2 + 4).
4. Root ändert Reihenfolge einer Serie → nächste `meta`-Antwort und Stream-Auflösung nutzen sie sofort (Zwischenspeicher wird für die Serie verworfen) (Test in Task 5).
5. App schickt Gesehen ohne `video_id` (alte Version) → wird wie heute gespeichert, nichts bricht (Test in Task 6).

---

### Task 1: TVDB-Client – Serieninfos und Folgendetails

**Files:** Modify `services/tivio/src/tvdb.rs`; Test `services/tivio/tests/tvdb.rs`.

**Interfaces – Produces:**
- `Episode` zusätzlich: `overview: Option<String>`, `image: Option<String>`, `runtime: Option<u32>` (Minuten).
- `pub struct SeriesInfo { pub id: u64, pub name: String, pub overview: Option<String>, pub year: Option<String>, pub poster: Option<String>, pub background: Option<String>, pub genres: Vec<String>, pub imdb: Option<String>, pub orders: Vec<String> /* aus seasonTypes: "default","dvd","absolute",… */ }`
- `pub async fn series_info(&self, creds: &Credentials, series_id: u64, lang: &str, deadline: Instant) -> Result<SeriesInfo, TvdbError>` – `/series/{id}/extended?meta=translations&short=true`, Übersetzung `lang`, sonst `eng`, sonst Originalname; Zwischenspeicher 1 Tag, Fehler 2 min (wie `series_episodes`).
- `series_episodes` liefert Titel/Beschreibung in `lang` mit Rückfall `eng` (zweiter Abruf nur für fehlende Felder, auch zwischengespeichert).

- [ ] Tests (wiremock): `series_info_takes_translation_then_english`, `series_info_reads_season_types_and_imdb`, `episode_carries_overview_image_runtime`, `series_info_cached_and_failure_remembered`. FAIL sehen.
- [ ] Implementieren, grün, Gate. Commit `feat(tvdb): Serieninfos und Folgendetails`.

### Task 2: Reihenfolge je Serie (Erkennung, Speicher, Override)

**Files:** Create `database/migrations/00000000000030_series_order_and_watched_video.sql` (nur der `series_order`-Teil; Task 6 ergänzt dieselbe Datei), `services/tivio/src/series_order.rs` (+ `lib.rs`); Modify `providers/jellyfin.rs`, `providers/plex.rs` (Folgenliste einer Serie mit TVDB-Ids öffentlich machen); Test `tests/series_order.rs`, `tests/assert-tivio-schema.sh`.

**Interfaces – Produces:**
- Tabelle `tivio.series_order(tvdb_series bigint PRIMARY KEY, override text NULL CHECK (override IN ('aired','dvd','absolute')), detected text NULL CHECK (…gleich…), detected_at timestamptz NULL, updated_at timestamptz NOT NULL DEFAULT now())`; Rechte nur `tivio_app`; Migration trägt ihre Version in `tivio_migrations.schema_migrations` ein.
- `pub enum Order { Aired, Dvd, Absolute }` mit `as_tvdb() -> &'static str` (`default|dvd|absolute`) und `as_str()` (`aired|dvd|absolute`).
- `pub struct SourceEpisodes { pub source_id: Uuid, pub episodes: Vec<(u32 /*season*/, u32 /*episode*/, Option<u64> /*tvdb*/)> }` – Jellyfin/Plex: `pub(crate) async fn series_episodes_with_tvdb(&self, series ids…) -> Result<Vec<(u32,u32,Option<u64>)>, …>` (vorhandene leichte Listen wiederverwenden).
- `pub fn score(order_list: &[tvdb::Episode], lib: &[(u32,u32,Option<u64>)]) -> usize` – Anzahl Bibliotheksfolgen, deren (S,E) in `order_list` dieselbe TVDB-Id hat.
- `pub fn pick(scores: &[(Order, usize)]) -> Order` – höchster Wert, Gleichstand/alle 0 → `Aired`.
- `pub async fn effective(state: &AppState, tvdb_series: u64, imdb: Option<&str>) -> Effective` mit `pub struct Effective { pub order: Order, pub source: OrderSource /* Auto|Admin */, pub per_source: HashMap<Uuid, Order> }` – Override gewinnt; sonst Erkennung je Instanz-Bibliotheksquelle (alle Jellyfin/Plex-Quellen der Instanz, nicht profilbezogen), Anzeige-Reihenfolge = die der Quelle mit den meisten Folgen; Ergebnis in `series_order.detected` (1 Tag gültig).
- `pub async fn set_override(db, tvdb_series, Option<Order>)` und `pub fn forget(tvdb_series)` (verwirft Zwischenspeicher).

- [ ] Tests: `score_and_pick` (Einheit: SG-1-Echtdaten aus Spec-Tabelle gegen DVD-Liste mit 7497869 → DVD gewinnt; Ausstrahlungs-Bibliothek → Aired; leer → Aired), `override_beats_detection` (DB), `two_sources_different_orders_display_uses_bigger` (wiremock Jellyfin+Plex), Schema-Assert der Tabelle. FAIL sehen.
- [ ] Implementieren, grün, Gate. Commit `feat: Reihenfolge je Serie erkennen und festlegen`.

### Task 3: `meta`-Ressource

**Files:** Create `services/tivio/src/series_meta.rs`; Modify `src/addon.rs` (Route `/addon/{key}/meta/{kind}/{id}`, Manifest, `idPrefixes`); Test `tests/series_meta.rs`, `tests/addon.rs`.

**Interfaces – Consumes:** Task 1 `series_info`, `series_episodes`; Task 2 `effective`; `tvdb_match`-Serienauflösung (IMDb→TVDB). **Produces:**
- `pub async fn build(state: &AppState, series_key: &SeriesKey) -> Result<Value, MetaError>`; `pub enum SeriesKey { Imdb(String), Tvdb(u64) }`; `pub fn video_id(series_key: &SeriesKey, tvdb_episode: u64) -> String` (`"tt0118480:tvdb:7497869"` / `"tvdb:72449:tvdb:7497869"`).
- `pub async fn available_ids(state: &AppState, tvdb_series: u64, imdb: Option<&str>, tmdb: Option<u64>) -> HashSet<u64>` – TVDB-Folgen-Ids, die in einer Instanzquelle liegen: Jellyfin/Plex über TVDB-Ids bzw. Nummern in der Quell-Reihenfolge, Xtream über Task-4-Zuordnung, SMB über Ausstrahlungsnummern; Zwischenspeicher 6 h.
- JSON exakt nach Spec-Abschnitt „Schnittstelle“: `meta.id` wie angefragt, `videos[]` mit `id,title,season,episode,released,overview,thumbnail,runtime,available,tvdb_id,aired_season,aired_episode` (+`imdb_id` falls bekannt), `behaviorHints.tivio{order,order_source,attribution:"Daten von TheTVDB.com",attribution_url:"https://thetvdb.com"}`; `imdbRating`/`logo` nur über zentralen TMDB-Schlüssel (fehlt er → Felder weglassen).
- Ganze `meta`-Antwort global zwischenspeichern (Schlüssel Serie+Sprache), `series_order::forget` verwirft sie.

- [ ] Tests: `manifest_lists_meta_for_series`, `meta_sg1_dvd_order` (S1E1 = 7497869 „Das Tor zum Universum“, 21 Folgen Staffel 1, `aired_season/aired_episode` von 85752 = 1/3), `meta_without_tvdb_access_is_404`, `meta_unknown_series_404_fast_and_remembered`, `meta_slow_tvdb_404_after_4s` (Zeit pausiert), `meta_bad_key_404`, `meta_marks_available`, `meta_language_falls_back_to_english`. FAIL sehen.
- [ ] Implementieren, grün, Gate. Commit `feat(addon): meta für Serien aus TVDB`.

### Task 4: Stream-Auflösung der Folgen-Kennung in allen Quellen

**Files:** Modify `src/addon.rs` (`parse_id`), `src/providers/mod.rs` (`MediaRef::Episode` + Feld `by_id: bool` oder eigene Variante), `providers/jellyfin.rs`, `providers/plex.rs`, `providers/xtream.rs`, `providers/smb*.rs`; Create `src/tmdb_episode_map.rs` (TVDB-Folge → TMDB S/E); Test `tests/{addon,jellyfin,plex,xtream}.rs`, `tests/tmdb_episode_map.rs`.

**Interfaces – Consumes:** Task 2 `effective().per_source`, Task 1 Listen. **Produces:**
- `parse_id("series","tt0118480:tvdb:7497869")` → Episode mit `imdb`, `tvdb_episode: Some(7497869)`, `by_id: true`, `season/episode` = 0 bis aufgelöst.
- Vor der Quellsuche: Serie, Ausstrahlungs-(S,E) und `aired_ids` aus der TVDB-Ausstrahlungsliste füllen (dieselben Felder wie Schritt A), zusätzlich je Quelle die (S,E) in deren Reihenfolge.
- Jellyfin/Plex (Reihenfolge laut Spec-Festlegung 1): genaue TVDB-Id → sonst Nummer in der Reihenfolge dieser Quelle, nur wenn die Folge dort keine andere TVDB-Id der Serie trägt → sonst Schritt-A-Regeln.
- `pub async fn tmdb_episode(state, tmdb_series: u64, tvdb_episode: &tvdb::Episode /*aired*/, aired_list: &[tvdb::Episode]) -> Option<(u32,u32)>` – TMDB-Staffellisten (zentraler Schlüssel), Zuordnung per Ausstrahlungsdatum (±1 Tag), Gleichstand → Position; Doppelfolge: beide Teile → dieselbe TMDB-Folge; 1 Tag Zwischenspeicher. Xtream nutzt das, sonst Ausstrahlungsnummer.
- SMB: Ausstrahlungsnummer.

- [ ] Tests: `parse_tvdb_episode_id` (beide Serienformen, Müll → None), Jellyfin/Plex `by_id_sg1_dvd_library` (7497869 → S01E01, 85752 → S01E02), `by_id_aired_library_double_part_two` (Review Focus 2), `by_id_numbers_in_source_order_without_ids`, `two_sources_both_resolve` (Review Focus 3); Xtream `by_id_maps_through_tmdb_dates` (TMDB fasst Pilot zusammen → Teil 1 und 2 → S1E1), `by_id_without_tmdb_uses_aired_numbers`; `tt…:S:E` unverändert (bestehende Tests grün). FAIL sehen.
- [ ] Implementieren, grün, Gate. Commit `feat(quellen): Folgen über feste Kennung auflösen`.

### Task 5: Root-Seite „Serien-Reihenfolge“

**Files:** Create `src/web/admin_series_order.rs`, `templates/admin_series_order.html`; Modify `src/web/layout.rs` (Verwaltungsmenü nach „Integrationen“), `src/i18n/{de,en}.rs`, Routen; Test `tests/web_admin_series_order.rs`.

**Interfaces – Consumes:** Task 2 `effective`, `set_override`, `forget`; Task 1 `series_info` (Name). **Produces:** Seite `/manage/series-order` (nur Root, CSRF): Suche nach IMDb-Id, TVDB-Id oder Name (TVDB-Suche), Zeile je Serie mit Name, erkannter Reihenfolge, Auswahl „Automatisch / Ausstrahlung / DVD / Absolut“ (nur angebotene Reihenfolgen aus `orders`), Liste aller Serien mit Override; Speichern über die bestehende Speicher-Leiste; Stil wie Integrationen (Karten, Schalter-/Auswahl-Zeilen), Handy ohne Querscrollen, iPhone-16px-Regel.

- [ ] Tests: `only_root_sees_page`, `search_shows_detected_order`, `save_override_changes_next_meta` (Review Focus 4: danach liefert `meta` neue Reihenfolge), `reset_to_auto`, `csrf_required`. FAIL sehen.
- [ ] Implementieren, grün, Gate, kurze Vorschau-Screenshots (360/430/1366 px). Commit `feat(web): Serien-Reihenfolge verwalten`.

### Task 6: Gesehen mit Folgen-Kennung

**Files:** Modify `database/migrations/00000000000030_series_order_and_watched_video.sql` (Teil 2), `src/web/sync_data.rs` (Anzeige), `tests/assert-tivio-schema.sh`; Test `tests/web_sync_data.rs` bzw. vorhandene Sync-Tests.

**Interfaces – Produces:**
- `public.watched_items.video_id text NULL`; Ereignis-/Delta-Tabelle entsprechend; `sync_push_watched_items` übernimmt `video_id` aus dem JSON (fehlend → NULL); Eindeutigkeit für Folgen: bei gesetztem `video_id` über (`user_id`,`profile_id`,`content_id`,`video_id`), sonst wie heute; `sync_pull_watched_items` und `sync_pull_watched_items_delta` liefern `video_id` (neue Spalte am Ende der Rückgabe; Signaturen sonst unverändert, sodass alte Apps weiterlaufen). Sicherheitseinstellungen wie die bestehenden Funktionen (`00000000000004_function_security.sql`).
- Seiten Gesehen/Fortschritt: bei `…:tvdb:<id>` Titel und Staffel/Folge aus dem `meta`-Zwischenspeicher (Task 3), sonst wie heute.

- [ ] Tests: `push_with_video_id_roundtrips`, `push_without_video_id_like_before` (Review Focus 5), `two_episodes_same_numbers_different_video_id_both_kept`, `pages_show_tvdb_episode_title`. FAIL sehen.
- [ ] Implementieren, grün, Gate. Commit `feat(sync): Gesehen mit Folgen-Kennung`.

### Task 7: Doku und App-Vertrag

**Files:** `docs-site/src/content/docs/{,de/}guides/sources.md` (Serien-Folgenlisten, Reihenfolge, Xtream), `docs-site/src/content/docs/{,de/}guides/administration.md` (Seite Serien-Reihenfolge), neu `docs-site/src/content/docs/{,de/}reference/app-contract-series.md` (Schnittstelle exakt wie Spec + Beispiel-JSON SG-1). `npm run build`. Commit `docs: Serien-Folgenlisten und App-Vertrag`.

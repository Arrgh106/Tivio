# Mediathek als Quelle – Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Neuer Quellentyp `mediathek`: Für Filme und Serienfolgen, die gerade in einer öffentlich-rechtlichen Mediathek liegen, liefert das Tivio-Add-on zusätzliche Streams direkt vom Sender, gefiltert nach der Geosperre am Standort des Geräts.

**Architecture:** Tivio lädt die MediathekView-Filmliste alle 6 h, filtert sie streamend auf Film-/Folgen-Kandidaten und hält einen installationsweiten Index im Speicher (`AppState.mediathek_index`). Ein `StreamProvider` `Mediathek` ordnet bei jeder Anfrage über TMDB-/TVDB-Daten (Titel, Jahr, Laufzeit, Folgennamen) zu. Das Add-on bestimmt das Land des Geräts (Heimnetz → Land des Servers, sonst DB-IP-Lite-Datenbank) und filtert Streams mit Geosperre.

**Tech Stack:** Rust (axum, sqlx, askama, serde_json, reqwest), neue Crates für xz und mmdb, PostgreSQL-Migration 42, wiremock-Tests, Astro-Doku.

**Spec:** `docs/superpowers/specs/2026-12-13-mediathek-quelle-design.md`

## Global Constraints

- Kein Video über Tivio: Mediathek-Adressen werden nie umgeschrieben (kein Play-Link; `play_link` greift ohnehin nur bei `home_url`, die Mediathek hat keine – so lassen).
- **Ein falscher Treffer ist schlimmer als keiner**: Jede Mehrdeutigkeit → leere Liste.
- Nach außen geht nur der Abruf der Filmliste (`https://liste.mediathekview.de/Filmliste-akt.xz`, höchstens alle 6 h, mit `If-Modified-Since`) und wie bisher TMDB/TVDB. Keine Anfrage pro Titel an Dritte, keine Online-Geo-Abfrage.
- Ohne fertigen Index antwortet die Mediathek sofort mit `Ok(vec![])` (zählt als „geantwortet, nichts gefunden“ für `all_answered`).
- Bestehende Quellen verhalten sich **byte-gleich** wie vorher (Labels, Reihenfolge, Anfrage-Einträge).
- Filter: Dauer ≥ 18 min; Laufzeit ±12 %; Jahr ±1; Auffrischung 6 h; Index-Ziel < 100 MB.
- Migration `database/migrations/00000000000042_mediathek.sql` (0–41 nie ändern), idempotent, endet mit `NOTIFY pgrst, 'reload schema'`.
- Texte de/en, deutsche Bezeichnungen wie in der bestehenden Oberfläche; Protokolleinträge wie bei anderen Quellen.
- Lizenzhinweise: DB-IP Lite (CC BY 4.0, „IP Geolocation by DB-IP“), MediathekView-Filmliste, Mediastrm/Chrizz (MIT) in `NOTICE`.

## Review Focus

1. **Abruf schlägt fehl oder Datei ist kaputt** (Timeout, 5xx, abgeschnittene xz-Datei, ungültiges JSON mitten in der Liste): alter Index bleibt unverändert in Betrieb, Status zeigt den Fehler. → Test in Task 2.
2. **Geräteadresse fehlt, ist IPv6 oder IPv4-gemappt (`::ffff:1.2.3.4`)**: IPv4-gemappt wird wie IPv4 behandelt; fehlt sie, wird geliefert mit Hinweis. → Test in Task 5.
3. **Titel mit Umlauten, ß, Akzenten, Satzzeichen** (`Amélie`, `Die fabelhafte Welt der Amélie`, `Straße`, `Ödipussi`, `M – Eine Stadt sucht einen Mörder`): Normalisierung macht beide Seiten gleich. → Test in Task 1.
4. **Gleicher Titel, verschiedene Filme** (Remake mit gleichem Titel, Jahre > 1 auseinander): nichts liefern; gleicher Film bei zwei Sendern + AD-Fassung: alle liefern. → Test in Task 4.
5. **Anfrage während der Auffrischung**: Der Index wird atomar ersetzt (`Arc`-Tausch), eine Anfrage sieht nie einen halb gebauten Index. → Test in Task 2.

---

### Task 1: Filmliste lesen und filtern

**Files:** Create `services/tivio/src/mediathek/mod.rs`, `src/mediathek/filmliste.rs`, `src/mediathek/normalize.rs`, `src/geo.rs`; Modify `src/lib.rs` (`pub mod mediathek; pub mod geo;`), `Cargo.toml` (xz-Crate, z. B. `liblzma` oder reines `lzma-rs` – nach Build-Umgebung des Images, statisch linkbar); Test `tests/mediathek_filmliste.rs`, Fixture `tests/fixtures/mediathek/filmliste-sample.json` (≈ 40 echte Zeilen aus der Liste vom 2026-12-13: 8 Mile/3sat, 4 Tatort-Einträge inkl. AD/klare Sprache, ein Arte-Film, ein Remake-Paar, eine Tagesschau, ein Trailer, eine SRF-Zeile, eine Zeile mit leerem Sender/Thema, eine mit `n|rest`-HD-URL).

**Interfaces – Produces:**
- `pub struct Entry { channel: Arc<str>, topic: Arc<str>, title: String, key_title: String, key_topic: String, key_episode: String, year: Option<u16>, duration_secs: u32, geo: GeoScope, variant: Variant, url: String, url_hd: Option<String>, url_low: Option<String>, subtitle: Option<String> }`
- `pub enum Variant { Normal, AudioDescription, PlainLanguage, SignLanguage, Original }`
- `pub fn read_filmliste<R: Read>(r: R, keep: impl FnMut(Entry)) -> anyhow::Result<ListMeta>` – streamend (eigener serde-`Visitor` über das Objekt mit wiederholtem Schlüssel `"X"`, nie die ganze Liste im Speicher); erbt leeres `Sender`/`Thema` vom Vorgänger; löst `Url Klein`/`Url HD` der Form `<n>|<rest>` als `url[..n] + rest` auf; `ListMeta { created: String }` aus dem ersten `"Filmliste"`-Eintrag.
- `pub fn is_candidate(channel, topic, title, duration_secs) -> bool` – Dauer ≥ 18 min, Sender-Positivliste, Ausschluss Nachrichten-/Magazin-Themen und Trailer/Teaser/Hörfassung. Positivliste: `ARD, BR, HR, MDR, NDR, RBB, SR, SWR, WDR, ONE, ZDF, ZDFneo, ZDFinfo, 3Sat, ARTE.DE, ARTE.FR, ORF, SRF, KiKA, PHOENIX`. Ausschluss-Themen (normalisiert, Startwert): `tagesschau, tagesthemen, heute, heute journal, zdf spezial, brennpunkt, morgenmagazin, mittagsmagazin, nachtmagazin, sportschau, wetter`.
- `pub fn variant_of(title) -> (Variant, String /*Titel ohne Zusatz*/)` – erkennt `(Audiodeskription)`, `(klare Sprache)`, `(mit Gebärdensprache)`/`(DGS)`, `(OV)`/`(Originalversion)`/`(OmU)`.
- `pub fn year_of(title, description) -> Option<u16>` – aus `- Spielfilm, USA 2002`, `(2014)`, Beschreibung `Fernsehfilm Deutschland 2014`, `Spielfilm, Österreich 2013`; Bereich 1900..=aktuelles Jahr+1.
- `normalize::key(s) -> String` – Kleinschreibung, NFKD-Akzente weg, `ß→ss`, `ä/ö/ü→a/o/u` (gleich wie Akzente), Satzzeichen/Gedankenstriche → Leerzeichen, Mehrfach-Leerzeichen zu einem, Artikel nicht entfernen; `normalize::strip_suffixes(title)` trennt `- Spielfilm, <Land> <Jahr>`, `(<Jahr>)`, Fassungszusätze ab.
- In diesem Task `src/geo.rs` anlegen mit `pub enum GeoScope { Unrestricted, Only(Vec<String>) }` und `pub fn GeoScope::parse(field: &str, channel: &str) -> GeoScope`: leer → `Unrestricted`, sonst die durch `-` getrennten Codes; Kanal `SRF` mit leerem Feld → `Only(["CH"])`. Task 5 ergänzt `allows`, `hint` und die Länderbestimmung in derselben Datei.

- [ ] Tests (alle gegen die Fixture): Anzahl Kandidaten; 8 Mile → `year 2002`, `duration 6353`, `geo DE-AT-CH`, HD-URL aufgelöst; Tatort-AD → `Variant::AudioDescription`, `key_episode` gleich dem der Normalfassung; Tagesschau/Trailer nicht übernommen; geerbter Sender/Thema; SRF-Zeile → Geo `CH`; Normalisierung: `key("Amélie") == key("Amelie")`, `key("Straße") == key("Strasse")`, `key("M – Eine Stadt sucht einen Mörder") == key("M - Eine Stadt sucht einen Morder")`; `year_of` für alle vier Muster und `None` ohne Jahr.
- [ ] Run `cargo test --test mediathek_filmliste` → FAIL, dann implementieren, dann PASS.
- [ ] Commit `feat(mediathek): Filmliste lesen und filtern`.

### Task 2: Index und Auffrischung

**Files:** Create `src/mediathek/index.rs`; Modify `src/lib.rs` (`AppState.mediathek_index: Arc<MediathekIndexCache>`, Default), `src/main.rs` (Hintergrund-Task starten), `src/config.rs` (`TIVIO_MEDIATHEK_LIST_URL`, Standard `https://liste.mediathekview.de/Filmliste-akt.xz`; nur für Tests überschreibbar); Test `tests/mediathek_index.rs` (wiremock liefert die xz-gepackte Fixture aus Task 1), Messskript `scripts/mediathek-measure.sh` (ruft einen `#[ignore]`-Test `measure_real_list` mit der echten Liste auf, gibt Einträge, RSS-Zuwachs, Parsezeit aus).

**Interfaces:**
- Consumes: `read_filmliste`, `is_candidate`, `Entry` (Task 1).
- Produces:
  - `pub struct MediathekIndex { by_title: HashMap<String, Vec<u32>>, by_topic: HashMap<String, Vec<u32>>, entries: Vec<Entry> }` mit `pub fn by_title(&self, key) -> impl Iterator<Item=&Entry>`, `pub fn by_topic(&self, key) -> impl Iterator<Item=&Entry>`, `pub fn len()`.
  - `pub struct MediathekIndexCache` mit `pub fn current(&self) -> Option<Arc<MediathekIndex>>` (nie blockierend), `pub fn status(&self) -> MediathekStatus { loaded_at: Option<jiff::Timestamp>, list_created: Option<String>, entries: usize, last_error: Option<String> }`, `pub async fn refresh(&self, client: &reqwest::Client, url: &Url) -> anyhow::Result<()>`.
  - `pub async fn run_refresh_loop(state: AppState)` – läuft nur, solange eine Quelle vom Typ `mediathek` existiert (prüft vor jedem Lauf per DB); Intervall 6 h; erster Lauf sofort beim Start bzw. wenn Task 6 eine Quelle anlegt (`MediathekIndexCache::wake()`).
- Abruf mit `If-Modified-Since` (letztes `Last-Modified`); 304 → nur `loaded_at` bestätigen. Neuer Index wird vollständig gebaut, dann per `Arc`-Tausch (`std::sync::RwLock<Option<Arc<_>>>` oder `arc-swap`) gesetzt. Fehler → alter Index bleibt, `last_error` gesetzt (Text ohne URL-Details). Die gepackte Datei darf als `/config/cache/mediathek/Filmliste-akt.xz` zwischengespeichert werden (Entscheidung beim Bau; wenn ja: beim Start zuerst aus der Datei laden).

- [ ] Tests: erster Abruf baut Index (Anzahl wie Task 1); 304 behält Index; 500 → alter Index bleibt + `last_error`; abgeschnittene xz-Datei → alter Index bleibt; ungültiges JSON in Zeile 30 → alter Index bleibt (**Review Focus 1**); während `refresh` liefert `current()` den alten Index, danach den neuen, nie einen leeren (**Review Focus 5**: wiremock mit Verzögerung, parallel `current()` abfragen); ohne Mediathek-Quelle startet die Schleife keinen Abruf.
- [ ] `scripts/mediathek-measure.sh` lokal ausführen, Ergebnis (Einträge, MB, Sekunden) als Kommentar oben in `index.rs` festhalten; liegt der Speicher über 100 MB: Index verdichten (z. B. URLs ohne gemeinsames Präfix, `Box<str>`), bevor der Task abgeschlossen wird.
- [ ] Commit `feat(mediathek): Index der Filmliste mit Auffrischung`.

### Task 3: TMDB- und TVDB-Daten für die Zuordnung

**Files:** Modify `src/tmdb.rs` (`TitleMeta` bzw. neue Abfrage), `src/tvdb.rs` falls nötig; Test `tests/movie_meta.rs` bzw. neue `tests/mediathek_facts.rs` (wiremock).

**Interfaces – Produces** (in `src/mediathek/facts.rs`, gecacht über die vorhandenen TMDB/TVDB-Caches):
- `pub struct MovieFacts { titles: Vec<String> /*Sprache des Servers + Original, dedupliziert*/, year: Option<u16>, runtime_min: Option<u32> }`
- `pub async fn movie_facts(tmdb: &ScopedTmdb, tmdb_id: u64, lang: &str) -> Option<MovieFacts>` – TMDB `movie/{id}` liefert `title`, `original_title`, `release_date`, `runtime`.
- `pub async fn tmdb_same_title_movies(tmdb: &ScopedTmdb, title: &str, lang: &str) -> Option<usize>` – Anzahl TMDB-Suchtreffer mit exakt gleichem normalisierten Titel (für die Regel „ohne Jahr nur, wenn eindeutig“).
- `pub struct EpisodeFacts { series_titles: Vec<String>, episode_titles: Vec<String>, year: Option<u16> }`
- `pub async fn episode_facts(tmdb: &ScopedTmdb, tvdb: Option<&Tvdb>, req: &EpisodeRequest) -> Option<EpisodeFacts>` mit `EpisodeRequest { tmdb_series: Option<u64>, tmdb_numbers: Option<(u32,u32)>, tvdb_series: Option<u64>, tvdb_episode: Option<u64>, tvdb_aired_numbers: Option<(u32,u32)>, lang: String }`. TMDB-Folgenname über `tv/{id}/season/{s}` (`SeasonEpisode` um `name: Option<String>` erweitern) in Serversprache und `en-US`/Original; TVDB-Folgenname über `tvdb::series_episodes` (aired, `deu` und `eng`), gewählt per `tvdb_episode`-ID, sonst per `tvdb_aired_numbers`. **Jeder Dienst nur mit seinen eigenen IDs/Nummern.**

- [ ] Tests: `movie_facts` für 8 Mile (`titles` enthält „8 Mile“ einmal, `year 2002`, `runtime 110`); ohne TMDB-Schlüssel → `None`; `episode_facts` nur mit TMDB, nur mit TVDB, mit beiden (Namen vereinigt, dedupliziert); TVDB-Nummern werden nie an TMDB gesendet (wiremock: TMDB-Season-Endpunkt nur mit `tmdb_numbers` aufgerufen).
- [ ] Commit `feat(mediathek): Titel, Laufzeit und Folgennamen von TMDB und TVDB`.

### Task 4: Zuordnung

**Files:** Create `src/mediathek/matcher.rs`; Test `tests/mediathek_matcher.rs` (Index aus der Fixture von Task 1, Facts von Hand).

**Interfaces:**
- Consumes: `MediathekIndex` (Task 2), `MovieFacts`, `EpisodeFacts`, `tmdb_same_title_movies` (Task 3).
- Produces: `pub fn match_movie<'a>(idx: &'a MediathekIndex, f: &MovieFacts, title_unique: bool) -> Vec<&'a Entry>`; `pub fn match_episode<'a>(idx: &'a MediathekIndex, f: &EpisodeFacts) -> Vec<&'a Entry>`. Leere Liste bei Mehrdeutigkeit.
- Regeln (aus der Spec, verbindlich):
  - Film: `key_title` ∈ normalisierte `f.titles`; Laufzeit `|d − runtime| ≤ 12 %` (ohne `runtime_min` → leer); Eintrag mit Jahr: `|year − f.year| ≤ 1`; Eintrag ohne Jahr nur, wenn `title_unique`. Danach: nennen die übrigen Einträge Jahre, die untereinander > 1 auseinanderliegen → leer.
  - Folge: `key_topic` ∈ normalisierte `f.series_titles`; `key_episode` ∈ normalisierte `f.episode_titles`; Jahr als Gegenprobe wenn beide bekannt (±1). Haben die übrigen Einträge verschiedene `key_episode` → leer. Nie über Sendedatum allein.
  - Ergebnis sortiert: `Variant::Normal` zuerst, dann übrige Fassungen; je URL nur einmal.

- [ ] Tests: 8 Mile → 3sat-Eintrag; Tatort „Mord ist die beste Medizin“ → Normal + AD + klare Sprache, Normal zuerst; Arte-Film über französischen Originaltitel; Remake-Paar (gleicher Titel, Jahre 1960/2020, beide ohne Laufzeitwiderspruch) → leer (**Review Focus 4**); gleicher Film bei 3sat und ZDF → beide; Eintrag ohne Jahr + `title_unique=false` → leer; Laufzeit 20 % daneben → leer; Folge mit zwei verschiedenen passenden Folgentiteln → leer.
- [ ] Commit `feat(mediathek): Zuordnung von Filmen und Folgen`.

### Task 5: Land des Geräts und Geosperre

**Files:** Modify `src/geo.rs` (aus Task 1), `src/config.rs` (`TIVIO_GEO_DB`, Standard `/usr/share/tivio/dbip-country-lite.mmdb`), `src/lib.rs` (`AppState.geo: Arc<CountryLookup>`), `Cargo.toml` (`maxminddb`); Test `tests/geo.rs` mit kleiner Test-mmdb (`tests/fixtures/geo/test-country.mmdb`, z. B. aus dem MaxMind-Testdaten-Repo, Lizenz prüfen und in der Fixture-README nennen).

**Interfaces – Produces:**
- `GeoScope` (Task 1) bekommt `pub fn allows(&self, country: &str) -> bool` (`EU` umfasst alle 27 EU-Länder) und `pub fn hint(&self) -> Option<String>` (`nur DE`, `nur DACH` für genau `DE-AT-CH`, sonst `nur DE/AT/CH/EU` …; en: `DE only`, `DACH only`).
- `pub struct CountryLookup` – `pub fn open(path) -> Self` (fehlende Datei: loggt einmal Warnung, liefert immer `None`), `pub fn country(&self, ip: IpAddr) -> Option<String>` (IPv4-gemappte IPv6 vorher `to_canonical()`).
- `pub async fn device_country(state: &AppState, ip: Option<IpAddr>) -> Option<String>` – `state.home.is_home(ip)` → `locale::country(state)`; sonst private/Loopback → `locale::country(state)`; sonst `state.geo.country(ip)`; `None` wenn nicht bestimmbar.

- [ ] Tests: Matrix `GeoScope` × Land (`DE-AT-CH` erlaubt AT, verbietet FR; `DE-AT-CH-EU` erlaubt FR, verbietet US; `CH` nur CH; `Unrestricted` erlaubt alles); `hint`-Texte de/en; `country` für Test-IPv4, Test-IPv6 und `::ffff:`-gemappte Adresse (**Review Focus 2**); `device_country` mit Heimnetz-Adresse → Land des Servers, ohne Adresse → `None`, fehlende mmdb-Datei → `None` ohne Panik.
- [ ] Commit `feat(geo): Land des Geräts und Geosperre`.

### Task 6: Quellentyp `mediathek` (Datenbank und Typen)

**Files:** Create `database/migrations/00000000000042_mediathek.sql`; Modify `src/db.rs` (`SourceType::Mediathek`, `AccessCredential::Mediathek` = JSON `{}`, `SourceSecret` lehnt ab wie M3U, `Source::query_base`), Stellen mit vollständigem `match` auf `SourceType` (Compiler führt); Test `tests/sources_db.rs`.

- Migration: `ALTER TYPE tivio.source_type ADD VALUE IF NOT EXISTS 'mediathek';` (eigene Anweisung außerhalb weiterer Nutzung im selben Schritt); Teil-Unique-Index `CREATE UNIQUE INDEX IF NOT EXISTS sources_one_mediathek ON tivio.sources ((true)) WHERE type = 'mediathek';`; CHECK: `type <> 'mediathek' OR owner_user_id IS NULL` (nur Root); `public_url` für Mediathek fest `https://liste.mediathekview.de/` (Spalte ist `NOT NULL`; wird nie für Streams genutzt); Abgaben/Vergaben (`granted_to`) für Zugänge von Mediathek-Quellen per CHECK/Trigger ausgeschlossen; `NOTIFY pgrst, 'reload schema'`.
- **Produces:** `pub async fn create_mediathek_source(db, actor) -> Result<Source>` – legt Quelle „Mediathek“ + genau einen Zugang „Mediathek“ (`credential_enc` = verschlüsseltes `{}`) in einer Transaktion an; zweiter Aufruf → `Error::Invalid("Es gibt bereits eine Mediathek-Quelle")`.

- [ ] Tests (DB, `TEST_DATABASE_URL`): Anlegen durch Root; zweites Anlegen abgelehnt; Konto (nicht Root) abgelehnt; Zugang lässt sich Profil zuweisen; Vergabe an ein Konto abgelehnt; Migration zweimal ausführbar.
- [ ] Commit `feat(mediathek): Quellentyp mediathek`.

### Task 7: Mediathek im Add-on

**Files:** Create `src/providers/mediathek.rs`; Modify `src/providers/mod.rs` (`pub mod mediathek;`, `StreamCandidate` um `notes: Vec<String>` und `geo: Option<GeoScope>` erweitern, `label()` hängt `notes` als letzte Teile an), `src/addon.rs` (Provider bauen bei `SourceType::Mediathek`; `search_sources` ermittelt TMDB-Nummern und TVDB-Daten auch für Mediathek wie für Xtream; `stream` bekommt `connect: Option<Extension<ConnectInfo<SocketAddr>>>`; `streams_for_key` filtert Kandidaten mit `geo`), Test `tests/addon_mediathek.rs`.

**Interfaces:**
- Consumes: Tasks 2–6 (`current()`, `movie_facts`, `episode_facts`, `match_movie`, `match_episode`, `GeoScope`, `device_country`, `SourceType::Mediathek`).
- `Mediathek { index: Arc<MediathekIndexCache>, tmdb: ScopedTmdb, tvdb: Option<Tvdb>, lang: String, ui_lang: Lang }` implementiert `StreamProvider`: `streams` → kein Index: `Ok(vec![])`; Film/Folge zuordnen; je Eintrag ein Kandidat: URL HD > normal > niedrig, `height` aus URL-Muster (`_1080`, `3360k`→720, `6660k`→1080 o. ä., sonst `None`), `notes` = Fassung (`AD`, `Klare Sprache`, `DGS`, `OV`) + `geo.hint()`, `geo` gesetzt, `languages` leer (außer `OV`). `warm` startet `wake()`, `warmth` aus `current()`.
- Label: Quellenname enthält den Sender: `label("Mediathek · 3sat", c)` → `Mediathek · 3sat · 1080p · nur DACH`.
- Filter in `streams_for_key`: `device_country(...)` einmal pro Anfrage; Kandidat mit `geo` wird verworfen, wenn Land bekannt und `!geo.allows(land)`; Land unbekannt → behalten (Hinweis steht schon im Label). Kandidaten anderer Quellen haben `geo: None` und bleiben unberührt.

- [ ] Tests (wiremock für TMDB/TVDB, Index aus Fixture direkt gesetzt): Profil mit Jellyfin + Mediathek fragt `movie/tt0298203` → Jellyfin-Streams zuerst, dann `Mediathek · 3sat · 1080p · nur DACH`; Gerät aus FR (Test-mmdb) → Mediathek-Stream fehlt; Gerät im Heimnetz, Server `DE` → vorhanden; ohne Geräteadresse → vorhanden; kalter Index → keine Verzögerung, Anfrage-Einträge erscheinen wie ohne Mediathek; Mediathek liefert Treffer → **keine** Anfrage-Einträge; Heimnetz-Konto → Mediathek-URL unverändert (kein `/play/`); bestehender Test-Bestand für Jellyfin/Plex/Xtream unverändert grün (Labels byte-gleich).
- [ ] Commit `feat(mediathek): Streams im Add-on mit Geosperre`.

### Task 8: Verwaltung

**Files:** Modify `src/web/admin_sources.rs`, `src/web/sources.rs` (Typ in Listen anzeigen, Einreichen/Vergeben für `mediathek` nicht anbieten), zugehörige Templates unter `services/tivio/templates/`, i18n (`src/i18n`); Test `tests/web_admin_sources.rs` (oder bestehende Datei der Quellen-Seite).

- „Quelle hinzufügen → Mediathek“ nur für Root und nur, wenn noch keine existiert; ruft `create_mediathek_source`, dann `mediathek_index.wake()`; Protokoll `source.create` wie andere Quellen.
- Karte der Quelle: statt Adresse/Verbindungstest der Status aus `MediathekIndexCache::status()` („Filmliste vom …, N Einträge“ / letzter Fehler); Hinweis, wenn kein TMDB-Schlüssel verfügbar ist (weder Profil-Schlüssel noch `TMDB_API_KEY`): „Ohne TMDB-Schlüssel liefert die Mediathek keine Filme“ / en entsprechend.
- Löschen wie andere Quellen (Protokoll `source.delete`); Auffrischungsschleife stoppt beim nächsten Lauf.

- [ ] Tests: Root sieht „Mediathek“ im Hinzufügen-Dialog, Konto nicht; nach Anlegen verschwindet die Option; Status-Karte zeigt Einträge/Fehler; TMDB-Hinweis erscheint nur ohne Schlüssel; CSRF wie bei anderen Formularen; Einreichen/Vergeben für Mediathek nicht angeboten.
- [ ] Commit `feat(mediathek): Mediathek-Quelle in der Verwaltung`.

### Task 9: Image, Hinweise und Doku

**Files:** Modify `versions.env` (`DBIP_COUNTRY_LITE=2026-12`), `aio/Dockerfile` + `aio/docker-bake.hcl` (lädt `https://download.db-ip.com/free/dbip-country-lite-${DBIP_COUNTRY_LITE}.mmdb.gz` beim Bau, prüft Prüfsumme, legt sie nach `/usr/share/tivio/dbip-country-lite.mmdb`), `renovate.json` (falls ein Regex-Manager für Monatsstände möglich ist; sonst Kommentar in `versions.env`: monatlich von Hand), `NOTICE`, `docs-site/src/content/docs/de/guides/sources.md` und `…/guides/sources.md` (en), `docs-site/…/getting-started/what-is-tivio.md` (de/en: Mediathek in „Wie die Apps an deine Medien kommen“).

- Doku-Inhalt: was die Mediathek liefert (nur zugeordnete Filme/Folgen), welche Schlüssel nötig sind (Tabelle aus der Spec), Geosperre und Hinweise im Stream-Namen, Inhalte verschwinden nach Ablauf, Abruf der Filmliste alle 6 h von MediathekView.
- `NOTICE`: MediathekView-Filmliste (Quelle der Einträge), DB-IP Lite mit Pflichtsatz „IP Geolocation by DB-IP (https://db-ip.com)“, CC BY 4.0; „Die Mediathek-Quelle geht auf eine Idee aus Mediastrm (https://github.com/chrizzz82/mediastrm, MIT, © 2026 Chrizz) zurück.“

- [ ] Prüfen: `aio/build.sh` baut, Container startet, `docker exec tivio tivio …`-Prüfung grün, `ls /usr/share/tivio/dbip-country-lite.mmdb` vorhanden; Doku-Site baut (`npm run build` in `docs-site`).
- [ ] Ende-zu-Ende von Hand: Mediathek-Quelle anlegen, Profil zuweisen, in der App „8 Mile“ öffnen (sofern noch online) → Stream `Mediathek · 3sat · …` startet.
- [ ] Commit `docs(mediathek): Image, Hinweise und Anleitung`.

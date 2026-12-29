# Mediathek: Serienfolgen zuverlässig finden – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Mediathek-Einträge von Serienfolgen werden gefunden, wenn sie anders geschrieben sind als bei TMDB/TVDB, ohne falsche Treffer.

**Architecture:** Kandidaten-Mengen für Folgennamen auf beiden Seiten (`normalize`), Themen mit Zusatz im Index (`index`), gelockerte Treffer nur mit Bestätigung (Laufzeit, Nummern oder Datum) im `matcher`; Folgen-Daten parallel und im Hintergrund fertig geladen (`facts`, `providers/mediathek`).

**Tech Stack:** Rust (services/tivio), bestehende Tests mit Fixture `tests/fixtures/mediathek/filmliste-sample.json` und wiremock.

**Spec:** `docs/superpowers/specs/2026-12-29-mediathek-folgen-design.md`

## Global Constraints

- **Ein falscher Treffer ist schlimmer als keiner**: Mehrdeutigkeit → leere Liste; gelockerte Treffer nur mit Bestätigung.
- Strenge Treffer (Thema und Folgen-Schlüssel exakt gleich) verhalten sich wie bisher; alle bestehenden Tests bleiben grün.
- Bestehende Quellen (Jellyfin/Plex/Xtream/M3U) unverändert; keine Änderung an Labels, Reihenfolge, Anfrage-Einträgen.
- Jeder Dienst nur mit eigenen IDs/Nummern (wie bisher, R10).
- Laufzeit-Toleranz für Folgen ±15 %; Datum: Sendedatum ≤ 14 Tage nach Erstausstrahlung; Budget `LOOKUP_BUDGET` 1,5 s bleibt.
- Generische Namen (`is_generic_episode`) zählen nie.
- Index-Speicher: Sendedatum höchstens wenige Bytes je Eintrag; Messung mit `scripts/mediathek-measure.sh` bleibt < 100 MB.

## Review Focus

1. Ein Thema mit Zusatz, das eine andere Sendung ist (`Tatort Syrien`, `Tatort Mittelalter`), darf nie eine Tatort-Folge liefern.
2. Der letzte ` - `-Abschnitt eines Folgennamens kann kurz und häufig sein (`Tod`): nur innerhalb des Serien-Themas suchen, generische Namen nie, Mehrdeutigkeit → nichts.
3. Eine Serie, deren Titel Anfang einer anderen ist (`Tatort` / `Tatort Schimanski | restauriert in HD`), liefert ohne Bestätigung nichts.
4. Fehlende Laufzeit/Datum/Nummern: ein gelockerter Treffer zählt dann nicht.
5. Der im Hintergrund weiterlaufende Abruf darf sich nicht stapeln (pro Serie höchstens einer gleichzeitig) und keine Fehler verschlucken, die vorher geloggt wurden.

---

### Task 1: Kern-Namen, Sendedatum und Themen mit Zusatz

**Files:** Modify `src/mediathek/normalize.rs`, `src/mediathek/filmliste.rs` (Spalte `Datum` = Index 3 einlesen → `Entry.aired: Option<jiff::civil::Date>` bzw. kompakte Tageszahl; Folgen-Kandidaten des Eintrags), `src/mediathek/index.rs` (Sendedatum speichern; `by_series`), Tests `tests/mediathek_filmliste.rs`, `tests/mediathek_index.rs`, Fixture um echte Zeilen ergänzen (ARD/MDR/ORF-Tatort, ORF-Rosenheim-Cops, ZDF `Tatort Syrien`).

**Interfaces – Produces:**
- `pub fn episode_name_candidates(name: &str) -> Vec<String>` (normalize): Kandidaten eines TMDB/TVDB-Folgennamens laut Spec (voll; letzter ` - `-Abschnitt bei ≥ 2 Abschnitten; ohne Zähler), normalisiert, ohne leere und generische, dedupliziert.
- `pub fn entry_episode_candidates(title: &str, topic: &str, series_keys: &[String]) -> Vec<String>` (normalize): Kandidaten eines Mediathek-Titels (schon ohne Fassungszusatz) laut Spec.
- `pub fn counter_numbers(title: &str, topic: &str) -> Option<(u32, u32)>` (normalize): `(Staffel, Folge)` aus Thema `… Staffel S` und Titel `(E/…)`, sonst `None`.
- `Entry.aired: Option<…>` (Sendedatum) – im Index mitgespeichert.
- `MediathekIndex::by_series(&self, series_key: &str) -> impl Iterator<Item = (Entry, bool)>`: Einträge, deren Themen-Schlüssel gleich `series_key` ist (`bool` = exakt) oder mit `series_key + " "` beginnt (`false`). Themen sind im Index interniert; eine Suche über die Themenliste ist zulässig, aber höchstens einmal je Aufruf.

- [ ] Tests (rot zuerst): `episode_name_candidates("Eisner & Fellner - 63 - Dann sind wir Helden")` enthält `dann sind wir helden`; `("Abwärts in den Tod")` = `["abwarts in den tod"]`; `("Folge 3")` leer; `entry_episode_candidates("Die Rosenheim-Cops (24/30): Abwärts in den Tod", "Die Rosenheim-Cops Staffel 4", ["die rosenheim cops"])` enthält `abwarts in den tod`; `("Tatort: Dann sind wir Helden", "Tatort aus Österreich", ["tatort"])` enthält `dann sind wir helden`; `counter_numbers(…Rosenheim…)` = `Some((4, 24))`; Sendedatum `27.12.2026` eingelesen; `by_series("tatort")` liefert ARD (exakt) und ORF `Tatort aus Österreich` (nicht exakt) sowie `Tatort Syrien` (nicht exakt), aber nicht `Servus Moritz und Bibi …`.
- [ ] Bestehende Tests grün; `cargo fmt`, `cargo clippy --all-targets` sauber.
- [ ] Commit `feat(mediathek): Kern-Namen, Sendedatum und Themen mit Zusatz`.

### Task 2: Gelockerte Treffer mit Bestätigung

**Files:** Modify `src/mediathek/facts.rs` (`EpisodeFacts` um `runtime_min: Vec<u32>`, `first_aired: Vec<Date>`, `numbers: Vec<(u32,u32)>` ergänzen – jeweils von dem Dienst, der die Folge schon liefert: TMDB-Staffelfolge `air_date`/`runtime` (falls die Staffel-Antwort `runtime` hat; `SeasonEpisode` erweitern), TVDB-Folge `aired`/`runtime`/Aired-Nummern; Namen weiterhin roh, Kandidaten bildet der Matcher), `src/mediathek/matcher.rs` (`match_episode` neu), Test `tests/mediathek_matcher.rs`.

**Interfaces:** `match_episode(idx, &EpisodeFacts) -> Vec<Entry>` (Signatur gleich).
- Kandidaten: `episode_name_candidates` je Name in `f.episode_titles`; Einträge über `by_series` je normalisiertem Serientitel; Eintrags-Kandidaten über `entry_episode_candidates`.
- Streng = exaktes Thema **und** `e.key_episode` ∈ normalisierte volle Namen (heutige Regel, inkl. Jahr). Sonst gelockert: Kandidaten überschneiden sich **und** eine Bestätigung (Laufzeit ±15 % gegen eine bekannte Laufzeit, oder `counter_numbers` ∈ `f.numbers`, oder Sendedatum ∈ [Erstausstrahlung, +14 Tage]); Jahr-Gegenprobe wie heute.
- Mehrdeutig, wenn die übrigen Einträge mehr als einen verschiedenen *besten* Kern-Namen haben (gemeinsamer Kandidat) → leer.

- [ ] Tests (rot zuerst), mit Fixture-Zeilen aus Task 1: TVDB-Name „Eisner & Fellner - 63 - Dann sind wir Helden“, Laufzeit 88 → ARD-Eintrag(e) und ORF `Tatort: Dann sind wir Helden`, Normal zuerst; gleicher Fall ohne Laufzeit/Datum/Nummern → nur die strengen (hier keine, weil der volle Name nicht passt) → leer; „Winkler & Schnabel - 19 - Siebenschläfer“ mit Erstausstrahlung 28.12.2026 → MDR-Einträge; Rosenheim „Abwärts in den Tod“ mit Aired (4,24) → ORF-Eintrag; ein Tatort, dessen Name einem Titel unter `Tatort Syrien` gleicht, Laufzeit 88 → nichts; zwei verschiedene Folgen mit gleichem Kern-Namen → nichts; alle bestehenden Matcher-Tests grün.
- [ ] `cargo test --test mediathek_matcher --test mediathek_facts --test addon_mediathek`, `--lib`, fmt, clippy.
- [ ] Commit `fix(mediathek): Folgen auch bei anders geschriebenen Namen und Themen`.

### Task 3: Zeit und Diagnose

**Files:** Modify `src/mediathek/facts.rs` (TMDB- und TVDB-Teil parallel, `tokio::join!`), `src/providers/mediathek.rs` (bei Ablauf von `LOOKUP_BUDGET` den Abruf der Folgen-Daten in einem Hintergrund-Task zu Ende führen, höchstens einer je Serie gleichzeitig; ein Debug-Eintrag je Anfrage mit dem Grund für „nichts“: `keine Daten`, `kein Thema`, `kein Name passt`, `ohne Bestätigung`, `mehrdeutig`, `Geosperre`, `Zeitlimit`), Test `tests/addon_mediathek.rs`.

- [ ] Tests (rot zuerst): TMDB und TVDB je 1 s verzögert (wiremock) → Folge wird innerhalb des Budgets gefunden (parallel); TVDB 3 s verzögert → erste Anfrage leer, nach Abschluss des Hintergrundabrufs liefert die zweite Anfrage den Stream; zwei gleichzeitige kalte Anfragen derselben Serie starten nur einen Hintergrundabruf.
- [ ] Alle Mediathek-Ziele, `addon`, `addon_requests`, `movie_meta`, `series_meta`, `--lib`, fmt, clippy; Messskript gegen die echte Liste (Speicher < 100 MB).
- [ ] Commit `fix(mediathek): Folgen-Daten parallel und im Hintergrund fertig`.

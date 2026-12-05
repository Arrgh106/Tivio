# TVDB Schritt A – Folgen über TVDB-Folgen-Id zuordnen – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eine Stream-Anfrage `tt…:S:E` / `tmdb:N:S:E` findet in Jellyfin und Plex die richtige Folge über die TVDB-Folgen-Id, auch wenn die Quelle anders nummeriert; Rückfall auf die heutige Nummern-Zuordnung.

**Architecture:** `src/tvdb.rs` wird für Anfragepfade gehärtet und liefert die Folgen-Id; ein kleines Modul löst (Serie, S, E) → TVDB-Folgen-Id auf (mit Zwischenspeicher und Zeitlimit); die Provider Jellyfin und Plex bevorzugen bei Folgen die TVDB-Id und fallen sonst auf die Nummer zurück.

**Tech Stack:** Rust (reqwest, tokio, wiremock), bestehende Provider-Module.

**Spec:** `docs/superpowers/specs/2026-12-05-tvdb-fahrplan-design.md` (Abschnitt „Entwurf Schritt A“)

## Global Constraints

- Nie schlechter als heute: jeder Fehler/Nicht-Fund/Zeitüberschreitung in der TVDB-Kette → heutige Zuordnung über Nummern.
- Zusatzzeit pro Stream-Anfrage durch TVDB höchstens `TVDB_LOOKUP_BUDGET = 2 s` (gemeinsames Zeitlimit für alle TVDB-Schritte einer Anfrage); Ergebnisse zwischenspeichern (Serien-Id 7 Tage, Folgenlisten 1 Tag, Fehlschläge 2 min).
- TVDB-Zugang nur aus `tivio_keys` (Root); ohne Zugang/unlesbar → TVDB-Schritt überspringen.
- Keine Schlüssel/Tokens in Logs; Info-Log nur bei abweichender Zuordnung („Folge über TVDB zugeordnet: S1E3 → S1E5“, ohne Titel-/Pfadangaben aus Fremdsystemen nötig).
- Xtream/SMB unverändert. Keine App-Änderungen. Keine `meta`-Ausgabe.
- Texte/Doku de + en. Commits deutsch mit Trailern (`Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, `Claude-Session: https://claude.ai/code/session_012APdKeEKzRnFSa4Dvk85jC`).
- Gate (Speicher knapp): `CARGO_BUILD_JOBS=2 cargo fmt --check`, `clippy --all-targets -- -D warnings`, betroffene Test-Binaries mit `--test-threads=2`; volle Suite in CI.

## Review Focus

1. Serie in Jellyfin in DVD-Reihenfolge, Anfrage S1E3 (Ausstrahlung) → Folge mit passender TVDB-Id (z. B. Jellyfin S1E5) wird geliefert. Test in Task 2.
2. TVDB nicht erreichbar / langsam → Antwort kommt innerhalb des Budgets mit Nummern-Zuordnung. Test in Task 1/2.
3. Quelle ohne TVDB-Ids (kein Plugin) → Nummern-Zuordnung wie heute. Test in Task 2.
4. Folge existiert bei TVDB nicht (Special, neue Folge) → Nummern-Zuordnung. Test in Task 1.
5. Kein TVDB-Zugang hinterlegt → keinerlei TVDB-Aufruf. Test in Task 2.

---

### Task 1: TVDB härten und Folgen-Id auflösen

**Files:** `services/tivio/src/tvdb.rs`, neu `services/tivio/src/tvdb_match.rs` (+ `lib.rs`), Tests `services/tivio/tests/tvdb.rs`, neu `tests/tvdb_match.rs`.

- `tvdb.rs`: `Episode` um `id: u64` ergänzen; fehlgeschlagene Anmeldung (Unauthorized) je Zugangs-Fingerprint 2 min merken (kein erneuter Login-Sturm); Gesamt-Zeitlimit für `series_episodes` (alle Seiten) als Parameter/Deadline; `series_for_remote_id` zwischenspeichern (Treffer 7 Tage, kein Treffer 1 Tag, Fehler 2 min).
- `tvdb_match.rs`: `pub async fn episode_id(state/tvdb, creds, imdb: Option<&str>, tmdb_series: Option<u64>, season: u32, episode: u32, deadline: Instant) -> Option<u64>` – Serien-Id über TMDB `tvdb_id` (vorhanden in `tmdb.rs`) oder `series_for_remote_id(imdb)`, dann `series_episodes(id, "default", "eng")` (Sprache egal, nur Ids/Nummern), Treffer `seasonNumber==S && number==E`. Alles innerhalb `deadline`, sonst `None`.
- [ ] Tests zuerst (wiremock): Episode.id geparst; Login-Fehler gemerkt (nur 1 Login in 2 Aufrufen); Deadline überschritten → None ohne Hänger; remote-id gecacht; Folge nicht gefunden → None (Review Focus 4); TMDB-Weg bevorzugt, IMDb-Weg als Rückfall.
- [ ] FAIL → implementieren → grün + Gate. Commit `feat(tvdb): Folgen-Id auflösen, für Anfragepfade gehärtet`.

### Task 2: Jellyfin und Plex über TVDB-Folgen-Id

**Files:** `services/tivio/src/providers/{jellyfin,plex}.rs`, `src/addon.rs` (Übergabe der Zusatz-Info an die Provider), ggf. `src/providers/index_cache.rs` (tvdb aufnehmen), Tests `tests/jellyfin.rs`, `tests/plex.rs`, `tests/addon.rs`.

- In der Stream-Suche: wenn TVDB-Zugang da, einmal pro Anfrage `episode_id` (Task 1) mit dem gemeinsamen Budget ermitteln und an die Provider weitergeben (z. B. Feld im bestehenden Such-Kontext).
- Jellyfin: aus der Folgenliste der Serie (alle Staffeln) die Folge mit `ProviderIds.Tvdb == id` nehmen; sonst heutige Nummern-Logik.
- Plex: Folge mit GUID `tvdb://id`; günstigsten Weg wählen (`allLeaves?includeGuids=1` falls GUIDs enthalten – mit wiremock-Fixture belegen; sonst gezielte `/library/metadata/{ratingKey}`-Abrufe nur für Kandidaten), sonst Nummern-Logik.
- Abweichung → Info-Log wie in Global Constraints.
- Index: `tvdb` im KindIndex aufnehmen, wenn mit geringem Aufwand möglich; sonst im Bericht begründen.
- [ ] Tests zuerst: Review Focus 1, 2, 3, 5; Plex-Pendant zu Focus 1; Rückfall bei Fehlern. FAIL → implementieren → grün + Gate. Commit `feat(quellen): Folgen über TVDB-Id zuordnen`.

### Task 3: Doku

**Files:** `docs-site/src/content/docs/{,de/}guides/sources.md` und/oder administration.md (TVDB-Abschnitt): TVDB verbessert die Folgen-Zuordnung bei Serien in DVD-/absoluter Reihenfolge in Jellyfin (TVDB-Plugin/ProviderIds nötig) und Plex; Rückfall; kein Einfluss auf Apps. `npm run build`. Commit `docs: TVDB-Folgenzuordnung`.

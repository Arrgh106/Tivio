# Serien-Meta: Zeitlimit ist nicht „nicht gefunden“ – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Langsame Serien-Meta-Abfragen ergeben 503 statt 404, laufen im Hintergrund zu Ende und werden danach ausgeliefert; `tt…`-Serien nutzen die gespeicherte Zuordnung schneller.

**Architecture:** `series_meta::shared` führt `fresh` bei Zeitüberschreitung im Hintergrund fort (Single-Flight je Schlüssel), speichert nur echte Fehler; der Add-on-Handler unterscheidet `NotFound` (404) und `Unavailable` (503); `fresh_imdb` startet Remote-ID-Suche und gespeicherte Zuordnung gleichzeitig.

**Tech Stack:** Rust (services/tivio), wiremock-Tests in `tests/series_meta*.rs`, AIO-Shell in `aio/`.

**Spec:** `docs/superpowers/specs/2026-12-29-meta-zeitlimit-design.md`

## Global Constraints

- Antworten für gefundene Serien byte-gleich; Folgen-IDs unverändert.
- `META_BUDGET` 4 s, `GRACE` 300 ms, `FAILURE_TTL` 120 s bleiben; nur Zeitüberschreitungen werden nicht mehr als Fehler gespeichert.
- Hintergrund-Abrufe: höchstens einer je Cache-Schlüssel, höchstens 4 gleichzeitig, Gesamt-Zeitlimit 60 s, Plätze werden immer freigegeben.
- 503 mit `Retry-After: 5`; 404 nur für bestätigtes `NotFound`.
- Logs ohne URLs, Schlüssel, Tokens.

## Review Focus

1. Ein Fehler darf nicht für immer „laufend“ bleiben (Hintergrund-Abruf hängt, Panik, Abbruch) – danach muss eine neue Anfrage wieder einen Abruf starten können.
2. Kein Rennen zwischen Hintergrund-Ergebnis und einer neuen Anfrage, die einen veralteten Fehler speichert.
3. Die 1-s-Regel in `fresh_imdb` darf die Folgen-IDs nicht zwischen Anfragen wechseln lassen, wenn Suche und Zuordnung verschiedene TVDB-Serien nennen (dann gilt die Suche, sobald sie antwortet; dokumentieren).
4. Bestehende Aufrufer von `series_meta::build` (Add-on, Anfragen, Mediathek) behandeln den neuen Ablauf korrekt.
5. Tests nicht zeitabhängig wackelig (begrenzte Warteschleifen).

---

### Task 1: 503 statt 404 und Abruf im Hintergrund

**Files:** Modify `src/series_meta.rs` (`shared`, Cache, Hintergrund-Fortsetzung), `src/addon.rs` (Meta-Handler: Fehlerart → Status; `movie_meta` nur, wenn dessen Fehler `NotFound`/`Unavailable` schon unterscheiden), Test `tests/series_meta.rs` oder `tests/series_meta_tmdb.rs` (wiremock mit `set_delay`).

- [ ] Tests (rot zuerst): TVDB-Folgenliste 5 s verzögert → `meta/series/tt…` 503 mit `Retry-After: 5`; begrenzt warten → 200 mit der Liste; zwei gleichzeitige Anfragen → ein Abruf (Anzahl der TVDB-Anfragen); TVDB 404 für die Serie → weiter 404; ein Hintergrund-Abruf, der fehlschlägt, gibt den Platz frei und speichert den Fehler wie bisher.
- [ ] Info-Log bei Zeitüberschreitung und bei 503.
- [ ] Commit `fix(meta): Zeitlimit ergibt 503 und läuft im Hintergrund zu Ende`.

### Task 2: `fresh_imdb` schneller und robuster

**Files:** Modify `src/series_meta.rs` (`fresh_imdb`), ggf. `src/series_meta_tmdb.rs` (`tmdb_series`: gespeicherte TMDB-ID, die TMDB nicht kennt → `/find`), Tests `tests/series_meta.rs`, `tests/series_meta_tmdb.rs` (Isolation: jeder Test räumt seine `tivio.tmdb_ids`-Zeilen bzw. nutzt eigene IDs).

- [ ] Tests (rot zuerst): Remote-ID-Suche 2 s verzögert, gespeicherte Zuordnung mit TVDB-ID → Liste innerhalb des Budgets, Folgen-IDs `tt…:tvdb:<folge>`; Suche rechtzeitig mit anderer TVDB-ID → deren Liste; gespeicherte TMDB-ID unbekannt (TMDB 404) → `/find` wird gefragt; die drei Tests `no_tvdb_access_falls_back_to_tmdb`, `aired_triplet_unchanged`, `tmdb_episode_stream_by_air_date` grün, auch wenn vorher andere Test-Binaries liefen.
- [ ] Commit `fix(meta): gespeicherte Zuordnung früh nutzen, Sackgassen umgehen`.

### Task 3: Log-Stufe im AIO-Image

**Files:** Modify `aio/rootfs/usr/local/lib/tivio-aio/service` (Abschnitt `tivio)`: `RUST_LOG` aus der Laufzeit-Umgebung exportieren, wenn gesetzt), die Stelle, an der Laufzeit-Einstellungen definiert/erlaubt werden (prüfen, ob es eine Liste erlaubter Variablen gibt), `docs-site/src/content/docs/{de,en}/…/configuration.md`, ggf. AIO-Shell-Tests unter `tests/` (Repo-Wurzel).

- [ ] Prüfen: AIO-Shell-Tests, die Variablen des Dienststarts prüfen, grün; Doku baut.
- [ ] Commit `feat(aio): RUST_LOG an Tivio durchreichen`.

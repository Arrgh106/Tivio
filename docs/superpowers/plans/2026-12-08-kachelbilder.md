# Kachelbilder und Logo-Auswahl – Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Tivio erzeugt volle Kachelbilder (Logo auf Kachelfarbe) für Sammlungsordner, bietet TMDB-Netzwerklogos in einer durchsuchbaren A–Z-Auswahl an und schlägt die Markenfarbe vor.

**Spec:** `docs/superpowers/specs/2026-12-08-kachelbilder-design.md` (verbindlich, alle Zahlen und Regeln dort).

**Tech Stack:** Rust (axum, sqlx, askama), neue Abhängigkeit `image` (nur Features png + Resampling, `default-features = false, features = ["png"]`), Migration 41, wiremock-Tests, Astro-Doku.

## Global Constraints

- Migration `database/migrations/00000000000041_kachelbilder.sql` (0–40 nie ändern), idempotent, endet mit `NOTIFY pgrst, 'reload schema'`; `tests/assert-tivio-schema.sh` ergänzen.
- Länderneutral: Anbieterliste nach `locale::country()`, keine festen DE-Werte.
- Keine Logos im Image/Repo.
- Ordner ohne `tile_logo` liefern genau wie heute (byte-gleich).
- Öffentliche Kachel-Route verrät nichts: unbekannter Ordner oder falscher Hash → 404.
- Externe Abrufe mit Zeitlimit und Größenlimit; Fehler nie als Panik.
- Root-Oberfläche im bestehenden Stil, de/en, Protokoll, Validierung mit Meldung und erhaltener Eingabe; ohne JavaScript benutzbar.

## Review Focus

1. Kachelbild: Seitenverhältnis/Größe exakt, Logo-Skalierung, Auto-Farbe, Hash ändert sich bei jeder relevanten Änderung, Cache auf Platte, 404/502-Verhalten, keine unbegrenzten Downloads/Bildgrößen (Dekompressionsbombe).
2. Netzwerkliste: Export-Abruf (heute/gestern), letzter guter Stand, Suchtreffer begrenzt, Details-Cache.
3. Auslieferung: `coverImageUrl` mit `TIVIO_PUBLIC_URL`, Ordner ohne Logo unverändert.

---

### Task 1: Backend – Logos, Kachelbild, Auslieferung

**Files:** Create migration 41, `src/tile_image.rs` (Erzeugung + Platten-Cache + Auto-Farbe), `src/network_logos.rs` (Export + `/3/network/{id}` + Suche + Markenfarben-Tabelle); Modify `src/central_collections.rs` (Feld `tile_logo`, Auslieferung), Router (öffentliche Route `GET /tiles/{name}.png`), `Cargo.toml`; Tests `tests/tile_image.rs`, `tests/network_logos.rs`, Ergänzungen in `tests/central_collections_deliver.rs`.

**Produces:** `pub fn tile_url(public_url, folder_id, logo, color, shape) -> String`; `pub async fn search_logos(state, query: Option<&str>) -> Result<Vec<LogoChoice{name, url, origin: Network|Provider, country: Option<String>, suggested_color: Option<String>}>, _>` (ohne Suchbegriff: Anbieter des Landes A–Z mit passendem Netzwerk-Schriftzug; mit: Netzwerke zuerst, A–Z, max 40 Netzwerk-Details je Suche); `pub fn brand_color(name) -> Option<&'static str>`; `pub fn render_tile(logo_png: &[u8], color: Option<[u8;3]>, shape) -> Result<Vec<u8>, _>`.

- [ ] Tests: Größen 1280×720 / 600×900; Logo mittig innerhalb 70/45 bzw. 80/30 %; Auto-Farbe hell/dunkel; Hash-Änderung bei Logo/Farbe/Form; Route 404 bei unbekanntem Ordner/falschem Hash, 200 + Cache-Header, zweiter Abruf aus Platten-Cache (kein zweiter Logo-Download), 502 bei Logo-Fehler ohne Cache; Größenlimit; Export heute→gestern-Rückfall, letzter guter Stand; Suche A–Z, Netzwerke zuerst, Duplikate zusammengefasst, Treffer ohne Logo weg; Auslieferung mit `tile_logo` → erzeugte Adresse, ohne → unverändert; Migration (Schema-Check, idempotent).
- [ ] Commit `feat(kacheln): erzeugte Kachelbilder und Netzwerklogos`.

### Task 2: Verwaltung – Logo-Auswahl, Markenfarbe, Doku

**Files:** `src/web/admin_home/collections.rs` (Ordner-Formular: Modus Logo/eigene Adresse/keins, `tile_logo` speichern/validieren, JSON-Suchroute für Root), `templates/admin_home_folder.html`, `assets/collection-tiles.js` (Raster, Suche mit Verzögerung, Vorschau, Farbvorschlag), i18n de/en; Doku de/en Administration + App-Vertrag; Tests in `tests/web_admin_home/*`.

- [ ] Tests: Root-only + CSRF beim Speichern; Suchroute nur Root; Speichern mit Logo setzt `tile_logo`, mit eigener Adresse `cover_url` und leert `tile_logo`, „keins“ leert beide; ungültige Adresse → Meldung + erhaltene Eingabe; ohne JavaScript: Suche per Formular und Auswahl funktioniert; Protokoll.
- [ ] `npm run build` in docs-site. Commit `feat(kacheln): Logo-Auswahl in der Verwaltung` und `docs(kacheln): …`.

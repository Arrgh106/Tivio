# Sammlungen als eigene Startseiten – Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Ordner mit mehreren Reihen, Kachelbild/-form/-farbe, Sammlungsansicht `HOME`; Auslieferung exakt nach `nuvio/antwort-backend-sammlungen-startseiten.md`.

**Spec:** `docs/superpowers/specs/2026-12-08-sammlungen-startseiten-design.md`

## Global Constraints

- Die zugesagte Schnittstelle ist verbindlich (Feldnamen, `tivio-collrow-<uuid>`, `viewMode: "HOME"` an der Sammlung, `tileColor` weglassen statt `null`, `title` nur in `sources`). Abweichung nur mit Rückfrage.
- Migration `database/migrations/00000000000040_sammlungen_startseiten.sql` (0–39 nie ändern), idempotent, `NOTIFY pgrst, 'reload schema'`, `tests/assert-tivio-schema.sh` ergänzen.
- Bestehende Sammlungen verhalten sich nach Migration für heutige Apps gleich (`tivio-coll-<ordner>` liefert dieselben Titel; `collections_json` unterscheidet sich nur um die neuen Felder und die Katalog-ID je Reihe).
- Länderneutral: Anbieterlogos über `locale::country()`.
- Kinderschutz-Regeln der Filter unverändert.
- Root-Oberfläche im bestehenden Stil, de/en, Validierung mit erhaltener Eingabe, Protokoll, CSRF, Root-only.

## Review Focus

1. Migration 40 überführt jeden Ordner verlustfrei in genau eine Reihe; idempotent.
2. `collections_json` byte-stabil zwischen Runden; Felder exakt wie zugesagt.
3. `tivio-coll-<ordner>` = erste Reihe; `tivio-collrow-` nicht mit `tivio-coll-` verwechselt.
4. Validierung von `cover_url` (nur https), `tile_color`, `tile_shape`, `view_mode`.

---

### Task 1: Datenmodell, Auslieferung, Kataloge

**Files:** Create migration 40; Modify `src/central_collections.rs` (Row-Struktur, Laden, `managed_entries`, Seitenaufbau je Reihe), `src/collections_model.rs` (Felder `coverImageUrl`, `tileShape`, `tileColor`, `viewMode`, `title` in Quelle), `src/addon.rs` (Route `tivio-collrow-`, Manifest), `tests/assert-tivio-schema.sh`; Tests in bestehenden Sammlungs-Tests + neue.

- [ ] Tests: Migration (Ordner → eine Reihe, idempotent); `collections_json` mit HOME/Farbe/Bild/Form und zwei Reihen exakt wie Beispiel der Antwort; ohne Farbe/Bild Felder fehlen; Byte-Stabilität über zwei Runden; `tivio-collrow-` liefert Reihe; `tivio-coll-` = erste Reihe; Ordner ohne Reihe leer; Manifest enthält Reihen.
- [ ] Commit `feat(sammlungen): Reihen je Ordner und Kachelfelder`.

### Task 2: Verwaltung

**Files:** `src/web/admin_home/collections.rs`, `templates/admin_home_collections.html` (+ Teilvorlagen), i18n de/en, `tailwind.css`/`assets/app.css`; Tests `tests/web_admin_home*.rs`.

- [ ] Sammlung: Ansicht-Auswahl. Ordner: Kachelbild, Anbieterlogo-Auswahl (TMDB `/watch/providers/{movie,tv}?watch_region=<land>`, Cache, Fehler → nur Feld), Form, Farbe mit Farbwähler + „keine“, Kachelvorschau. Reihen: hinzufügen/umbenennen/verschieben/löschen, Quelle/Filter/eigene Titel je Reihe (bisherige Ordner-Bedienung wandert in die Reihe), „beides getrennt“ = zwei Reihen.
- [ ] Tests: Speichern/Ablehnen jedes neuen Felds, Root-only, CSRF, Protokoll, Reihen-Verwaltung, Logo-Auswahl mit Mock, Vorschau gerendert.
- [ ] Commit `feat(sammlungen): Verwaltung für Reihen und Kacheln`.

### Task 3: Doku und Vertrag

- [ ] App-Vertrag Teil C (Sammlungen: Felder, `HOME`, `tivio-collrow-`, `tivio-coll`-Kataloge nicht als eigene Reihe, Beispiel Streamingdienste), Anleitung de/en, `npm run build`. Commit `docs(sammlungen): Sammlungen als eigene Startseiten`.

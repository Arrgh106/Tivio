# Sammlungen als eigene Startseiten – Entwurf

Stand 2026-12-08. Auftrag: `nuvio/prompt-backend-sammlungen-startseiten.md` + `nuvio/nachtrag-backend-kachelfarbe.md`.
Verbindliche Schnittstelle (an die App-Session zugesagt): `nuvio/antwort-backend-sammlungen-startseiten.md`.

## Ziel

Root pflegt Sammlungen (dauerhaft oder saisonal). Jeder Ordner hat Kachelbild, Kachelform, Kachelfarbe und **mehrere Reihen** (je Titel, Quelle, Filter, eigene Titel ein/aus). Eine Sammlung mit Ansicht „Eigene Startseite“ (`viewMode: "HOME"`) öffnet jeden Ordner in der App als eigene Startseite.

## Datenmodell (Migration 40)

- `central_collections` + `view_mode text NOT NULL DEFAULT 'TABBED_GRID'` (CHECK `TABBED_GRID|HOME`; weitere App-Werte später nur per Migration).
- `central_collection_folders` + `cover_url text` (absolute https, ≤ 2000), `tile_shape text NOT NULL DEFAULT 'POSTER'` (`POSTER|LANDSCAPE`), `tile_color text` (`^#[0-9A-Fa-f]{6}$`).
- Neue Tabelle `central_collection_rows`: `id`, `folder_id` (FK, cascade), `title` (1–100), `kind` (`movie|series|mixed`), `rule jsonb`, `source jsonb`, `filters jsonb`, `include text[]`, `exclude text[]`, `position`.
- Migration legt für jeden bestehenden Ordner **eine** Reihe an (Titel = Ordnertitel, Werte übernommen) und entfernt danach `kind`, `rule`, `source`, `filters`, `include`, `exclude` vom Ordner. Idempotent. Rückweg nur über Sicherung.
- Ein Ordner ohne Reihe ist erlaubt (liefert nichts).

## Auslieferung (`collections_json`, byte-stabil)

- Sammlung: `viewMode` aus der Spalte (bisher fest Standard).
- Ordner: `coverImageUrl` nur wenn gesetzt, `tileColor` nur wenn gesetzt (nie `null`), `tileShape` aus der Spalte.
- `sources`: ein Eintrag je Reihe in Reihenfolge, mit `title`, `provider: "addon"`, `addonId: "org.tivio.sources"`, `type`, `catalogId: "tivio-collrow-<reihe>"`; `catalogSources` gleich, ohne `title`.
- Gemischte Reihe (`mixed`): Katalogtyp wie bei Startseiten-Reihen (Teil-C-Vertrag).

## Kataloge

- `tivio-collrow-<reihe-uuid>`: eine Reihe, gleiche Regeln wie bisherige Ordnerkataloge (skip, Seiten, 300, Filter, eigene Titel zuerst, Ausschlüsse).
- `tivio-coll-<ordner-uuid>` bleibt und liefert die **erste** Reihe des Ordners.
- Manifest: alle Reihen aktiver Sammlungen + weiterhin die alten Ordner-Kataloge.

## Verwaltung (Startseite → Sammlungen)

- Sammlung: Ansicht „Raster“ / „Eigene Startseite“.
- Ordner: Kachelbild-Adresse, Auswahl aus **TMDB-Anbieterlogos des eingestellten Landes** (setzt die Adresse), Kachelform, Kachelfarbe (Farbwähler + Feld, „keine Farbe“), Kachelvorschau (Form, Farbe, Logo mittig bzw. randlos bei passendem Seitenverhältnis wie die App).
- Reihen je Ordner: hinzufügen, umbenennen, verschieben, löschen; Quelle/Filter/eigene Titel wie bisher am Ordner. „Beides getrennt“ legt zwei Reihen an.
- Stil wie bestehende Seite (aufklappbare Karten, Leiste ungespeicherte Änderungen, de/en, Protokoll).

## Doku/Vertrag

App-Vertrag Teil C (Abschnitt Sammlungen) und Anleitung de/en; Beispiel „Streamingdienste“ aus der Antwort übernehmen; Hinweis: Apps zeigen `tivio-coll…`-Kataloge nicht als eigene Reihe.

## Bewusst nicht

Hero-Daten (baut die App), Logos hochladen (nur Adressen), Kinderprofil.

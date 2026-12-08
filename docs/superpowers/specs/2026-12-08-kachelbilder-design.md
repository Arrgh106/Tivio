# Kachelbilder und Logo-Auswahl – Design

Stand 2026-12-08, vom Betreiber freigegeben.

## Problem

Sammlungsordner nutzen als Kachelbild bisher die Anbieter-Symbole aus TMDB `/watch/providers`. Das sind quadratische App-Symbole (Netflix-„N“ auf schwarzem Quadrat). Auf einer Querformat-Kachel stehen sie klein in der Mitte, der Rest bleibt dunkel. Die Auswahl ist ein langes Dropdown ohne Sortierung und Suche.

## Ziel

1. **Kachel füllt immer komplett aus:** Tivio erzeugt pro Ordner ein fertiges Kachelbild (Logo mittig auf der Kachelfarbe, im Seitenverhältnis der Kachel) und liefert es als `coverImageUrl`. Laut App-Vertrag zeigt die App ein Bild im Seitenverhältnis der Kachel randlos → keine App-Änderung nötig.
2. **Bessere Logos:** TMDB-**Netzwerklogos** (breite Schriftzüge, transparent) als erste Wahl, Anbieter-Symbole als Rückfall.
3. **Auswahl:** Raster mit Vorschaubildern, A–Z sortiert, mit Suchfeld, statt Dropdown.
4. **Markenfarbe vorschlagen:** Beim Wählen eines Logos füllt Tivio die Kachelfarbe vor; Root kann sie ändern.

## Quellen

- **Netzwerkliste:** TMDBs täglicher Export `https://files.tmdb.org/p/exports/tv_network_ids_MM_DD_YYYY.json.gz` (ohne Schlüssel, ~5800 Einträge `{id,name}`, ~55 KB). Tivio lädt ihn höchstens einmal täglich (Datum von heute, sonst gestern), hält ihn im Speicher, letzter guter Stand bei Fehlern. Namen kommen mehrfach vor (regionale Netzwerke).
- **Netzwerk-Details:** `/3/network/{id}` (TMDB-Schlüssel) → `name`, `logo_path`, `origin_country`. Nur für Suchtreffer (höchstens 40 je Suche), Cache 7 Tage. Treffer ohne Logo fallen weg; gleiche Namen mit gleichem Logo werden zusammengefasst.
- **Anbieter-Symbole:** wie bisher `provider_logos` (Land des Servers).
- Logos werden **nicht** im Image mitgeliefert (Marken der Anbieter).

## Datenmodell (Migration 41)

`tivio.central_collection_folders` bekommt `tile_logo text` (absolute https-Adresse eines Logos auf `image.tmdb.org`, höchstens 2000 Zeichen). Bestehende Spalten bleiben:

- `tile_logo` gesetzt → ausgeliefert wird das **erzeugte Kachelbild** (siehe unten). `cover_url` wird dann ignoriert.
- `tile_logo` leer, `cover_url` gesetzt → `cover_url` unverändert (eigenes fertiges Bild).
- Beides leer → kein `coverImageUrl` (App zeigt Titel).

Bestehende Ordner, deren `cover_url` ein TMDB-Bild ist, werden **nicht** automatisch umgestellt (Root wählt neu).

## Erzeugtes Kachelbild

- Adresse: `{TIVIO_PUBLIC_URL}/tiles/{folder-uuid}-{hash}.png`, `hash` = kurzer Hash aus Logo-Adresse, Farbe, Form und Darstellungsversion → neue Adresse bei jeder Änderung (App-Caches).
- Größe: `LANDSCAPE` 1280×720, `POSTER` 600×900. Hintergrund = `tile_color`, ohne Farbe automatisch: dunkles Grau `#141414` bei hellem Logo, helles Grau `#F2F2F2` bei dunklem Logo (mittlere Helligkeit der deckenden Pixel).
- Logo mittig, proportional skaliert, höchstens 70 % der Breite und 45 % der Höhe (Querformat) bzw. 80 % / 30 % (Hochformat), gute Qualität (Lanczos3).
- Logo wird als PNG geladen (`/t/p/w500/...png`; bei `.svg`-Pfaden die PNG-Variante `w500` mit Endung `.png`), Zeitlimit 10 s, höchstens 5 MB, Pixel höchstens 4096×4096.
- Ergebnis wird auf der Platte zwischengespeichert (Cache-Verzeichnis unter `/config`), Antwort mit `Cache-Control: public, max-age=31536000, immutable` und `Content-Type: image/png`. Kann das Logo nicht geladen oder gelesen werden: Antwort 502 (nicht zwischengespeichert, nächster Abruf versucht es neu) und Log-Warnung. Der Ordner liefert die Adresse trotzdem; die App zeigt bei Ladefehler den Titel.
- Route ohne Anmeldung (Apps laden Bilder ohne Kopfzeilen), nur bekannte Ordner + passender Hash, sonst 404. Rate-Limit wie andere öffentliche Routen.

## Markenfarbe

Kleine eingebaute Tabelle für bekannte Marken nach Namen (Netflix `#000000`, Prime Video `#1A242F`, Disney+ `#0E0B4D`, Apple TV+ `#000000`, Paramount+ `#0064FF`, Max/HBO Max `#002BE7`, RTL+ `#000000`, Joyn `#000000`, WOW `#000000`, Crunchyroll `#F47521`, Hulu `#1CE783`, Peacock `#000000`, MagentaTV `#E20074`, ARD `#003480`, ZDF `#FA7D19`). Kein Treffer → automatische Farbe aus dem Logo (siehe oben). Vorschlag nur beim Wählen, gespeicherte Farbe hat Vorrang. Die Tabelle ist länderneutral (weltweite Marken).

## Verwaltung (Ordner-Seite)

- „Kachelbild“: drei Wege – **Logo wählen** (Standard), **eigene Bildadresse**, **keins**.
- Logo wählen: Suchfeld + Raster (Vorschau auf Schachbrett/Kachelfarbe, Name, Herkunft „Netzwerk“ bzw. „Anbieter“, bei Netzwerken Land). Ohne Suchbegriff: Anbieter des Server-Landes A–Z, jeweils mit passendem Netzwerk-Schriftzug, falls ein Netzwerk gleichen Namens ein Logo hat. Mit Suchbegriff: Netzwerke und Anbieter, deren Name den Begriff enthält (Groß-/Kleinschreibung egal), A–Z, Netzwerke zuerst.
- Suche serverseitig über eine JSON-Route (Root, CSRF nicht nötig für GET), clientseitig mit kurzer Verzögerung; ohne JavaScript: Formular mit Suchfeld und Auswahlknöpfen (Seite neu laden).
- Vorschau der Kachel zeigt das echte erzeugte Bild (bzw. clientseitig gleich aussehend).
- Beim Wählen: Kachelfarbe wird vorgeschlagen, wenn noch keine gesetzt ist **oder** die bisherige Farbe aus einem früheren Vorschlag stammt (einfach: wenn das Farbfeld leer ist oder der Nutzer sie seit dem letzten Vorschlag nicht geändert hat – im Formular per Datenattribut).
- Validierung wie bisher mit Meldung und erhaltener Eingabe; Protokolleintrag.

## Doku

de/en: Administration (Kachelbild, Logo-Auswahl, Markenfarbe, Herkunft TMDB, Marken-Hinweis), App-Vertrag (coverImageUrl kann ein Tivio-Kachelbild sein, Seitenverhältnis = Kachel).

# TVDB Schritt B – Tivio liefert die Folgenlisten der Serien

Stand: 2026-12-05. Vorgänger: `2026-12-05-tvdb-fahrplan-design.md` (A erledigt, live geprüft mit Stargate SG-1).

## Warum

Die App zeigt Folgen nach Ausstrahlung (Cinemeta), die Bibliothek (Jellyfin/Plex) nummeriert manche Serien nach DVD oder absolut. Schritt A übersetzt das nachträglich über TVDB und braucht für Doppelfolgen eine Notlösung (Datum, Länge). Der Betreiber will „das beste Ergebnis“: **die App zeigt genau die Folgenliste, die auch in der Bibliothek liegt, und abgespielt wird immer genau die angezeigte Folge**. Langfristiges Ziel (Fahrplan C): nur das Tivio-Add-on liefert alles; B ist der Serienteil davon.

## Vom Betreiber entschieden

- Weg „feste Kennung je Folge“ (nicht: Nummern in Tivios Reihenfolge umdeuten; nicht: eigene Serienkennung).
- Muss **ohne Trakt** vollständig funktionieren: Fortschritt, Gesehen, Weiterschauen über Tivios eigenen Abgleich. Trakt bleibt optional.
- Bestehende Bibliothek/Gesehen/Fortschritt sind Testdaten: **keine Umrechnung**, keine Rücksicht auf Altbestand nötig.
- Bestes Ergebnis vor geringstem Aufwand; App-Umbau ist eingeplant (eigene App-Session, Prompt aus diesem Entwurf).
- **Folgenliste = alle Folgen, die TVDB kennt** (Variante a), in der Reihenfolge der Bibliothek, jede mit Kennzeichnung „vorhanden“; fehlende Folgen lassen sich anfragen. Xtream-VOD zählt als vorhanden mit.

## Ziele

1. Das Tivio-Add-on liefert die Ressource `meta` für Typ `series` (Stremio-Protokoll) für **alle** Serien mit IMDb- oder TVDB-Kennung, sobald ein TVDB-Zugang (Root, `tivio_keys`) hinterlegt ist.
2. Folgenliste aus TVDB in der **Reihenfolge der Serie** (Ausstrahlung, DVD oder absolut), deutsche Titel/Beschreibungen (Rückfall Englisch), Bilder, Ausstrahlungsdatum, Laufzeit.
3. Jede Folge hat eine **feste Kennung**: `video.id = "<serienkennung>:tvdb:<TVDB-Folgen-Id>"`, z. B. `tt0118480:tvdb:7497869`. Staffel/Folge stehen als Anzeige (`season`, `episode`) in der Reihenfolge der Serie daneben.
4. Stream-Anfragen mit dieser Kennung finden die Folge **direkt** (Jellyfin `ProviderIds.Tvdb`, Plex `tvdb://`), ohne Datum/Länge-Heuristik.
5. Reihenfolge je Serie: **automatisch** aus der Bibliothek erkannt; Root kann sie je Serie in der Verwaltung festlegen.
6. Gesehen/Fortschritt/Weiterschauen arbeiten mit der Folgen-Kennung (Backend speichert sie bei Gesehen mit).

## Nicht-Ziele

- Kataloge, Suche, Film-`meta`, Ausblenden anderer Add-ons (Fahrplan C).
- Umrechnung alter Gesehen-/Fortschrittseinträge.
- Trakt-Anbindung im Backend (die App darf Trakt weiter nutzen; dafür liefert Tivio Zusatzangaben, siehe unten).

## Anti-Ziele (wäre ein Fehlschlag, auch wenn es „läuft“)

- Eine Kennung, die je nach Absender eine andere Folge bedeutet.
- App zeigt Tivios Liste, überschreibt aber Folgentitel/Nummern mit TMDB oder ergänzt TMDB-Folgen (tvOS „Geisterfolgen“).
- Ohne TVDB-Zugang bricht die Serienansicht: dann muss die App ohne Fehler auf das nächste `meta`-Add-on (Cinemeta) ausweichen.

## Schnittstelle (Vertrag Backend ↔ App)

### Manifest
`resources`: `["stream", {"name":"meta","types":["series"],"idPrefixes":["tt","tvdb:"]}]`; `types` enthält `series`. Ohne lesbaren TVDB-Zugang antwortet `meta` mit 404 (das Manifest bleibt gleich, weil Apps es zwischenspeichern).

### `GET /meta/series/{id}.json`
`id` = `tt…` oder `tvdb:<Serien-Id>`. Antwort `{"meta": {...}}`:
- `id` (wie angefragt), `type:"series"`, `name`, `description`, `poster`, `background`, `logo` (wenn vorhanden), `releaseInfo`, `genres`, `imdbRating` (wenn bekannt), `runtime`.
- `videos[]`, je Folge: `id` (`<serienkennung>:tvdb:<Folgen-Id>`), `title`, `season`, `episode` (Reihenfolge der Serie), `released` (ISO), `overview`, `thumbnail`, `runtime`.
  - Zusatzfelder (Stremio ignoriert Unbekanntes): `available` (bool: in mindestens einer Quelle der Instanz vorhanden – Jellyfin/Plex/SMB/Xtream; aus den vorhandenen Quell-Indizes, zwischengespeichert, darf bis zu einigen Stunden veralten), `tvdb_id` (Folgen-Id), `aired_season`/`aired_episode` (Ausstrahlungs-Reihenfolge, für Trakt), `imdb_id` der Folge falls bekannt.
- `behaviorHints.tivio`: `{"order":"aired|dvd|absolute","order_source":"auto|admin","attribution":"Daten von TheTVDB.com","attribution_url":"https://thetvdb.com"}`.
- Specials: Staffel 0, nur wenn TVDB sie in der gewählten Reihenfolge führt.

### Stream-Anfragen
- **Neu:** `stream/series/<serienkennung>:tvdb:<Folgen-Id>.json` → direkte Zuordnung über die Folgen-Id. Hat die Quelle keine TVDB-Kennungen (Xtream, SMB, Jellyfin ohne Plugin): Folge in der für diese Quelle passenden Reihenfolge nachschlagen (Bibliotheksquellen: erkannte Reihenfolge der Serie in dieser Quelle; Xtream/SMB: Ausstrahlung) und über die Nummer suchen.
- **Alt:** `tt…:S:E` bleibt Ausstrahlung wie Schritt A (für Apps/Add-ons, die noch Cinemeta nutzen). Keine Umdeutung.

### Gesehen (Abgleich)
- `watched_items` bekommt `video_id text` (nullable). `sync_push_watched_items`/`sync_pull_watched_items(_delta)` nehmen/liefern es mit; Eindeutigkeit für Folgen über (`content_id`, `video_id`), wenn gesetzt.
- Fortschritt hat `video_id` schon; App speichert dort die neue Folgen-Kennung.
- Backend-Seiten Fortschritt/Gesehen zeigen bei neuen Einträgen Titel und Nummer aus Tivios `meta` (zwischengespeichert), nicht aus `tt…:S:E`.
- Testbestand wird mit der Migration nicht umgerechnet; Root kann ihn über die bestehenden Löschfunktionen leeren.

## Reihenfolge je Serie

- **Automatisch:** Für eine Serie in Jellyfin/Plex mit TVDB-Kennungen an den Folgen vergleicht Tivio die (Staffel, Folge, TVDB-Id) der Bibliothek mit TVDBs Reihenfolgen `default`, `dvd`, `absolute` (aus `seasonTypes`) und nimmt die mit den meisten Treffern (Gleichstand → Ausstrahlung). Ohne Bibliothekstreffer → Ausstrahlung. Ergebnis zwischenspeichern (Tabelle, mit Zeitpunkt), bei Bibliotheksänderung neu bestimmen (Zwischenspeicher ablaufen lassen, z. B. 1 Tag).
- **Festgelegt:** Root-Seite „Serien-Reihenfolge“ (Verwaltung, nahe Integrationen): Suche nach Serie, Anzeige der erkannten Reihenfolge, Auswahl Automatisch / Ausstrahlung / DVD / Absolut. Gilt für alle Konten (Bibliothek ist gemeinsam).
- Mehrere Quellen mit unterschiedlicher Reihenfolge: `meta` nutzt die Reihenfolge der Quelle mit den meisten Folgen der Serie; Streams lösen je Quelle über die Folgen-Id auf (unabhängig von der angezeigten Reihenfolge).

## Randbedingungen

- TVDB-Zugriffe mit bestehendem Client (`tvdb.rs`: Token, Zwischenspeicher, Zeitlimits). `meta` darf länger dauern als Streams (Ziel < 3 s kalt, Zwischenspeicher warm < 100 ms); Folgenlisten 1 Tag, Serieninfos 1 Tag, Übersetzungen mit.
- Lizenz TVDB: Hinweis mit Link wird über `behaviorHints.tivio.attribution` geliefert; die App zeigt ihn auf der Serienseite (Pflicht).
- Image bleibt generisch; ohne TVDB-Zugang verhält sich alles wie heute.
- Keine Schlüssel/Tokens in Logs. Texte/Doku de + en. Gate wie bisher (Speicher knapp, volle Suite in CI).
- Schritt-A-Logik bleibt für `tt…:S:E`.

## Ansätze (erwogen)

1. **Nummern bleiben (`tt…:S:E`), zählen in Tivios Reihenfolge.** Wenig App-Arbeit, aber Kennung mehrdeutig je nach Absender (Cinemeta/alte App) → falsche Folge möglich. Verworfen (Anti-Ziel).
2. **Feste Kennung je Folge, Serie behält IMDb-Kennung.** Eindeutig, Bibliothek/Untertitel/Trakt bleiben nutzbar, mehr App-Arbeit. **Gewählt.**
3. **Eigene Serienkennung `tivio:…`.** Eindeutig, aber Untertitel-Add-ons, Bibliothek und Trakt verlieren die IMDb-Kennung. Verworfen.

## App-Seite (für den Prompt an die App-Session)

- Für Serien Tivios `meta` vor allen anderen `meta`-Add-ons verwenden; bei 404/Fehler auf das nächste ausweichen.
- Bei Tivio-`meta`: Folgen **nicht** mit TMDB überschreiben oder ergänzen (Serien-Kopf darf weiter angereichert werden).
- Überall `video.id` verwenden: Abspielen, Weiterschauen, Fortschritt (`video_id`), Gesehen (`video_id` neu), „nächste Folge“ über die Reihenfolge in `videos[]`, nicht über Nummernrechnung.
- Trakt (optional): Folge über `tvdb_id` bzw. `aired_season`/`aired_episode` melden.
- TVDB-Hinweis aus `behaviorHints.tivio` auf der Serienseite anzeigen.

## Festlegungen nach Builder-Check (Calls von Claude, vom Betreiber prüfbar)

1. **Zuordnung bei Stream-Anfrage mit Folgen-Id:** (a) Folge(n) der Quelle mit genau dieser TVDB-Id → diese (bei mehreren, z. B. kaputte Metadaten, alle wie heute). (b) Sonst Nummer in der Reihenfolge, die für **diese Quelle** gilt (erkannt oder von Root festgelegt), über die Position der Folge in der TVDB-Liste dieser Reihenfolge; die Folge an dieser Nummer wird nur genommen, wenn sie keine **andere** TVDB-Id der Serie trägt. (c) Sonst Schritt-A-Regeln (Doppelfolge über Datum ±1 Tag + Überlänge, sonst nichts). Pflichttest SG-1 (echte Daten): in DVD-Anzeige liefern S1E1 (7497869) die Doppelfolge, „Der Feind in mir“ (85752) S01E02; in Ausstrahlungs-Anzeige wie Schritt A heute.
2. **Reihenfolge-Erkennung instanzweit** über alle Bibliotheksquellen der Instanz (eine Familie, gemeinsame Bibliothek). `meta` ist für alle Add-on-Schlüssel gleich und global zwischenspeicherbar. Unbekannter/gesperrter Schlüssel → dieselbe neutrale Antwort wie heute (404 für `meta`).
3. **Quellen ohne TVDB-Kennungen** (Jellyfin ohne Plugin, Plex ohne GUIDs, Xtream, SMB): Für Jellyfin/Plex gilt die von Root festgelegte Reihenfolge der Serie, sonst Ausstrahlung; Xtream/SMB immer Ausstrahlung.
4. **Serienkopf und Sprache:** TVDB als Grundlage; `imdbRating`/`logo` zusätzlich über den **zentralen** TMDB-Schlüssel (Root), wenn vorhanden. Sprache = zentraler TMDB-Sprach-Standard (Root), sonst Deutsch; Rückfall Englisch. Damit profilunabhängig und global zwischenspeicherbar.
5. **TVDB-Fehler bei hinterlegtem Zugang:** Zeitlimit 4 s für `meta`, danach 404 (App weicht auf Cinemeta aus); „nicht gefunden“/Fehler 2 min merken.
6. **„Ausstrahlung“ = TVDB `default`** (wie Schritt A), auch für `aired_season`/`aired_episode`.
7. **Specials:** Staffel 0 wird mitgeliefert, wenn TVDB sie führt; die App sortiert sie wie heute ans Ende.

## Xtream-IPTV mit VOD (Betreiber, 2026-12-05)

Künftig kommt Xtream-IPTV mit VOD als weitere Quelle dazu; seine Folgen sollen **zusätzlich** als Streams angeboten werden. Tivio hat schon einen Xtream-Anschluss (`providers/xtream.rs`: Index über TMDB-Id, Folgen über `get_series_info` und Staffel/Folge des Anbieters). Für B gilt:

- Eine Folge (feste Kennung) wird bei **allen** Quellen gesucht; jede Quelle löst sie in **ihrer eigenen** Zählung auf, die Treffer erscheinen gemeinsam in der Stream-Liste (Jellyfin/Plex/SMB/Xtream nebeneinander).
- Xtream-Anbieter zählen Folgen in der Regel nach **TMDB**. Tivio ordnet die TVDB-Folge der TMDB-Folge zu: über die TMDB-Staffellisten (zentraler TMDB-Schlüssel) per Ausstrahlungsdatum, bei Gleichstand zusätzlich über die Position; fasst TMDB zwei TVDB-Teile zu einer Folge zusammen (Doppelfolge), zeigen beide Teile auf diese eine Folge. Ohne TMDB-Zuordnung: Ausstrahlungsnummer (wie heute). Zuordnung zwischenspeichern (1 Tag).
- Die Kennzeichnung „vorhanden“ zählt Xtream mit.
- Bewusst offen für später: weitere Xtream-Eigenheiten (Anbieter mit eigener Nummerierung) – dann kann Root die Zählweise je Xtream-Quelle festlegen (Ausstrahlung/TMDB).

## Dem Umsetzer überlassen

Modul-/Tabellenzuschnitt, Zwischenspeicher-Implementierung, genaue Form der Root-Seite im bestehenden Integrationen-Stil, Testaufbau (wiremock mit SG-1-Daten als Pflichtfall).

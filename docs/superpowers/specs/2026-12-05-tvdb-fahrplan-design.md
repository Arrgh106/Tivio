# TVDB nutzen – Fahrplan A/B/C und Entwurf Schritt A

Stand: 2026-12-05. Vom Betreiber: „Pläne gut, wir fangen mit A an, B und C festhalten.“

## Warum

Ziel langfristig: Nur das Tivio-Add-on liefert alles (Streams, Kataloge, Metadaten), angereichert aus TVDB/TMDB/IMDb. TVDB ist für Serien wichtig wegen der Folgen-Reihenfolgen (Ausstrahlung, DVD, absolut).

## Befunde (Recherche 2026-12-05)

- Apps (TivioMobile/KMP und tvOS-Fork) nehmen Folgenliste, Ids und Staffel/Folge vom ersten aktiven `meta`-Add-on (heute meist Cinemeta). Ist die TMDB-Anreicherung an, überschreibt TMDB Titel/Bilder/Beschreibung je (Staffel, Folge); tvOS fügt zusätzlich nur-TMDB-Folgen hinzu. Stream-Ids: Detailseite `video.id`, „Weiterschauen“ baut `{metaId}:{S}:{E}` selbst.
- Tivio ordnet Folgen in Jellyfin (`IndexNumber`), Plex (`parentIndex`/`index`) und Xtream nur über Nummern zu (`providers/{jellyfin,plex,xtream}.rs`). Steht eine Serie in Jellyfin/Plex auf DVD- oder absoluter Reihenfolge, kann schon heute die falsche Datei kommen.
- Jellyfin-Folgen haben `ProviderIds.Tvdb` (mit TVDB-Plugin, oft auch Imdb/Tmdb); Plex-Folgen haben `tvdb://`-GUIDs, sicher über `/library/metadata/{ratingKey}`.
- TVDB v4: `/series/{id}/episodes/{season-type}/{lang}` liefert je Folge `id`, `seasonNumber`, `number`, `absoluteNumber`, `name`, `overview`, `image`, `runtime`, `aired`; `/series/{id}/extended` liefert `seasonTypes`; Folgen-`remoteIds` über `/episodes/{id}/extended`. Lizenz: Endnutzern, die TVDB-Daten sehen, muss ein Hinweis mit Link auf TheTVDB.com gezeigt werden.

## Fahrplan

- **A – Folgen richtig zuordnen (nur Backend, jetzt):** siehe unten.
- **B – Tivio liefert `meta` für Serien (später, mit App-Session):** `videos[]` aus TVDB (deutsche Titel, Bilder, Beschreibung, Datum), Reihenfolge je Serie wählbar (aired/dvd/absolute, Vorschlag aus `seasonTypes`), zunächst nur für ausgewählte Serien; Stream-Seite deutet `tt…:S:E` in der ausgelieferten Reihenfolge, zusätzlich eigene Form `tvdb:<serie>:<ordnung>:S:E`. Apps: Tivio vor Cinemeta oder Cinemeta aus, „TMDB → Episoden“ aus (tvOS-Geisterfolgen), danach Fork-Anpassung (TMDB-Folgenanreicherung bei Tivio-meta überspringen, TVDB-Hinweis). Risiken: Trakt zählt nach Ausstrahlung; vorhandener Fortschritt mit alten Nummern.
- **C – voller Cinemeta-Ersatz (zuletzt):** Kataloge, Suche, `meta` für Filme und Serien, Ausblenden anderer Add-ons, App-Umbauten, Lizenzhinweise.

## Entwurf Schritt A

### Ziel
Eine Stream-Anfrage `tt…:S:E` (bzw. `tmdb:N:S:E`) – Nummern in TVDB-„default“/Ausstrahlung wie Cinemeta – findet in Jellyfin und Plex die **richtige Folge**, auch wenn die Serie dort in DVD- oder absoluter Reihenfolge nummeriert ist.

### Ablauf
1. Ist ein TVDB-Zugang hinterlegt und lesbar: TVDB-Serien-Id ermitteln (TMDB `external_ids` – vorhanden über `tvdb_id` in `tmdb.rs` – sonst `search/remoteid` mit der IMDb-Id; Ergebnis zwischenspeichern).
2. `series_episodes(id, "default", lang)` (zwischengespeichert) → Folge mit `seasonNumber == S && number == E` → **TVDB-Folgen-Id** (Feld `id`, in `tvdb.rs` `Episode` ergänzen).
3. Quelle:
   - **Jellyfin:** Folge der Serie mit `ProviderIds.Tvdb == <id>` (die Folgenliste wird heute schon geladen; über alle Staffeln suchen, nicht nur Staffel S).
   - **Plex:** Folge mit GUID `tvdb://<id>` (Weg mit den wenigsten zusätzlichen Abrufen wählen; ggf. `allLeaves?includeGuids=1` prüfen, sonst `/library/metadata/{ratingKey}` gezielt).
   - **Xtream/SMB:** unverändert (Nummer).
4. **Rückfall:** kein TVDB-Zugang, Serie/Folge in TVDB nicht gefunden, Quelle ohne TVDB-Ids, TVDB nicht erreichbar → heutige Zuordnung über Nummern. Nie schlechter als heute.
5. Index: `tvdb` im Index der Quellen (`providers/index_cache.rs`) aufnehmen, damit Serien ohne IMDb/TMDB-Id gefunden werden (nur wenn die Anfrage eine TVDB-Id auflösen kann).
6. Logging nur ohne Schlüssel; bei Abweichung (Nummer der gefundenen Folge ≠ angefragte Nummer) eine Info-Zeile („Folge über TVDB zugeordnet: S1E3 → S1E5“), damit man es nachvollziehen kann.

### Nicht-Ziele
`meta`-Ausgabe, Reihenfolge-Auswahl, App-Änderungen (B/C).

### Randbedingungen
Zeitlimits: die TVDB-Zuordnung darf eine Stream-Anfrage höchstens um wenige Sekunden verlängern (gemeinsames Zeitlimit; bei Überschreitung Rückfall). Vorbereitete Punkte aus dem TVDB-Review vor Nutzung in Anfragepfaden erledigen: fehlgeschlagene Anmeldungen kurz merken, Gesamt-Zeitlimit für Folgenlisten, remote-id-Lookups zwischenspeichern. Tests mit wiremock (TVDB, Jellyfin, Plex). Image generisch.

# Anfragen aus der App an Radarr und Sonarr – Entwurf

Stand: 2026-12-03. Recherche: Seerr-API, Radarr-/Sonarr-API (Quelltext von Radarr, Sonarr und Seerrs `servarr`-Anbindung), Verhalten der Nuvio-Apps bei Stream-Einträgen, Tivio-Add-on.

## Warum

Fehlt in der App für einen Film oder eine Folge ein Stream aus den eigenen Quellen, soll ein Familienmitglied den Titel direkt dort zum Herunterladen anfragen können. Radarr bzw. Sonarr laden ihn, er landet in Jellyfin und erscheint damit wieder als Stream im Tivio-Add-on.

Seerr wird dafür **nicht** verwendet: Tivio kennt Titel (TMDB-/IMDb-ID), Staffel/Folge und das anfragende Profil bereits; ein weiteres Programm nur als Vermittler ist unnötig. Seerr kann der Betreiber entfernen, sobald dieses Feature läuft (seine Entscheidung, nicht Teil der Umsetzung).

## Ziele

- Im Tivio-Add-on erscheinen bei fehlendem Stream Anfrage-Einträge:
  - Film: „Film anfragen“.
  - Serie (Folge geöffnet): „Staffel N anfragen“ und „Ganze Serie anfragen“.
- Antippen eines Eintrags legt den Titel in Radarr/Sonarr an bzw. ergänzt ihn und startet die Suche.
- **Tivio-Apps** (eigene Forks, später) zeigen den Eintrag als Knopf, lösen die Anfrage im Hintergrund aus, zeigen den Stand live und starten die Wiedergabe automatisch, sobald der Titel da ist. Dafür liefert das Backend in dieser Stufe einen festen **App-Vertrag** (Markierung im Stream-Eintrag + kleine Schnittstelle, siehe unten).
- **Andere Apps** (originale Nuvio-Apps, Android TV ohne Fork) bekommen einen Rückfall: Antippen öffnet den Player mit einem kurzen Clip „✓ Angefragt“.
- Bereits angefragte/ladende Titel zeigen statt eines Anfrage-Eintrags ihren Stand (z. B. „Wird geladen – 45 %“, „Angefragt – wird gesucht“, „Vorhanden – erscheint in Kürze“).
- Jede Anfrage ist einem Tivio-Profil zugeordnet (Protokoll + Tag in Radarr/Sonarr).
- Nur Profile mit dem Recht „darf anfragen“ sehen Anfrage-Einträge; das Recht setzt Root.
- Radarr-/Sonarr-Anbindung richtet Root in der Verwaltung ein.

## Nicht-Ziele (diese Stufe)

- Freigabe-Warteschlange, Kinderprofile, Altersfreigaben, Mengenbegrenzungen (siehe „Spätere Ausbaustufe“).
- Benachrichtigung „ist jetzt verfügbar“.
- Einzelne Folgen anfragen (Sonarr arbeitet staffelweise; kleinste Einheit ist die Staffel).
- Anime-Sonderbehandlung (eigener Serientyp/Ordner wie bei Seerr), 4K-Zweitinstanzen, mehrere Radarr/Sonarr.
- Änderungen an den Apps (TivioMobile, NuvioTVOSxIPTV): eigene, spätere Sessions auf Grundlage des App-Vertrags unten. Diese Stufe ist reines Backend.
- Dass das kurze Bestätigungsvideo in den Apps ggf. als „Weiterschauen“ oder Trakt-Scrobble auftaucht, wird beobachtet und hingenommen.
- Eine eigene Anfrage-Oberfläche im Web (die Seerr-Weboberfläche wird nicht genutzt).

## Anti-Ziele (wäre ein Fehlschlag, auch wenn es technisch läuft)

- Eine Anfrage wird ohne bewusstes Antippen ausgelöst (Vorab-Abrufe der Player, Link-Vorschauen, Autoplay, Wiederholungen).
- Beim Antippen öffnet sich ein Browser oder ein fremdes Fenster (Wunsch des Betreibers: alles bleibt in der App).
- Doppelte Anfragen oder doppelte Einträge in Radarr/Sonarr durch mehrfaches Tippen.
- Radarr-/Sonarr-Schlüssel tauchen in Logs, URLs, Seiten oder Fehlermeldungen auf.
- Die Streamliste wird spürbar langsamer oder bleibt leer, weil Radarr/Sonarr nicht antworten.
- Bestehende Einstellungen in Radarr/Sonarr werden überschrieben (Tags ersetzt, andere Staffeln abgeschaltet, Qualitätsprofil einer vorhandenen Serie geändert).

## Rahmen

- Server: Radarr v7.0.3 (API v3), Sonarr v5.0 develop (API v3), beide im LAN (`172.17.0.1`), Qualitätsprofile Radarr „1080p eigen“, Sonarr „1080p+“, Ordner `/movies` bzw. `/tv`. Das Image bleibt generisch: nichts davon ist fest eingebaut, alles wählt Root.
- Clients: Nuvio-Apps (Handy, Android TV) zeigen nur Stream-Einträge; es gibt keine Add-on-Knöpfe. Ein Antippen kann mehrere Abrufe auslösen (HEAD, dann GET, ggf. GET mit `Range`, Wiederholung nach Fehler). Autoplay ist standardmäßig aus; wenn an, wird der erste Eintrag mit `url` gewählt.
- Tivio-Add-on (`src/addon.rs`): Streams unter `/addon/{key}/stream/{kind}/{id}.json`, signierte Abspiel-Links `/addon/{key}/play/{blob}` (AES-GCM, an den Add-on-Schlüssel gebunden, 30 Tage gültig). Ohne Treffer heute `{"streams":[]}`.
- Externe HTTP-Aufrufe über `net::client` (keine Weiterleitungen); Radarr/Sonarr im LAN brauchen `AllowPrivate` – nur für die von Root eingetragene Adresse.
- Geheimnisse wie bei Quellen: AES-256-GCM mit `TIVIO_SECRET_KEY`, `Debug` geschwärzt, Fehler ohne URL loggen.

## Ansätze (betrachtet)

1. **Anfrage-Eintrag in der Streamliste mit Markierung für Tivio-Apps und signiertem Abspiel-Link als Rückfall** – gewählt. Tivio-Apps erkennen die Markierung und machen daraus Knopf + Statusanzeige (Anfrage per `POST` im Hintergrund); alle anderen Apps spielen den Rückfall-Clip. Funktioniert in allen Nuvio-Apps ohne App-Änderung, gleiches Muster wie bestehende Anfrage-Add-ons (z. B. Overseerr-Requests-Add-on: Eintrag abspielen → Anfrage + Bestätigungsvideo).
2. Eintrag mit `externalUrl` – Autoplay überspringt ihn zuverlässig, aber Antippen öffnet den Browser (Handy) bzw. ist auf Android TV ohne Browser unbedienbar. Verworfen (Anti-Ziel „nichts öffnen“).
3. Über Seerr statt direkt – zusätzliches Programm, Konten-Zuordnung über Jellyfin nötig, ohne Mehrwert ohne Seerr-Oberfläche. Verworfen (Entscheidung des Betreibers).

## Entwurf

### Einrichtung (Root, Verwaltung → neue Seite „Anfragen“)

- Je Dienst (Radarr, Sonarr): Adresse, API-Schlüssel (nur schreiben, nie wieder angezeigt; leer lassen = unverändert), „Verbindung testen“ (`GET /api/v3/system/status`).
- Nach erfolgreicher Verbindung Auswahl aus den Listen des Dienstes: Qualitätsprofil (`/qualityprofile`), Ordner (`/rootfolder`); Radarr zusätzlich „Verfügbar ab“ (`minimumAvailability`: angekündigt/im Kino/veröffentlicht, Vorgabe veröffentlicht).
- Ein Dienst ohne vollständige Einrichtung = keine Anfragen dieses Typs.
- Speicherung in einer neuen Tabelle (eine Zeile je Dienst), Schlüssel verschlüsselt wie Quellen-Geheimnisse. Audit-Einträge für Ändern/Löschen.
- Rechte: auf derselben Seite eine Liste aller Konten und ihrer Profile mit Schalter „darf anfragen“ (Vorgabe aus). Neue Tabelle (Konto, Profilnummer). Audit-Eintrag bei Änderung.

### Wann das Add-on Einträge liefert

Für `/stream/movie/{id}` und `/stream/series/{id}:{s}:{e}`, nach der normalen Quellen-Suche:

- Nur wenn das Profil „darf anfragen“ hat, der passende Dienst eingerichtet ist und **alle** Quellen geantwortet und nichts gefunden haben. Ist eine Quelle ausgefallen oder in den Timeout gelaufen, gibt es keine Anfrage- oder Statuseinträge (sonst lädt ein Ausfall zu sinnlosen Anfragen ein). *(Entscheidung im Entwurf; `lookup()` muss dafür „nicht gefunden“ und „Fehler“ unterscheiden.)*
- Profile mit „darf anfragen“ bekommen das Tivio-Add-on auch ohne zugeordnete Quelle, sofern mindestens ein Dienst eingerichtet ist (die Zeilenlogik in `addon_rows.rs` berücksichtigt Recht und Einrichtung). *(Entscheidung im Entwurf.)*
- Titel-ID: `tt…` → TMDB-ID über die vorhandene TMDB-Zuordnung (`imdb_to_tmdb`), `tmdb:…` direkt. Ohne TMDB-ID keine Einträge.
- Stand abfragen (kurzer Timeout, z. B. 2 s gesamt; Ergebnis kurz im Speicher halten, z. B. 60 s je Titel):
  - Film: `GET /movie?tmdbId=` und ggf. Warteschlange (`/queue/details?movieId=`).
  - Serie: `GET /series?tvdbId=` (tvdbId aus TMDB `external_ids`; Sonarr-Suche `tmdb:` funktioniert auf dem Server ebenfalls, ist aber nicht im Sonarr-Quelltext belegt – Builder wählt), Staffel-Statistik (`seasons[].statistics`) und Warteschlange (`/queue/details?seriesId=`).
  - Status einer Serie richtet sich nach der **geöffneten Folge** (`GET /episode?seriesId=&seasonNumber=`: `hasFile`, `monitored`, `airDateUtc`, Warteschlange). Folge noch nicht ausgestrahlt: „Angefragt – erscheint am …“, wenn überwacht, sonst Anfrage-Einträge. Staffel überwacht, aber diese Folge nicht: Anfrage-Einträge (eine Staffel-Anfrage überwacht ihre Folgen). *(Entscheidung im Entwurf.)*
- Daraus genau eine der Formen. Sprache der Texte und Videos: aus der TMDB-Sprache des Profils (`tmdb_settings.tmdb_language`, wie in der Bibliothek) auf Deutsch/Englisch abgebildet, sonst `Accept-Language`, sonst Englisch (Image bleibt generisch). *(Entscheidung im Entwurf.)*

| Lage | Einträge |
|---|---|
| Nicht in Radarr/Sonarr bzw. Staffel nicht überwacht | Anfrage-Einträge (Film: 1; Serie: Staffel N + ganze Serie; „ganze Serie“ entfällt, wenn alle Staffeln schon überwacht sind) |
| In der Warteschlange | Statuseintrag „Wird geladen – 45 %“ (Restzeit, wenn bekannt) |
| Überwacht, aber nichts geladen | Statuseintrag „Angefragt – wird gesucht“ (Film noch nicht veröffentlicht: „Angefragt – erscheint am …“) |
| Datei vorhanden, aber Quelle findet sie noch nicht | Statuseintrag „Vorhanden – erscheint in Kürze“ |
| Dienst nicht erreichbar / Timeout | Anfrage-Einträge (der Auslöser meldet Fehler im Video) |

- Einträge: `name` „Tivio“, `title` mit dem Text und ggf. Titelname, **kein** `bingeGroup`, kein `filename`. Anfrage- und Statuseinträge haben eine `url` (signierter Link, s. u.); Statuseinträge lösen nichts aus.

### Auslöser (Abspiel-Link)

- Neuer Routen-Typ neben `/play/{blob}`, z. B. `/addon/{key}/anfrage/{blob}.mp4`. Der Blob ist versiegelt wie `PlayTarget` (an den Add-on-Schlüssel gebunden) und enthält: Art (Film/Staffel/Serie/Status), TMDB-ID, Staffel, Profil, Ausstellzeit. Gültigkeit kurz (z. B. 24 h), damit gespeicherte Links („letzten Link wiederverwenden“) nicht später erneut auslösen.
- Bei jedem Aufruf neu prüfen: Schlüssel gültig, Profil darf noch anfragen, Dienst eingerichtet.
- `HEAD` und `GET` mit `Range`, das nicht bei 0 beginnt: **keine** Aktion, nur Video-Antwort.
- **Autoplay-Schutz (Rückfall-Weg):** Tivio merkt sich je (Add-on-Schlüssel, Titel) den Zeitpunkt, zu dem es die Streamliste ausgeliefert hat. Kommt das erste `GET` des Anfrage-Links kürzer als eine Schwelle (Startwert 3 s, einstellbar über eine Konstante) danach, gilt es als Autoplay: **keine** Aktion, Clip „Zum Anfragen bitte ‚… anfragen‘ auswählen“. Ein bewusstes Antippen kommt später und löst aus. Die Schwelle wird im Gerätetest (siehe Reihenfolge) überprüft; Tivio-Apps sind davon nicht betroffen, weil sie den Link nie abspielen.
- Erstes `GET` je (Profil, Titel, Umfang) innerhalb eines Sperrfensters (z. B. 10 min) führt die Anfrage aus; weitere Aufrufe im Fenster liefern nur das Video mit dem Ergebnis der ersten. Sperre im Speicher reicht (ein Container); Radarr/Sonarr verhindern Dubletten zusätzlich selbst.
- Ratenbegrenzung je Profil (z. B. 20 Anfragen/Stunde), danach Video „Zu viele Anfragen“.
- Wartezeit: das erste `GET` wartet höchstens ~5 s auf Radarr/Sonarr; dauert es länger (Anlegen kann bis ~30 s brauchen), kommt das Video „Anfrage läuft“ und die Anfrage läuft im Hintergrund zu Ende. Spätere Aufrufe im Sperrfenster sehen das Ergebnis der laufenden bzw. fertigen Anfrage. *(Entscheidung im Entwurf; die Player geben nach ~15 s auf.)*
- Antwort: kurzes stummes MP4 (wenige Sekunden, Standbild mit Text), `Cache-Control: no-store`. Varianten je Sprache und Ergebnis: angefragt, wird schon geladen, schon vorhanden, Fehler, zu viele Anfragen, (Status-Einträge:) Stand. Feste Dateien im Image (kleine, vorab erzeugte MP4s) genügen; dynamische Texte wie Prozent stehen im Eintragstitel, nicht im Video.
- Audit-Eintrag je ausgeführter Anfrage (Profil, Dienst, TMDB-ID, Titel, Umfang, Ergebnis).

### App-Vertrag (für die späteren Tivio-Apps)

Das Backend liefert ihn vollständig in dieser Stufe; die Apps setzen ihn später um. Änderungen am Vertrag nur abwärtskompatibel (neue Felder dürfen dazukommen, vorhandene bleiben).

- **Markierung im Stream-Eintrag:** Anfrage- und Statuseinträge tragen `behaviorHints.tivioRequest` mit:
  - `version` (Start 1),
  - `kind`: `movie` | `season` | `series`,
  - `state` (s. u.) und optional `progress` (0–100), `eta` (ISO-Zeit), `availableFrom` (ISO-Datum),
  - `label` (fertiger Anzeigetext in der Sprache des Profils),
  - `requestUrl` (nur wenn `state` = `requestable`): `POST` löst die Anfrage aus,
  - `statusUrl`: `GET` liefert den aktuellen Stand.
  - Die `url` des Eintrags bleibt der Rückfall-Link für fremde Apps. Tivio-Apps spielen sie **nie** ab und schließen markierte Einträge von Autoplay aus.
- **`POST requestUrl`** (unter `/addon/{key}/…`, Autorisierung über Add-on-Schlüssel + versiegelten Blob wie beim Abspiel-Link; kein Body nötig): führt die Anfrage aus (gleiche Sperre, Ratenbegrenzung, Audit wie der Rückfall-Weg; kein Autoplay-Schutz nötig, `POST` wird nie vorab abgerufen). Antwort JSON `{"state": …, "label": …, "progress"?, "eta"?}` mit 200, Fehler als `state: "error"` + `label`. Wartet höchstens ~5 s, sonst `state: "requested"` und Abschluss im Hintergrund.
- **`GET statusUrl`**: JSON wie oben, `Cache-Control: no-store`; die App fragt z. B. alle 10–30 s ab, solange die Seite offen ist. Tivio hält die Abfrage an Radarr/Sonarr kurz im Speicher, damit viele Apps den Dienst nicht überlasten.
- **Zustände `state`:** `requestable` (anfragbar) · `requested` (angefragt, Suche läuft) · `downloading` (mit `progress`/`eta`) · `importing` (Download fertig, Radarr/Sonarr importiert) · `waiting_release` (überwacht, erscheint erst, mit `availableFrom`) · `available_soon` (Datei vorhanden, Jellyfin hat sie noch nicht) · `available` (eine Quelle liefert jetzt einen Stream → App lädt die Streamliste neu und startet ggf. Autoplay) · `error` (mit `label`) · `rate_limited`.
- `available` erkennt Tivio, indem `statusUrl` dieselbe Quellen-Suche wie die Streamliste ausführt (nur „gefunden ja/nein“).
- **CORS:** `POST` für diese Pfade zulassen (heute nur `GET`/`OPTIONS`).
- **Doku für die App-Sessions:** eigener Abschnitt in `docs/` (Vertrag mit Beispiel-JSON je Zustand), damit die App-Sessions ohne diesen Verlauf arbeiten können.

### Anfrage an Radarr (Film)

1. `GET /movie?tmdbId=`.
2. Nicht vorhanden: `GET /movie/lookup/tmdb?tmdbId=`, dann `POST /movie` mit Titel-Daten aus der Suche, `qualityProfileId`, `rootFolderPath`, `minimumAvailability`, `monitored: true`, `tags` (Profil-Tag), `addOptions {monitor: "movieOnly", searchForMovie: true}`. Antwort 400 `MovieExistsValidator` = Erfolg („wird schon geladen“).
3. Vorhanden mit Datei: nichts tun → „schon vorhanden“.
4. Vorhanden ohne Datei: falls nicht überwacht, überwachen (bestehendes Qualitätsprofil/Ordner **nicht** ändern), Profil-Tag **ergänzen** (nicht ersetzen); Suche `POST /command {name: "MoviesSearch", movieIds}` nur, wenn `isAvailable`.

### Anfrage an Sonarr (Staffel oder ganze Serie)

1. tvdbId bestimmen; ohne tvdbId → Fehler „bei Sonarr nicht auffindbar“.
2. `GET /series?tvdbId=`.
3. Nicht vorhanden: Suche (`/series/lookup?term=tvdb:…`), dann `POST /series` mit allen Staffeln, `monitored` nur für die angefragte(n) (ganze Serie = alle außer Staffel 0), `monitored: true`, Qualitätsprofil, Ordner, `seasonFolder: true`, `seriesType: "standard"`, Profil-Tag, `addOptions {ignoreEpisodesWithFiles: true, searchForMissingEpisodes: true}`. **Kein** `addOptions.monitor` senden (sonst werden alle Staffeln abgeschaltet). 400 `SeriesExistsValidator` = wie „vorhanden“ weiter.
4. Vorhanden: angefragte Staffel(n) auf überwacht setzen (`PUT /series` mit dem vollständigen Objekt, nur `seasons[].monitored` und Tags geändert), danach nicht überwachte Folgen dieser Staffeln überwachen (`PUT /episode/monitor`), dann suchen: `SeasonSearch {seriesId, seasonNumber}` bzw. `MissingEpisodeSearch {seriesId}` für die ganze Serie.
5. Staffel 0 (Specials) nur, wenn ausdrücklich die Folge aus Staffel 0 geöffnet wurde.

### Profil-Tag

Je Profil ein stabiler Tag ohne persönliche Daten: `tivio-<erste 8 Zeichen der Konto-ID>-p<Profilnummer>`. Umbenennen ändert ihn nicht; wer dahinter steht, zeigt das Tivio-Protokoll. Anlegen, falls fehlend (`POST /tag`), an vorhandene Tags anhängen. *(Entscheidung im Entwurf.)*

### Fehler und Sicherheit

- Alle Aufrufe mit Timeout; Fehler ohne URL/Schlüssel loggen.
- Adresse aus der Root-Einrichtung ist die einzige private Adresse, die erlaubt wird.
- Kein Weg, über den Anfrage-Link andere Endpunkte von Radarr/Sonarr zu erreichen: der Blob enthält nur Art, IDs, Staffel, Profil.

### Doku

docs-site (de/en): neue Anleitung „Anfragen“ (Einrichtung, Rechte, wie es in der App aussieht, Grenzen), Hinweis in „Quellen“ und „Verwaltung“; README-Featureliste.

## Spätere Ausbaustufe (nicht jetzt)

- Freigabe-Warteschlange: pro Profil „Anfragen brauchen Freigabe“; Anfragen werden gespeichert, Root genehmigt/lehnt ab auf einer Seite „Anfragen“; App zeigt „wartet auf Freigabe“. Baut auf dem Recht pro Profil und dem Auslöser auf (statt sofort ausführen → speichern).
- Kinderprofile und Altersfreigaben: z. B. maximale Altersfreigabe je Profil (TMDB-Zertifizierungen je Land), Anfragen darüber nur mit Freigabe oder gar nicht; zu klären, ob das auch die Sichtbarkeit von Streams betrifft.
- Mengenbegrenzungen je Profil, Benachrichtigung bei Verfügbarkeit, Anime-Serientyp.

## Reihenfolge

1. **Gerätetest zuerst:** ein einzelner Test-Anfrage-Eintrag (Rückfall-Clip + Autoplay-Schutz, noch ohne Radarr/Sonarr), den der Betreiber auf Handy (Nuvio/TivioMobile in heutiger Form), Apple TV und ggf. Android TV antippt bzw. mit Autoplay öffnet. Bestätigt Schwelle und Verhalten.
2. Einrichtung (Root), Rechte, Radarr-/Sonarr-Client.
3. Anfrage- und Statuseinträge im Add-on, Auslöser, App-Vertrag (`requestUrl`/`statusUrl`), Doku.
4. Später, eigene Sessions: Knopf, Statusanzeige und Autostart in TivioMobile bzw. der tvOS-App.

## Dem Builder überlassen

Tabellen- und Routennamen, genaue Timeouts/Fenster/Grenzen im genannten Rahmen, Aufbau der Verwaltungsseite im bestehenden Stil, Erzeugung der Bestätigungsvideos, ob die Seriensuche über `tvdb:` oder `tmdb:` läuft, Struktur des Radarr-/Sonarr-Clients (wiremock-Tests wie bei Plex/Jellyfin).

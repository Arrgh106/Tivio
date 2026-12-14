# Mediathek als Quelle – Entwurf

Stand 2026-12-13. Herkunft der Idee: Fork `Arrgh106/TivioMediastrm` (von `chrizzz82/mediastrm`, MIT, © Chrizz).

## Ziel

Öffnet jemand in einer Tivio-App einen Film oder eine Serienfolge, die gerade in einer öffentlich-rechtlichen Mediathek liegt, erscheint dort **zusätzlich** ein Stream, z. B. `Mediathek · 3sat · 1080p` neben `Jellyfin · 1080p`. Die App spielt direkt vom Server des Senders. Sonst ändert sich an Tivio nichts.

Warum: mehr Auswahl für Titel, die es legal und frei in den Mediatheken gibt, ohne Dateien in Jellyfin anzulegen (das macht Mediastrm mit `.strm`; das wollen wir ausdrücklich nicht).

## Ziele

- Neuer Quellentyp `mediathek` neben Jellyfin, Plex, Xtream, M3U.
- Treffer nur für **Filme und Serienfolgen**, die einer TMDB-, IMDb- oder TVDB-ID zugeordnet werden können – derselbe Weg wie bei allen Quellen: die App fragt mit ID, Tivio sucht.
- Geosperre: Streams, die am Standort des Geräts nicht laufen, werden nicht angeboten; jeder gesperrte Stream trägt einen Hinweis.

## Nicht-Ziele

- Keine eigenen Kataloge, keine Startseiten-Reihe, kein Durchstöbern der Mediathek.
- Keine Nachrichten, Magazine, Regionalsendungen, keine Inhalte ohne Zuordnung.
- Keine YouTube-Kanäle (Netzkino, Moviedome usw.), kein yt-dlp.
- Keine Downloads, keine `.strm`/`.nfo`-Dateien, kein Jellyfin-/Plex-Refresh.
- Kein eigener Container, kein Python. Nichts aus Mediastrm wird als Code übernommen, nur Erfahrungswerte (Titelbereinigung, Erkennung von Fassungen).

## Anti-Ziele (wäre ein Fehlschlag, auch wenn es läuft)

- **Falscher Film oder falsche Folge.** Ein falscher Treffer ist schlimmer als keiner. Im Zweifel nichts liefern.
- Video läuft über Tivio (Proxy, Umpacken). Tivio gibt nur Adressen heraus.
- Tivio fragt pro Titel bei einem fremden Dienst nach, was ein Haushalt sucht (nach außen gehen nur der Abruf der Filmliste und – wie heute – TMDB/TVDB).
- Die Streams anderer Quellen werden langsamer, weil die Mediathek trödelt.

## Rahmenbedingungen

- Tivio-Prinzipien bleiben: direkte Wiedergabe, kein Transcoding, kein Stream-Proxy (`docs-site/…/what-is-tivio.md`).
- Zuordnung braucht TMDB (Profil-Schlüssel oder `TMDB_API_KEY`), wie Xtream. Ohne TMDB liefert die Mediathek nichts.
- Lizenzen: Tivio ist Apache-2.0. MediathekView-Filmliste ist ein öffentlicher Dienst des MediathekView-Projekts – schonend abrufen (siehe unten). Länder-Datenbank DB-IP Lite: CC BY 4.0, Namensnennung in `NOTICE` und Doku. Mediastrm (MIT) in `NOTICE` als Ideengeber nennen.

## Gemessen (2026-12-13)

- `https://liste.mediathekview.de/Filmliste-akt.xz`: 77 MB gepackt, 473 MB JSON entpackt, 717 000 Einträge, alle ~1–2 h neu. Format: Objekt mit wiederholtem Schlüssel `"X"`, Spalten `Sender, Thema, Titel, Datum, Zeit, Dauer, Größe [MB], Beschreibung, Url, Website, Url Untertitel, Url RTMP, Url Klein, Url RTMP Klein, Url HD, Url RTMP HD, DatumL, Url History, Geo, neu`. Leere Felder `Sender`/`Thema` erben vom Eintrag davor; `Url Klein`/`Url HD` sind relativ zu `Url` kodiert (`<Präfixlänge>|<Rest>`).
- Einträge ≥ 18 min: 252 000 (≈ 65 MB naiv als Text). Tatort: 1 111 Einträge (inkl. Fassungen).
- Geo-Feld: meist leer; gesetzt z. B. `DE` (45 000), `DE-AT-CH-EU` (15 000), `DE-AT-CH` (13 000), `AT` (5 000), `DE-AT-CH-FR`, `DE-FR`. SRF: durchweg leer.
- Titel/Beschreibung tragen Jahr und Land meist im Text: `8 Mile - Spielfilm, USA 2002`, `Mord ist die beste Medizin (2014)`, Beschreibung `Fernsehfilm Deutschland 2014 …`. Dauer in Sekunden vorhanden.
- MediathekViewWeb-API (`/api/query`) liefert dieselben Daten **ohne** Geo-Feld – deshalb Variante B.

## Ansätze

- **A – Live-Abfrage bei MediathekViewWeb je Titel.** Wenig Code, kaum Speicher. Aber: Geosperre nur aus Adressmustern ratbar (bei ZDF/3sat ja, bei den meisten ARD-Einträgen nein), jede Titelanfrage hängt an einem fremden Dienst und verrät ihm die Suche, längere Antwortzeit.
- **B – Eigene Kopie der Filmliste als Index im Speicher, Zuordnung bei der Anfrage. Gewählt.** Offizielles Geo-Feld, schnell, keine Anfrage nach außen pro Titel; Muster wie Xtream (`providers/index_cache.rs`). Kosten: mehr Code, 77 MB pro Auffrischung, Arbeitsspeicher für den Index.
- **C – Alle Einträge vorab TMDB zuordnen, in der Datenbank speichern.** Nur für Kataloge nötig, die nicht gewollt sind. Verworfen.

## Entscheidungen

### Quelle und Profile

- Neuer Wert `mediathek` in `tivio.source_type` (neue Migration).
- Höchstens **eine** Mediathek-Quelle pro Installation, nur Root legt sie an („Quelle hinzufügen → Mediathek“). Keine Adressen, keine Zugangsdaten, kein Verbindungstest gegen einen Server (der Test zeigt den Stand der Filmliste: geladen am …, Einträge, Fehler).
- Damit die bestehende Profilzuweisung (`source_accesses`, Zuweisung je Zugang, Vergabe an Konten) unverändert funktioniert, bekommt die Quelle beim Anlegen automatisch einen Zugang „Mediathek“ ohne Zugangsdaten (`{}`). Mediathek-Zugänge sind gewöhnliche Zugänge: Root vergibt sie an Konten und weist sie Profilen zu wie jeden anderen Zugang; für weitere Konten legt Root weitere Mediathek-Zugänge an (ohne Formularfelder). Einreichen gibt es für diesen Typ nicht. *(Entscheidung Claude beim Bauen: Eine Mediathek ohne Vergabe hätte die Datenbankregel „Zuweisung nur mit Vergabe“ für alle Quellen aufgebrochen.)*
- Der Index ist installationsweit (eine Filmliste für alle), nicht je Zugang.

### Filmliste und Index

- Abruf alle **6 h** im Hintergrund, solange eine Mediathek-Quelle existiert; erster Abruf beim Anlegen bzw. beim Start. `If-Modified-Since`/`ETag` nutzen. Ein fehlgeschlagener Abruf behält den alten Index.
- Entpacken und Parsen **streamend** (nie 473 MB am Stück im Speicher).
- Behalten werden nur Einträge, die Film oder Serienfolge sein können: Dauer ≥ 18 min, Sender aus einer Positivliste (ARD + Landesrundfunkanstalten, ZDF, 3sat, ARTE.DE, ARTE.FR, ORF, SRF, KiKA, Phoenix, ONE/ZDFneo/ZDFinfo sofern als Sender gelistet), Ausschluss bekannter Nachrichten-/Magazin-Themen und Trailer/Hörfassungen/Teaser.
- Je Eintrag: Sender, Thema, Titel, normalisierter Suchtitel, Jahr (aus Titel/Beschreibung, sonst leer), Dauer, Geo, Fassung (normal / Audiodeskription / klare Sprache / Gebärdensprache / Originalfassung), die drei Adressen (SD/normal/HD), Untertitel-Adresse.
- Nachschlagen über normalisierten Titel (Kleinschreibung, Umlaute/Akzente gefaltet, Satzzeichen weg, Zusätze wie „- Spielfilm, USA 2002“, „(Audiodeskription)“, „(2014)“ abgetrennt).
- Ziel für den Arbeitsspeicher: **unter 100 MB** für den Index; beim Bau messen und im Plan festhalten.
- Der Index liegt nur im Speicher; nach Neustart wird neu geladen (die gepackte Datei darf unter `/config` zwischengespeichert werden, um Neustarts ohne Download zu überstehen – Entscheidung des Bauenden).

### Zuordnung

Die Mediathek ist ein `StreamProvider` wie die anderen. Bei einer Anfrage holt sie die nötigen TMDB-Daten (über `ScopedTmdb`, gecacht) und sucht im Index.

**Film** (`MediaRef::Movie`): Kandidaten mit Titel = deutscher **oder** Originaltitel (TMDB, Sprache des Servers + Original). Pflicht:
- Laufzeit innerhalb ±12 % der TMDB-Laufzeit (ohne TMDB-Laufzeit: kein Treffer).
- Jahr: steht eines im Eintrag, muss es ±1 zum TMDB-Jahr passen. Steht keines drin, reicht der Titel **nur**, wenn der Titel nicht mehrdeutig ist (TMDB-Suche nach dem Titel liefert keinen zweiten Film mit gleichem Titel).
- Bleiben Einträge mehrerer *verschiedener* Filme übrig: nichts liefern. „Verschieden“ heißt: Die übrigen Einträge nennen Jahre, die untereinander mehr als 1 auseinanderliegen. Einträge ohne Jahr widersprechen keinem anderen. Gleicher Film bei mehreren Sendern oder in mehreren Fassungen ist damit **kein** Widerspruch. *(Entscheidung Claude.)*

**Serienfolge** (`MediaRef::Episode`): Serie über Thema = Serientitel (deutsch oder original, normalisiert). Folge über **Folgentitel**, aus beiden Diensten (Entscheidung Nutzer, 2026-12-13):
- **TVDB** (wenn Tivios TVDB-Zugang hinterlegt ist): Folgenname über die TVDB-ID der Folge aus der Anfrage (`tvdb_episode`, bzw. über `tvdb_series` + Staffel/Folge in TVDBs *aired*-Reihenfolge), Deutsch und Englisch/Original über `tvdb::series_episodes`. Bei deutschen Reihen wie Tatort pflegt TVDB die deutschen Titel meist besser.
- **TMDB**: Folgenname über **TMDBs Nummern**, so wie `search_sources` sie heute für Xtream ermittelt (`xtream`-Zweig, `tmdb_episode_map`), Deutsch und Original.
- Jeder Dienst wird nur mit **seinen eigenen** IDs/Nummern gefragt – nie TVDB-Nummern an TMDB oder umgekehrt, sonst kommt der Name einer anderen Folge.
- Ein Eintrag passt, wenn sein Folgentitel einem der so gewonnenen Namen entspricht. Liefern TVDB und TMDB für dieselbe Folge verschiedene Namen, zählen beide; passen dadurch Einträge mit *verschiedenen* Folgentiteln, gilt das als mehrdeutig → nichts liefern.
- Ist weder eine TVDB- noch eine TMDB-Folge bestimmbar: nichts liefern.

**Schlüssel:** TMDB (Profil-Schlüssel, sonst `TMDB_API_KEY`) und TVDB (Tivios Zugang) sind beide optional. Mit beiden: Filme + Folgen, Namen aus beiden. Nur TMDB: Filme + Folgen, Namen nur von TMDB. Nur TVDB: nur Serienfolgen mit TVDB-ID, keine Filme (Laufzeit/Jahr kommen von TMDB). Keins: nichts. Die Verwaltung der Mediathek-Quelle zeigt einen Hinweis, wenn kein TMDB-Schlüssel verfügbar ist. „Verschiedene Folgen“: Einträge, deren normalisierte Folgentitel nicht gleich sind. Gegenprobe Jahr, wenn im Eintrag. Mehrere verschiedene Folgen passen: nichts liefern. Nur-Datum-Zuordnung (Sendetermin = Erstausstrahlung) **nicht**, weil Wiederholungen das Datum verfälschen.
- Dafür fehlen in `tmdb.rs` heute Originaltitel, Laufzeit und Folgennamen (`SeasonEpisode` hat nur Nummer und Datum) – sind zu ergänzen.

Alle Treffer zu einem Titel (mehrere Sender, Fassungen) werden geliefert; gleiche Adresse nur einmal.

### Streams

- Je Treffer die beste Adresse (HD vor normal vor SD) als ein Stream; Höhe aus der Adresse/Größe schätzen, sonst ohne Qualitätsangabe.
- Bezeichnung über das bestehende `label()`: `Mediathek · <Sender> · 1080p`, dazu Fassung (`AD`, `Klare Sprache`, `DGS`, `OV`) und Geosperre (`nur DE`, `nur DACH`, `nur DE/AT/CH/EU` …). Normale Fassung zuerst, Fassungen danach.
- Untertitel-Adresse des Senders: mitliefern, wenn der Stream-Vertrag das zulässt; sonst weglassen (Entscheidung des Bauenden, nicht blockierend).
- Reihenfolge: wie bei allen Quellen die Zuweisungsreihenfolge des Profils (`profile_sources.sort_order`); eine neue Zuweisung der Mediathek kommt ans **Ende**. Root kann sie umsortieren. *(Entscheidung Claude.)*
- Anfragen (Radarr/Sonarr): Grundsatz (Nutzer, 2026-12-13): **Ist irgendein Stream verfügbar, egal aus welcher Quelle, wird keine Anfrage angeboten.** Das gilt heute schon (`nothing_found = all_answered && !found()`, `addon.rs:601`) und bleibt so; die Mediathek zählt dabei wie jede andere Quelle. Solange die Filmliste noch nicht geladen ist, gilt die Mediathek als „geantwortet, nichts gefunden“, damit ein kalter Index die Anfrage-Einträge nicht für alle Titel ausblendet (`all_answered` in `streams_for_key`). *(Letzteres Entscheidung Claude.)*
- Heimnetz-Konten: Mediathek-Adressen werden **nicht** auf `/addon/{key}/play/…` umgeschrieben – sie sind absolut und liegen beim Sender; ein Umweg über Tivio widerspräche dem Anti-Ziel. *(Entscheidung Claude.)*
- Eine langsame/fehlende Filmliste verzögert die anderen Quellen nicht: ohne fertigen Index liefert die Mediathek nichts (kein Warten), Warm-up wie bei Xtream.

### Geosperre

- Land des Geräts aus der Geräteadresse der Add-on-Anfrage (bestehende Ermittlung über `TIVIO_PROXY_HOPS`).
- Heimnetz/privat erkannt (bestehende Heimnetz-Erkennung): Land = Land des Servers (`locale::country`).
- Öffentliche Adresse: Land aus **DB-IP Lite Country** (mmdb), im Image mitgeliefert, Aktualisierung über die normale Versionspflege (`versions.env`/Renovate) – Tivio lädt sie nicht selbst nach.
- Kein Land bestimmbar: Stream wird geliefert (mit Hinweis).
- Geo-Feld leer = keine Sperre bekannt → liefern, ohne Hinweis. Ausnahme **SRF**: dessen Feld ist immer leer, die meisten Inhalte sind aber auf CH beschränkt → als `nur CH` behandeln, bis der Bauende anhand von Stichproben etwas Besseres belegt.
- `EU` im Geo-Feld = alle EU-Länder.

### Verwaltung

- Quelle anlegen/löschen (nur Root), Status: letzte erfolgreiche Liste, Anzahl indexierter Einträge, letzter Fehler.
- Zugang „Mediathek“ Profilen zuweisen wie gewohnt.
- Kein weiterer Schalter in der ersten Fassung.
- Protokoll: Anlegen/Löschen wie bei anderen Quellen.

### Doku

- Anleitung „Quellen“ (de/en): Abschnitt Mediathek – was sie liefert (nur zugeordnete Filme/Folgen), Geosperre, dass Inhalte nach Ablauf verschwinden.
- `NOTICE`: MediathekView (Filmliste), DB-IP Lite (CC BY 4.0, Pflicht-Hinweis „IP Geolocation by DB-IP“), Mediastrm/Chrizz (MIT) als Ideengeber.
- „Was Tivio nicht macht“: bleibt wahr (kein Hosting, kein Proxy).

## Tests

- Zuordnung mit echten Stichproben aus der Filmliste als Fixtures: 8 Mile (3sat), mehrere Tatort-Folgen inkl. Fassungen, ein Arte-Film mit französischem Originaltitel, ein Film mit mehrdeutigem Titel (muss **nichts** liefern), ein Remake mit anderem Jahr (muss **nichts** liefern).
- Parser: Erbfelder (`Sender`/`Thema` leer), relative URLs (`n|rest`), Geo-Werte.
- Geosperre: Geräteland × Geo-Feld-Matrix, Heimnetz, unbekanntes Land, SRF.
- Messung Speicher/Parsezeit mit der echten Liste (nicht in CI, als Skript).

## Dem Bauenden überlassen

- Datenstruktur des Index, Normalisierung im Detail, genaue Positiv-/Ausschlusslisten (Startwert oben).
- Ob die gepackte Liste unter `/config` zwischengespeichert wird.
- Schätzung der Auflösung aus Adressen.
- Ob die Änderungsliste (`Filmliste-diff.xz`) statt der vollen Liste genutzt wird.
- Rust-Crates (xz-Dekompression, streamendes JSON, mmdb-Leser) nach Projektgewohnheit.

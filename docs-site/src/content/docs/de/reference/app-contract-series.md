---
title: App-Vertrag für Serien
description: Die genaue Schnittstelle zwischen dem Tivio-Add-on und einer App für Serien – meta, Folgenkennung, Stream-Anfragen, Gesehen-Abgleich und Quellenhinweis.
---

Diese Seite ist der Vertrag, dem eine App (oder jeder Stremio-kompatible Client)
folgt, um **Tivios Folgenliste** einer Serie zu zeigen und genau die Folge
abzuspielen, die sie zeigt. Voraussetzung ist ein TVDB-Zugang von Root, siehe
[Folgenlisten von Serien](/Tivio/de/guides/sources/#folgenlisten-von-serien).

:::note[Geändert durch Teil C]
Seit Teil C liefert das Add-on auch Filminfos, Kataloge, Suche, Sammlungen und
Untertitel, und Serien, die TVDB nicht kennt, bekommen TMDBs Folgenliste. Das
beschreibt der
[App-Vertrag für Kataloge, Infos und Untertitel](/Tivio/de/reference/app-contract-teil-c/);
wo beide abweichen, gilt er. Die Änderungen auf dieser Seite sind mit
„Teil C“ markiert.
:::

## Manifest

Das Add-on-Manifest unter `/addon/{key}/manifest.json` führt

```json
"resources": ["stream", {"name": "meta", "types": ["movie", "series"], "idPrefixes": ["tt", "tmdb:", "tvdb:"]}],
"idPrefixes": ["tt", "tmdb:", "tvdb:"]
```

und `series` unter den Typen (Teil C: `meta` auch für Filme und
`tmdb:`-Kennungen, mit ihm auch `catalog`; mit „Untertitel liefern“ auch `subtitles`). Das Manifest ist für jeden Schlüssel gleich, auch
ohne TVDB-Zugang, weil Apps es zwischenspeichern.

Die Ressource `meta` steht **nur drin, solange Roots Schalter „Infos liefern“
(früher „Folgenlisten an Apps liefern“) an ist** (Integrationen → Einstellungen, anfangs aus, siehe
[Verwaltung](/Tivio/de/guides/administration/#was-tivio-an-die-apps-liefert)). Ist er aus, führt das
Manifest `"resources": ["stream"]` (die `idPrefixes` bleiben, Streams mit
fester Folgenkennung funktionieren also weiter) und der Meta-Endpunkt
antwortet 404. Root schaltet ihn ein, sobald die Apps diesem Vertrag folgen;
eine App muss mit beidem zurechtkommen.

## Meta-Endpunkt

`GET /addon/{key}/meta/series/{id}.json`, wobei `{id}` `tt…` (IMDb),
`tvdb:<Serien-ID>` oder (Teil C) `tmdb:<Serien-ID>` ist. Jede andere ID, ein anderer Typ oder ein unbekannter
Schlüssel ergibt 404 ohne Details, ebenso jede Anfrage, solange Roots Schalter
aus ist.

**404** heißt, die Serie ist sicher unbekannt (oder der Schlüssel hat keinen
Zugang): Die App weicht dann ohne Fehler auf ihr nächstes `meta`-Add-on aus
(zum Beispiel Cinemeta), falls sie eines hat.

Fällt TVDB aus, lehnt es den Zugang ab oder hat es nach **4 Sekunden** nicht
geantwortet, liefert Tivio die letzte Liste, die TVDB für die Serie gab (bis
zu 7 Tage), auch wenn der TVDB-Zugang entfernt wurde (ein entfernter Zugang
ohne sie bekommt TMDBs Liste). Sonst kommt ohne sie **503**
mit `Retry-After: <Sekunden>` (derzeit 5): Der Abruf läuft im Hintergrund
weiter. Die App zeigt dann einen Ladezustand, wartet `Retry-After` Sekunden
und fragt einmal erneut; erst wenn auch das scheitert, weicht sie auf ihr
nächstes `meta`-Add-on aus. Eine 503 wird nicht als „kein meta“ gemerkt.

**Teil C:** Ohne TVDB-Zugang und bei einer Serie, die TVDB nicht kennt, kommt
nicht mehr 404, sondern TMDBs Folgenliste (`order: "tmdb"`, Folgenkennungen
`<Serie>:tmdb:<TMDB-Folgen-ID>`, Hinweis von TMDB); siehe
[Serie](/Tivio/de/reference/app-contract-teil-c/#serie). Eine `tmdb:`-Serie,
die TVDB kennt (über TMDB gefunden), bekommt TVDBs Liste wie hier
beschrieben.

### Antwort

`{"meta": {...}}` mit

- `id` (wie angefragt), `type` (`series`), `name`, `description`, `poster`,
  `background`, `releaseInfo`, `genres`, `runtime` (Text wie `"44 min"`, Median
  der Folgen). `logo` nur, wenn der zentrale TMDB-Schlüssel von Root gesetzt ist
  und TMDB eines kennt. `genres` wird immer gesendet (evtl. leer); andere leere Felder fehlen, es wird nie `null` gesendet. Tivio
  sendet **kein** `imdbRating`.
- `videos[]`, eine Folge je Eintrag, sortiert nach Staffel und Folge:

| Feld | Bedeutung |
| --- | --- |
| `id` | Feste Folgenkennung, siehe unten. Immer diese verwenden. |
| `title` | Folgentitel (Roots TMDB-Sprachstandard, sonst Deutsch; Englisch, wo TVDB nichts hat; `Folge N` bei deutscher Sprache, sonst `Episode N`, wenn TVDB keinen Titel führt). |
| `season`, `episode` | Anzeigenummern in der Reihenfolge der Serie (Ausstrahlung, DVD oder absolut). Staffel 0 nur, wenn TVDB Specials in dieser Reihenfolge führt. |
| `released` | ISO-Zeit, `1997-07-27T00:00:00.000Z`. |
| `overview`, `thumbnail`, `runtime` | Optional. `runtime` in ganzen Minuten (Zahl). |
| `available` | `true`, wenn die Folge in einer der **eigenen** Quellen des Profils (Jellyfin, Plex, Xtream) vorhanden ist. Wird je Profil berechnet und zwischengespeichert, kann also einige Stunden alt sein. |
| `tvdb_id` | TVDB-Folgen-ID. |
| `aired_season`, `aired_episode` | Position in TVDBs Ausstrahlungsreihenfolge (`default`). **Optional**: fehlt bei Folgen, die TVDB nur in DVD- oder absoluter Reihenfolge führt (etwa `7497869`). Trakt nimmt dann `tvdb_id`. |

- `behaviorHints.tivio`:

```json
{"order": "aired|dvd|absolute", "order_source": "auto|admin",
 "attribution": "Daten von TheTVDB.com", "attribution_url": "https://thetvdb.com"}
```

### Beispiel (Stargate SG-1, DVD-Reihenfolge, 3 von 21 Folgen)

```json
{
  "meta": {
    "id": "tt0118480",
    "type": "series",
    "name": "Stargate – Kommando SG-1",
    "description": "Ein Team.",
    "poster": "https://artworks.thetvdb.com/banners/posters/72449-1.jpg",
    "background": "https://artworks.thetvdb.com/banners/fanart/72449-1.jpg",
    "releaseInfo": "1997",
    "genres": ["Science Fiction"],
    "runtime": "44 min",
    "videos": [
      {"id": "tt0118480:tvdb:7497869", "title": "Das Tor zum Universum", "season": 1, "episode": 1,
       "released": "1997-07-27T00:00:00.000Z", "overview": "Colonel O'Neill kehrt durch das Sternentor zurück.",
       "thumbnail": "https://artworks.thetvdb.com/banners/episodes/72449/7497869.jpg", "runtime": 97,
       "available": true, "tvdb_id": 7497869},
      {"id": "tt0118480:tvdb:85752", "title": "Der Feind in seinem Körper", "season": 1, "episode": 2,
       "released": "1997-08-01T00:00:00.000Z", "overview": "Kawalsky trägt einen Goa'uld in sich.",
       "thumbnail": "https://artworks.thetvdb.com/banners/episodes/72449/85752.jpg", "runtime": 44,
       "available": true, "tvdb_id": 85752, "aired_season": 1, "aired_episode": 3},
      {"id": "tt0118480:tvdb:85753", "title": "Emancipation", "season": 1, "episode": 3,
       "released": "1997-08-08T00:00:00.000Z", "overview": "Carter is kidnapped.",
       "thumbnail": "https://artworks.thetvdb.com/banners/episodes/72449/85753.jpg", "runtime": 44,
       "available": false, "tvdb_id": 85753, "aired_season": 1, "aired_episode": 4}
    ],
    "behaviorHints": {"tivio": {"order": "dvd", "order_source": "auto",
      "attribution": "Daten von TheTVDB.com", "attribution_url": "https://thetvdb.com"}}
  }
}
```

Titel und Beschreibungen stammen aus einer Testvorlage. Die Folge `7497869`
(der Doppel-Pilotfilm) gibt es nur in der DVD-Reihenfolge, sie hat keine
`aired_*`-Felder.

## Grammatik der Folgenkennung

```
Folgenkennung = Serienkennung ":tvdb:" TVDB-Folgen-ID
              | Serienkennung ":tmdb:" TMDB-Folgen-ID    (Teil C, TMDB-Listen)
Serienkennung = "tt" Ziffern | "tvdb:" Ziffern | "tmdb:" Ziffern   (tmdb: seit Teil C)
```

Beispiele: `tt0118480:tvdb:7497869`, `tvdb:72449:tvdb:7497869`,
`tmdb:4629:tvdb:7497869`, `tt0118480:tmdb:334079`. Der Serienteil ist
die ID, mit der die App `meta` gefragt hat. Eine Folgenkennung ändert ihre
Bedeutung nie, weder mit der Reihenfolge noch mit dem Absender.

## Stream-IDs

- **Neu:** `GET /addon/{key}/stream/series/{Folgenkennung}.json`. Tivio sucht die
  Folge in jeder Quelle in deren eigener Zählung und zeigt die Treffer aller
  Quellen gemeinsam. Jellyfin und Plex ordnen zuerst über die TVDB-Folgen-ID zu;
  Xtream nutzt TMDB-Nummern, die über das Ausstrahlungsdatum zugeordnet werden
  (zentraler TMDB-Schlüssel). Ist diese Zuordnung unklar oder scheitert TMDB,
  gibt es **keinen** Xtream-Stream (kein Stream ist besser als ein falscher);
  Ausstrahlungsnummern gelten nur, wenn gar keine TMDB-Zuordnung möglich ist.
- Streamseiten mit Folgenkennung behalten die **Anfrage**-Einträge (Sonarr):
  Die Anfrage selbst nutzt die Ausstrahlungsnummern (so zählt Sonarr), die
  Beschriftung („Folge 2 anfragen“, „Staffel 1 anfragen“, auch das `label` im
  Anfragestand) nennt die Nummern der Reihenfolge, in der `meta` die Serie
  zeigt. Zeigt `meta` die Folge in einer anderen Staffel als der
  Ausstrahlungsstaffel, entfällt der Staffel-Eintrag (er würde eine andere
  Staffel anfragen, als er nennt); es bleibt nur der Folgen-Eintrag. Beispiel
  SG-1 in DVD-Reihenfolge: DVD S1E2 (Ausstrahlung S1E3) heißt
  „Folge 2 anfragen“ / „Staffel 1 anfragen“; das TVDB-Special Ausstrahlung
  S0E7, gezeigt als DVD S10E21, hat nur „Folge 21 anfragen“ und fragt bei
  Sonarr S0E7 an. Für Folgen, die es nur in DVD- oder absoluter Reihenfolge
  gibt, entfallen die Einträge.
- Eine leere Liste, während eine Abfrage wegen Zeitüberschreitung
  abgebrochen wurde (TVDB, TMDB oder eine Quelle zu langsam, etwa direkt
  nach einem Neustart des Servers) oder die Datenbank des Servers kurz nicht
  erreichbar war, ist **503** mit `Retry-After: <Sekunden>` (derzeit 5) und
  leerem Inhalt, nicht `{"streams": []}`: Ladezustand zeigen, `Retry-After`
  Sekunden warten und einmal erneut fragen; erst wenn auch das scheitert,
  „keine Streams“ zeigen. Eine ausgefallene oder falsch eingerichtete Quelle
  (als ausgefallen bekannt) ergibt eine leere Liste; eine Quelle, die nicht
  mehr rechtzeitig antwortet, ergibt 503. Andere Stremio-Clients zeigen bei 503
  einen Add-on-Fehler (wie bei `meta`). Siehe
  [Stream-Fehler](/Tivio/de/reference/app-contract-teil-c/#stream-fehler).
- **Alt:** `tt…:S:E` bleibt wie bisher und bedeutet immer Ausstrahlung. Es wird
  nicht umgedeutet.
- Nicht gültig: `tvdb:<Serie>` ohne `:tvdb:<Folge>`. (`tmdb:…:tvdb:…` ist seit
  Teil C gültig.)

## Gesehen- und Fortschritt-Abgleich

Alle Funktionen ruft die App als angemeldeter Benutzer über die Sync-Schnittstelle auf.

- `sync_push_watched_items(p_items jsonb, p_profile_id integer DEFAULT 1)`
  (auch mit zusätzlichem `p_origin_client_id text`). Eintrag:
  `{content_id, content_type, title, season, episode, watched_at, video_id?}`.
  Mit `video_id` ist ein Eintrag über (`content_id`, `video_id`) eindeutig, ohne
  wie bisher über die Nummern. Die Nummern eines Eintrags mit `video_id` werden
  von einem späteren Push aktualisiert.
- `sync_pull_watched_items(p_profile_id integer DEFAULT 1, p_page integer DEFAULT 1, p_page_size integer DEFAULT 100000)`
  liefert `SETOF watched_items`; die Zeilen enden jetzt mit `video_id`.
- `sync_pull_watched_items_delta`
  `(p_profile_id integer DEFAULT 1, p_since_event_id bigint DEFAULT 0, p_limit integer DEFAULT 1000)`
  liefert `TABLE(event_id bigint, operation text, content_id text, content_type text, title text, season integer, episode integer, watched_at bigint, video_id text)`.
- `sync_delete_watched_items(p_keys jsonb, p_profile_id integer DEFAULT 0)`
  (auch mit zusätzlichem `p_origin_client_id text`):
  Schlüssel `{content_id, season?, episode?, video_id?}`. Mit `video_id` wird
  genau dieser Eintrag gelöscht. Ohne wird nach Nummern gelöscht, aber **nur
  Einträge ohne `video_id`** (Nummern können in einer anderen Reihenfolge eine
  andere Folge meinen); ein Eintrag mit `video_id` bleibt. Neue Apps löschen
  mit `video_id`.
- `video_id` (Push und Löschen) zählt nur als feste Folgenkennung
  (`tt<Ziffern>:tvdb:<Ziffern>` oder `tvdb:<Ziffern>:tvdb:<Ziffern>`, Leerzeichen
  am Rand werden entfernt; seit Teil C jede von `tt…`, `tvdb:…`, `tmdb:…`
  gefolgt von `:tvdb:<Ziffern>` oder `:tmdb:<Ziffern>`, siehe
  [Gesehen und Fortschritt](/Tivio/de/reference/app-contract-teil-c/#gesehen-und-fortschritt)). Alles andere gilt als nicht angegeben: Ein Push
  speichert den Eintrag nach Nummern, ein Löschschlüssel löscht nach Nummern
  wie oben.
- **Fortschritt:** Die App speichert die Folgenkennung im `video_id` des
  Fortschritts. Schließt der Fortschritt ab (90 %), legt Tivio den
  Gesehen-Eintrag mit genau dieser Kennung an.
- Die Kontosicherung enthält `video_id` der Gesehen-Einträge; ältere Sicherungen
  ohne das Feld werden mit `NULL` wiederhergestellt.
- Einträge alter Apps ohne `video_id` werden **nicht** mit Einträgen mit
  `video_id` zusammengeführt, denn die Nummern alter Apps können zu einer
  anderen Reihenfolge gehören. Beide können nebeneinander bestehen.

Die Web-Seiten Fortschritt und Gesehen von Tivio zeigen bei Einträgen mit
Folgenkennung Titel und Nummer aus Tivios zwischengespeichertem `meta`
(Teil C: bei `:tmdb:`-Kennungen noch nicht).

## Quellenhinweis (Pflicht)

Die App muss den Hinweis aus `behaviorHints.tivio.attribution` mit Link auf
`attribution_url` auf der Serienseite anzeigen (Lizenz von TheTVDB). Teil C:
Bei TMDB-Listen (`order: "tmdb"`) lautet er „Daten von TMDB“ (Lizenz von
TMDB); angezeigt wird, was kommt.

## Regeln für die App

1. Für Serien zuerst Tivios `meta` fragen, vor allen anderen `meta`-Add-ons. Bei
   404 das nächste nehmen. Bei 503 `Retry-After` Sekunden warten (Ladezustand
   zeigen) und einmal erneut fragen; erst wenn auch das scheitert, das nächste
   nehmen.
2. Bei Tivios `meta` Folgen **nicht** mit TMDB überschreiben oder ergänzen. Der
   Serienkopf darf weiter angereichert werden.
3. Überall `video.id` verwenden: Abspielen, Weiterschauen, Fortschritt
   (`video_id`), Gesehen (`video_id`).
4. Die nächste Folge über die Reihenfolge in `videos[]` finden, nicht über
   Nummernrechnung.
5. `season`/`episode` wie geliefert anzeigen, nicht neu berechnen.
6. Folgen mit `available: false` als nicht vorhanden zeigen; sie lassen sich
   anfragen, und die Kennzeichnung kann einige Stunden alt sein.
7. Trakt (optional): Folge über `tvdb_id` melden, oder über `aired_season` und
   `aired_episode`, wenn vorhanden; beide sind optional. TMDB-Listen haben
   keines von beiden.
8. Den Quellenhinweis anzeigen (TheTVDB oder TMDB).

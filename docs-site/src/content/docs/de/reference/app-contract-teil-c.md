---
title: App-Vertrag für Kataloge, Infos und Untertitel
description: Die Schnittstelle zwischen dem Tivio-Add-on und einer App seit Teil C – Manifest, Kennungen, meta für Filme und Serien, Kataloge, Suche, Sammlungen, Untertitel, Add-on-Regeln, Begrenzung und Verhalten bei Fehlern.
---

Seit Teil C liefert das Tivio-Add-on alles, was eine App braucht: die Reihen
der Startseite, die Suche, die Infoseiten von Filmen und Serien, saisonale
Sammlungen, Untertitel und – wie bisher – die Streams. Diese Seite ist der
Vertrag, dem eine App (oder jeder Stremio-kompatible Client) folgt. Sie
ergänzt den [App-Vertrag für Serien](/Tivio/de/reference/app-contract-series/),
der für TVDB-Folgenlisten, Stream-Kennungen und den Gesehen-Abgleich weiter
gilt.

Alles hier hängt an Roots zwei Schaltern unter **Verwaltung → Integrationen
→ Einstellungen**, Karten **TVDB** und **OpenSubtitles** (anfangs beide **aus**, siehe
[Verwaltung](/Tivio/de/guides/administration/#was-tivio-an-die-apps-liefert)):

| Schalter | Schaltet ein |
| --- | --- |
| **Infos liefern** | `meta` für Filme und Serien und mit ihm immer `catalog` (Reihen, Sammlungsordner, Suche), die Sammlungen in `collections_json` und die Regel „nur das Tivio-Add-on“. Kataloge und Suche haben keinen eigenen Schalter. |
| **Untertitel liefern** | `subtitles`. Unabhängig von **Infos liefern**. |

Die Schalter sind vorläufig, für die Einführung und zum Testen. Geplant ist,
dass Tivio später immer alles liefert und die Schalter wegfallen. Eine App
muss jetzt mit beiden Schaltern in jeder Stellung zurechtkommen und darf
sich auf keinen verlassen.

## Manifest

`GET /addon/{key}/manifest.json`. Für jeden Schlüssel (gültig oder nicht)
dieselbe Antwort, das Manifest verrät also nichts über einen Schlüssel. Mit
allen Schaltern an:

```json
{
  "id": "org.tivio.sources",
  "version": "…",
  "name": "Tivio",
  "description": "Filme und Serien aus deinen Medienquellen",
  "resources": [
    "stream",
    {"name": "meta", "types": ["movie", "series"], "idPrefixes": ["tt", "tmdb:", "tvdb:"]},
    "catalog",
    {"name": "subtitles", "types": ["movie", "series"], "idPrefixes": ["tt", "tmdb:", "tvdb:"]}
  ],
  "types": ["movie", "series"],
  "idPrefixes": ["tt", "tmdb:", "tvdb:"],
  "catalogs": [
    {"type": "movie", "id": "tivio-row-movie-trending", "name": "Im Trend",
     "extra": [{"name": "skip"}, {"name": "genre", "options": ["Action", "Abenteuer", "…"]}]},
    {"type": "movie", "id": "tivio-row-movie-now-playing", "name": "Neu im Kino",
     "extra": [{"name": "skip"}]},
    {"type": "movie", "id": "tivio-coll-0b6f…", "name": "Weihnachtsfilme",
     "extra": [{"name": "skip"}]},
    {"type": "movie", "id": "tivio-search", "name": "Suche",
     "extra": [{"name": "search", "isRequired": true}]},
    {"type": "series", "id": "tivio-search", "name": "Suche",
     "extra": [{"name": "search", "isRequired": true}]}
  ],
  "behaviorHints": {"tivio": {"only_tivio": true}}
}
```

- `resources`: `stream` immer. `meta` und `catalog` nur, solange **Infos
  liefern** an ist. `subtitles` nur, solange **Untertitel liefern** an ist.
- `catalogs`: leer, solange `catalog` fehlt. Reihenfolge: die eingeschalteten
  Reihen in Roots Reihenfolge (`tivio-row-<Reihen-ID>`), dann die Kataloge der
  heute aktiven Sammlungen (je Ordner zuerst sein älterer Katalog
  `tivio-coll-<Ordner-UUID>`, dann je Reihe ein `tivio-collrow-<Reihen-UUID>`,
  siehe [Sammlungen](#sammlungen)), dann je Typ eine
  Suche (`tivio-search`, dieselbe ID für `movie` und `series`). Die Namen
  sind die von Root (die Suche heißt immer `Suche`).
- `extra` einer Reihe: `skip`, dazu `genre` nur bei Reihen, die sich nach
  Genre einschränken lassen – nicht bei den Listen mit Zeitfenster (im Kino,
  demnächst, heute im TV, laufende Serien). `options` sind die Genre-Namen von
  TMDB in Roots TMDB-Sprache; antwortet TMDB nicht (und ist noch keine Liste
  bekannt), kommt `genre` ohne `options`. Ein Ordner hat nur `skip`. Außer
  `search` ist nichts `isRequired`. Reihen aus fremden Listen haben nie
  `genre`.
- **Gemischte Reihen** (Filme und Serien in einer Liste von MDBList, Trakt
  oder TMDB): Das Manifest nennt sie mit `type: "movie"` (eine eigene Art
  gibt es nicht). Die Reihe antwortet unter `movie` **und** unter `series`
  mit derselben Liste; jeder Eintrag trägt seinen eigenen `type` (`movie`
  oder `series`), und `meta` öffnet beide. Die App richtet sich daher nach
  dem `type` des Eintrags, nicht nach dem der Reihe. Sonst ändert sich für
  Apps nichts.
- `behaviorHints.tivio.only_tivio`: `true` genau dann, wenn **Infos
  liefern** an ist, siehe [Add-on-Regeln](#add-on-regeln).
- Das Manifest ändert sich, wenn Root Reihen ändert oder der Zeitraum einer
  Sammlung beginnt oder endet. Beim App-Start und bei der Rückkehr in den
  Vordergrund neu laden, nicht tagelang aufheben.

## Kennungen

| Form | Bedeutung |
| --- | --- |
| `tt<Ziffern>` | Film oder Serie per IMDb-ID. Überall, wo TMDB die IMDb-ID kennt. |
| `tmdb:<id>` | Film oder Serie, zu der TMDB keine IMDb-ID kennt. Filme und Serien haben bei TMDB getrennte Nummernkreise; der Typ der Anfrage sagt, welcher gemeint ist. |
| `tvdb:<id>` | Serie per TVDB-ID (Teil B; Kataloge liefern sie nicht). |
| `<Serie>:tvdb:<TVDB-Folgen-ID>` | Folge einer TVDB-Folgenliste. `<Serie>` ist `tt…`, `tvdb:…` oder (neu) `tmdb:…`. Beispiel `tmdb:4629:tvdb:7497869`. |
| `<Serie>:tmdb:<TMDB-Folgen-ID>` | (Neu) Folge einer TMDB-Folgenliste (Serie ohne TVDB-Daten). Beispiel `tt0118480:tmdb:334079`, `tmdb:4629:tmdb:334079`. |
| `tt…:S:E`, `tmdb:…:S:E` | Alte Form, Staffel und Folge in **TVDBs Ausstrahlungsreihenfolge**. Für Streams weiter gültig, wird nie umgedeutet. Tivios `meta` erzeugt sie nie. |

Der Serienteil einer Folgenkennung ist immer die ID, mit der die App `meta`
gefragt hat. Eine Folgenkennung ändert ihre Bedeutung nie. Kataloge und
Suche geben einem Titel jedes Mal dieselbe ID (`tt…`, wo TMDB sie kennt); ein
Titel kann von `tmdb:<id>` zu `tt…` wechseln, sobald TMDB seine IMDb-ID
kennt.

## Meta

`GET /addon/{key}/meta/movie/{id}.json` (`tt…`, `tmdb:…`) und
`GET /addon/{key}/meta/series/{id}.json` (`tt…`, `tmdb:…`, `tvdb:…`). `id`
in der Antwort ist die angefragte ID. Texte in Roots TMDB-Sprachstandard
(Integrationen → TMDB), sonst Deutsch. Leere Felder fehlen, nie `null`. Tivio
sendet kein `imdbRating`.

### Film

```json
{"meta": {
  "id": "tt0133093", "type": "movie", "name": "Matrix",
  "description": "…", "poster": "https://image.tmdb.org/t/p/w500/….jpg",
  "background": "https://image.tmdb.org/t/p/w1280/….jpg",
  "logo": "https://image.tmdb.org/t/p/w500/….png",
  "releaseInfo": "1999", "released": "1999-03-30T00:00:00.000Z",
  "runtime": "136 min", "genres": ["Action", "Science Fiction"],
  "cast": ["Keanu Reeves", "…"], "director": ["Lana Wachowski", "Lilly Wachowski"],
  "trailers": [{"source": "vKQi3bBA1y8", "type": "Trailer"}],
  "links": [],
  "behaviorHints": {"tivio": {
    "available": true,
    "rating": {"source": "tmdb", "value": 8.2},
    "attribution": "Daten von TMDB", "attribution_url": "https://www.themoviedb.org"
  }}
}}
```

- `name` immer; `genres`, `trailers` und `links` immer (eventuell leer); der
  Rest nur, wenn TMDB ihn hat. `cast` höchstens 10 Namen, `trailers`
  höchstens 3 YouTube-Schlüssel (offizielle zuerst). `logo` in der Sprache,
  sonst eines ohne Sprache.
- `behaviorHints.tivio.available`: `true`, wenn eine Quelle **dieses
  Profils** (Jellyfin, Plex, Xtream) einen Stream zum Film hat. Je Profil 6
  Stunden zwischengespeichert (2 Minuten, wenn eine Quelle nicht antwortete),
  kann also einige Stunden alt sein. Anfragen laufen weiter über die
  Streamliste (Anfrage-Einträge), wie bisher.
- `behaviorHints.tivio.rating`: TMDB-Durchschnitt mit einer Nachkommastelle,
  mit Quelle. Fehlt, wenn TMDB keine Bewertung hat. Als TMDB beschriften, nie
  als IMDb.

### Serie

Es gibt zwei Arten von Serienantworten. Die App unterscheidet sie an
`behaviorHints.tivio.order`.

- **TVDB-Liste** (TVDB-Zugang hinterlegt und TVDB kennt die Serie): genau wie
  im [App-Vertrag für Serien](/Tivio/de/reference/app-contract-series/), mit
  `order` `aired`, `dvd` oder `absolute`, `order_source` `auto` oder `admin`,
  Folgenkennungen `<Serie>:tvdb:<id>`, `tvdb_id`, optional `aired_season` /
  `aired_episode` und dem Hinweis von TheTVDB. Neu: Eine `tmdb:<id>`-Serie
  sucht Tivio über TMDB bei TVDB und liefert TVDBs Liste, wenn TVDB sie kennt
  (Kennungen `tmdb:<id>:tvdb:<Folge>`); eine `tt…`-Serie, die TVDB nicht über
  die IMDb-ID findet, wird ebenso versucht.
- **TMDB-Liste** (kein TVDB-Zugang oder TVDB kennt die Serie nicht): Staffeln
  und Folgen von TMDB, `order` und `order_source` beide `"tmdb"`, Hinweis von
  TMDB:

```json
{"meta": {
  "id": "tmdb:4629", "type": "series", "name": "…", "description": "…",
  "poster": "…", "background": "…", "logo": "…", "releaseInfo": "1997",
  "genres": ["Sci-Fi & Fantasy"], "runtime": "44 min",
  "videos": [
    {"id": "tmdb:4629:tmdb:334079", "title": "Das Tor zum Universum", "season": 1, "episode": 1,
     "released": "1997-07-27T00:00:00.000Z", "overview": "…", "thumbnail": "…", "runtime": 92,
     "available": true, "tmdb_id": 334079}
  ],
  "behaviorHints": {"tivio": {"order": "tmdb", "order_source": "tmdb",
    "attribution": "Daten von TMDB", "attribution_url": "https://www.themoviedb.org"}}
}}
```

- `videos[]` nach Staffel und Folge sortiert, TMDBs Nummern (Staffel 0 sind
  TMDBs Specials). `title` notfalls `Folge N` (Deutsch) oder `Episode N`.
  `tmdb_id` ist TMDBs Folgen-ID. Es gibt **keine** Felder `tvdb_id` und
  `aired_*`; Trakt lässt sich so eine Folge nicht per TVDB-ID melden.
- `available` je Folge und Profil, wie bei TVDB-Listen. Streams einer solchen
  Folge findet Tivio über das Ausstrahlungsdatum: mit TVDB-Gegenstück über
  dessen TVDB-Folge, sonst Jellyfin/Plex nur, wenn ihr Datum höchstens einen
  Tag von TMDBs abweicht, Xtream über TMDBs Nummern. Lieber kein Stream als
  ein falscher.
- Serienantworten haben kein `rating`.

### Fehler bei Meta

- **404** ohne Details: Schalter **Infos liefern** aus, anderer Typ, ID in
  anderer Form, unbekannter Schlüssel, gesperrtes Konto, ein Titel, der
  sicher unbekannt ist (TMDB und bei Serien auch TVDB haben geantwortet,
  dass sie ihn nicht kennen), und ein fehlender zentraler TMDB-Schlüssel
  **ohne** letzte gute Antwort. Ein abgelehnter Schlüssel ergibt je nach ID
  404 oder 503 (eine App nach diesem Vertrag kommt mit beidem zurecht). 404 heißt „hier keine
  Details“, nicht „später noch einmal“.
- **503 Service Unavailable** mit `Retry-After: <Sekunden>` (derzeit 5) und
  leerem Inhalt: TMDB oder TVDB ist ausgefallen oder hat nicht binnen
  **4 Sekunden** geantwortet, der TVDB-Zugang ist abgelehnt, oder Tivio
  konnte seinen TVDB-Zugang nicht lesen, jeweils **ohne** letzte gute
  Antwort. Ein langsamer TVDB-Abruf läuft im Hintergrund weiter; eine
  Anfrage nach `Retry-After` bekommt meist die Liste.
- Ein TMDB-Fehler, ein TMDB-Zeitlimit und ein abgelehnter oder fehlender
  zentraler TMDB-Schlüssel ergeben die **letzte gute Antwort** (7 Tage nach
  dem letzten Abruf aufgehoben) statt 503 oder 404. Ebenso bei einer Serie
  mit TVDB-Liste: Ein TVDB-Fehler oder -Zeitlimit, ein abgelehnter und ein
  entfernter TVDB-Zugang ergeben ihre letzte TVDB-Liste (dieselben
  Folgen-IDs), nicht die von TMDB.
- **429** siehe [Begrenzung](#begrenzung).
- Bei 503 zeigt die App einen Ladezustand, wartet `Retry-After` Sekunden und
  fragt dasselbe `meta` noch einmal. Erst wenn das wieder scheitert, geht sie
  vor wie bei 404; sie merkt sich die 503 nicht als „kein meta“.
- Bei 404 nimmt die App ihr nächstes `meta`-Add-on, falls sie noch eines hat;
  mit `only_tivio` hat sie keines und zeigt schlicht „keine Details“.

### Stream-Fehler

- **200** mit der Liste: Eine Quelle hat den Titel, oder es gibt
  Anfrage-Einträge; auch wenn eine andere Quelle ausgefallen oder zu langsam
  war.
- **200** `{"streams": []}`: Keine Quelle hat den Titel (und es gibt keine
  Anfrage-Einträge). Eine Quelle, die ausgefallen oder falsch
  eingerichtet ist (als ausgefallen bekannt), ergibt eine leere Liste, denn
  erneutes Fragen hilft da nicht; eine Quelle, die nicht mehr rechtzeitig
  antwortet, ergibt 503 (siehe unten).
- **503 Service Unavailable** mit `Retry-After: <Sekunden>` (derzeit 5) und
  leerem Inhalt: Die Liste wäre leer **und** eine Abfrage wurde abgebrochen,
  weil sie zu lange dauerte (eine Quelle, TVDB, TMDB oder die Zuordnung der
  Mediathek, typisch direkt nach einem Neustart des Servers), oder die
  Datenbank des Servers war kurz nicht erreichbar. Abgebrochene Abrufe bei
  TVDB, TMDB und für die Mediathek laufen im Hintergrund weiter; eine zu
  langsame Quelle und die Datenbank werden beim nächsten Mal einfach erneut
  gefragt. Eine Anfrage nach `Retry-After` bekommt darum oft die Streams,
  aber nicht immer.
- Bei 503 zeigt die App einen Ladezustand, wartet `Retry-After` Sekunden und
  fragt denselben `stream` noch einmal. Erst wenn das wieder scheitert, geht
  sie vor wie bei einer leeren Liste („keine Streams“); sie merkt sich die
  503 nicht als „keine Streams“.
- Andere Stremio-Clients zeigen bei 503 statt einer leeren Liste einen
  Add-on-Fehler; dieselbe Abwägung wie bei `meta`.

## Katalog

`GET /addon/{key}/catalog/{type}/{id}.json` und
`GET /addon/{key}/catalog/{type}/{id}/{extra}.json`, `extra` wie Stremio es
schreibt (`skip=100`, `genre=Action`, `search=matrix`, mit `&` verbunden,
prozentkodiert). Die Antwort ist immer **200** mit `{"metas": [...]}`:

```json
{"metas": [
  {"id": "tt0133093", "type": "movie", "name": "Matrix", "poster": "…",
   "releaseInfo": "1999", "description": "…"}
]}
```

Jeder Eintrag hat `id`, `type`, `name` sowie `poster`, `releaseInfo`,
`description`, wenn TMDB sie hat. Geöffnet wird ein Eintrag mit Tivios
`meta` über seine `id`.

- **Reihen** (`tivio-row-<id>`): eine geordnete Liste ohne Doppelte, höchstens
  500 Titel, aus TMDB so weit aufgebaut, wie Anfragen es brauchen. Eine Seite
  ist **genau** die Titel `[skip, skip + 100)` dieser Liste, egal welches
  `skip` (jede Zahl, nicht nur Vielfache von 100). Eine Seite mit weniger als
  100 Titeln ist die letzte; dahinter ist die Liste leer. Solange eine Liste
  lebt, wird sie nur hinten verlängert: Kein Titel rutscht, Blättern ergibt
  weder Wiederholungen noch Lücken. Nach 3 Stunden beginnt die nächste
  Anfrage eine neue Liste (eventuell anders sortiert); wer länger blättert,
  kann einen Titel doppelt sehen.
- Reihen können aus TMDB oder aus fremden Listen stammen und Filter von Root
  haben; für die App ist das dieselbe Schnittstelle. Eine Reihe kann
  **leer** sein (alles herausgefiltert, Liste nicht erreichbar), und eine
  gefilterte Reihe füllt sich über einige Anfragen; die Regeln zum Blättern
  gelten unverändert. Eine leere Reihe ist kein Fehler (die App blendet sie
  aus oder zeigt sie leer).
- **Genre** (`genre=<Name>`): nur bei Reihen, deren Manifest-Eintrag es
  anbietet; die anderen ignorieren es. Der Name wird mit TMDBs Genre-Namen
  verglichen (Groß-/Kleinschreibung egal); ein unbekannter Name ergibt eine
  leere Liste. Jedes Genre ist eine eigene Liste mit eigenem Blättern.
- **Sammlungsreihen** (`tivio-collrow-<Reihen-UUID>`) und **Ordnerkataloge**
  (`tivio-coll-<Ordner-UUID>`, liefert die *erste* Reihe des Ordners):
  dieselben Regeln, höchstens 300 Titel: zuerst Roots ergänzte Titel in Roots
  Reihenfolge, dann das Ergebnis der Quelle ohne die ausgeschlossenen Titel
  und ohne schon aufgeführte. Roots Filter gelten nur für die Titel der
  Quelle. Nur, solange die Sammlung aktiv ist; sonst leer. Eine Reihe darf
  leer sein.
- **Suche** (`tivio-search`, `search=<Text>`): TMDBs beste 20 Treffer für den
  Typ, in TMDBs Reihenfolge. Eine weitere Seite gibt es nicht: `skip` wird
  ignoriert (das Manifest bietet es nicht an). Ein leerer Text ergibt eine
  leere Liste; genutzt werden höchstens 200 Zeichen. Antworten gelten
  15 Minuten.
- **Leere Liste** (200) auch bei: Schalter aus, unbekannter Schlüssel,
  gesperrtes Konto, unbekannte oder ausgeschaltete Reihe, Ordner einer nicht
  aktiven Sammlung, Katalog-ID in anderer Form, anderer Typ und TMDB-Fehler
  ohne frühere Liste. Fällt TMDB aus, kommt die letzte gute Liste (bis 7 Tage
  nach ihrem Aufbau). Einen Fehlerstatus bekommt die App für Kataloge nie,
  außer **429**.

## Sammlungen

Solange **Infos liefern** an ist, schreibt Tivio Roots Sammlungen
(saisonale mit Zeitraum, dauerhafte ohne) in `collections_json` jedes Profils, das die eingeschaltete
Tivio-Add-on-Zeile hat – etwa einmal pro Minute und sofort, wenn Root
speichert. Außerhalb des Zeitraums einer Sammlung (Roots Tage, jedes Jahr,
Zeitzone des Servers) nimmt Tivio sie wieder heraus; geht der Schalter aus,
alle.

Tivios Einträge erkennt man am **ID-Präfix `tivio-`**, bei der Sammlung und
bei jedem Ordner:

```json
{
  "id": "tivio-6f1c2a8e-…", "title": "Streamingdienste",
  "focusGlowEnabled": false, "pinToTop": false, "viewMode": "HOME", "showAllTab": true,
  "folders": [
    {
      "id": "tivio-6f1c2a8e-…-00a1", "title": "Netflix",
      "coverImageUrl": "https://image.tmdb.org/t/p/original/EXAMPLE-netflix-logo.png",
      "tileColor": "#E50914", "tileShape": "LANDSCAPE",
      "hideTitle": false, "focusGifEnabled": false,
      "sources": [
        {"provider": "addon", "addonId": "org.tivio.sources", "type": "movie",
         "catalogId": "tivio-collrow-6f1c2a8e-…-01a1", "title": "Filme"},
        {"provider": "addon", "addonId": "org.tivio.sources", "type": "series",
         "catalogId": "tivio-collrow-6f1c2a8e-…-01a2", "title": "Serien"}
      ],
      "catalogSources": [
        {"addonId": "org.tivio.sources", "type": "movie",
         "catalogId": "tivio-collrow-6f1c2a8e-…-01a1"},
        {"addonId": "org.tivio.sources", "type": "series",
         "catalogId": "tivio-collrow-6f1c2a8e-…-01a2"}
      ]
    },
    {
      "id": "tivio-6f1c2a8e-…-00a2", "title": "Prime Video",
      "coverImageUrl": "https://image.tmdb.org/t/p/original/EXAMPLE-prime-logo.png",
      "tileColor": "#00A8E1", "tileShape": "LANDSCAPE",
      "hideTitle": false, "focusGifEnabled": false,
      "sources": [
        {"provider": "addon", "addonId": "org.tivio.sources", "type": "movie",
         "catalogId": "tivio-collrow-6f1c2a8e-…-02a1", "title": "Aktuell beliebt"},
        {"provider": "addon", "addonId": "org.tivio.sources", "type": "movie",
         "catalogId": "tivio-collrow-6f1c2a8e-…-02a2", "title": "Bestbewertet"}
      ],
      "catalogSources": [
        {"addonId": "org.tivio.sources", "type": "movie",
         "catalogId": "tivio-collrow-6f1c2a8e-…-02a1"},
        {"addonId": "org.tivio.sources", "type": "movie",
         "catalogId": "tivio-collrow-6f1c2a8e-…-02a2"}
      ]
    }
  ]
}
```

Felder:

- **Sammlung:** `viewMode` ist `TABBED_GRID` (die Ordner öffnen sich als
  Raster, wie bisher) oder **`HOME`**: Jeder Ordner der Sammlung öffnet sich
  als eigene Startseite (zum Beispiel ein Streamingdienst). Root stellt es je
  Sammlung ein. `backdropImageUrl` nur, wenn Root ein Bild gesetzt hat.
- **Ordner:** `coverImageUrl` (absolute https-Adresse), `tileColor`
  (`#RRGGBB`, keine Transparenz) und `tileShape` (`POSTER` oder
  `LANDSCAPE`). Hat Root ein Logo gewählt, ist `coverImageUrl` ein
  **Kachelbild, das Tivio erzeugt**:
  `<backend_url>/tiles/<Ordner-UUID>-<Hash>.png`, ein PNG im
  Seitenverhältnis der Kachel (1280×720 bei `LANDSCAPE`, 600×900 bei
  `POSTER`, das Logo mittig auf der Kachelfarbe). Die App zeigt es
  **randlos**, wie jedes Bild im Seitenverhältnis der Kachel; eine Änderung
  der App ist nicht nötig. Die Adresse ändert sich mit Logo, Farbe oder Form
  (sie wird ein Jahr zwischengespeichert, `immutable`), braucht keine
  Anmeldung und antwortet bei einer veralteten Adresse `404`; lässt sich das
  Bild nicht erzeugen, zeigt die App wie bei jedem nicht ladbaren Bild den
  Titel. `coverImageUrl` und `tileColor` **fehlen**, wenn Root nichts
  gesetzt hat, nie `null`; ohne Bild zeigt die App den Titel, ohne Farbe die
  neutrale Kachel. `tileShape` ist immer da (Standard `POSTER`).
- **`sources`:** **ein Eintrag pro Reihe** des Ordners, in Roots Reihenfolge.
  Jeder hat `provider: "addon"`, `addonId: "org.tivio.sources"`, `type`
  (`movie`/`series`), `catalogId` und `title` (der Titel der Reihe). Das
  ältere `catalogSources` trägt dieselben Einträge **ohne `title`**; die
  Reihentitel liest die App aus `sources`.
- **Katalog-IDs:** `tivio-collrow-<Reihen-UUID>` je Reihe. Der ältere
  Ordnerkatalog `tivio-coll-<Ordner-UUID>` bleibt vorerst gültig und liefert
  die **erste** Reihe des Ordners (für App-Versionen, die keine Reihen
  kennen); neue Einträge nutzen nur `tivio-collrow-…`.
- **Weggelassen:** Reihen unbekannter Art, Ordner ohne Reihe und Sammlungen
  ohne Ordner werden nicht geliefert.
- **Namen im Manifest:** `tivio-collrow-…` heißt wie die Reihe; weicht der
  Reihentitel vom Ordnertitel ab, heißt sie „Ordner – Reihe“. Das ältere
  `tivio-coll-…` heißt wie der Ordner. Beide bleiben im Manifest (für andere
  Stremio-Apps).
- **Hero:** Den Hero der Startseite eines Dienstes baut die App selbst aus
  den ersten Titeln der Reihen des Ordners; Tivio liefert dafür nichts.
- **Land:** Reihen, die von einem Anbieter abhängen (etwa „bei Netflix“),
  richten sich nach dem Land des Servers; die App muss dafür nichts tun.
- Die Reihenfolge der Tivio-Einträge in `collections_json` ist Roots
  Reihenfolge; die App zeigt alle Tivio-Sammlungen in dieser Reihenfolge als
  Block direkt unter „Weiterschauen“.

**Gemischte Reihen** eines Ordners (Filme und Serien aus einer Liste in einer Reihe)
stehen in `sources`/`catalogSources` mit `type: "movie"`; ihr Katalog
antwortet unter `movie` und `series` mit derselben Liste, und jeder Eintrag
trägt seinen eigenen `type` – wie bei gemischten Reihen.

Regeln für die App:

1. **Jeder Eintrag, dessen ID mit `tivio-` beginnt, gehört Tivio.** Anzeigen
   ja, aber nicht bearbeiten, verschieben oder löschen lassen (oder damit
   leben, dass die Änderung binnen einer Minute zurückgenommen wird).
2. **Diese Einträge unverändert lassen.** Keine Felder eines `tivio-`-Eintrags
   ergänzen, weglassen, umbenennen oder normalisieren (keine Standardwerte,
   kein Neuschreiben von `catalogSources`, keine andere ID). Tivio schreibt
   nur, wenn die gespeicherte Liste von dem abweicht, was es liefern würde;
   schreibt eine App die Einträge um, schreibt Tivio erneut, und beide wären
   ewig abwechselnd dran.
3. Tivios Einträge bilden einen Block: Er ersetzt die bisherigen
   `tivio-`-Einträge an der Stelle des ersten (neue stehen vorn). Die eigenen
   Einträge des Nutzers bleiben genau, wie sie sind.
4. Schiebt die App `collections_json` hoch, nimmt sie Tivios Einträge
   unverändert mit. Lokale, noch nicht hochgeschobene Änderungen nicht
   zugunsten der Server-Liste verwerfen; zusammenführen wie jede andere
   Änderung.
5. Die Quellen eines Ordners zeigen auf Tivio-Kataloge. Führt das Manifest
   einen Katalog nicht mehr (Zeitraum gerade vorbei), zeigt die Reihe eine
   leere Liste, bis die nächste Runde die Sammlung entfernt.
6. **Apps mit Sammlungs-Unterstützung zeigen Kataloge, deren ID mit
   `tivio-coll` beginnt (also `tivio-coll-` und `tivio-collrow-`), nicht als
   eigene Startseiten-Reihen**, sondern nur über die Sammlung. Im Manifest
   bleiben sie für andere Stremio-Apps. Ohne diesen Filter erschiene jeder
   Ordner mehrfach (einmal als `tivio-coll-`, einmal je `tivio-collrow-`).
7. Bei `viewMode: "HOME"` öffnet sich ein Ordner als eigene Startseite (Hero,
   „Weiterschauen“, die Kacheln der Sammlung zum Wechseln, je `sources`-Eintrag
   eine Reihe mit seinem `title`); andere `viewMode`-Werte verhalten sich wie
   bisher. Bei älteren Servern: fehlt `title` in `sources`, gilt der
   Ordnertitel, fehlt `tileShape`, gilt `POSTER`.

**Auslieferung:** Der Server mit diesen Feldern wird erst eingespielt, wenn
die App-Version draußen ist, die `tivio-coll…`-Kataloge filtert (Regel 6).
Nach dem Update steht jeder Ordner zweimal im Manifest (`tivio-coll-` und
`tivio-collrow-`, anfangs mit gleichem Namen); eine App ohne Filter zeigte ihn
doppelt oder öfter. Der Filter funktioniert auch mit dem älteren Server, also
zuerst und für sich ausliefern.

## Untertitel

`GET /addon/{key}/subtitles/{type}/{id}.json` und `…/{id}/{extra}.json`
(`extra` wie Stremio es schreibt, z. B. `videoHash=…&videoSize=…&filename=…`).
Immer **200**:

```json
{"subtitles": [
  {"id": "1952466", "lang": "deu", "url": "https://subs5.strem.io/…"},
  {"id": "1823311", "lang": "eng", "url": "https://subs5.strem.io/…"}
]}
```

- Tivio fragt das öffentliche Stremio-Add-on **OpenSubtitles v3** und reicht
  dessen Antwort weiter. Die `url`s sind die des Upstreams, unverändert: Die
  App lädt die Datei dort, nicht bei Tivio.
- Nur Roots Sprachen (Integrationen → Einstellungen → OpenSubtitles; Vorgabe Deutsch und
  Englisch), höchstens 10 je Sprache, in der Reihenfolge von Roots Sprachen.
  `lang` ist der Code, den der Upstream liefert, **unverändert** (ISO 639-2):
  für Deutsch derzeit `deu`, möglich ist auch `ger`; für Englisch `eng`. Tivio
  nimmt für eine Sprache Roots beide ISO-639-2-Formen (bibliografisch und
  terminologisch, etwa `ger`/`deu`, `fre`/`fra`) und den ISO-639-1-Code (`de`)
  an und schreibt keinen davon um. Die App versteht deshalb jede dieser
  Formen.
- Kennungen: `tt…` und `tt…:S:E` gehen unverändert weiter. Tivios eigene
  übersetzt Tivio: einen Film `tmdb:<id>` in seine IMDb-ID;
  `<Serie>:tvdb:<id>` in `tt…:S:E` mit TVDBs Ausstrahlungsnummern (braucht den
  TVDB-Zugang); `<Serie>:tmdb:<id>` in `tt…:S:E` mit TMDBs Nummern. Ohne
  IMDb-ID (auch `tmdb:…:S:E`) bleibt die Liste leer. Das Übersetzen dauert
  höchstens 2 Sekunden.
- `extra` geht nur weiter, wenn es eine schlichte Query ist. Antworten gelten
  6 Stunden je (Typ, ID, extra); fällt der Upstream aus (4 Sekunden), kommt
  die letzte gute Liste desselben Titels (7 Tage) oder eine leere Liste.

## Add-on-Regeln

Solange **Infos liefern** an ist, ist Tivios Add-on das einzige:

- Schaltet Root den Schalter ein, löscht Tivio alle anderen Add-ons aller
  Profile. War er beim Update auf diese Version schon an, löscht Tivio sie
  beim Update. Späteres Ausschalten stellt nichts wieder her.
- `public.addons` zeigt den Apps nur die verwaltete Tivio-Zeile
  (`managed_by = 'tivio'`).
- Jedes Profil hat diese Zeile, auch eines ohne Quellen (seine Streams sind
  leer, alles andere geht). Ein Profil, das die App anlegt, bekommt sie
  binnen einer Minute; bis dahin ist seine Add-on-Liste leer.
- Schreibvorgänge der App wirken nicht und lösen keinen Fehler aus:
  `sync_push_addons` kehrt sofort zurück, ein Insert wird verworfen, Updates
  und Deletes finden keine Zeile. Auch die Tivio-Zeile kann eine App dann
  nicht ändern.
- Das Manifest meldet `behaviorHints.tivio.only_tivio: true`.

**Erkennung:** Die App behandelt das Konto als „nur Tivio“, wenn die
Add-on-Liste nur die verwaltete Tivio-Zeile enthält **und** deren Manifest
`behaviorHints.tivio.only_tivio = true` meldet. Die Tivio-Zeile erkennt sie
an der Manifest-ID `org.tivio.sources` **und** daran, dass Manifest- und
Transport-URL den Ursprung (Schema, Host, Port) haben, den die Discovery als
`addon_origin` nennt (siehe
[Apps verbinden](/Tivio/de/guides/connect-apps/#einen-selbst-gehosteten-server-nutzen));
fehlt `addon_origin` (älterer Server), ist es der Ursprung von `backend_url`.
In der All-in-One-Installation sind beide gleich. `managed_by` muss die App
nicht lesen. Dann blendet sie die
Add-on-Verwaltung aus (installieren, entfernen, sortieren,
Katalog-Einstellungen von Add-ons) und bietet keine anderen Add-ons an. Bei
`only_tivio = false` verhält sich die App wie bisher.

**Profiloption „Add-ons von Profil 1 nutzen“** (`uses_primary_addons`):
entfällt, unabhängig von den Schaltern. Der Server speichert für jedes Profil
`false`, egal was eine App schreibt. Die App blendet den Schalter aus und
nutzt immer die eigene Add-on-Liste des Profils.

## Begrenzung

`catalog`, `meta` und `subtitles` sind je Add-on-Schlüssel begrenzt: ein Eimer
mit 300 Einheiten, der sich mit 5 Einheiten pro Sekunde auffüllt. Eine
Katalogseite oder Suche kostet 2, ein `meta` 1, eine Untertitelliste 1.
Schlüssel, die zu keinem Profil gehören, teilen sich einen Eimer. Ist der
Eimer leer, kommt **429 Too Many Requests** mit `Retry-After: <Sekunden>` und
leerem Inhalt.

- Normales Stöbern erreicht die Grenze nie, ebenso wenig das Laden der Infos
  einer ganzen Startseite beim Start der App (bis etwa 250 `meta` auf
  einmal); ein längerer Schwall (etwa weit über hundert Reihen auf einmal)
  kann es. Vorausladen lieber verteilen als alles auf einmal abfeuern.
- Bei 429 `Retry-After` Sekunden warten und erneut versuchen; keinen Fehler
  zeigen und es nicht als „kein meta“ behandeln (kein Ausweichen, kein
  Zwischenspeichern).
- **Streams sind nie begrenzt** (ebenso wenig Abspiel-, Anfrage- und
  Anfragestand-Links).
- Die Grenze wird nach den Schaltern geprüft: Eine Anfrage an eine
  abgeschaltete Ressource bekommt ihre übliche leere Antwort oder 404, nie
  429.

## Verhalten bei Fehlern

| Anfrage | Problem | Antwort |
| --- | --- | --- |
| `catalog` | alles (Schalter aus, unbekannter Schlüssel, TMDB weg) | 200 `{"metas": []}` oder die letzte gute Liste |
| `meta` | Schalter aus, unbekannter Schlüssel, gesperrtes Konto, Titel sicher unbekannt | 404 |
| `meta` | TMDB weg oder langsamer als 4 s | letzte gute Antwort (7 Tage), sonst 503 + `Retry-After` |
| `meta` | zentraler TMDB-Schlüssel fehlt | letzte gute Antwort (7 Tage), sonst 404 |
| `meta` | zentraler TMDB-Schlüssel abgelehnt | letzte gute Antwort (7 Tage), sonst je nach ID 404 oder 503 |
| `meta` Serie mit TVDB-Liste | TVDB weg, langsamer als 4 s oder Zugang abgelehnt | letzte TVDB-Liste (7 Tage), sonst 503 + `Retry-After` |
| `meta` Serie mit TVDB-Liste | TVDB-Zugang entfernt | letzte TVDB-Liste (7 Tage), sonst TMDBs Liste |
| `subtitles` | alles | 200 `{"subtitles": []}` oder die letzte gute Liste |
| alle drei | Eimer leer | 429 + `Retry-After` |
| `stream` | alle Quellen haben geantwortet, keine hat ihn | 200 `{"streams": []}` |
| `stream` | Liste leer, eine Abfrage wegen Zeitüberschreitung abgebrochen oder Datenbank kurz nicht erreichbar | 503 + `Retry-After` |
| `stream` | eine Quelle ausgefallen oder falsch eingerichtet (als ausgefallen bekannt), sonst nichts gefunden | 200 `{"streams": []}` |
| `stream` | unbekannter Schlüssel, ungültige ID | 200 `{"streams": []}` |

Die Zwischenspeicher liegen im Arbeitsspeicher des Servers: Nach einem
Neustart bauen die ersten Anfragen die Listen neu auf (die erste Seite einer
Reihe dauert ein paar Sekunden), und einen letzten guten Stand gibt es erst,
wenn einmal etwas abgerufen wurde. Schaltet Root die Kataloge ein, und nach
einem Neustart, solange sie an sind, bereitet Tivio die erste Seite jeder
Reihe und jedes Ordners im Hintergrund vor. Eine Reihe oder ein Ordner, älter
als 3 Stunden, kommt sofort aus der alten Liste und wird im Hintergrund neu
gebaut; die nächste Anfrage danach bekommt die neue Liste.

## Gesehen und Fortschritt

`video_id` (Gesehen-Einträge, Löschschlüssel, Fortschritt) zählt, wenn sie
nach dem Entfernen von Leerzeichen am Rand passt auf

```
^(tt[0-9]+|tvdb:[0-9]+|tmdb:[0-9]+):(tvdb|tmdb):[0-9]+$
```

Damit zählen alle Folgenkennungen dieser Seite: `tt…:tvdb:…`,
`tvdb:…:tvdb:…`, `tmdb:…:tvdb:…`, `tt…:tmdb:…`, `tmdb:…:tmdb:…` (und
`tvdb:…:tmdb:…`). Alles andere gilt als fehlend, genau wie im
[App-Vertrag für Serien](/Tivio/de/reference/app-contract-series/#gesehen--und-fortschritt-abgleich)
beschrieben. Für Abspielen, Fortschritt und Gesehen die `id` der Folge aus
`videos[]` nehmen, wie dort.

## Quellenhinweis (Pflicht)

`behaviorHints.tivio.attribution`, verlinkt mit `attribution_url`, auf der
Seite jedes Films und jeder Serie zeigen, die ihn mitbringt: „Daten von TMDB“
bei Filmen und TMDB-Listen, „Daten von TheTVDB.com“ bei TVDB-Listen. Katalog-
und Suchtreffer tragen keinen Hinweis; dafür genügt ein TMDB-Hinweis auf der
Info-Seite der App.

## Entscheidungen des Betreibers (mobile App)

Die mobile Tivio-App weicht in drei Punkten bewusst von diesem Vertrag ab;
der Betreiber hat es so entschieden:

1. **Quellenhinweis:** „Daten von TMDB“ und „Daten von TheTVDB.com“ (mit Logo
   und Link) stehen nur unter **Einstellungen → Lizenzen & Hinweise**, nicht
   auf den Film- und Serienseiten. Das hat der Betreiber so entschieden;
   `attribution` und `attribution_url` liefert Tivio trotzdem weiter.
   Hinweis: TMDBs API-Bedingungen nennen einen Bereich wie „Über“ oder
   „Credits“, TheTVDBs Bedingungen bitten um den Hinweis dort, wo ihre Daten
   gezeigt werden.
2. **`available: false`** markiert die App bei Filmen und Folgen nicht.
   Darauf deutet nur der Anfrage-Eintrag in der Streamliste hin.
3. **Startseite:** Tivio-Reihen und Tivio-Sammlungen stehen immer in Roots
   Reihenfolge, die Sammlungen als fester Block oben. Nutzer können sie in der
   App weder ausblenden noch verschieben.

## Prüfliste für die App

1. Das Manifest beim Start und bei der Rückkehr in den Vordergrund lesen; die
   Startseite aus `catalogs` in deren Reihenfolge aufbauen.
2. Reihen und Ordner mit `skip` = Anzahl der bisher **gelieferten** Titel
   blättern (Position in Tivios Liste, nicht die Zahl der gezeigten: blendet
   die App Titel aus, etwa unveröffentlichte, würden sich die Seiten sonst
   überlappen); bei einer Seite mit weniger als 100 Titeln aufhören. `genre` nur senden, wo
   angeboten. Die Suche nicht blättern.
3. Jeden Titel zuerst mit Tivios `meta` öffnen; `videos[].id` für alles
   nehmen.
4. TVDB- und TMDB-Folgenlisten an `order` unterscheiden; bei `order: "tmdb"`
   kein Trakt per TVDB-ID.
5. `rating` als TMDB zeigen, `available` wie geliefert, und den
   Quellenhinweis (zu beidem siehe
   [Entscheidungen des Betreibers](#entscheidungen-des-betreibers-mobile-app)).
6. `tivio-`-Sammlungen unverändert und schreibgeschützt halten; `tivio-coll…`-Kataloge nicht als Startseiten-Reihen zeigen.
7. Mit `only_tivio` die Add-on-Verwaltung ausblenden; „Add-ons von Profil 1
   nutzen“ immer ausblenden.
8. 429 und `Retry-After` beachten; eine leere Katalogliste nie als Fehler
   werten.
   Bei einer `stream`-503 `Retry-After` abwarten und einmal erneut fragen,
   bevor „keine Streams“ erscheint.

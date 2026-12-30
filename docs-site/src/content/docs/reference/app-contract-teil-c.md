---
title: App contract for catalogs, info and subtitles
description: The interface between the Tivio add-on and an app since part C – manifest, ids, meta for movies and series, catalogs, search, collections, subtitles, add-on rules, rate limit and failure behaviour.
---

Since part C the Tivio add-on delivers everything an app needs: the home
screen rows, search, the info pages of movies and series, seasonal
collections, subtitles and – as before – the streams. This page is the
contract an app (or any Stremio-compatible client) follows. It extends the
[app contract for series](/Tivio/reference/app-contract-series/), which stays
valid for TVDB episode lists, stream ids and watched sync.

Everything here sits behind Root's two switches on **Administration →
Integrations → Settings**, cards **TVDB** and **OpenSubtitles** (both **off** at first, see
[Administration](/Tivio/guides/administration/#what-tivio-delivers-to-the-apps)):

| Switch | Turns on |
| --- | --- |
| **Serve info** | `meta` for movies and series and with it always `catalog` (rows, collection folders, search), the collections in `collections_json` and the rule “only the Tivio add-on”. Catalogs and search have no switch of their own. |
| **Serve subtitles** | `subtitles`. Independent of **Serve info**. |

The switches are temporary, for the rollout and for testing. The plan is
that Tivio later always delivers everything and the switches go away. An
app must work with both switches in every position now and must not rely
on either of them staying.

## Manifest

`GET /addon/{key}/manifest.json`. The same answer for every key (valid or
not), so the manifest tells nothing about a key. With all switches on:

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

- `resources`: `stream` always. `meta` and `catalog` only while **Serve
  info** is on. `subtitles` only while **Serve subtitles** is on.
- `catalogs`: empty unless `catalog` is listed. Order: the enabled rows in
  Root's order (`tivio-row-<row id>`), then the catalogs of the collections
  active today (per folder first its older catalog `tivio-coll-<folder uuid>`,
  then one `tivio-collrow-<row uuid>` per row, see
  [Collections](#collections)), then one search per type
  (`tivio-search`, the same id for `movie` and `series`). Names are Root's
  (the search is always called `Suche`).
- `extra` of a row: `skip`, and `genre` only for rows that can be narrowed
  by genre – not for the date-window lists (in cinemas, upcoming, airing
  today, on the air). `options` are TMDB's genre names in Root's TMDB
  language; while TMDB does not answer (and no list is known yet) the
  `genre` extra comes without `options`. A folder has `skip` only. Nothing
  is `isRequired` except `search`. Rows from third-party lists never have
  `genre`.
- **Mixed rows** (movies and series in one list from MDBList, Trakt or
  TMDB): the manifest announces them with `type: "movie"` (there is no
  separate kind). The row answers under `movie` **and** under `series` with
  the same list; each entry carries its own `type` (`movie` or `series`), and
  `meta` opens both. The app therefore follows the entry's `type`, not the
  row's. Nothing else changes for apps.
- `behaviorHints.tivio.only_tivio`: `true` exactly while **Serve info** is
  on, see [Add-on rules](#add-on-rules).
- The manifest changes when Root changes rows or a collection's window
  begins or ends. Load it again at app start and when the app returns to
  the foreground; do not keep it for days.

## Ids

| Form | Meaning |
| --- | --- |
| `tt<digits>` | A movie or series by IMDb id. Used wherever TMDB knows the IMDb id. |
| `tmdb:<id>` | A movie or series TMDB knows no IMDb id for. Movies and series have separate TMDB number spaces; the type of the request tells which. |
| `tvdb:<id>` | A series by TVDB id (Teil B; not produced by catalogs). |
| `<series>:tvdb:<TVDB episode id>` | Episode of a TVDB episode list. `<series>` is `tt…`, `tvdb:…` or (new) `tmdb:…`. Example `tmdb:4629:tvdb:7497869`. |
| `<series>:tmdb:<TMDB episode id>` | (New) episode of a TMDB episode list (series without TVDB data). Example `tt0118480:tmdb:334079`, `tmdb:4629:tmdb:334079`. |
| `tt…:S:E`, `tmdb:…:S:E` | Old form, season and episode in **TVDB's aired order**. Still valid for streams; never reinterpreted. Tivio's `meta` never produces it. |

The series part of an episode id is always the id the app asked `meta` for.
An episode id never changes its meaning. Catalogs and search give the same
title the same id every time (`tt…` where TMDB knows it); a title may move
from `tmdb:<id>` to `tt…` once TMDB learns its IMDb id.

## Meta

`GET /addon/{key}/meta/movie/{id}.json` (`tt…`, `tmdb:…`) and
`GET /addon/{key}/meta/series/{id}.json` (`tt…`, `tmdb:…`, `tvdb:…`).
`id` in the answer is the requested id. Texts in Root's TMDB language
standard (Integrations → TMDB), else German. Empty fields are left out,
never `null`. Tivio sends no `imdbRating`.

### Movie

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

- `name` always; `genres`, `trailers` and `links` always (possibly empty);
  the rest only when TMDB has it. `cast` at most 10 names, `trailers` at most
  3 YouTube keys (official first). `logo` in the language, else one without
  language.
- `behaviorHints.tivio.available`: `true` if a source **of this profile**
  (Jellyfin, Plex, Xtream) has a stream for the movie. Cached 6 hours per
  profile (2 minutes when a source did not answer), so it may be a few hours
  old. Requests still go through the stream list (request entries), as
  before.
- `behaviorHints.tivio.rating`: TMDB's average, one decimal, with its source.
  Missing when TMDB has no rating. Show it labelled as TMDB, never as IMDb.

### Series

There are two kinds of series answers. The app tells them apart by
`behaviorHints.tivio.order`.

- **TVDB list** (TVDB access stored and TVDB knows the series): exactly as in
  the [app contract for series](/Tivio/reference/app-contract-series/), with
  `order` `aired`, `dvd` or `absolute`, `order_source` `auto` or `admin`,
  episode ids `<series>:tvdb:<id>`, `tvdb_id`, optional `aired_season` /
  `aired_episode`, and TheTVDB's attribution. New: a `tmdb:<id>` series is
  looked up at TVDB through TMDB and gets TVDB's list when TVDB knows it
  (ids `tmdb:<id>:tvdb:<episode>`); a `tt…` series TVDB does not find by IMDb
  id is tried the same way.
- **TMDB list** (no TVDB access, or TVDB does not know the series): TMDB's
  seasons and episodes, `order` and `order_source` both `"tmdb"`, TMDB's
  attribution:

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

- `videos[]` sorted by season and episode, TMDB's numbers (season 0 holds
  TMDB's specials). `title` falls back to `Folge N` (German) or `Episode N`.
  `tmdb_id` is TMDB's episode id. There are **no** `tvdb_id` and `aired_*`
  fields; Trakt cannot be told such an episode by TVDB id.
- `available` per episode, per profile, as for TVDB lists. Streams of such
  an episode are found by air date: with a TVDB partner by its TVDB episode,
  else Jellyfin/Plex only when their air date matches TMDB's within a day,
  Xtream by TMDB's numbers. No stream rather than a wrong one.
- Series answers have no `rating`.

### Meta failures

- **404** without details: switch **Serve info** off, another type, an id
  of another form, an unknown key, a locked account, a title that is
  confirmed unknown (TMDB and, for series, TVDB answered that they do not
  know it), and a missing central TMDB key **without** a last good
  answer. A rejected key gives 404 or 503 depending on the id (an app
  following this contract handles both). 404 means “no details here”, not “try again”.
- **503 Service Unavailable** with `Retry-After: <seconds>` (currently 5)
  and an empty body: TMDB or TVDB failed or did not answer within
  **4 seconds**, a rejected TVDB access, or Tivio could not read its TVDB
  access, each **without** a last good answer. A slow TVDB lookup goes on in
  the background, so a request after `Retry-After` usually gets the list.
- A TMDB failure, a TMDB time-out and a rejected or missing central TMDB
  key give the **last good answer** (kept 7 days after it was last fetched)
  instead of 503 or 404. The same holds for a series with a TVDB list: a
  TVDB failure or time-out, a rejected TVDB access and a removed TVDB access
  give its last TVDB list (same episode ids), not TMDB's.
- **429** see [Rate limit](#rate-limit).
- On 503 the app shows a loading state, waits `Retry-After` seconds and asks
  the same `meta` once more. Only if that fails again does it go on as on
  404; it does not remember the 503 as “no meta”.
- On 404 the app uses its next `meta` add-on, if it still has one; with
  `only_tivio` it has none and shows a plain “no details” state.

### Stream failures

- **200** with the list: some source has the title, or there are request
  entries; also when another source failed or was too slow.
- **200** `{"streams": []}`: no source has the title (and there are no
  request entries). A source that is down or misconfigured (known as
  failing) answers an empty list, since asking again would not help; a
  source that stops answering in time gives 503 (below).
- **503 Service Unavailable** with `Retry-After: <seconds>` (currently 5)
  and an empty body: the list would be empty **and** a lookup was cut off
  because it took too long (a source, TVDB, TMDB or the Mediathek
  matching, typically right after a server restart), or the server's
  database was briefly unavailable. Lookups at TVDB, TMDB and for the
  Mediathek that were cut off go on in the background; a source that was
  too slow and the database are simply asked again next time. So a request
  after `Retry-After` often gets the streams, but not always.
- On 503 the app shows a loading state, waits `Retry-After` seconds and asks
  the same `stream` once more. If that fails again, it goes on as with an
  empty list (“no streams”); it does not remember the 503 as “no streams”.
- Other Stremio clients show an add-on error on 503 instead of an empty
  list; the same trade-off as for `meta`.

## Catalog

`GET /addon/{key}/catalog/{type}/{id}.json` and
`GET /addon/{key}/catalog/{type}/{id}/{extra}.json`, `extra` as Stremio
writes it (`skip=100`, `genre=Action`, `search=matrix`, joined with `&`,
percent-encoded). The answer is always **200** with `{"metas": [...]}`:

```json
{"metas": [
  {"id": "tt0133093", "type": "movie", "name": "Matrix", "poster": "…",
   "releaseInfo": "1999", "description": "…"}
]}
```

Each entry has `id`, `type`, `name`, and `poster`, `releaseInfo`,
`description` when TMDB has them. Open an entry with Tivio's `meta` by its
`id`.

- **Rows** (`tivio-row-<id>`): one ordered list without duplicates, at most
  500 titles, built from TMDB as far as requests need it. A page is
  **exactly** the titles `[skip, skip + 100)` of that list, whatever `skip`
  is (any number, not only multiples of 100). A page shorter than 100 is the
  last one; past the end the list is empty. The list is append-only while it
  lives: a title never moves, so paging gives no repeats and no gaps. After
  3 hours the next request starts a new list (it may be ordered
  differently); an app that pages for longer than that may see a title
  twice.
- Rows may come from TMDB or from third-party lists and may have filters
  set by Root; for the app this is the same interface. A row can be
  **empty** (everything filtered out, list unreachable), and a filtered row
  fills over a few requests; the paging rules apply unchanged. An empty row
  is not an error (the app hides it or shows it empty).
- **Genre** (`genre=<name>`): only for rows whose manifest entry offers it;
  ignored by the others. The name is compared with TMDB's genre names
  (case ignored); an unknown name gives an empty list. Each genre is its own
  list with its own paging.
- **Collection rows** (`tivio-collrow-<row uuid>`) and **folder catalogs**
  (`tivio-coll-<folder uuid>`, serves the folder's *first* row): the same
  paging rules, at most 300 titles: first Root's added titles in Root's
  order, then the source's result without the excluded titles and without
  titles already listed. Root's filters apply to the source's titles only.
  Only while the collection is active; otherwise empty. A row may be empty.
- **Search** (`tivio-search`, `search=<text>`): TMDB's best 20 matches for
  that type, in TMDB's order. There is no further page: `skip` is ignored
  (the manifest offers none). A blank text gives an empty list; at most 200
  characters are used. Answers are kept 15 minutes.
- **Empty list** (200) also for: switches off, an unknown key, a locked
  account, an unknown or disabled row, a folder of an inactive collection, a
  catalog id of another form, another type, and a TMDB failure without an
  earlier list. When TMDB fails, the last good list is served (up to 7 days
  after it was built). The app never gets an error status for a catalog,
  except **429**.

## Collections

While **Serve info** is on, Tivio writes Root's
collections (seasonal ones with a window, permanent ones without) into `collections_json` of every profile that has the enabled
Tivio add-on row, about once a minute and right after Root saves. Outside a
collection's window (Root's dates, every year, time zone of the server) the
collection is taken out again; so is everything when the switch goes off.

Tivio's entries are recognised by their **id prefix `tivio-`**, on the
collection and on each folder:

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

Fields:

- **Collection:** `viewMode` is `TABBED_GRID` (the folders open as a grid, as
  before) or **`HOME`**: every folder of the collection opens as its own home
  screen (for example a streaming service). Root sets it per collection.
  `backdropImageUrl` only when Root set a picture.
- **Folder:** `coverImageUrl` (an absolute https address), `tileColor`
  (`#RRGGBB`, no transparency) and `tileShape` (`POSTER` or `LANDSCAPE`).
  When Root picked a logo, `coverImageUrl` is a **tile picture Tivio
  makes**: `<backend_url>/tiles/<folder uuid>-<hash>.png`, a PNG in the
  tile's aspect ratio (1280×720 for `LANDSCAPE`, 600×900 for `POSTER`, the
  logo centred on the tile colour). The app shows it **edge to edge**, like
  every picture of the tile's aspect ratio; no change is needed. The
  address changes whenever logo, colour or shape change (it is cached for a
  year, `immutable`), needs no sign-in, and answers `404` for an outdated
  address; if the picture cannot be made the app shows the title as for
  any picture that fails to load.
  `coverImageUrl` and `tileColor` are **omitted** when Root set none, never
  `null`; without a picture the app shows the title, without a color the
  neutral tile. `tileShape` is always present (default `POSTER`).
- **`sources`:** **one entry per row** of the folder, in Root's order. Each
  has `provider: "addon"`, `addonId: "org.tivio.sources"`, `type`
  (`movie`/`series`), `catalogId` and `title` (the row's title). The older
  `catalogSources` has the same entries **without `title`**; the app reads
  row titles from `sources`.
- **Catalog ids:** `tivio-collrow-<row uuid>` per row. The older folder
  catalog `tivio-coll-<folder uuid>` stays valid for the time being and
  serves the folder's **first** row (for app versions that know no rows);
  new entries use only `tivio-collrow-…`.
- **Left out:** rows of an unknown kind, folders without a row and
  collections without a folder are not delivered.
- **Manifest names:** `tivio-collrow-…` is named after the row; when the row
  title differs from the folder title the name is “Folder – Row”. The older
  `tivio-coll-…` is named after the folder. Both stay in the manifest (for
  other Stremio apps).
- **Hero:** the app builds the hero of a service's home screen itself from
  the first titles of the folder's rows; Tivio delivers nothing for it.
- **Country:** rows that depend on a provider (for example “on Netflix”)
  follow the server's country; the app does nothing for it.
- The order of the Tivio entries in `collections_json` is Root's order; the
  app shows all Tivio collections in this order as one block right under
  “Continue watching”.

**Mixed rows** of a folder (movies and series from one list in one row) appear in
`sources`/`catalogSources` with `type: "movie"`; their catalog answers under
`movie` and `series` with the same list, and each entry carries its own
`type` - as with mixed rows.

Rules for the app:

1. **Tivio owns every entry whose id starts with `tivio-`.** Show it, but do
   not let the user edit, move or delete it (or accept that the change is
   undone within a minute).
2. **Keep these entries verbatim.** Do not add, drop, rename or normalise
   fields of a `tivio-` entry (no default values, no `catalogSources`
   rewrite, no other id). Tivio writes only when the stored list differs
   from what it would deliver, so an app that rewrites the entries makes
   Tivio write again, and the two would take turns forever.
3. Tivio's entries form one block: it replaces the earlier `tivio-` entries
   at the place of the first one (new ones go first). The user's own
   entries stay exactly as they are.
4. When the app pushes `collections_json`, it pushes Tivio's entries along
   unchanged. Do not prefer the server's list over local edits that are not
   pushed yet; merge as for any other change.
5. The folder's sources point at Tivio catalogs. If the manifest no longer
   lists a catalog (window just ended), the row shows an empty list until the
   next round removes the collection.
6. **Apps with collection support must not show catalogs whose id starts
   with `tivio-coll` (that is `tivio-coll-` and `tivio-collrow-`) as separate
   home rows**, only through the collection. They stay in the manifest for
   other Stremio apps. Without this filter every folder would appear several
   times (once as `tivio-coll-`, once per `tivio-collrow-`).
7. With `viewMode: "HOME"` a folder opens as its own home screen (hero,
   “Continue watching”, the tiles of the collection to switch, one row per
   `sources` entry with its `title`); other `viewMode` values behave as
   before. For older servers: no `title` in `sources` falls back to the
   folder title, no `tileShape` to `POSTER`.

**Rollout:** the server with these fields is deployed only after the app
version that filters `tivio-coll…` catalogs (rule 6) is out. After the update
every folder is in the manifest twice (`tivio-coll-` and `tivio-collrow-`,
at first with the same name); an app without the filter would show it twice
or more. The filter works with the older server too, so ship it first and on
its own.

## Subtitles

`GET /addon/{key}/subtitles/{type}/{id}.json` and
`…/{id}/{extra}.json` (`extra` as Stremio writes it, e.g.
`videoHash=…&videoSize=…&filename=…`). Always **200**:

```json
{"subtitles": [
  {"id": "1952466", "lang": "deu", "url": "https://subs5.strem.io/…"},
  {"id": "1823311", "lang": "eng", "url": "https://subs5.strem.io/…"}
]}
```

- Tivio asks the public Stremio add-on **OpenSubtitles v3** and passes its
  answer on. The `url`s are the upstream's, unchanged: the app loads the
  file from there, not from Tivio.
- Only Root's languages (Integrations → Settings → OpenSubtitles; default German and
  English), at most 10 per language, in the order of Root's languages.
  `lang` is the code the upstream delivers, **unchanged** (ISO 639-2): for
  German currently `deu`, `ger` is possible too; for English `eng`. For a
  language of Root's, Tivio accepts both ISO 639-2 forms (bibliographic and
  terminological, such as `ger`/`deu`, `fre`/`fra`) and the ISO 639-1 code
  (`de`) and rewrites none of them. The app therefore understands each of
  these forms.
- Ids: `tt…` and `tt…:S:E` go up as they are. Tivio translates its own ids:
  a movie `tmdb:<id>` to its IMDb id; `<series>:tvdb:<id>` to `tt…:S:E` in
  TVDB's aired numbers (needs the TVDB access); `<series>:tmdb:<id>` to
  `tt…:S:E` in TMDB's numbers. Without an IMDb id (also `tmdb:…:S:E`) the
  list is empty. The translation takes 2 seconds at most.
- `extra` is passed on only when it is a plain query string. Answers are kept
  6 hours per (type, id, extra); when the upstream fails (4 seconds), the
  last good list of the same title (7 days) or an empty list.

## Add-on rules

While **Serve info** is on, Tivio's add-on is the only one:

- When Root switches it on, Tivio deletes every other add-on of every
  profile. If it was already on when updating to this version, Tivio deletes
  them during the update. Switching it off later restores nothing.
- `public.addons` shows the apps only the managed Tivio row
  (`managed_by = 'tivio'`).
- Every profile has that row, also one without sources (its streams are
  empty, everything else works). A profile the app creates gets it within
  a minute; until then its add-on list is empty.
- App writes have no effect and raise no error: `sync_push_addons` returns
  at once, an insert is dropped, updates and deletes find no row. Even the
  Tivio row cannot be changed by an app then.
- The manifest says `behaviorHints.tivio.only_tivio: true`.

**Detection:** the app treats the account as “only Tivio” when the add-on
list holds only the managed Tivio row **and** its manifest has
`behaviorHints.tivio.only_tivio = true`. It recognises the Tivio row by the
manifest id `org.tivio.sources` **and** by manifest and transport URL having
the origin (scheme, host, port) the discovery names as `addon_origin` (see
[Connect the apps](/Tivio/guides/connect-apps/#use-a-self-hosted-server));
without `addon_origin` (an older server) it is the origin of `backend_url`.
In the All-in-One installation both are the same. The app need not read
`managed_by`. Then it hides the add-on management
(install, remove, reorder, catalog settings of add-ons) and does not offer
other add-ons. When `only_tivio` is `false` the app behaves as before.

**Profile option “use the add-ons of profile 1”** (`uses_primary_addons`):
gone, independent of the switches. The server stores `false` for every
profile, whatever an app writes. The app hides the toggle and always uses
the profile's own add-on list.

## Rate limit

`catalog`, `meta` and `subtitles` are limited per add-on key: a bucket of 300
units that refills 5 units per second. A catalog page or a search costs 2, a
`meta` 1, a subtitle list 1. Keys that belong to no profile share one bucket.
An empty bucket gives **429 Too Many Requests** with `Retry-After: <seconds>`
and an empty body.

- Normal browsing never reaches the limit, nor does loading the infos of a
  whole home screen at the app's start (up to about 250 `meta` at once); a
  longer burst (for example well over a hundred rows at once) can. Spread
  prefetching out rather than firing everything at once.
- On 429, wait `Retry-After` seconds and try again; do not show an error and
  do not treat it as “no meta” (no fallback, no cache entry).
- **Streams are never limited** (nor play, request and request status
  links).
- The limit is checked after the switches: a request for a resource that is
  off gets its usual empty answer or 404, never 429.

## Failure behaviour

| Request | Problem | Answer |
| --- | --- | --- |
| `catalog` | anything (switch off, unknown key, TMDB down) | 200 `{"metas": []}`, or the last good list |
| `meta` | switch off, unknown key, locked account, title confirmed unknown | 404 |
| `meta` | TMDB down or slower than 4 s | last good answer (7 days), else 503 + `Retry-After` |
| `meta` | central TMDB key missing | last good answer (7 days), else 404 |
| `meta` | central TMDB key rejected | last good answer (7 days), else 404 or 503 depending on the id |
| `meta` series with TVDB list | TVDB down, slower than 4 s or access rejected | last TVDB list (7 days), else 503 + `Retry-After` |
| `meta` series with TVDB list | TVDB access removed | last TVDB list (7 days), else TMDB's list |
| `subtitles` | anything | 200 `{"subtitles": []}`, or the last good list |
| any of the three | bucket empty | 429 + `Retry-After` |
| `stream` | every source answered, none has it | 200 `{"streams": []}` |
| `stream` | list empty, a lookup cut off for taking too long, or database briefly unavailable | 503 + `Retry-After` |
| `stream` | a source down or misconfigured (known as failing), nothing else found | 200 `{"streams": []}` |
| `stream` | unknown key, invalid id | 200 `{"streams": []}` |

Caches live in the server's memory: after a restart the first requests
build the lists again (the first page of a row takes a few seconds), and
there is no last good state until something was fetched once. When Root
switches the catalogs on, and after a restart while they are on, Tivio
prepares the first page of every row and folder in the background. A row or
folder past its 3 hours is answered at once from the old list and rebuilt in
the background; the next request after that gets the new list.

## Watched and progress

`video_id` (watched items, delete keys, progress) is accepted when it
matches, after trimming,

```
^(tt[0-9]+|tvdb:[0-9]+|tmdb:[0-9]+):(tvdb|tmdb):[0-9]+$
```

so all episode ids of this page count: `tt…:tvdb:…`, `tvdb:…:tvdb:…`,
`tmdb:…:tvdb:…`, `tt…:tmdb:…`, `tmdb:…:tmdb:…` (and `tvdb:…:tmdb:…`).
Everything else is treated as missing, exactly as described in the
[app contract for series](/Tivio/reference/app-contract-series/#watched-and-progress-sync).
Use the episode's `id` from `videos[]` for play, progress and watched, as
there.

## Attribution (required)

Show `behaviorHints.tivio.attribution`, linked to `attribution_url`, on the
page of every movie and series that comes with it: “Daten von TMDB” for
movies and TMDB lists, “Daten von TheTVDB.com” for TVDB lists. Catalog and
search entries carry no attribution; a TMDB note in the app's about page
covers them.

## Operator decisions (mobile app)

The mobile Tivio app deliberately departs from this contract in three
points; the operator decided so:

1. **Attribution:** “Daten von TMDB” and “Daten von TheTVDB.com” (with logo
   and link) are shown only under **Settings → Licences & notices**, not on
   the movie and series pages. The operator decided so; Tivio still
   delivers `attribution` and `attribution_url`. Note: TMDB's API terms name
   an “About” or “Credits” type section, TheTVDB's terms ask for the notice
   where their data is shown.
2. **`available: false`** is not marked on movies and episodes. Only the
   request entry in the stream list hints at it.
3. **Home screen:** Tivio rows and Tivio collections always appear in Root's
   order, the collections as a fixed block at the top. Users can neither
   hide nor move them in the app.

## Checklist for the app

1. Read the manifest at start and on return to the foreground; build the
   home screen from `catalogs` in their order.
2. Page rows and folders with `skip` = number of titles **delivered** so far
   (the position in Tivio's list, not the number shown: if the app hides
   titles, such as unreleased ones, pages would overlap otherwise); stop at a
   page shorter than 100. Send `genre` only where offered. Do not page
   search.
3. Open every title with Tivio's `meta` first; use `videos[].id` for
   everything.
4. Tell TVDB and TMDB series lists apart by `order`; no Trakt by TVDB id for
   `order: "tmdb"`.
5. Show `rating` as TMDB, `available` as given, and the attribution (for
   both see [Operator decisions](#operator-decisions-mobile-app)).
6. Keep `tivio-` collections verbatim and read-only; do not show `tivio-coll…` catalogs as home rows.
7. With `only_tivio`, hide the add-on management; always hide
   “use the add-ons of profile 1”.
8. Honour 429 and `Retry-After`; never treat an empty catalog as an error.
   On a `stream` 503, wait `Retry-After` and ask once more before showing
   “no streams”.

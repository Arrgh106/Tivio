---
title: Administration
description: Root, the one administration account, manages accounts, invitation and reset links, submissions, its own sources, every account's sources and grants, and the audit log.
---

A Tivio server is administered by exactly one **Root** account (super admin).
Root is not an app account: it signs in only to the web UI, with a user name
instead of an e-mail address, and has no profiles, no app data and no sources
to watch. All other accounts are ordinary accounts with profiles and have no
administration rights at all.

You create Root once, on the first visit of the web UI, with the setup code
from the container log; see [First setup](#first-setup).

## Roles

| Role | Can |
| --- | --- |
| Root | Create, ban and delete accounts, create invitation and reset links. Create its own sources (Root sources), add their accesses and grant them to any account. Accept or reject submitted sources and grant their accesses. Manage the profiles, sources, grants and profile assignments of every account, and read the audit log. Connect Radarr and Sonarr and decide which profiles may request titles. Set the defaults of the integrations (TMDB, MDBList, Anime Skip, IntroDB) for all profiles and enter Tivio's TVDB access. Decide what Tivio delivers to the apps (info with catalogs and search, subtitles), and maintain the home screen (rows, lists, filters, collections). Root cannot sign in to the Tivio apps. |
| Account owner | Manage their own profiles and sources, add accesses, grant them to themselves and assign them to their profiles, submit a source to Root or withdraw it, and assign sources granted to them to their profiles. |
| Profile (in the app) | Gets streams only from the accesses assigned to it, through the add-on. |

Root can rename any source and change its addresses, but never read stored
credentials; it can only replace them. Only the owner can delete an access of
a submitted source. Root does not see or change the app sync data (library,
progress, add-ons, settings) of the accounts.

Accounts never see each other: there is no account list outside the
administration, and an owner never learns who holds an access of their
source.

## First setup

A new container, and an existing installation on its first start with this
version, has no Root yet. Until Root exists, every page of the web UI leads
to the setup page (`/manage/einrichtung`).

1. Find the **setup code**. The container writes it to its log in one line:

   ```text
   ==== TIVIO EINRICHTUNGSCODE: ABCD-EFGH-JKLM-NPQR-STUV-WXYZ-2345-6789 ==== …
   ```

   On Unraid, click the log icon of the container (or the container icon,
   then **Logs**). On any other host run `docker logs tivio`, or print just
   the code:

   ```sh
   docker exec tivio tivio setup-code
   ```

2. Open `https://<your domain>/manage`, enter the code, a user name (the
   suggestion is `root`; 3 to 32 characters, lower-case letters, digits, dot,
   underscore and hyphen, no `@`) and a password twice.
3. **Create Root account** signs you in as Root.

Use a long random password, for example one made by a password manager. Root
can do everything on the server, and its sign-in page is reachable from the
internet.

The code is only valid until Root exists, and every container start without
Root makes a new one (the latest line in the log counts). It is a file in the
container's own folder `/config/tivio/` and is never part of a
`tivio backup` (a raw copy of `/config` can hold it, see
[Settings](/Tivio/install/all-in-one/#settings)). Wrong
codes are rate limited. Only someone who can read the container log or run
`docker exec` can set up Root.

## Sign in as Root

Sign in on the normal sign-in page: enter Root's **user name** in the field
**Email or user name**, then its password. An entry without `@` is checked
against Root, an e-mail address against the accounts. Wrong user names and
wrong passwords get the same answer, and repeated failures are rate limited.

Root sees only the administration. After signing in, and whenever it opens
`/manage`, it lands on **Administration → Overview**. Pages of accounts
(profiles, sync data, their own source view) do not exist for Root; opened
directly, they answer “not found”. The **Root** button at the top opens a
menu with the administration pages, GitHub and **Log out**.

A browser holds either a Root session or an account session: signing in as
one signs the other out. A Root session ends after 2 hours without use, and
after 12 hours at the latest.

## Reset the Root password

Root has no e-mail address and no reset link. Set a new password in the
container:

```sh
docker exec -it tivio tivio root-password
```

It asks for the new password twice without showing it (at least 12
characters). To let Tivio make one instead and print it once:

```sh
docker exec tivio tivio root-password --generate
```

Both sign Root out in every browser at once and clear the Root sign-in rate
limit. The user name stays. Root cannot be deleted or banned.

## Overview

**Administration → Overview** shows the number of accounts (and how many are
banned), the open submissions, all sources (and how many belong to Root) and
the latest entries of the audit log.

## Accounts

**Administration → Accounts** lists all accounts of the server. Root itself
is not in the list.

- **Create account.** Enter e-mail and display name. Tivio shows an
  invitation link once. See
  [Invitation and reset links](/Tivio/guides/accounts-and-profiles/#invitation-and-reset-links).
- **Reset link.** Creates a new link for a forgotten password.
- **Manage profiles.** Opens the profiles of that account.
- **Manage sources.** Opens the account's own sources and the sources whose
  accesses are granted to it. Tick its profiles there; nothing is
  preselected. **Add source** creates a source that belongs to the account
  and is accepted right away.
- **Home network** (switch). Marks an account of your own
  household: its devices play Root sources via their home network address at
  home and via the public address elsewhere. Accounts of friends stay public
  (the default) and always play via the public address. See
  [Home network playback](/Tivio/guides/home-network/).
- **Ban.** Ends its sign-in right away. None of its profiles gets streams any
  more. All data is kept, and **Unban** restores access.
- **Delete.** Deletes the account for good, with all its profiles, sources,
  grants and app data.

## Root sources

Root's own servers, for example the Jellyfin at home, are **Root sources**.
Create one under **Administration → All sources → New source**.

- A Root source is **accepted** right away and may use an **internal
  address** and addresses in the home network (LAN); see
  [Which addresses Tivio may reach](/Tivio/guides/sources/#which-addresses-tivio-may-reach).
- On its page, add one **access** per account or person (for example one
  Jellyfin user each) and **grant** each access to an account.
- Assign it to profiles under **Administration → Accounts → Manage sources**
  for that account, or let the account owner tick their profiles under
  **Sources → Sources granted to you**. Nothing is preselected.
- For Jellyfin, the admin API key of a Root source can be replaced on its
  page; it is never shown.
- **Home network address (for devices, optional).** Devices of home network
  accounts play via this address at home, for example
  `http://192.168.1.10:8096`. The source's page shows under **Status**
  whether home network playback is on. See
  [Home network playback](/Tivio/guides/home-network/).

## Submissions

**Administration → Submissions** lists the sources that accounts have
submitted, with a counter in the navigation while any are open. Accept or
reject them there. See
[Sharing sources: submit and grant](/Tivio/guides/sharing/#accept-and-grant-root).

## All sources

**Administration → All sources** lists Root's sources first, then the sources
of every account, with name, type, status, owner, profiles and grants.
Addresses and credentials are not shown here. **Open** leads to the source's
administration page, where you change its name and addresses, accept or
reject it, and add and grant accesses.

## Requests

**Administration → Requests** connects Radarr and Sonarr (tab **Services**)
and sets which profiles may request missing titles in the apps (tab
**Rights**). See
[Requests](/Tivio/guides/requests/).

## Integrations

**Administration → Integrations** (`/manage/verwaltung/integrationen`) sets
the integrations TMDB, MDBList, Anime Skip and IntroDB once for **all
profiles of all accounts**. The page replaces the former *Services* menu
item, which every profile had to maintain on its own.

- **Three tabs.** **Access** holds only credentials: the integrations' keys
  and Tivio's TVDB access, each with **Test connection**. **Settings**
  (formerly “Defaults for apps”; old links to `#standards` lead there)
  shows one folding card per integration with its standards for the apps,
  among them the cards **TVDB** and **OpenSubtitles** with Tivio's own
  switches (see
  [What Tivio delivers to the apps](#what-tivio-delivers-to-the-apps));
  closed, each card shows a summary such as “on · Deutsch, English”.
  **Differences** lists the profiles set differently right now. Without
  JavaScript the three parts are shown one below the other.
- **Switches and lists as in the settings.** Every setting is a plain switch
  (on/off) or a choice list. A value Root has never changed shows the apps'
  default; Tivio does not hand it out. Only a value Root changes and saves
  becomes a standard and is handed out – even when it equals the apps'
  default again. A standard once set cannot be taken back to “not set”.
  Closed cards sum up the main switch and the language, e.g. “on · German”
  or “off”.
- **Keys are write-only.** A key is never shown, only its state:
  **Key stored**, **Not set** or **Key not readable** (sealed with another
  `TIVIO_SECRET_KEY`; enter it again or remove it). It does not appear in logs, and the audit log only
  says “set” or “removed”.
- **Test connection** next to the TMDB and MDBList keys checks the *saved*
  standard key, not what the form holds: **Connected** (for MDBList with
  the account name) or an error text (key not accepted, not reachable,
  unexpected answer, no key stored, key not readable). A key that is not
  readable is not sent.
- **Saving.** As soon as something is changed, the bar of unsaved changes
  appears at the bottom with **Save changes** and **Reset**; the page head has no
  buttons. Without JavaScript the form has its own **Save** button.
- **Saving overwrites.** Saving overwrites the changed values and keys in
  **all** profiles of all accounts; after that, whatever was changed last
  applies – in the app or here. Values and keys Root did not change when
  saving are not handed out again. To hand out unchanged defaults again:
  **Differences** → **Reset to defaults**.
  Tivio never turns a value back in the background, even if an app changes
  it later; only a new change by Root overwrites it again. New profiles and
  new devices get the current state. A value Root has never changed never
  writes anything. If an app happens to be writing itself while Root saves, Tivio
  catches the value up in the next round (within a minute). Older app
  versions may write their old value back shortly after saving; the
  **Differences** tab shows this, and **Reset to defaults** hands it out
  again.
- **Keys.** Root puts a key into all profiles. When Root removes it, Tivio
  removes it only in profiles that still hold the key Root distributed last;
  a different key stays. Whoever wants no key turns the integration off.
- **Existing profiles do not change on update.** Tivio writes a value or key
  into existing profiles only once Root changes it. New profiles and new
  devices get the current defaults.

### Country and language

The first card on the **Settings** tab sets the server's **country** and
**content language** (default Germany and `de-DE`). You pick both from TMDB's
lists; when TMDB cannot be reached, a short fixed choice with a note is shown.

- **Country** decides TMDB's region of the cinema lists (in cinemas,
  upcoming), the streaming providers and a movie's release
  status (this country's release dates first, then the USA, then any) and the
  **age rating**: Tivio takes the ratings of this country from TMDB and
  orders them by the sequence TMDB gives for the country (the ladder).
  Placeholders such as `NR`, `Unrated`, `Not Rated` or `Exempt` never count as
  a rating. A title that has a real rating and also an "Unrated" or `NR`
  release counts by its real rating. Tivio asks Wikidata (FSK) only for
  Germany.
- **Content language** is the language of TMDB's titles and descriptions
  where the app sends none and no TMDB language standard is set. An app that
  sends its own language keeps it.

**When the country changes**, Tivio clears the affected caches (ratings,
release status, providers, the list "Without rating"). Age limits of rows and
folders set for another country stay stored but hide every title until you
choose a rating of the new country; the card shows a warning. Manual ratings
of another country stay stored but are ignored: the new country's TMDB rating
applies. Outside Germany a limit of a mixed row (movies and series) is a
movie rating: series are hidden unless the same rating also exists on the
series' ladder. If the database cannot be read briefly, the server uses
Germany and `de-DE` for that moment and keeps no list built meanwhile.

### Trakt (lists)

The **Trakt (lists)** card on **Access** holds the **client ID** of your own
Trakt API application. Tivio uses it only to read public Trakt lists for the
[home screen](#home-screen); it is not distributed to apps or profiles and is
independent of the profiles' Trakt sign-in. Create it for free:

1. Sign in at [trakt.tv](https://trakt.tv) and open
   <https://trakt.tv/oauth/applications/new>.
2. Give it a **name** (for example "Tivio") and enter
   `urn:ietf:wg:oauth:2.0:oob` as **Redirect URI**; the other fields can stay
   empty. Save.
3. Copy the application's **Client ID** into the card. Tivio does not need
   the client secret.

The client ID is write-only like the other keys and has **Test connection**.
The **MDBList key** is now also used to read MDBList lists, and the TMDB key
for TMDB lists. After saving, Tivio retries lists that failed before at once.

### Deviations

Under **Differences** the page shows per integration which profiles are
currently set differently from the standards (“3 profiles differ”),
expandable to account, profile and the values concerned. This is only a
view. **Reset to defaults** is a new change by Root for that profile and
overwrites its values; **Reset all to defaults** does so (after a
confirmation) for every profile; this only affects the differing ones, the
others already have the defaults. Keys that Root removed and a profile then
entered again itself are not removed again by a reset.

### TVDB

The group **TVDB** is an access for **Tivio only**: it is not handed out to
profiles or apps. TVDB is the basis for series metadata, above all the
episode orders (aired, DVD, absolute). Tivio uses the access to match
episodes in Jellyfin and Plex (see
[Series in DVD or absolute order](/Tivio/guides/sources/#series-in-dvd-or-absolute-order)).

- Enter the **API key** from [TheTVDB](https://thetvdb.com/api-information).
  The **subscriber PIN** is optional and only needed for access with a
  subscriber PIN.
- Both are write-only like the other keys (**Key stored**, **Not set**,
  **Key not readable**; **Remove**), and the audit log only says “set” or
  “removed”.
- **Test connection** checks the *saved* access: a login at TVDB and
  fetching a known series. The result is “Connected (Breaking Bad)” or an
  error text (key or PIN not accepted, TVDB not reachable, unexpected
  answer, no key stored). So save newly entered values first.

### What Tivio delivers to the apps

Two switches of Root in the cards **TVDB** and **OpenSubtitles** (tab **Settings**) decide
what the Tivio add-on delivers besides the streams. Both are **off at
first**, are not handed out to profiles, and a change is logged as
`integrations.update` with `tivio_settings`. The
interface the apps follow is the
[app contract for catalogs, info and subtitles](/Tivio/reference/app-contract-teil-c/).

:::note[Temporary]
The switches exist for the rollout and for testing. The plan is that Tivio
later always delivers everything and the switches go away.
:::

- **Serve info** (formerly “Serve episode lists to apps” in the row TVDB):
  Tivio gives the apps the info pages of movies and series (description,
  cast, pictures, trailers, TMDB rating, whether a source of the profile has
  the title) and, for series, the episode list in the order of your library
  (see [Series episode lists](/Tivio/guides/sources/#series-episode-lists)).
  Series TVDB does not know – or all series, without a TVDB access – get
  TMDB's episode list. With the info Tivio always also gives the home screen
  rows (page [Home screen](#home-screen)), the search for movies and series and
  the seasonal [collections](#collections); they need the info and have no
  switch of their own. Tivio is then the apps' only add-on, see the warning
  below. Off: the manifest names neither `meta` nor `catalog`, info
  requests get 404 and the apps keep their own info and episode lists;
  streams by fixed episode id still work. **Only turn it on once all apps
  are updated** – older apps could show wrong episodes with Tivio's lists.
- **Serve subtitles** (independent of **Serve info**): Tivio gives the apps subtitles for movies and episodes. They
  come from the public Stremio add-on OpenSubtitles v3 – no account, no key;
  Tivio only passes the addresses on and downloads nothing itself.
  **Subtitle languages**: tick the languages (default German and English);
  at most ten subtitles per language, in the order of the list. Off: the
  apps use their own subtitle sources.

:::danger[Serve info deletes all other add-ons]
Switching it on **deletes every other add-on of every profile** (for
example Cinemeta, Nuvio Catalog, OpenSubtitles), in the same save; Tivio
asks first. While the switch is on, the apps cannot add add-ons again (they
see only Tivio's add-on), and updated apps hide their add-on management.
Switching it off later restores nothing; from then on the apps can add
add-ons again. If an app is syncing its add-ons at that moment, nothing is
saved and the page asks to try again.

**On update:** if **Serve info** is already on, this holds from the update
on: Tivio deletes the other add-ons of all profiles right when the new
version starts (audit log `integrations.update` with `addons_deleted`),
without asking, and every profile gets the Tivio add-on within a minute.
With the switch off nothing is deleted.
:::

Right after **Serve info** is switched on, and after every
start of the container while it is on, Tivio prepares the first page of
every row and collection folder in the background, so the first home screen
does not wait for TMDB. A row older than 3 hours is still served at once
and refreshed in the background. The collections reach the profiles
within a minute.

While the switch is on, **every profile of every account has the Tivio
add-on**, also one without a source or the right to request: the same save
gives it to every profile that lacked it, and profiles created later in an
app get it within a minute. Such a profile gets rows, search, info,
collections and subtitles; it just finds no streams. Switched off again,
a profile without a source or the right to request loses the add-on with
its next change, as before.

Tivio asks TMDB for all of this with Root's **central TMDB key** (else
`TMDB_API_KEY`), in Root's TMDB language (else German), and paces its
requests (about 40 per second). Each add-on key may ask a limited number of
catalog pages, info pages and subtitle lists per second (a short burst is
fine); streams are never limited. When a key hits the limit, the container log says
so (“Begrenzung greift”, at most once a minute per key, naming only the
first digits of the key's hash). Answers are cached: rows and collection
folders 3 hours, info 1 day, search 15 minutes, subtitles 6 hours.

**When TMDB fails** – down, too slow, or the key is rejected – Tivio serves
the last good state (rows, folders, info, up to 7 days old) instead of an
empty page. The same happens when you **remove the central TMDB key on
purpose** (and no `TMDB_API_KEY` is set): the apps keep the last good
state for up to 7 days, new titles get nothing. TVDB's episode lists
behave alike: when TVDB fails or its access is rejected or removed, a
series keeps the last list TVDB gave (up to 7 days). The caches are in memory: a
restart of the container starts empty, and the first home screen afterwards
takes a little longer.

### Tivio's own TMDB key

Tivio itself (requests, mapping IMDb ids) takes the TMDB key in this order:
the profile's key, Root's central key, the key of profile 1 of the same
account, `TMDB_API_KEY`. Info, home screen, search and collections (see above)
use only Root's central key, else `TMDB_API_KEY`.

The audit log has `integrations.update` (Root saved) and `integrations.reset`
(profiles reset) for this, without key contents.

## Episode order

The page **Episode order** (`/manage/verwaltung/serien-reihenfolge`, under Administration, below Integrations) decides
which episode order Tivio shows for a series: aired, DVD or absolute. Tivio
detects it from the household library by itself (see
[Series episode lists](/Tivio/guides/sources/#series-episode-lists)); here Root
can fix it for all accounts.

- **Search** for a series by name, IMDb id (`tt…`) or TVDB id. This needs the
  TVDB access under Integrations; without it, the page says so and still
  lists the orders already set.
- Each row shows the **detected** or the **set** order. While the
  detection is still running (or was incomplete because a source did not
  answer), it says **Detecting …** with the order for now; the detection
  goes on in the background. Choose **Automatic**,
  **Aired**, **DVD** or **Absolute**; only orders TVDB knows for the series
  are offered. Save with the bar of unsaved changes.
- **Series with a set order** lists every fixed series. A change applies at
  once to all accounts; the cached episode list is dropped. So is the
  remembered detection: when Root sets a series back to **Automatic**, Tivio
  detects it anew, for instance after its ids were fixed in Jellyfin or Plex.
- **Detect all again** drops the remembered detections of every series, for
  instance after bigger changes in Jellyfin or Plex. Tivio detects each
  series anew the next time it is opened (until then the previous order
  applies); orders set stay. Audit log: `series_order.redetect`.

## Home screen

The **Home screen** page (`/manage/verwaltung/startseite`, under
Administration) decides what the apps show on their home screen. It replaces
the former **Catalogs** and **Collections** pages; the old addresses
(`/manage/verwaltung/kataloge` and `…/sammlungen`) redirect to the matching
tab. Everything applies to all profiles and only appears while **Serve info**
is on (see [What Tivio delivers to the apps](#what-tivio-delivers-to-the-apps));
the content comes from TMDB or from lists, not from your libraries (those
provide the streams). Three tabs, each with its own address, all usable
without JavaScript:

- **Rows:** the rows of the home screen.
- **Collections:** collections with folders and rows (seasonal or permanent, also as own home screens).
- **Without rating:** titles whose age rating Tivio does not know (see
  [Age rating](#age-rating-fsk)); this means the rating of the configured
  country.

### Rows

- Rows are grouped by **Movies**, **Series** and, only when there are any,
  **Mixed**, each a foldable card in the apps' order. Tivio ships ten default
  rows (trending, popular, in cinemas, upcoming, top rated; for series also
  airing and airing today).
- Per row: **name** (as the apps show it), **Show** (switch), the **source**,
  the **filters**, a **preview** of the first 20 titles, arrows to move it
  within its group and **Delete** (after confirmation). Default rows cannot
  be deleted, only switched off.
- **Source.** For default rows and rows from a TMDB template the source is
  fixed; only the filters can be changed. For another source, create the row
  again. For a row from a list you can change the address (Tivio checks it
  before saving).
- **Add row** either from a **list** or from a **TMDB template**: **Year**
  (from/to), **Language** (original language, two-letter code such as `ko`
  or `ja`), **Provider** (streaming service in Germany, from TMDB's list) or
  **Genre**, each for movies or series. At most 100 rows.
- The apps can narrow every row by genre, except the date-window lists (in
  cinemas, upcoming, airing today, on the air) and rows from lists at
  MDBList, Trakt or TMDB.
- A row has at most 500 titles, a page 100. Saving goes through the bar for
  unsaved changes; every change drops the row's cached pages and is logged
  (`catalog_row.update`, `.create`, `.delete`; a changed source and filters
  are recorded).

### Lists from MDBList, Trakt and TMDB

Instead of a template, a row (and a collection folder) can show a list that
somebody else maintains. You paste the list's **address**:

| Provider | Address | Access (Integrations → Access) |
| --- | --- | --- |
| MDBList | `mdblist.com/lists/<user>/<list>` | MDBList key |
| Trakt | `trakt.tv/users/<user>/lists/<list>` | Trakt (lists): client ID |
| TMDB | `themoviedb.org/list/<number>` | TMDB key |

Tivio recognises the provider from the address (with or without `https://`
and `www.`), checks the list when saving and shows its name, a link and a
preview. It says so explicitly when the address is unknown, the access is
missing (with a link to **Integrations → Access**), the list is not found or
does not answer, is empty, or has no titles of the chosen kind; nothing is
saved then. The list must be readable by Tivio; at most the first 500
entries are read.

You choose the row's **kind** when creating it; it stays fixed afterwards
(to change it, delete the row and add it again):

- **Movie** or **Series:** only titles of that kind; a list with both kinds
  is filtered accordingly.
- **Movies and series apart:** Tivio creates two rows, "Name (Filme)" and
  "Name (Serien)", with the same source.
- **Movies and series mixed:** one row with both kinds together, in the
  list's order. The apps only show mixed rows after an app update (a hint on
  the page; see the
  [app contract](/Tivio/reference/app-contract-teil-c/#catalog)).

"Apart" and "mixed" exist for lists only, not for templates. Without a name,
Tivio takes the list's name. Third-party lists change when their owner
changes them: Tivio keeps a list for 3 hours and, when the provider is down,
serves the last good state for up to 7 days.

### Filters

Every row (and every collection folder) has the same filters, whether the
source is a TMDB template or a list. Empty fields do not filter; default rows
without filters behave as before. What a card does not offer (for example
release on a series row) is left unchanged. The page refuses invalid input
with a message and keeps what you typed.

- **Release** (movies only): **Any** (including future titles), **Already
  released** (digital, Blu-ray/DVD or TV), **Released or in cinemas** and
  **Cinema only**. Tivio reads TMDB's release dates for the configured country
  (default Germany) first, then the US if it has none, then any country. A cinema release more than
  365 days ago with no other release counts as released, no longer as "in
  cinemas".
- **Highest age rating:** the rating of the configured country (in Germany
  FSK 0, 6, 12, 16 or 18); see
  [Age rating](#age-rating-fsk). Titles without a known rating are hidden.
- **Minimum rating** (0-10, TMDB) and **minimum votes**.
- **Release year from / to.**
- **Original language:** two-letter code such as `ko`, `ja` or `de`.
- **Genres:** per genre **with** (the title has at least one of the chosen
  genres) or **without** (it has none of them). A mixed row offers the genres of
  movies and of series (TMDB numbers them apart, e.g. "Action" for movies,
  "Action & Adventure" for series): movie genres act on the movies, series
  genres on the series - for both, choose both.
- **At most titles** (1 to 500).
- **Hide titles without a poster.**
- **Sort** (As the source, Popularity, Rating, Release date): only for rows
  from a TMDB discover template (year, language, provider, genre). Fixed
  lists (trending, popular, ...) and third-party lists keep their order, so
  the page does not offer sorting there.

**Filling up.** Filters remove titles from the source. So that a page still
fills, Tivio keeps reading the source until enough titles are left, the
source ends or the cap is reached: at most 25 TMDB pages for a filtered TMDB
row, at most 500 entries for a list. If a filter lets almost nothing through,
the row is short or empty; that is not an error.

**Time budget.** One app request may work on building a filtered row or a
row from a list for about 8 seconds (also fetching the list and looking up
its titles); Tivio returns what is ready by then and carries on with the
next request - also after a minute it only appends, nothing is rebuilt. A
freshly created or changed row therefore fills over a few requests (paging
appends at the end, nothing shifts). A title whose check just failed is
missing until the next rebuild after three hours (in the background, with up
to a minute). The page's preview shows what is there
after at most 10 seconds and then asks you to try again.

### Age rating (FSK)

The rating follows the configured [country](#country-and-language); FSK
applies to Germany only, elsewhere the ratings of that country (such as MPA in
the USA).

The **Highest age rating** filter needs a known rating for every title.
Tivio takes the first one it finds in this order:

1. Root's own entry (tab **Without rating**),
2. the rating of the configured country from TMDB (in Germany the FSK),
3. Germany only: the rating from Wikidata (only through the title's IMDb
   identifier).

A title with no known rating counts as "unknown" and is hidden by this
filter; when in doubt a child rather sees too little. The **Without rating**
tab (with a count on the tab) lists the titles most recently hidden for that
reason, with poster, name and year. There you choose a rating from the country's ladder (in Germany FSK 0, 6, 12,
16 or 18) per title; the entry applies at once in all rows and folders. A TMDB search
(movies or series) lets you rate any title, and your entries (up to 100) can
be changed or removed with **Reset**. The list of unrated titles is kept in
memory and only refills after a restart once the filtered rows are rebuilt.
The entries themselves stay (audit `title_rating.set` and `.clear`).

### Collections

The **Collections** tab (formerly the *Collections* page) holds the
collections of the home screen: seasonal ones, for example Christmas in
December, and permanent ones, for example “Streaming services”. They appear
in the apps as a collection with folders on the home screen - only while
**Serve info** is on, and only in their period (without a period: always).

- **Collection:** **Title**, **Background picture** (an `https://` or
  `http://` address, optional), **From** and **To** as `DD.MM.` (every year
  between these two days inclusive, also across New Year, for example 01.12.
  to 06.01.; both empty: always) and **Show**. The days follow the server's
  time zone (`TIVIO_TIMEZONE`). A collection without folders does not appear.
- **View in the apps:** **Grid** - the folders open as a grid, as before - or
  **Own home page** - every folder opens as its own home screen with its
  rows, for example a streaming service.
- **Folder tile:** every folder has a tile with a **Name**, a **Tile
  shape** - portrait (2:3) or landscape (16:9) - and a **Tile picture**,
  which comes one of three ways:
  - **Choose a logo** (the default): Tivio makes the tile picture itself -
    the logo centred on the tile colour, in the tile's aspect ratio, so the
    tile is always filled edge to edge. The logos come from TMDB: the
    wordmarks of the TV networks first, the app icons of the streaming
    services as a fallback. Without a search term the grid shows the
    streaming services of the configured country A–Z, each with the
    wordmark of the network of the same name when there is one; the
    **search field** finds networks and services by name (as you type; A–Z,
    networks first, with their country). Without JavaScript the **Search**
    button saves the page and shows the hits as choices.
  - **Own picture address:** a finished picture as a full `https://`
    address, ideally in the tile's aspect ratio.
  - **None:** the app shows the title.

  **Tile colour** as `#RRGGBB` with a color picker; **No color** lets Tivio
  choose dark or light grey to suit the logo. Choosing a logo suggests the
  **brand colour** of well-known services (for example Netflix black,
  Disney+ dark blue, ZDF orange) when the field is empty or still holds the
  last suggestion; a colour you typed is never replaced. The **tile preview**
  shows the real picture - the saved one, or for unsaved changes one drawn
  just for the preview.

  The logos are trademarks of their providers. Tivio does not ship them: it
  loads them from TMDB when it draws a picture and keeps the finished
  pictures in `/config/tivio/tiles`. If TMDB cannot deliver a logo, the
  apps show the folder's title until it can.
- **Rows of a folder:** a folder holds up to 20 rows, which the app shows one
  below the other. A row has its own **Title** (shown in the app), one
  source, optional filters and can be **moved up or down** and **deleted**.
  **Add row** adds one. A new folder gets its first row straight away
  (**Kind** and source as below); a folder without a row shows nothing in the
  apps.
- **Source of a row** (chosen when adding it): a **TMDB rule** or a **list**
  by address. The rule has **Year from/to**, **Sort** (popularity, rating -
  only titles with enough votes - or newest, up to today), **Genres** (per
  genre **with** - the title has all genres chosen so - or **without**) and
  **Keywords** (search TMDB keywords such as "christmas" on the page; a title
  must have all chosen keywords). With a rule, years, genres and sort appear
  only in the rule; the filters then offer only the others. **Kind**: movies
  or series; for a list also **movies and series apart** (two rows in one
  folder, titled “… (Movies)” and “… (Series)”) or **mixed** (one row with
  both). A row's kind is fixed after creation; to change it, add the row
  again. Without a title typed, a list gives its own name.
- **Provider:** a TMDB rule can be narrowed to one streaming service
  (**All providers** otherwise): only titles that run there in the
  configured country (TMDB). With it, one folder per service gives a service
  home screen such as “Netflix” with rows “Movies”, “Series” or “Currently
  popular”.
- **Filters** as for rows, but only for the source's titles: added titles
  always appear, excluded ones never.
- **Add titles** (always first, in this order) and **Exclude titles** (never
  appear): search for titles on the page; at most 100 each. A row shows at
  most 300 titles.
- **Preview** shows the first 20 titles of the saved state.
- Limits: 50 collections, 30 folders per collection, 20 rows per folder, 20
  keywords per row.
- Saving puts the collections into all profiles at once (later changes
  within a minute). Tivio owns these collections in the profiles: the web UI
  of the accounts shows them as "Managed by the server" and view-only, and a
  change made by an app is replaced by Tivio in the next round. Everything is
  logged (`central_collection.create`, `.update`, `.delete`,
  `.folder_create`, `.folder_update`, `.folder_delete`, `.row_create`,
  `.row_update`, `.row_delete`).
- Apps need an update to show the own home screens; older apps show the
  folders in the grid as before, with all rows as sources. The old folder
  catalog (`tivio-coll-…`, for other Stremio apps) always serves the folder's
  first row, so moving or deleting that row changes what it shows.
- This update cannot be undone in place: migration 40 turns the folders'
  rules into rows. Going back needs the backup made before the update.

## Audit log

**Administration → Audit log** shows all changes, newest first, with time,
actor (an account or Root), action, target and details.

Requests add these actions: `request.movie`, `request.episode` and
`request.season` (a carried-out request, with profile, service, title and
result; older entries may also be `request.series`), `request_service.update` and `request_service.delete` (Radarr or
Sonarr changed or removed), and `profile.request_right` (the right of a
profile switched).

## Upgrading from an older version

Before this version, the super admin was an ordinary account, made admin with
`TIVIO_BOOTSTRAP_ADMIN_EMAIL`. That variable no longer exists. From the first
start of the new version:

- The web UI is in setup mode until you set up Root.
- The former admin account loses its administration rights and is an
  ordinary account, with its profiles, sources, grants and app data.
- Sources are **not** moved to Root. The former admin's sources stay its own
  and follow the rules for accounts at once: **sources that use an internal
  address, or a host name that resolves into the home network, stop
  delivering streams right after the update**, until you create them again
  as Root sources (accesses, grants, profiles).

Do it in this order, to keep the outage short:

1. Take a backup and update the image.
2. Read the setup code from the log (`docker logs tivio`, Unraid: the log
   icon) or with `docker exec tivio tivio setup-code`.
3. Set up Root, see [First setup](#first-setup).
4. As Root, create the home servers again as
   [Root sources](#root-sources): add their accesses, grant them to the
   accounts and assign the profiles.
5. Delete the old sources of the former admin account: signed in as that
   account, or as Root under **Administration → All sources**, where an
   accepted source has to be **rejected** first and can then be
   **deleted**.
6. Remove `TIVIO_BOOTSTRAP_ADMIN_EMAIL` from the container settings (on
   Unraid the template no longer has the field).

There is no way back to the old admin model.

## Changes made outside Tivio

- `tivio import-account` into an account that already has Tivio assignments
  removes them. The import deletes and recreates the account's profiles and
  add-ons, and deleting a profile also deletes its assignments and add-on key.
  Assign the sources again afterwards.
- Deleting an account from inside a Tivio app bypasses Tivio. Root is not an
  app account and is never affected.

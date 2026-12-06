---
title: Administration
description: Root, the one administration account, manages accounts, invitation and reset links, submissions, its own sources, every account's sources and grants, and the audit log.
---

A Tivio server is administered by exactly one **Root** account (super admin).
Root is not a Nuvio account: it signs in only to the web UI, with a user name
instead of an e-mail address, and has no profiles, no app data and no sources
to watch. All other accounts are ordinary accounts with profiles and have no
administration rights at all.

You create Root once, on the first visit of the web UI, with the setup code
from the container log; see [First setup](#first-setup).

## Roles

| Role | Can |
| --- | --- |
| Root | Create, ban and delete accounts, create invitation and reset links. Create its own sources (Root sources), add their accesses and grant them to any account. Accept or reject submitted sources and grant their accesses. Manage the profiles, sources, grants and profile assignments of every account, and read the audit log. Connect Radarr and Sonarr and decide which profiles may request titles. Set the defaults of the integrations (TMDB, MDBList, Anime Skip, IntroDB) for all profiles and enter Tivio's TVDB access. Root cannot sign in to the Nuvio apps. |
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
- **Serve episode lists to apps** (switch, **off at first**): only while it
  is on does the Tivio add-on offer the apps its episode lists (the `meta`
  resource in the manifest, see
  [App contract for series](/Tivio/reference/app-contract-series/)). Off:
  the manifest names no `meta`, episode list requests get 404 and the apps
  show their own episode lists; streams by fixed episode id (`…:tvdb:…`)
  still work. **Only turn it on once all apps are updated** – older apps
  could show wrong episodes with Tivio's lists. The switch is not handed
  out to profiles; a change is logged as `integrations.update` with
  `tivio_settings`.

### Tivio's own TMDB key

Tivio itself (requests, mapping IMDb ids) takes the TMDB key in this order:
the profile's key, Root's central key, the key of profile 1 of the same
account, `TMDB_API_KEY`.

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
- Deleting an account from inside a Nuvio app bypasses Tivio. Root is not an
  app account and is never affected.

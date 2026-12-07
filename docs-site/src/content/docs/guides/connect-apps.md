---
title: Connect the apps
description: Point the Tivio apps at your Tivio server and sign in with e-mail and password.
---

The Tivio apps talk to the backend of your Tivio server. They need two
values, which `docker exec tivio tivio credentials` prints:

```text
Backend URL:       https://tivio.example.com
Publishable key:   <generated public key>
```

The publishable key is public client configuration. Keep the service-role
key and the database passwords on the server.

## Use a self-hosted server

In the app, choose **Use a self-hosted server** and enter the Backend URL
exactly as printed. Supported apps then fetch the publishable key and the
available features themselves from the discovery endpoint:

```text
https://tivio.example.com/.well-known/tivio
```

```json
{
  "version": 1,
  "service": "tivio",
  "self_hosted": true,
  "backend_url": "https://tivio.example.com",
  "addon_origin": "https://tivio.example.com",
  "publishable_key": "<PUBLIC_CLIENT_KEY>",
  "capabilities": {
    "email_password_auth": true,
    "tv_login": true
  }
}
```

The endpoint needs no sign-in and returns no secrets. `addon_origin` is the
origin (scheme, host, port) of Tivio's add-on, that is of
`TIVIO_PUBLIC_URL`; in the All-in-One installation it equals `backend_url`.
The apps treat an add-on as Tivio's only when its addresses have this
origin.

Use the public HTTPS address for phones and TVs. A `localhost` address only
works on the server itself or through an SSH tunnel.

## Sign in with e-mail and password

Sign in with the e-mail address and password of your Tivio account. On a TV,
use the **E-Mail** tab of the sign-in screen.

:::caution[QR sign-in needs anonymous sign-ins]
The QR sign-in of the TV app starts with an anonymous session. With
`ENABLE_ANONYMOUS_USERS=false`, the default, it fails with
“Anonymous sign-ins are disabled”. Use the E-Mail tab instead.

Enabling anonymous sign-ins is not recommended on a server that is reachable
from the internet: GoTrue refuses them whenever `DISABLE_SIGNUP=true`, so you
would need `DISABLE_SIGNUP=false` and `ENABLE_ANONYMOUS_USERS=true`. That
opens public sign-up again and lets anyone create empty anonymous accounts.
:::

## Sign in with a code

Instead of typing e-mail and password into the app, a device can sign in
with a code you confirm in the browser:

- **Mobile app** (phone, tablet): the app shows a six-character code and
  opens `<backend_url>/link?code=<code>` in the browser (function
  `start_device_login_session` with `p_redirect_base_url =
  "<backend_url>/link"`).
- **TV app**: the app shows a code or QR code for
  `<backend_url>/tv-login?code=<code>` (function `start_tv_login_session`,
  whose address must contain `/tv-login`).

Both addresses lead to the confirmation page of the web UI
(`/manage/verbinden`, `/manage/verbinden/tv`). If you are not signed in
there, you sign in with your Tivio account first and come back with the
code. The page shows the code and (for the mobile app) the device; **Allow
sign-in** signs the device in to your account, **Cancel** lets the code
expire (after five minutes). Without a code in the address you can type it
there.

Root cannot sign in devices: Root manages Tivio but is not an app account.
The page offers Root to sign out and sign in with an account.

After five wrong codes in five minutes your account takes no codes of the
mobile app for five minutes.

## Terms and privacy

The apps link `<backend_url>/terms` (at sign-up) and `<backend_url>/privacy`
(under Settings → About). Tivio redirects both to the pages you set with
`TIVIO_TERMS_URL` and `TIVIO_PRIVACY_URL` (see
[Configuration](/Tivio/reference/configuration/#tivio)). Without a setting
they are the Tivio project's [Terms of use](/Tivio/terms/) and
[Privacy notice](/Tivio/privacy/) pages. They only explain that the server
is not part of the project and that its operator is responsible – as an
operator you publish your own pages.

## After signing in

Each profile with at least one assigned source has the managed Tivio add-on.
When you open a movie or an episode, its streams appear as “Tivio” with the
source name, for example `Jellyfin · 1080p · DE`.

If a profile shows no Tivio streams:

- Check on the source page that the profile is ticked and uses an access
  (“Uses: …”). Nothing is assigned automatically.
- New titles appear after at most 15 minutes on Jellyfin and Plex. See
  [When new titles show up](/Tivio/guides/sources/#when-new-titles-show-up).

## Tivio apps only

The server answers only the Tivio apps (TV, mobile, web, desktop): the
connection settings are only at `/.well-known/tivio`, and devices register
only with the names `Tivio TV`, `Tivio Mobile`, `Tivio Web` and
`Tivio Desktop`. The Nuvio apps do not find the server and cannot create a
session; there is no transition period.

If you come from Nuvio, import your account from the official Nuvio Cloud
with `docker exec -it tivio tivio import-account`. An account backup exported
by a Nuvio app (format `nuvio_account_backup`) restores just like Tivio's own
(`tivio_account_backup`).

## Check the server

```sh
docker exec tivio tivio doctor --public
```

checks Tivio, discovery, auth, REST, Storage and the Edge Functions before you
test an app.

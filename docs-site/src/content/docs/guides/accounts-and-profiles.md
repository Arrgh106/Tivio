---
title: Accounts and profiles
description: Root and accounts, invitation and reset links, passwords and the up to six profiles of an account.
---

An **account** belongs to one person and signs in with e-mail and password.
Root, the administration account, invites people; each account owner then
manages their own account.
Each account has up to **6 profiles**, the same profiles the Nuvio apps show.
Sources are assigned per profile, and only to the profiles you tick.

Accounts never see each other. Only Root sees the list of accounts.

## Public sign-up stays off

GoTrue's public sign-up API would let anyone who reaches the server create an
account. Tivio has no sign-up page, and on a server with a public domain
turning public sign-up off is required:

```sh
DISABLE_SIGNUP=true
ENABLE_ANONYMOUS_USERS=false
```

Both are the defaults of the container. `tivio doctor` warns on a domain
installation when `DISABLE_SIGNUP` is not `true`.
`ENABLE_EMAIL_SIGNUP` stays `true`, because it also switches e-mail and
password sign-in on.

## Root and your own account

The server is administered by **Root**, an account of its own without
profiles that you set up on the first visit of the web UI (see
[First setup](/Tivio/guides/administration/#first-setup)). Root creates all
accounts. To watch yourself, create an ordinary account for yourself as
Root, or import your Nuvio Cloud account with
`docker exec -it tivio tivio import-account`.

Accounts have no administration rights, not even yours. Keep Root's
password apart from your account's.

## Invitation and reset links

New accounts are created by Root under **Administration → Accounts** (see
[Administration](/Tivio/guides/administration/)). The account gets a random
password that nobody knows, and Tivio shows an **invitation link**. With it
the person sets their own password. A forgotten password gets a **reset link**
the same way.

Tivio sends no e-mail. The link is shown only once, so copy it and hand it
over yourself.

- A link works once. When it is first opened, the token moves from the
  address into a short-lived cookie (15 minutes).
- A link is valid for GoTrue's `MAILER_OTP_EXP`, by default 86400 seconds
  (24 hours) from its creation. An expired link shows “link invalid or
  expired”. Create a new one.
- Reverse proxies may write the first request, token included, to their
  access logs. Keep such logs private, or hand out links shortly before they
  are used.

## Passwords

Passwords set in Tivio need at least 10 characters. New installations also set
`PASSWORD_MIN_LENGTH=10` for GoTrue, so the apps enforce the same. Existing
installations keep their value.

Everyone changes their own password and sign-in email under **Account →
Advanced**; both ask for the current password. Changing the password signs out
all other devices and browsers of that account. A new sign-in email ("Change
email") applies at once, also for signing in to the apps; signed-in devices
stay signed in. As Tivio sends no mail, there is no confirmation mail to the
new address; the current password is the only safeguard.

## Profiles

The **Profiles** page lists up to 6 profiles. Profile 1 is the primary profile
and cannot be deleted. Each profile has a name, an avatar colour and an
optional PIN lock, and its own sources and app data.

For the avatar, the catalog offers a few neutral images. A profile can also
show its initials or an image from its own https:// address.

Deleting a profile removes its source assignments, its add-on key and all of
its app data.

:::note[Each profile uses its own add-ons]
The former app option to let profiles 2 to 6 use the add-ons of profile 1 is
gone: the server keeps it off for every profile, whatever an app sends. Each
profile always gets its own Tivio add-on.
:::

## App sync data

Under **Sync data** the web UI shows what the apps store per profile:
watch progress, watched items, library, collections and
**Tracking** (the Trakt options of a profile, for TV and phone together;
signing in to Trakt happens in the app). Plugins
of the Nuvio apps are not synced: Tivio does not store them.
Under **System** you find the TV and mobile settings, and under **Account**
the devices. You can view and edit these entries.

Add-ons are not shown: Tivio creates, updates and removes its managed
add-on by itself (see
[How streams appear in the apps](/Tivio/guides/sources/#how-streams-appear-in-the-apps)).
Collections that Root delivers to all profiles are marked **Managed by the
server**; they can be viewed but not changed here.

### Integrations

There is no **Services** menu item any more (an old bookmark of
`/manage/services` leads to **Tracking**). The integrations for TMDB,
MDBList, Anime Skip and IntroDB come from the server: Root sets them once for
all profiles, see
[Integrations](/Tivio/guides/administration/#integrations). You change a
single profile's values in the app or here; whatever was changed last
applies. When Root saves the integrations again, that overwrites the changed
values and keys in every profile; Root hands out unchanged defaults again via
**Differences** → **Reset to defaults**.

### Settings pages

If the app saved while the page was open, Tivio applies only the values you
changed to the fresh state and saves them. The message reads "Changes made
in the app in the meantime were kept." After three failed attempts the page
reports the conflict as before.

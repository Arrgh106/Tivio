---
title: Accounts and profiles
description: The first admin, invitation and reset links, passwords and the up to six profiles of an account.
---

An **account** belongs to one person and signs in with e-mail and password.
The admin invites people; each account owner then manages their own account.
Each account has up to **6 profiles**, the same profiles the Nuvio apps show.
Sources are assigned per profile, and only to the profiles you tick.

Accounts never see each other. Only the admin sees the list of accounts.

## Public sign-up stays off

GoTrue's public sign-up API would let anyone who reaches the server create an
account. Tivio has no sign-up page, and on a server with a public domain
turning public sign-up off is required:

```sh
DISABLE_SIGNUP=true
ENABLE_ANONYMOUS_USERS=false
```

New installations write both values. Installations from before Tivio keep
their `.env`: set the values yourself and run `./tivio up`. `./tivio doctor`
warns on a domain deployment when `DISABLE_SIGNUP` is not `true`.
`ENABLE_EMAIL_SIGNUP` stays `true`, because it also switches e-mail and
password sign-in on.

## The first admin

1. Create your own account once. With public sign-up off, either import it
   with `./tivio import-account` (it creates the local account through the
   admin API), or set `DISABLE_SIGNUP=false`, run `./tivio up`, sign up in a
   Nuvio app against this server, then set `DISABLE_SIGNUP=true` again and run
   `./tivio up`.
2. Set `TIVIO_BOOTSTRAP_ADMIN_EMAIL=<that address>` in `.env` and run
   `./tivio up`. At every start Tivio makes this account an admin if
   exactly one confirmed, not banned account has that address. The log says
   why if it does not.
3. Once you are admin, you can empty the variable again. All further admins
   and accounts are managed in the web UI.

## Invitation and reset links

New accounts are created by an admin under **Administration → Accounts** (see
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

Changing the password on the **Account** page signs out all other devices and
browsers of that account.

## Profiles

The **Profiles** page lists up to 6 profiles. Profile 1 is the primary profile
and cannot be deleted. Each profile has a name, an avatar colour and an
optional PIN lock, and its own sources, add-ons and app data.

For the avatar, the catalog offers a few neutral images. A profile can also
show its initials or an image from its own https:// address.

Deleting a profile removes its source assignments, its add-on key and all of
its app data.

:::caution[Separate add-ons per profile]
The apps can let profiles 2 to 6 use the add-ons of profile 1. Such a profile
does not see its own Tivio add-on, so the streams of its sources do not show
up. Assigning a source switches the profile to its own add-on list. If the app
switches it back later, the overview and the profile page show a warning.
Turn on separate add-ons for that profile in the app.
:::

## App sync data

Under **Sync data** the web UI shows what the apps store per profile:
plugins, add-ons, watch progress, library, collections and watched items.
Under **System** you find the TV and mobile settings, and under **Account**
the devices. You can view and edit these entries.

The add-on managed by Tivio is not shown in the add-on list. Tivio creates,
updates and removes it by itself.

---
title: Administration
description: Instance admins manage accounts, invitation and reset links, admin rights, all sources and the audit log.
---

Instance admins see an extra section **Administration** in the navigation of
the web UI. In the German UI it is called **Verwaltung**. On a phone, open the
☰ menu to reach it.

## Roles

| Role | Can |
| --- | --- |
| Instance admin | Create, ban and delete accounts, create invitation and reset links, make other accounts admins and revoke that, manage the profiles of every account, list all sources and read the audit log. Plus everything an account owner can do with their own account. |
| Account owner | Manage their own profiles and sources, offer their own sources to other accounts, accept or decline offers, assign their own and accepted sources to their profiles. |
| Profile (in the app) | Gets streams only from the sources assigned to it, through the add-on. |

Admins cannot edit the sources of other accounts, assign other accounts'
sources, or accept or decline offers for another account. They do not see or
change the app sync data (library, progress, add-ons, settings) of other
accounts.

## Accounts

**Administration → Accounts** lists all accounts of the server.

- **Create account.** Enter e-mail and display name. Tivio shows an
  invitation link once. See
  [Invitation and reset links](/Tivio/guides/accounts-and-profiles/#invitation-and-reset-links).
- **Reset link.** Creates a new link for a forgotten password.
- **Manage profiles.** Opens the profiles of that account.
- **Ban.** Ends its sign-in right away. None of its profiles gets streams any
  more. All data is kept, and **Unban** restores access.
- **Delete.** Deletes the account for good, with all its profiles, sources,
  offers and app data.
- **Make admin** and **Revoke admin.** The last administrator cannot be
  removed, and you cannot ban or delete your own account.

## All sources

**Administration → All sources** lists the sources of every account with name,
type, owner and counts. Addresses and credentials are not shown here.

## Audit log

**Administration → Audit log** shows all changes, newest first, with time,
actor, action, target and details.

## Changes made outside Tivio

- `./tivio import-account` into an account that already has Tivio assignments
  removes them. The import deletes and recreates the account's profiles and
  add-ons, and deleting a profile also deletes its assignments and add-on key.
  Assign the sources again afterwards.
- Deleting an account from inside a Nuvio app bypasses Tivio. It does not
  check that an admin remains. If the last admin deleted their own account
  that way, make another account admin with `TIVIO_BOOTSTRAP_ADMIN_EMAIL`
  (see [The first admin](/Tivio/guides/accounts-and-profiles/#the-first-admin)).

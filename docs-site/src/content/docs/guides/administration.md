---
title: Administration
description: The admin manages accounts, invitation and reset links, admin rights, submissions, every account's sources and grants, and the audit log.
---

The operator of a Tivio server is its **admin** (in the German UI:
Super-Admin). Admins see an extra section **Administration** in the navigation
of the web UI. In the German UI it is called **Verwaltung**. On a phone, open the
☰ menu to reach it.

## Roles

| Role | Can |
| --- | --- |
| Admin | Create, ban and delete accounts, create invitation and reset links, make other accounts admins and revoke that. Accept or reject submitted sources and grant their accesses to any account. Manage the profiles, sources, grants and profile assignments of every account, and read the audit log. Plus everything an account owner can do with their own account. |
| Account owner | Manage their own profiles and sources, add accesses, grant them to themselves and assign them to their profiles, submit a source to the admin or withdraw it, and assign sources granted to them to their profiles. |
| Profile (in the app) | Gets streams only from the accesses assigned to it, through the add-on. |

Admins can rename any source and change its addresses, but never read stored
credentials; they can only replace them. Only the owner can delete an access
of a submitted source. Admins do not see or change the app sync data
(library, progress, add-ons, settings) of other accounts.

Accounts never see each other: there is no account list outside the
administration, and an owner never learns who holds an access of their
source.

## Accounts

**Administration → Accounts** lists all accounts of the server.

- **Create account.** Enter e-mail and display name. Tivio shows an
  invitation link once. See
  [Invitation and reset links](/Tivio/guides/accounts-and-profiles/#invitation-and-reset-links).
- **Reset link.** Creates a new link for a forgotten password.
- **Manage profiles.** Opens the profiles of that account.
- **Manage sources.** Opens the account's own sources and the sources whose
  accesses are granted to it. Tick its profiles there; nothing is
  preselected. **Add source** creates a source that belongs to the account and
  is accepted right away.
- **Ban.** Ends its sign-in right away. None of its profiles gets streams any
  more. All data is kept, and **Unban** restores access.
- **Delete.** Deletes the account for good, with all its profiles, sources,
  grants and app data.
- **Make admin** and **Revoke admin.** The last administrator cannot be
  removed, and you cannot ban or delete your own account.

## Submissions

**Administration → Submissions** lists the sources that accounts have
submitted, with a counter in the navigation while any are open. Accept or
reject them there. See
[Sharing sources: submit and grant](/Tivio/guides/sharing/#accept-and-grant-admin).

## All sources

**Administration → All sources** lists the sources of every account with name,
type, status, owner, profiles and grants. Addresses and credentials are not
shown here. **Open** leads to the source's admin page, where you change its
name and addresses, accept or reject it, and add and grant accesses.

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

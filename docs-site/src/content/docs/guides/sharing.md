---
title: "Sharing sources: submit and grant"
description: Submit a source with its pool of accesses to Root, who accepts it and grants single accesses to other accounts.
---

Accounts on a Tivio server never share sources with each other directly.
Instead, an account owner **submits** a source to Root. Root
**accepts** or **rejects** it and **grants** single accesses to other
accounts. The owner of those accounts then ticks the profiles that use them.

The same model covers the servers of Root:
[Root sources](/Tivio/guides/administration/#root-sources) are accepted from
the start, and Root grants their accesses to any account.

## Submit a source

1. Add the source and its accesses as described in
   [Sources](/Tivio/guides/sources/#accesses). Add one access for each account
   or person that should get the source, for example “guest1” and “guest2”.
   These accesses are the **pool** Root hands out.
2. On the source page, under **Status**, click **Submit**. The status changes
   to **Submitted**.

While it waits, and in every later status, your own grants and assignments
keep working.

- **Withdraw** makes the source private again. Grants to other accounts go
  right away, with their assignments.
- After a **rejection**, you keep using the source yourself and can
  **Submit again**.
- If you change the address or the admin API key of an accepted source, it
  goes back to **Submitted**, and grants to other accounts go. Root has to
  accept it again.

You do not learn who gets your accesses. On the source page, an access shows
only **Free**, **Granted to you** or **Granted to someone else**.

## Accept and grant (Root)

Root sees **Administration → Submissions**, with a counter in the navigation
while submissions are open. Each entry shows the source's name, type, owner,
address and number of accesses.

1. **Open** the source to look at it, or **Test connection**.
2. **Accept** or **Reject** it. Rejecting an accepted source later takes back
   every grant to other accounts.
3. On the source page, under **Accesses**, choose an account for a free access
   and click **Grant**. Each access belongs to one account at most; to give an
   account a second login, grant it a second access.
4. Open **Administration → Accounts → Manage sources** for that account and
   tick its profiles. **Nothing is preselected.** Alternatively the account
   owner does that under **Sources → Sources granted to you**.

**Take back** removes a grant; the account's profiles that used the access
lose the source. Root can add accesses to its own and to accepted sources, can rename a source and change its addresses, but can never read
stored credentials, only replace them. Only the owner can delete an access of
a submitted source.

Banned accounts cannot be granted accesses.

## What the recipient sees

- Under **Sources → Sources granted to you**: the name and type of the
  source, and the accesses granted to the account. Never the address, the
  owner or the credentials.
- It decides which of its profiles use the source, and cannot pass it on.
- When a grant goes (taken back, withdrawn, rejected, deleted), the source
  disappears from its profiles at once, without a notice. The audit log has an
  entry.

## Create a source for an account (Root)

Under **Administration → Accounts → Manage sources → Add source**, Root can
set up a source that belongs to an account. It is accepted right away, so
Root can add and grant accesses at once. The account can withdraw it at any
time. It is the account's source and follows the network rules for accounts:
public addresses only. A server in your home network becomes a
[Root source](/Tivio/guides/administration/#root-sources) instead.

:::caution[Privacy limit of direct play]
Streams go **directly** from the media server to the device. Tivio does not
proxy them. The devices of a profile therefore receive the server's public
address and the token or login of the access in the stream URLs, and someone
with access to such a device can read them. Tivio makes sure that a device
only ever gets the access assigned to its own profile, never the owner's
admin key or another account's access. Only submit sources whose accesses you
are willing to hand out, and use restricted users for them.
:::

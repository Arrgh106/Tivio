---
title: Offers
description: Share a source with another account, each offer with its own restricted access.
---

An **offer** shares one of your sources with another account on the same
server, for example the grandparents' household.

## Offer a source

1. Open the source under **Sources** and go to **Offers to other accounts**.
2. Click **Offer**, choose the account and enter the access for it:
   - **Jellyfin:** ideally a Jellyfin user of its own for this account, with
     only the shared libraries.
   - **Plex:** the token of a restricted Plex user for this account, for
     example a friend with selected libraries.
   - **Xtream:** optionally a login of its own. Leave it empty to use the
     source login.

The offer carries **one** restricted access. All profiles of the recipient use
it.

The offer then shows “Offered · awaiting answer”, later “Accepted” or
“Declined”. You can **Change access**, **Offer again** or **Withdraw** it.

## Accept an offer

The recipient sees the offer under **Offers**, with name, type and owner only.

1. Click **Accept** and choose the profiles that get the source.
2. The source appears under **Sources → Accepted offers**, where you can
   change the assigned profiles later.

**Decline** or **Stop using** removes the source from all of your profiles.
The owner can offer it again.

## What the recipient can and cannot do

- It decides which of its profiles get the source.
- It never sees the server address or the credentials in the web UI.
- It cannot pass the source on to a third account.

Withdrawing the offer or deleting the source removes it from all of the
recipient's profiles immediately.

:::caution[Privacy limit of direct play]
Streams go **directly** from your media server to the device. Tivio does not
proxy them. The devices of a profile therefore receive your server's public
address and the restricted token of the profile or offer in the stream URLs,
and someone with access to such a device can read them. Tivio makes sure that
a device only ever gets the access of its own profile or offer, never your
admin credentials or another profile's access. Only offer sources to accounts
you trust with that restricted access.
:::

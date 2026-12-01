---
title: Home network playback
description: Devices of your own household play Root sources directly in the home network and via the public address elsewhere, decided anew on every play.
---

Root sources usually have a public address (for example
`https://jellyfin.example.org` behind your reverse proxy). Devices at home
then also stream through the internet connection and the proxy. With **home
network playback**, the devices of your own household play directly from the
media server in the home network when they are at home, and via the public
address when they are away. Tivio decides this on every play; nothing has to
be switched in the app.

## Home network accounts and public accounts

Root decides which accounts belong to the household:

- **Home network account.** Turn on **Home network account (own household)**
  for the account under **Administration → Accounts**; the account then shows
  the **Home network** badge. The setting applies to all profiles of the
  account. Its devices play via the home network address of a source at
  home, and via the public address elsewhere.
- **Public account** (the default). All other accounts, for example the
  accounts of friends and relatives, always play via the public address. This
  also holds when such a device is at your home, for example a friend's phone
  in your Wi-Fi. Public accounts never get the home network address.

Turning an account back to public takes effect at once: its play links from
before go to the public address from then on.

## Set it up

1. As Root, open the source under **Administration → All sources** and enter
   **Home network address (for devices, optional)**, for example
   `http://192.168.1.10:8096`. Devices use this address, not Tivio, so it has
   to be reachable from the devices at home, and it may differ from the
   internal address that Tivio itself uses (for example a Docker container
   name). When the internal address is a private IP, the field suggests it.
   Leave the field empty to turn home network playback off for this source.
   Only Root sources have the field.
2. Mark the accounts of your household as **Home network account**, see
   [above](#home-network-accounts-and-public-accounts).
3. Check the status on the source's page under **Status**: **Home network
   playback on** or **Home network playback off**.

Tivio never calls the home network address itself. It only hands it to the
devices of home network accounts that are at home.

## What Tivio does

For a home network account and a source with a home network address, the
add-on does not list the media server's stream address directly. It lists a
**play link** on your Tivio server instead. When the app opens it, Tivio
checks at that moment whether the device is in the home network, and
redirects it to the home network address or to the public address of the
source. A play link is valid for 30 days. On every play, Tivio checks again
that the account is still a home network account, that the source is still
assigned and whether it still has a home network address. Tivio's answers are
never cached (`Cache-Control: no-store`).

The decision is made when playback starts. A running film does not switch
over: if you leave the house while watching, the stream stays on the address
it started with (and stops once the home network address is out of reach).
The next play decides anew.

## How Tivio recognises the home network

A device counts as in the home network when its address, as Tivio sees it,
is

- a **private address** (IPv4 `10.0.0.0/8`, `172.16.0.0/12`,
  `192.168.0.0/16`, IPv6 `fc00::/7`), that is, the device reaches Tivio
  through your reverse proxy with a home network DNS entry (for example an
  AdGuard Home rewrite), see
  [below](#tivio-itself-and-other-services-home-network-dns). A request
  straight to Tivio's port in the LAN, past the proxy, counts as away when
  `TIVIO_PROXY_HOPS` is above 0;
- one of your **own public IP addresses**: a device at home that uses the
  public address of Tivio goes out through your router and comes back with
  your connection's public IP. Tivio finds this IP by resolving the host
  name of `TIVIO_PUBLIC_URL` itself (at start and every 5 minutes), without
  an external service; or
- in one of the networks of
  [`TIVIO_HOME_NETWORKS`](/Tivio/reference/configuration/#home-network-playback)
  (optional, adds to the two rules above, does not replace them).

When Tivio cannot tell the device's address for sure, the device counts as
away and gets the public address. Behind reverse proxies, Tivio reads the
address from `X-Forwarded-For`, so
[`TIVIO_PROXY_HOPS`](/Tivio/reference/configuration/#tivio_proxy_hops) has to
be right; forged entries in front of the real ones are ignored. A value that
is too low (for example with an extra proxy layer such as cloudflared in
front of Nginx Proxy Manager) makes Tivio read the address of an internal
proxy, so every device of a home network account counts as at home: devices
away then get the home network address and playback fails. If Tivio
repeatedly cannot tell, it writes a warning to the log at most once an hour.

Until the own public IP is known (shortly after the start, or when the
host name cannot be resolved), the source's page says **Own public address
not detected yet** under the status. Devices at home that use the public
address count as away until then.

### Your public host has to point at your own connection

The own public IP only works when the host name of `TIVIO_PUBLIC_URL`
resolves to the **WAN address of your own internet connection**, as with a
dynamic DNS name (for example DuckDNS) or an A record on your own IP. When
the name points at a CDN or proxy service instead (for example Cloudflare
with the proxy turned on), Tivio sees the CDN's addresses and does not
recognise devices at home this way. Then use `TIVIO_HOME_NETWORKS` or a
home network DNS entry for Tivio.

### IPv6, DS-Lite and several connections

At home, a device that reaches Tivio over **IPv6** comes from its own global
IPv6 address, not from the router's IPv4 address. Add your IPv6 prefix to
`TIVIO_HOME_NETWORKS`, for example `2001:db8:1234::/48` (your provider's
prefix; it can change with dynamic prefixes). The same applies to DS-Lite
connections without an own public IPv4 address and to households with
several internet connections: list their networks in `TIVIO_HOME_NETWORKS`.

Guest and IoT networks that can reach the server count as home network too,
when they use private addresses. Only devices of home network accounts ever
get a home network address, so a guest's device with a public account is not
affected.

## Apps have to allow `http://` in the local network

Media servers at home often run without HTTPS (`http://192.168.1.10:8096`).
The app then has to allow plain-text connections in the local network. On top
of that, the play link is HTTPS and redirects to the HTTP home network
address (an HTTPS → HTTP redirect). Some players refuse such cross-protocol
redirects, for example Android Media3/ExoPlayer by default. If playback fails
at home but works away, give the media server an HTTPS address in the home
network, or use a player that allows plain text in the local network and
cross-protocol redirects.

## Tivio itself and other services: home network DNS

Home network playback only changes where the **video** comes from. The
apps' connection to Tivio (sign-in, sync, add-on) always uses the public
address.

If you want that to stay in the home network too, add a home network DNS
entry: a DNS rewrite on your own DNS server (for example an AdGuard Home or
Pi-hole rewrite) resolves your public host name to the server's private
address for devices at home. Devices then reach Tivio with a private address
and count as in the home network for home network playback. The same entry
works for other web services behind your reverse proxy, for example Seerr;
they are not Tivio sources, and Tivio does nothing for them.

If the server itself also uses this DNS server, Tivio resolves its own host
name to the private address and no longer learns your public IP. That is
fine as long as all devices at home use the DNS server; otherwise exclude the
server from the rewrite.

## Media servers of friends' households

Home network addresses only exist for Root sources, the servers of your own
household. When a friend's household has its own media server in its own
home network, it does not belong in Tivio as a source with a home network
address. The friend adds it in the apps' own media server settings instead:
the device then connects to it directly, at home in their network.

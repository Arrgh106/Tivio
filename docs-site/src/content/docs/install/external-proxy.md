---
title: Behind an existing reverse proxy
description: Run Tivio behind Nginx Proxy Manager, Caddy, Traefik or Nginx that already serves HTTPS.
---

By default the Tivio container expects a reverse proxy in front of it
(`TIVIO_PROXY_MODE=external`): Nginx Proxy Manager, Caddy, Traefik, Nginx or
a hosting panel terminates HTTPS and forwards all requests for the Tivio
host name to the container. The proxy is responsible for the certificate and
its renewal.

## Where the proxy sends the traffic

The container serves the web UI, the add-on and the API on one plain HTTP
port, container port `80`. Your proxy reaches it in one of three ways:

| Proxy runs | Address | Container |
| --- | --- | --- |
| on the same host, outside Docker | `http://127.0.0.1:8080` | port published on loopback: `-p 127.0.0.1:8080:80` |
| on another machine (or as an Unraid container in `bridge`) | `http://<host IP>:8080`, for example `http://192.168.1.10:8080` | port published: `-p 8080:80` |
| in Docker, on a shared network | `http://tivio:80` | in the same Docker network, no published port needed |

Set `TIVIO_DOMAIN` to the host name your proxy serves, see
[Docker container](/Tivio/install/all-in-one/#start-the-container).

For the shared network, create it once and attach both containers:

```sh
docker network create tivio-net
docker network connect tivio-net tivio
docker network connect tivio-net <proxy-container>
```

(or start Tivio with `--network tivio-net` right away).

### Client addresses

Your proxy must append the client address to `X-Forwarded-For`. All examples
below do. Tivio uses it for its sign-in rate limits and, in this mode, expects
two proxies in front of it: yours and Tivio's own Caddy
(`TIVIO_PROXY_HOPS=2`, set automatically). If requests pass through more
proxies, for example a CDN, see
[`TIVIO_PROXY_HOPS`](/Tivio/reference/configuration/#tivio_proxy_hops).

:::caution[Only the proxy should reach the port]
A client that reaches Tivio's HTTP port directly can put any address into
`X-Forwarded-For` and dodge the rate limits. The port speaks plain HTTP: never
forward it to the internet. Keep it on loopback or on the shared Docker
network where you can; a port published on the LAN should at least be closed
to guests and other untrusted devices (firewall rule, VLAN).
:::

## Nginx Proxy Manager

Add a proxy host:

| Field | Value |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | the host IP (for example `192.168.1.10`), or `tivio` on a shared Docker network |
| Forward Port | the published port (for example `8080`), or `80` on a shared Docker network |
| Websockets Support | on |
| SSL | request or select a certificate, enable Force SSL |

On Unraid, see [Unraid](/Tivio/install/unraid/#nginx-proxy-manager).

## Caddy

Add the host name to the existing Caddyfile:

```text title="Caddyfile"
tivio.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Caddy handles HTTPS and WebSocket forwarding by itself. A Caddy container on
the shared network uses `reverse_proxy tivio:80` instead.

## Traefik

Traefik on the host uses a file-provider configuration with its existing
certificate resolver:

```yaml
http:
  routers:
    tivio:
      rule: Host(`tivio.example.com`)
      entryPoints:
        - websecure
      service: tivio
      tls:
        certResolver: letsencrypt

  services:
    tivio:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```

Traefik in Docker joins the shared network and uses `http://tivio:80` as the
service URL.

## Nginx

Put this `map` in the `http` section of the main Nginx configuration:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

Add a server block for the Tivio domain, with the certificate paths of your
ACME client or hosting panel:

```nginx
server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name tivio.example.com;

    ssl_certificate     /path/to/fullchain.pem;
    ssl_certificate_key /path/to/privkey.pem;

    client_max_body_size 55m;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_read_timeout 3600s;

        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
    }
}
```

Redirect the matching port `80` host name to HTTPS in your existing
configuration.

## Verify

Reload the proxy, then test the public route:

```sh
curl https://tivio.example.com/health
docker exec tivio tivio doctor --public
docker exec tivio tivio credentials
```

`/health` is answered by Tivio's Caddy and always returns `200`.
`/manage/healthz` checks Tivio and its database. Point uptime monitors at one
of these, not at `/`, which redirects to `/manage`.

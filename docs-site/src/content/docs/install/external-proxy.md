---
title: Behind an existing reverse proxy
description: Run Tivio behind Nginx Proxy Manager, Caddy, Traefik or Nginx that already serves HTTPS on ports 80 and 443.
---

Use external-proxy mode if Nginx Proxy Manager, Caddy, Traefik, Nginx or a
hosting panel already serves HTTPS on ports `80` and `443`.

## Start the Tivio gateway

Point the domain at the server, then configure and start Tivio:

```sh
./tivio setup --domain tivio.example.com --proxy external
./tivio up
```

Tivio then serves the web UI, the add-on and the API through one HTTP
gateway (its internal Caddy). You can reach that gateway in two ways:

| From | Address |
| --- | --- |
| A proxy on the host | `http://127.0.0.1:8080` (`TIVIO_PROXY_PORT`, change it with `--proxy-port PORT`) |
| A proxy in Docker on the shared network | `http://tivio-gateway:80` |

`./tivio up` creates the shared Docker network `tivio-proxy`
(`TIVIO_PROXY_NETWORK`) if it does not exist. Installations upgraded from
Nuvio self-host keep the network `nuvio-proxy`, and the gateway still answers
to the old alias `nuvio-gateway` for one release. See
[Upgrade from Nuvio self-host](/Tivio/upgrade-from-nuvio/#your-reverse-proxy).

Your proxy terminates HTTPS and forwards all requests for the hostname to the
gateway. It is responsible for the certificate and its renewal.

### Client addresses

Your proxy must append the client address to `X-Forwarded-For`. All examples
below do. Tivio uses it for its sign-in rate limits and, in this mode, expects
two proxies in front of it: yours and Tivio's own Caddy
(`TIVIO_PROXY_HOPS=2`, written by setup). If requests pass through more
proxies, for example a CDN, see
[`TIVIO_PROXY_HOPS`](/Tivio/reference/configuration/#tivio_proxy_hops).

## Nginx Proxy Manager

If Nginx Proxy Manager runs in Docker, connect its container to the shared
network once:

```sh
docker network connect tivio-proxy <npm-container>
```

Then add a proxy host:

| Field | Value |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | `tivio-gateway` |
| Forward Port | `80` |
| Websockets Support | on |
| SSL | request or select a certificate, enable Force SSL |

On an upgraded installation, use the network `nuvio-proxy` in the command
above. The forward hostname can stay `nuvio-gateway` for now, but switch it to
`tivio-gateway`, because the old alias will be removed in a later release.

If Nginx Proxy Manager runs directly on the host instead, forward to
`127.0.0.1` port `8080`.

## Caddy

Add the hostname to the existing Caddyfile:

```text title="Caddyfile"
tivio.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Caddy handles HTTPS and WebSocket forwarding by itself. A Caddy container on
the shared network uses `reverse_proxy tivio-gateway:80` instead.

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

Traefik in Docker joins the shared network:

```yaml
services:
  traefik:
    networks:
      - default
      - tivio-proxy

networks:
  tivio-proxy:
    external: true
    name: tivio-proxy
```

and uses `http://tivio-gateway:80` as the service URL. If you change
`TIVIO_PROXY_NETWORK` in `.env`, use the new name in the Traefik Compose file.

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

Redirect the matching port `80` hostname to HTTPS in your existing
configuration.

## Verify

Reload the proxy, then test the public route:

```sh
curl https://tivio.example.com/health
./tivio doctor
./tivio credentials
```

`/health` is answered by Tivio's Caddy and always returns `200`.
`/manage/healthz` checks Tivio and its database. Point uptime monitors at one
of these, not at `/`, which redirects to `/manage`.

:::caution[Loopback only]
Keep the gateway on `127.0.0.1` or on the dedicated proxy network. It speaks
plain HTTP and must not be reachable from the internet.
:::

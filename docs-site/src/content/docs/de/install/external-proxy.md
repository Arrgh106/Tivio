---
title: Hinter einem vorhandenen Reverse Proxy
description: Tivio hinter Nginx Proxy Manager, Caddy, Traefik oder Nginx betreiben, die schon HTTPS ausliefern.
---

Standardmäßig erwartet der Tivio-Container einen Reverse Proxy vor sich
(`TIVIO_PROXY_MODE=external`): Nginx Proxy Manager, Caddy, Traefik, Nginx oder
ein Hosting-Panel beendet HTTPS und leitet alle Anfragen für den
Tivio-Hostnamen an den Container weiter. Der Proxy ist für das Zertifikat und
seine Erneuerung zuständig.

## Wohin der Proxy den Verkehr schickt

Der Container liefert Weboberfläche, Add-on und API über einen einzigen
unverschlüsselten HTTP-Port aus, den Container-Port `80`. Dein Proxy erreicht
ihn auf einem von drei Wegen:

| Der Proxy läuft | Adresse | Container |
| --- | --- | --- |
| auf demselben Host, außerhalb von Docker | `http://127.0.0.1:8080` | Port auf Loopback veröffentlicht: `-p 127.0.0.1:8080:80` |
| auf einem anderen Rechner (oder als Unraid-Container im Netz `bridge`) | `http://<Host-IP>:8080`, zum Beispiel `http://192.168.1.10:8080` | Port veröffentlicht: `-p 8080:80` |
| in Docker, in einem gemeinsamen Netz | `http://tivio:80` | im selben Docker-Netz, kein veröffentlichter Port nötig |

Setze `TIVIO_DOMAIN` auf den Hostnamen, den dein Proxy ausliefert, siehe
[Docker-Container](/Tivio/de/install/all-in-one/#den-container-starten).

Für das gemeinsame Netz legst du es einmal an und hängst beide Container
hinein:

```sh
docker network create tivio-net
docker network connect tivio-net tivio
docker network connect tivio-net <proxy-container>
```

(oder du startest Tivio gleich mit `--network tivio-net`).

### Client-Adressen

Dein Proxy muss die Client-Adresse an `X-Forwarded-For` anhängen. Alle
Beispiele unten tun das. Tivio nutzt sie für seine Anmeldegrenzen und erwartet
in diesem Modus zwei Proxys vor sich: deinen und Tivios eigenes Caddy
(`TIVIO_PROXY_HOPS=2`, automatisch gesetzt). Laufen Anfragen durch weitere
Proxys, zum Beispiel ein CDN, siehe
[`TIVIO_PROXY_HOPS`](/Tivio/de/reference/configuration/#tivio_proxy_hops).

:::caution[Nur der Proxy sollte den Port erreichen]
Ein Client, der den HTTP-Port von Tivio direkt erreicht, kann eine beliebige
Adresse in `X-Forwarded-For` schreiben und die Anmeldegrenzen umgehen. Der
Port spricht unverschlüsseltes HTTP: Leite ihn nie ins Internet weiter. Halte
ihn wo möglich auf Loopback oder im gemeinsamen Docker-Netz; ein im LAN
veröffentlichter Port sollte wenigstens für Gäste und andere nicht
vertrauenswürdige Geräte gesperrt sein (Firewall-Regel, VLAN).
:::

## Nginx Proxy Manager

Lege einen Proxy-Host an:

| Feld | Wert |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | die Host-IP (zum Beispiel `192.168.1.10`), oder `tivio` im gemeinsamen Docker-Netz |
| Forward Port | der veröffentlichte Port (zum Beispiel `8080`), oder `80` im gemeinsamen Docker-Netz |
| Websockets Support | an |
| SSL | Zertifikat anfordern oder wählen, Force SSL einschalten |

Auf Unraid siehe [Unraid](/Tivio/de/install/unraid/#nginx-proxy-manager).

## Caddy

Ergänze die vorhandene Caddyfile um den Hostnamen:

```text title="Caddyfile"
tivio.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Caddy kümmert sich selbst um HTTPS und die Weiterleitung von WebSockets. Ein
Caddy-Container im gemeinsamen Netz nimmt stattdessen
`reverse_proxy tivio:80`.

## Traefik

Traefik auf dem Host nutzt eine Konfiguration für den File-Provider mit seinem
vorhandenen Certificate Resolver:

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

Traefik in Docker tritt dem gemeinsamen Netz bei und nimmt `http://tivio:80`
als Service-URL.

## Nginx

Leg diese `map` in den `http`-Abschnitt der Nginx-Hauptkonfiguration:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

Ergänze einen Server-Block für die Tivio-Domain, mit den Zertifikatspfaden
deines ACME-Clients oder Hosting-Panels:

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

Leite den passenden Hostnamen auf Port `80` in deiner vorhandenen
Konfiguration auf HTTPS um.

## Prüfen

Lade den Proxy neu und teste dann die öffentliche Route:

```sh
curl https://tivio.example.com/health
docker exec tivio tivio doctor --public
docker exec tivio tivio credentials
```

`/health` beantwortet Tivios Caddy, immer mit `200`. `/manage/healthz` prüft
Tivio und seine Datenbank. Lass Uptime-Monitore auf eine dieser Adressen
zeigen, nicht auf `/`, das auf `/manage` weiterleitet.

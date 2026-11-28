---
title: Hinter einem vorhandenen Reverse Proxy
description: Tivio hinter Nginx Proxy Manager, Caddy, Traefik oder Nginx betreiben, die schon HTTPS auf den Ports 80 und 443 ausliefern.
---

Nimm den Modus mit externem Proxy, wenn Nginx Proxy Manager, Caddy, Traefik,
Nginx oder ein Hosting-Panel schon HTTPS auf den Ports `80` und `443`
ausliefert.

## Das Tivio-Gateway starten

Lass die Domain auf den Server zeigen, dann richte Tivio ein und starte es:

```sh
./tivio setup --domain tivio.example.com --proxy external
./tivio up
```

Tivio liefert dann Weboberfläche, Add-on und API über ein einziges
HTTP-Gateway aus (sein internes Caddy). Dieses Gateway erreichst du auf zwei
Wegen:

| Von | Adresse |
| --- | --- |
| Einem Proxy auf dem Host | `http://127.0.0.1:8080` (`TIVIO_PROXY_PORT`, änderbar mit `--proxy-port PORT`) |
| Einem Proxy in Docker im gemeinsamen Netz | `http://tivio-gateway:80` |

`./tivio up` legt das gemeinsame Docker-Netz `tivio-proxy`
(`TIVIO_PROXY_NETWORK`) an, falls es noch nicht existiert. Von Nuvio
self-host umgestiegene Installationen behalten das Netz `nuvio-proxy`, und
das Gateway antwortet eine Version lang noch auf den alten Alias
`nuvio-gateway`. Siehe
[Umstieg von Nuvio self-host](/Tivio/de/upgrade-from-nuvio/#dein-reverse-proxy).

Dein Proxy beendet HTTPS und leitet alle Anfragen für den Hostnamen an das
Gateway weiter. Er kümmert sich um das Zertifikat und dessen Erneuerung.

### Client-Adressen

Dein Proxy muss die Client-Adresse an `X-Forwarded-For` anhängen. Alle
Beispiele unten tun das. Tivio braucht sie für die Begrenzung fehlgeschlagener
Anmeldungen und erwartet in diesem Modus zwei Proxys vor sich: deinen und
Tivios eigenes Caddy (`TIVIO_PROXY_HOPS=2`, vom Setup geschrieben). Laufen die
Anfragen durch weitere Proxys, zum Beispiel ein CDN, siehe
[`TIVIO_PROXY_HOPS`](/Tivio/de/reference/configuration/#tivio_proxy_hops).

## Nginx Proxy Manager

Läuft Nginx Proxy Manager in Docker, verbinde seinen Container einmal mit dem
gemeinsamen Netz:

```sh
docker network connect tivio-proxy <npm-container>
```

Dann leg einen Proxy Host an (die Feldnamen sind die der englischen
NPM-Oberfläche):

| Feld | Wert |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | `tivio-gateway` |
| Forward Port | `80` |
| Websockets Support | an |
| SSL | Zertifikat anfordern oder auswählen, Force SSL einschalten |

Auf einer umgestiegenen Installation nimmst du im Befehl oben das Netz
`nuvio-proxy`. Der Forward Hostname darf vorerst `nuvio-gateway` bleiben.
Stell ihn aber auf `tivio-gateway` um, denn der alte Alias fällt in einer
späteren Version weg.

Läuft Nginx Proxy Manager dagegen direkt auf dem Host, leite an `127.0.0.1`
Port `8080` weiter.

## Caddy

Füge den Hostnamen in die vorhandene Caddyfile ein:

```text title="Caddyfile"
tivio.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Caddy kümmert sich selbst um HTTPS und die Weiterleitung von WebSockets. Ein
Caddy-Container im gemeinsamen Netz nutzt stattdessen
`reverse_proxy tivio-gateway:80`.

## Traefik

Traefik auf dem Host nutzt eine Konfiguration über den File-Provider mit
seinem vorhandenen Certificate Resolver:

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

Traefik in Docker tritt dem gemeinsamen Netz bei:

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

und nutzt `http://tivio-gateway:80` als Service-URL. Änderst du
`TIVIO_PROXY_NETWORK` in der `.env`, trag den neuen Namen auch in die
Compose-Datei von Traefik ein.

## Nginx

Setz diese `map` in den `http`-Abschnitt der Nginx-Hauptkonfiguration:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

Füge einen Server-Block für die Tivio-Domain hinzu, mit den Zertifikatspfaden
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

Leite denselben Hostnamen auf Port `80` in deiner vorhandenen Konfiguration
auf HTTPS um.

## Prüfen

Lade den Proxy neu und teste dann die öffentliche Route:

```sh
curl https://tivio.example.com/health
./tivio doctor
./tivio credentials
```

`/health` beantwortet Tivios Caddy, die Antwort ist immer `200`.
`/manage/healthz` prüft Tivio und seine Datenbank. Lass Uptime-Monitore auf
einen dieser Pfade zeigen, nicht auf `/`, das auf `/manage` weiterleitet.

:::caution[Nur Loopback]
Lass das Gateway auf `127.0.0.1` oder im eigenen Proxy-Netz. Es spricht
unverschlüsseltes HTTP und darf aus dem Internet nicht erreichbar sein.
:::

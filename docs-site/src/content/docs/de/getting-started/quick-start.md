---
title: Schnellstart
description: Den Tivio-Container hinter deinem Reverse Proxy starten, Root einrichten und die Apps verbinden.
---

Mit dieser Seite bringst du einen neuen Tivio-Server hinter einem Reverse
Proxy mit HTTPS zum Laufen, etwa Nginx Proxy Manager. Ohne Proxy siehe
[HTTPS-Modus](/Tivio/de/install/all-in-one/#https-modus).

## Voraussetzungen

- Ein 64-Bit-Linux-Server mit Docker (`amd64` oder `arm64`), zum Beispiel
  Unraid
- Ein Reverse Proxy mit HTTPS und eine Domain oder Subdomain, die auf ihn
  zeigt
- Ein leerer Ordner für `/config` auf einer lokalen Platte

## Installieren

**Auf Unraid** legst du den Container mit der Vorlage an, siehe
[Unraid](/Tivio/de/install/unraid/).

**Auf jedem anderen Docker-Host**:

```sh
mkdir -p /srv/tivio
docker run -d --name tivio \
  --restart unless-stopped \
  --stop-timeout 60 \
  -p 127.0.0.1:8080:80 \
  -v /srv/tivio:/config \
  -e TIVIO_DOMAIN=tivio.example.com \
  -e PUID=$(id -u) -e PGID=$(id -g) \
  ghcr.io/arrgh106/tivio:latest
```

Gib die Domain ohne `https://` an. Dasselbe als `compose.yml` und mit einem
Proxy in Docker: [Docker-Container](/Tivio/de/install/all-in-one/#den-container-starten).

Lass danach deinen Reverse Proxy auf den Port des Containers zeigen
([Hinter einem Reverse Proxy](/Tivio/de/install/external-proxy/)) und prüfe
die Installation:

```sh
docker exec tivio tivio doctor --public
docker exec tivio tivio credentials
```

`credentials` zeigt die Adresse der Weboberfläche, die Backend-URL und den
Publishable Key.

## Root einrichten

Verwaltet wird der Server von **Root**, einem eigenen Konto nur für die
Weboberfläche. Du legst es beim ersten Aufruf an:

1. Such den Einrichtungscode im Container-Log: unter Unraid über das
   Log-Symbol des Containers, sonst mit `docker logs tivio`. Oder lass dir nur
   den Code ausgeben:

   ```sh
   docker exec tivio tivio setup-code
   ```

2. Öffne `https://tivio.example.com/manage`. Bis es Root gibt, führt jede
   Seite zur Einrichtung. Gib den Code, einen Benutzernamen (zum Beispiel
   `root`) und ein langes, zufälliges Passwort ein, etwa aus einem
   Passwort-Manager.
3. Du bist als Root angemeldet und siehst die Verwaltung.

Ab dann meldet sich Root auf der normalen Anmeldeseite mit seinem
Benutzernamen an. Ein vergessenes Root-Passwort setzt du mit
`docker exec -it tivio tivio root-password` zurück. Siehe
[Verwaltung](/Tivio/de/guides/administration/#erste-einrichtung).

Als Root legst du die Konten mit Einladungslinks an (auch deines, wenn du
selbst schauen willst) und trägst deine Server zu Hause als Root-Quellen ein.
Siehe [Konten und Profile](/Tivio/de/guides/accounts-and-profiles/) und
[Root-Quellen](/Tivio/de/guides/administration/#root-quellen).

## Wie es weitergeht

1. [Trag deine Quellen ein](/Tivio/de/guides/administration/#root-quellen),
   vergib ihre Zugänge und weise sie Profilen zu.
2. [Verbinde die Apps](/Tivio/de/guides/connect-apps/) mit deinem Server.
3. [Erstelle eine Sicherung](/Tivio/de/operations/backup-restore/) und bewahre
   `/config/secrets.env` sicher auf.

Mit `docker exec tivio tivio doctor` kannst du die Installation jederzeit
prüfen.

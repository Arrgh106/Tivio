---
title: Schnellstart
description: Den Tivio-Container hinter deinem Reverse Proxy starten, den ersten Admin anlegen und die Apps verbinden.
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

## Den ersten Admin anlegen

Die öffentliche Registrierung ist aus, deshalb braucht das erste Konto einen
zusätzlichen Schritt:

1. Leg dein Konto einmal an. Hast du ein Nuvio-Cloud-Konto, übernimm es mit
   `docker exec -it tivio tivio import-account`. Sonst setz die
   Container-Variable `DISABLE_SIGNUP=false`, registriere dich in einer
   Nuvio-App bei diesem Server und entferne die Variable danach wieder.
2. Setz die Container-Variable `TIVIO_BOOTSTRAP_ADMIN_EMAIL=<deine Adresse>`
   und erstelle den Container neu. Bei jedem Start macht Tivio dieses Konto
   zum Super-Admin, wenn genau ein bestätigtes, nicht gesperrtes Konto diese
   Adresse hat.
3. Öffne `https://tivio.example.com/manage` und melde dich an. Danach kannst
   du `TIVIO_BOOTSTRAP_ADMIN_EMAIL` wieder leeren.

Alle weiteren Konten legst du in der Weboberfläche mit Einladungslinks an.
Siehe [Konten und Profile](/Tivio/de/guides/accounts-and-profiles/).

## Wie es weitergeht

1. [Füge deine Quellen hinzu](/Tivio/de/guides/sources/) und weise sie Profilen
   zu.
2. [Verbinde die Apps](/Tivio/de/guides/connect-apps/) mit deinem Server.
3. [Erstelle eine Sicherung](/Tivio/de/operations/backup-restore/) und bewahre
   `/config/secrets.env` sicher auf.

Mit `docker exec tivio tivio doctor` kannst du die Installation jederzeit
prüfen.

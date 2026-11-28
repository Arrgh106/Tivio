---
title: Schnellstart
description: Tivio mit Docker Compose installieren, den ersten Admin anlegen und die Apps verbinden.
---

Mit dieser Seite bringst du einen neuen Tivio-Server mit HTTPS über das
mitgelieferte Caddy zum Laufen. Belegt schon ein anderer Reverse Proxy die
Ports 80 und 443, lies zuerst
[Hinter einem vorhandenen Reverse Proxy](/Tivio/de/install/external-proxy/).

## Voraussetzungen

- Ein 64-Bit-Linux-Server (`amd64` oder `arm64`)
- Docker Engine mit Docker Compose 2.23 oder neuer
- Git, OpenSSL und curl
- Eine Domain oder Subdomain, die auf den Server zeigt (ein `A`- oder
  `AAAA`-Eintrag)
- Die Ports `80` und `443` aus dem Internet erreichbar, für Caddy und sein
  Zertifikat

## Installieren

```sh
git clone https://github.com/Arrgh106/Tivio
cd Tivio
./tivio setup --domain tivio.example.com
./tivio up
./tivio credentials
```

- `./tivio setup` erzeugt die Geheimnisse, schreibt die `.env` und richtet die
  Domain ein. Gib den Hostnamen ohne `https://` an.
- `./tivio up` startet den Stack, spielt die Datenbank-Migrationen ein, legt
  die mitgelieferten Dateien an und führt die Gesundheitsprüfungen aus. Caddy
  holt das HTTPS-Zertifikat.
- `./tivio credentials` zeigt die Adresse der Weboberfläche, die Backend-URL
  und den Publishable Key.

Ohne `--domain` läuft Tivio im lokalen Modus unter `http://localhost:3000`.
Siehe [Docker Compose](/Tivio/de/install/docker-compose/#lokaler-modus).

## Den ersten Admin anlegen

Die öffentliche Registrierung ist aus, deshalb braucht das erste Konto einen
zusätzlichen Schritt:

1. Leg dein Konto einmal an. Hast du ein Nuvio-Cloud-Konto, übernimm es mit
   `./tivio import-account`. Sonst setz `DISABLE_SIGNUP=false` in der `.env`,
   starte `./tivio up`, registriere dich in einer Nuvio-App bei diesem Server,
   setz danach wieder `DISABLE_SIGNUP=true` und starte `./tivio up`.
2. Setz `TIVIO_BOOTSTRAP_ADMIN_EMAIL=<deine Adresse>` in der `.env` und starte
   `./tivio up`. Bei jedem Start macht Tivio dieses Konto zum Admin, wenn
   genau ein bestätigtes, nicht gesperrtes Konto diese Adresse hat.
3. Öffne `https://tivio.example.com/manage` und melde dich an. Danach kannst
   du `TIVIO_BOOTSTRAP_ADMIN_EMAIL` wieder leeren.

Alle weiteren Konten legst du in der Weboberfläche mit Einladungslinks an.
Siehe [Konten und Profile](/Tivio/de/guides/accounts-and-profiles/).

## Wie es weitergeht

1. [Füge deine Quellen hinzu](/Tivio/de/guides/sources/) und weise sie Profilen
   zu.
2. [Verbinde die Apps](/Tivio/de/guides/connect-apps/) mit deinem Server.
3. [Erstelle eine Sicherung](/Tivio/de/operations/backup-restore/) und bewahre
   die `.env` sicher auf.

Mit `./tivio doctor` kannst du die Installation jederzeit prüfen.

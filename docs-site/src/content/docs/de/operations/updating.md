---
title: Aktualisieren
description: Zuerst sichern, dann den Checkout aktualisieren, das Image holen oder bauen und ./tivio up starten.
---

## So läuft ein Update ab

1. **Zuerst sichern**, solange der Checkout noch zum laufenden Stack passt:

   ```sh
   ./tivio backup
   ```

2. **Den Checkout aktualisieren:**

   ```sh
   git pull --ff-only
   ```

3. **Die neuen Images holen.** Mit dem veröffentlichten Image (der Standard,
   `TIVIO_IMAGE=ghcr.io/arrgh106/tivio:latest`):

   ```sh
   ./tivio pull
   ```

   Mit einem lokal gebauten Image (`TIVIO_IMAGE=tivio:local`) baust du es
   stattdessen neu:

   ```sh
   docker build -t tivio:local services/tivio
   ```

4. **Starten:**

   ```sh
   ./tivio up
   ```

   `./tivio up` startet zuerst die Backend-Dienste, spielt ausstehende
   Migrationen ein, setzt die Datenbankrolle von Tivio und startet erst dann
   Tivio und Caddy. Am Ende führt es die Gesundheitsprüfungen aus.

Starte nach einem Update `./tivio up`, bevor du andere Befehle wie
`./tivio backup` ausführst.

## Zurückrollen

Ein Backup lässt sich nur in dieselbe Version zurückspielen, mit der es
erstellt wurde: `./tivio restore` lehnt ein Backup ab, dessen Anzahl an
Datenbank-Migrationen von der aktuellen Datenbank abweicht. Willst du auf eine
frühere Version zurück, checke die vorherige Version aus, starte mit einer
frischen Datenbank, führe `./tivio up` aus und spiele dann das Backup ein:

```sh
./tivio restore BACKUP --yes
```

## Image von GHCR

`ghcr.io/arrgh106/tivio` wird für `linux/amd64` und `linux/arm64` gebaut und
bei jedem Push auf `main` veröffentlicht, der den Tivio-Dienst ändert.

Scheitert `./tivio pull` mit `unauthorized` oder `denied`, ist das Paket
(noch) nicht öffentlich. Melde dich mit einem GitHub-Token an, das Pakete
lesen darf:

```sh
docker login ghcr.io -u <github-user>   # password: a token with read:packages
```

oder bau das Image lokal.

## Lokales Image

```sh
docker build -t tivio:local services/tivio
```

Setz dann `TIVIO_IMAGE=tivio:local` in der `.env` und starte `./tivio up`.
Bau nach jedem Update des Checkouts neu, denn `./tivio pull` kann einen
lokalen Tag nicht herunterladen. Der Build braucht weder Node noch Tailwind.
Ein erster Build dauert ein paar Minuten.

## Zeitzonenregeln

Die Zeitzonenregeln für `TIVIO_TIMEZONE` sind ins Image eingebaut. Ändern
sich die Regeln deiner Zone, hol ein neueres Image oder bau es neu.

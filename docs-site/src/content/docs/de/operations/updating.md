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

3. **Die neuen Images holen.** Hol die festgelegten Images und bau Tivio
   aus dem Checkout neu ([Tivio-Image](#tivio-image)):

   ```sh
   ./tivio pull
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

## Tivio-Image

Das veröffentlichte Image `ghcr.io/arrgh106/tivio` ist das
[All-in-One-Image](/Tivio/de/install/all-in-one/), nicht der Tivio-Dienst des
Compose-Stacks. Compose führt einen lokalen Build von `services/tivio` aus
(`TIVIO_IMAGE=tivio:local` aus `versions.env`):

```sh
docker build -t tivio:local services/tivio
```

Bau nach jedem Update des Checkouts neu, denn `./tivio pull` lädt keinen
lokalen Tag herunter. Der Build braucht weder Node noch Tailwind. Ein erster
Build dauert ein paar Minuten.

## Zeitzonenregeln

Die Zeitzonenregeln für `TIVIO_TIMEZONE` sind ins Image eingebaut. Ändern
sich die Regeln deiner Zone, hol ein neueres Image oder bau es neu.

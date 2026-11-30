---
title: Aktualisieren
description: Zuerst sichern, dann das neue Image holen und den Container neu erstellen; die Migrationen laufen beim Start.
---

## So aktualisierst du

1. **Sichere zuerst:**

   ```sh
   docker exec tivio tivio backup
   ```

2. **Hol das neue Image und erstelle den Container** mit denselben
   Einstellungen neu:

   - **Unraid:** auf der Docker-Seite **Check for Updates**, dann
     **apply update**.
   - **`docker run`:** Hol das Image, entferne den Container und führe
     denselben `docker run`-Befehl wie bisher aus (die Daten bleiben in
     `/config`):

     ```sh
     docker pull ghcr.io/arrgh106/tivio:latest
     docker stop tivio && docker rm tivio
     ```

     Starte ihn danach mit demselben Befehl wie bisher, siehe
     [Mit `docker run`](/Tivio/de/install/all-in-one/#mit-docker-run).

   - **`compose.yml`:** `docker compose pull && docker compose up -d`.

3. **Prüfe es:** Beim Start spielt der Container ausstehende
   Datenbank-Migrationen ein und bringt die Datenbank-Erweiterungen auf den
   Stand des Images, bevor er Tivio startet. Führe danach aus:

   ```sh
   docker exec tivio tivio doctor
   ```

## Image-Tags

`ghcr.io/arrgh106/tivio:latest` ist die aktuelle Version von `main`. Jede
Version gibt es außerdem als `ghcr.io/arrgh106/tivio:sha-<commit>`, zum
Beispiel, um bei einer Version zu bleiben oder zu ihr zurückzugehen.

## Zurück zur alten Version

Eine Sicherung lässt sich nur in dieselbe Version einspielen, mit der sie
gemacht wurde: Die Wiederherstellung lehnt eine Sicherung ab, deren Zahl von
Datenbank-Migrationen von der aktuellen Datenbank abweicht. Auch die
Datenbank einer neueren Version kann ein älteres Image nicht einfach
übernehmen. So gehst du zurück:

1. Finde die Version der Sicherung, die du vor dem Update gemacht hast: die
   Zeile `GIT_COMMIT=` in ihrer `manifest.env`.
2. Stoppe den Container und schieb seinen `/config`-Ordner beiseite (behalte
   ihn).
3. Starte das Image `ghcr.io/arrgh106/tivio:sha-<dieser Commit>` mit einem
   neuen, leeren `/config`, in dem Schlüssel und Sicherung liegen, und spiel
   die Sicherung ein, wie unter
   [Auf einen anderen Host umziehen](/Tivio/de/operations/backup-restore/#auf-einen-anderen-host-umziehen).
   Auf Unraid trägst du dieses Image im Feld **Repository** der Vorlage ein.
   Das frühere Image `ghcr.io/arrgh106/tivio-aio` (Sicherungen von vor Commit
   `e90faab`) wird nicht mehr veröffentlicht; nimm ein `tivio`-Image mit
   derselben Zahl von Migrationen.

## Zeitzonenregeln

Die Zeitzonenregeln für `TIVIO_TIMEZONE` sind ins Image eingebaut. Ändern
sich die Regeln deiner Zone, hol ein neueres Image.

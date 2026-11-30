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

:::note[Update auf das Root-Konto]
Der erste Start einer Version mit Root-Konto versetzt die Weboberfläche in
den Einrichtungsmodus, und das bisherige Admin-Konto wird ein normales Konto.
Seine Quellen mit einer internen Adresse oder einem Hostnamen, der ins
Heimnetz auflöst, liefern sofort keine Streams mehr, bis Root sie als
Root-Quellen neu anlegt. Reihenfolge: Update → Einrichtungscode aus dem Log →
Root einrichten → Server zu Hause als Root-Quellen neu anlegen und zuweisen →
alte Quellen löschen → `TIVIO_BOOTSTRAP_ADMIN_EMAIL` entfernen. Siehe
[Umstieg von einer älteren Version](/Tivio/de/guides/administration/#umstieg-von-einer-älteren-version).
:::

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

Zurück über das Update auf das Root-Konto geht nur so: mit der Sicherung von
vor diesem Update, wiederhergestellt im älteren Image. Ein älteres Image kann
die Datenbank auf demselben `/config` nicht nutzen.

Stellst du bei anderen Updates das Image stattdessen auf demselben `/config`
zurück, ohne Wiederherstellung, führ vorher im laufenden Container aus:

```sh
docker exec tivio tivio prepare-rollback --yes
```

Auth, REST-API und Storage melden sich mit eigenen Passwörtern an der
Datenbank an (`AUTH_DB_PASSWORD`, `REST_DB_PASSWORD`, `STORAGE_DB_PASSWORD`
in `secrets.env`). Images von vor diesen Passwörtern melden sie mit
`POSTGRES_PASSWORD` an, sie würden also nicht starten. Der Befehl gibt den
drei Datenbankrollen wieder dieses Passwort und stoppt die Dienste; danach
stoppst du den Container und startest das ältere Image. Willst du doch bei
der aktuellen Version bleiben, starte stattdessen den Container neu: Sein
Start gibt den Rollen wieder ihre eigenen Passwörter. Mit einem neuen,
leeren `/config` (die Schritte oben) ist das nicht nötig.

## Zeitzonenregeln

Die Zeitzonenregeln für `TIVIO_TIMEZONE` sind ins Image eingebaut. Ändern
sich die Regeln deiner Zone, hol ein neueres Image.

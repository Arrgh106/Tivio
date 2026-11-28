---
title: Umstieg von Nuvio self-host
description: Was der Umstieg von Nuvio self-host auf Tivio automatisch erledigt, was gleich bleibt und was du an deinem Reverse Proxy prüfen solltest.
---

Tivio basiert auf Nuvio self-host. Eine bestehende Installation behält ihre
Daten, ihre Geheimnisse, ihre Backend-URL und die Verbindung zu deinem Reverse
Proxy. Die Apps funktionieren ohne Änderung weiter.

## Schritte

1. **Mit dem alten Startskript sichern**, bevor du den Checkout anfasst:

   ```sh
   ./nuvio backup
   ```

2. **Den Checkout aktualisieren.** Zeigt er noch auf ein anderes Repository,
   stell ihn zuerst auf Tivio um:

   ```sh
   git remote set-url origin https://github.com/Arrgh106/Tivio
   git pull --ff-only
   ```

   Lehnt `git pull --ff-only` ab, hat der Checkout Commits, die Tivio nicht
   hat. Kläre das, bevor du weitermachst.

3. **Das Image holen.** Starte `./tivio pull` für das veröffentlichte Image
   oder bau ein lokales mit `docker build -t tivio:local services/tivio` neu,
   wenn in der `.env` `TIVIO_IMAGE=tivio:local` steht (siehe
   [Aktualisieren](/Tivio/de/operations/updating/)).

4. **Mit dem neuen Startskript starten:**

   ```sh
   ./tivio up
   ```

5. **Prüfen:**

   ```sh
   ./tivio doctor
   ```

## Was `./tivio` automatisch erledigt

Beim ersten Aufruf stellt das Startskript vor allem anderen die alte
Installation um:

- **Einstellungen.** Jede Zeile `NUVIO_X` in der `.env` wird zu `TIVIO_X`, mit
  demselben Wert. Gibt es beide, gewinnt der Wert von `TIVIO_X`, und die Zeile
  `NUVIO_X` wird entfernt. Kommentare und die Reihenfolge der übrigen Zeilen
  bleiben, wie sie sind.
- **Eine Sicherungskopie der `.env`.** Die vorherige Datei bleibt als
  `.env.bak-<time>` erhalten.
- **Volumes.** `TIVIO_VOLUME_PREFIX=nuvio` wird ergänzt, damit Tivio die
  vorhandenen Docker-Volumes `nuvio_*` nutzt. Es werden keine Daten kopiert.
  Eine Installation gilt auch dann als alt, wenn sie keine `NUVIO_*`-Zeilen
  hat, aber ein Docker-Volume `nuvio_storage-data` existiert.
- **Proxy-Netz.** Im Modus mit externem Proxy wird
  `TIVIO_PROXY_NETWORK=nuvio-proxy` ergänzt, wenn kein Netz gesetzt war. Das
  alte Netz bleibt also in Gebrauch.
- **Alte Container.** Das Compose-Projekt heißt jetzt `tivio`. Die Container
  des früheren Projekts `nuvio` (`nuvio-<service>-1`) werden entfernt, damit
  die neuen die Ports übernehmen können. Die Volumes bleiben. Die neuen
  Container heißen `tivio-<service>-1`.

Die Umstellung läuft nur, wenn sich etwas ändern muss. Ein zweiter Aufruf
ändert nichts.

## Was gleich bleibt

- Deine Daten: Datenbank, hochgeladene Dateien, Caddy-Zertifikate.
- Alle Geheimnisse in der `.env`, auch `TIVIO_SECRET_KEY`.
- Die Backend-URL, der Publishable Key und der Discovery-Endpunkt
  `/.well-known/nuvio`. Die Apps bemerken die Umbenennung nicht.
- Build-Einstellungen der Apps wie `NUVIO_SUPABASE_URL` in den
  Nuvio-App-Projekten. Sie gehören zu den Apps und behalten ihre Namen.
- Deine Sicherungen. Alte Sicherungen mit dem Namen `nuvio-…` stellt
  `./tivio restore` genauso wieder her wie neue (`tivio-…`), samt Prüfsummen.

## Alte Namen, die noch eine Version lang funktionieren

| Alt | Neu |
| --- | --- |
| `./nuvio <command>` | `./tivio <command>`. `./nuvio` reicht jeden Befehl weiter und gibt einen Hinweis aus. |
| `NUVIO_*` in der `.env` | `TIVIO_*`, automatisch übernommen |
| Gateway-Alias `nuvio-gateway` | `tivio-gateway` |
| Sicherungen `backups/nuvio-…` | `backups/tivio-…` |

Stell Skripte, Cron-Jobs und deine Proxy-Konfiguration auf die neuen Namen um.
Die alten fallen in einer späteren Version weg.

## Dein Reverse Proxy

Betroffen ist nur der Modus mit externem Proxy. Das mitgelieferte Caddy
braucht keine Änderung.

- **Proxy auf dem Host** (leitet an `127.0.0.1:8080` weiter): Es ändert sich
  nichts.
- **Proxy in Docker**, zum Beispiel Nginx Proxy Manager oder Traefik: Das Netz
  bleibt `nuvio-proxy`, und dein Proxy-Container bleibt damit verbunden. Das
  Gateway antwortet in diesem Netz sowohl auf `nuvio-gateway` als auch auf
  `tivio-gateway`.

Stell in Nginx Proxy Manager den **Forward Hostname** des Proxy Hosts bei
Gelegenheit von `nuvio-gateway` auf `tivio-gateway` um. Der Port bleibt `80`.
Sonst ändert sich nichts, und das Netz darf seinen alten Namen behalten.

Die vollständige Konfiguration steht unter
[Hinter einem vorhandenen Reverse Proxy](/Tivio/de/install/external-proxy/).

## Wenn etwas schiefgeht

Stell die Sicherung aus Schritt 1 mit dem neuen Startskript wieder her:

```sh
./tivio restore backups/nuvio-<time>-<id> --yes
```

`./tivio restore` erstellt vorher eine Sicherheitskopie des aktuellen Stands.
Siehe [Sichern und wiederherstellen](/Tivio/de/operations/backup-restore/).

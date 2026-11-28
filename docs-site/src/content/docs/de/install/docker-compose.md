---
title: Docker Compose
description: Tivio mit Docker Compose und dem Startskript ./tivio installieren, mit HTTPS oder im lokalen Modus.
---

Tivio läuft als eine einzige Docker-Compose-Installation, gesteuert vom
Startskript `./tivio` im Repository. Nimm eine Domain, wenn sich Apps von
anderen Geräten verbinden sollen, oder den lokalen Modus zum Ausprobieren und
für den Zugriff per SSH.

## Voraussetzungen

- Ein 64-Bit-Linux-Server (`amd64` oder `arm64`)
- Docker Engine mit Docker Compose v2
- Git, OpenSSL und curl
- `jq`, wenn du ein Nuvio-Cloud-Konto übernehmen willst

Das mitgelieferte Caddy belegt die TCP-Ports `80` und `443`. Läuft auf dem
Server schon ein Reverse Proxy auf diesen Ports, nimm den
[Modus mit externem Proxy](/Tivio/de/install/external-proxy/). Die Ports
`3000`, `8000`, `5432` und `6543` bleiben privat. Ist ein benötigter
Proxy-Port belegt, nennt das Setup den Prozess, der ihn nutzt, bevor es
irgendeine Konfiguration schreibt.

## HTTPS mit einer Domain

1. **Domain auf den Server zeigen lassen.** Leg einen `A`-Eintrag für IPv4
   oder einen `AAAA`-Eintrag für IPv6 an:

   ```text
   tivio.example.com -> your server IP
   ```

2. **Repository klonen.**

   ```sh
   git clone https://github.com/Arrgh106/Tivio
   cd Tivio
   ```

3. **Tivio einrichten.** Gib den Hostnamen in der Form `tivio.example.com` an:

   ```sh
   ./tivio setup --domain tivio.example.com
   ```

   Das Setup erzeugt die Geheimnisse der Installation, schreibt die `.env`
   (Dateirechte `0600`) und richtet die Domain ein. Eine vorhandene `.env`
   überschreibt es nicht.

4. **Tivio starten.**

   ```sh
   ./tivio up
   ```

   Beim ersten Start richtet Tivio die Datenbank ein, spielt die Migrationen
   ein, legt die mitgelieferten Dateien an und führt die
   Gesundheitsprüfungen aus. Caddy holt und erneuert das HTTPS-Zertifikat.

5. **Verbindungsdaten abrufen.**

   ```sh
   ./tivio credentials
   ```

   ```text
   Tivio web UI:      https://tivio.example.com/manage
   Backend URL:       https://tivio.example.com
   Discovery endpoint: https://tivio.example.com/.well-known/nuvio
   Publishable key:   <generated public key>
   ```

Öffne die Weboberfläche und [lege den ersten Admin an](/Tivio/de/guides/accounts-and-profiles/#der-erste-admin).
Die Domain-Wurzel `/` leitet auf `/manage` weiter.

## Lokaler Modus

```sh
git clone https://github.com/Arrgh106/Tivio
cd Tivio
./tivio setup
./tivio up
./tivio credentials
```

Der lokale Modus nutzt:

```text
Tivio web UI:      http://localhost:3000/manage
Backend URL:       http://localhost:8000
```

Beide Ports lauschen nur auf `127.0.0.1`. Um von deinem Rechner aus einen
entfernten Server zu erreichen, öffne einen SSH-Tunnel:

```sh
ssh -L 3000:localhost:3000 -L 8000:localhost:8000 user@server
```

Richte eine Domain ein, bevor du ein Handy, einen Fernseher oder ein anderes
Gerät verbindest.

## Domain später hinzufügen

Lass die Domain auf den Server zeigen und wechsle dann auf das mitgelieferte
Caddy:

```sh
./tivio down
./tivio set-domain tivio.example.com
./tivio up
./tivio credentials
```

Oder nimm stattdessen einen vorhandenen Reverse Proxy:

```sh
./tivio down
./tivio set-domain tivio.example.com --proxy external
./tivio up
```

Beim Wechsel der Domain bleiben Datenbank, Dateien und Geheimnisse erhalten.
Nach der Änderung der URL müssen sich die Apps unter Umständen neu anmelden.

## Setup-Optionen

| Option | Wirkung |
| --- | --- |
| `--domain HOST` | HTTPS-Installation für diesen Hostnamen |
| `--proxy bundled\|external` | Mitgeliefertes Caddy (Standard mit Domain) oder ein [vorhandener Reverse Proxy](/Tivio/de/install/external-proxy/) |
| `--proxy-port PORT` | Loopback-Port des Gateways im externen Modus (Standard `8080`) |
| `--catalog-url URL` | Ein anderer Standardkatalog (`DEFAULT_CATALOG_URL`) |
| `--with-studio` | Supabase Studio einschalten (`COMPOSE_PROFILES`) |
| `--with-realtime` | Den Realtime-Dienst einschalten (`COMPOSE_PROFILES`) |
| `--import-account`, `--no-import-account` | Nach dem ersten `./tivio up` ein Nuvio-Cloud-Konto übernehmen oder die Frage überspringen |

Für ein lokal gebautes Image (`TIVIO_IMAGE=tivio:local` in der `.env`) führst du vor `./tivio up` zuerst `docker build -t tivio:local services/tivio` aus, sonst versucht Compose, es herunterzuladen.

## Befehle des Startskripts

| Befehl | Zweck |
| --- | --- |
| `./tivio setup [options]` | Lokale oder HTTPS-Installation einrichten |
| `./tivio set-domain HOST [--proxy bundled\|external] [--proxy-port PORT]` | Eine bestehende Installation auf HTTPS umstellen |
| `./tivio up` | Starten, migrieren, Dateien anlegen und prüfen |
| `./tivio down` | Den Stack anhalten, ohne Daten zu löschen |
| `./tivio restart` | Den Stack neu starten |
| `./tivio status` | Status der Dienste anzeigen |
| `./tivio logs [SERVICE]` | Logs verfolgen |
| `./tivio migrate` | Migrationen einspielen und Dateien anlegen |
| `./tivio configure` | Instanz-Einstellungen aus der `.env` übernehmen |
| `./tivio doctor` | Tivio, Discovery, Auth, REST, Storage und Functions prüfen |
| `./tivio credentials` | Daten für Tivio, die Apps und Studio anzeigen |
| `./tivio import-account [--email EMAIL] [--yes]` | Ein offizielles Nuvio-Konto übernehmen |
| `./tivio backup` | Datenbank (mit Tivio) und lokalen Storage sichern |
| `./tivio restore BACKUP_DIR --yes` | Datenbank und lokalen Storage wiederherstellen |
| `./tivio pull` | Die festgelegten Container-Images herunterladen |

Das Compose-Projekt heißt `tivio`, die Container heißen also
`tivio-<service>-1`, zum Beispiel `tivio-tivio-1`, `tivio-db-1` oder
`tivio-caddy-1`.

## Wo die Daten liegen

| Was | Wo |
| --- | --- |
| Einstellungen und Geheimnisse | `.env` im Checkout |
| Datenbank | `volumes/db/data/` im Checkout |
| Hochgeladene Dateien (Avatare, Cover) | Docker-Volume `tivio_storage-data` |
| Caddy-Zertifikate | Docker-Volumes `tivio_caddy-data`, `tivio_caddy-config` |
| Sicherungen | `backups/` im Checkout |

## Wie es weitergeht

- [Konten und Profile](/Tivio/de/guides/accounts-and-profiles/)
- [Quellen](/Tivio/de/guides/sources/)
- [Apps verbinden](/Tivio/de/guides/connect-apps/)
- [Sichern und wiederherstellen](/Tivio/de/operations/backup-restore/)

---
title: Docker-Container
description: Tivio als einen Docker-Container auf jedem 64-Bit-Linux-Host betreiben, mit docker run oder einer compose.yml mit einem Dienst.
---

Das Image `ghcr.io/arrgh106/tivio` führt das komplette Tivio-Backend in einem
einzigen Container aus: Datenbank, Anmeldung, API-Gateway, Storage,
Bild-Proxy, Edge Functions und die Tivio-Weboberfläche. Es steht für `amd64`
und `arm64` bereit. Auf Unraid nimmst du die Vorlage, siehe
[Unraid](/Tivio/de/install/unraid/). Diese Seite behandelt alle anderen
Docker-Hosts und das, was überall gleich ist.

## Was du brauchst

- Ein 64-Bit-Linux-System mit Docker (`amd64` oder `arm64`). Auf einem
  Raspberry Pi heißt das: ein 64-Bit-Betriebssystem. Ein 32-Bit-System kann
  das Image nicht starten.
- Einen Reverse Proxy für HTTPS, zum Beispiel Nginx Proxy Manager, Caddy,
  Traefik oder Nginx, und eine Domain, die darauf zeigt. Ohne Proxy nimmst du
  den [HTTPS-Modus](#https-modus).
- Einen leeren Ordner für `/config` auf einer lokalen Platte. Ein Netz- oder
  FUSE-Dateisystem ist langsam und kann das Datei-Locking der Datenbank
  stören.

## Den Container starten

Der Container braucht einen Ordner für `/config`, einen veröffentlichten Port
(Container-Port `80`), deine Domain und ein Stop-Timeout von 60 Sekunden.
`PUID` und `PGID` sind Benutzer und Gruppe, denen `/config` auf dem Host
gehört (`id -u`, `id -g`).

### Mit `docker run`

```sh
mkdir -p /srv/tivio
docker run -d --name tivio \
  --restart unless-stopped \
  --stop-timeout 60 \
  -p 8080:80 \
  -v /srv/tivio:/config \
  -e TIVIO_DOMAIN=tivio.example.com \
  -e PUID=1000 -e PGID=1000 \
  -e TZ=Europe/Berlin \
  ghcr.io/arrgh106/tivio:latest
```

### Mit einer `compose.yml`

Derselbe Container als einzelner Compose-Dienst, für Hosts, auf denen du
Container mit `docker compose` verwaltest:

```yaml title="compose.yml"
services:
  tivio:
    image: ghcr.io/arrgh106/tivio:latest
    container_name: tivio
    restart: unless-stopped
    stop_grace_period: 60s
    ports:
      - "8080:80"
    volumes:
      - /srv/tivio:/config
    environment:
      TIVIO_DOMAIN: tivio.example.com
      PUID: "1000"
      PGID: "1000"
      TZ: Europe/Berlin
```

Starte ihn mit `docker compose up -d`. `stop_grace_period` ist der
Compose-Name für `--stop-timeout`.

### Beim ersten Start

Der erste Start dauert eine Minute: Die Datenbank wird angelegt und die
Migrationen laufen. Tivio erzeugt seine Schlüssel und legt sie in
`/config/secrets.env` ab. Der Container ist bereit, wenn das hier keinen
Fehler meldet:

```sh
docker exec tivio tivio doctor
```

Behalte den Namen `tivio`: Die Befehle dieser Dokumentation nutzen ihn. Lass
deinen Reverse Proxy auf `http://<Host-IP>:8080` zeigen, siehe
[Hinter einem Reverse Proxy](/Tivio/de/install/external-proxy/).

Öffne die Weboberfläche über die öffentliche Adresse, zum Beispiel
`https://tivio.example.com/manage` (`docker exec tivio tivio credentials`
gibt sie aus), nicht über `http://<Host-IP>:8080`. Tivio nimmt das
Anmeldeformular nur von seiner öffentlichen Adresse an (`TIVIO_PUBLIC_URL`,
aus `TIVIO_DOMAIN` abgeleitet); über den Host-Port scheitert die Anmeldung mit
„Die Anfrage kam nicht von dieser Seite“. Der veröffentlichte Port ist nur für
den Reverse Proxy da.

:::caution[Nur der Proxy sollte den Port erreichen]
Tivio begrenzt fehlgeschlagene Anmeldungen je Client-IP und liest diese IP aus
`X-Forwarded-For`; es vertraut dabei zwei Stationen (deinem Proxy und dem
eigenen Caddy). Ein Client, der den veröffentlichten Port direkt aufruft, kann
eine beliebige Adresse in diesen Header schreiben und die Begrenzung umgehen.
Leite den Port nie ins Internet weiter. Läuft der Proxy auf demselben Host,
veröffentliche den Port nur auf Loopback (`-p 127.0.0.1:8080:80`). Läuft der
Proxy in Docker, leg beide Container in ein gemeinsames Docker-Netz und
veröffentliche gar keinen Port: Der Proxy leitet dann an `tivio`, Port `80`,
weiter.
:::

Das Stop-Timeout ist wichtig: Beim Stoppen schreibt Postgres einen Checkpoint
und fährt sauber herunter. Die 10 Sekunden von Docker können es auf einer
langsamen Platte oder einem Raspberry Pi mitten im Herunterfahren beenden;
der nächste Start spielt dann das Write-ahead-Log ab, was funktioniert, aber
länger dauert.

### Ohne Domain

Setze statt `TIVIO_DOMAIN` die Variable `TIVIO_PUBLIC_URL` (zum Beispiel
`http://192.168.1.10:8080`). Steht kein Reverse Proxy davor, setze zusätzlich
`TIVIO_PROXY_HOPS=1`. Die Weboberfläche öffnest du dann genau unter dieser
Adresse (`http://192.168.1.10:8080/manage`).

## Root einrichten

Verwaltet wird der Server von **Root**, einem eigenen Konto für die
Weboberfläche (keine Profile, keine Anmeldung in den Apps). Beim ersten Start
schreibt der Container einen **Einrichtungscode** ins Log, in einer Zeile mit
`TIVIO EINRICHTUNGSCODE`:

```sh
docker logs tivio
docker exec tivio tivio setup-code   # gibt nur den Code aus
```

Öffne die Weboberfläche über die öffentliche Adresse
(`https://<deine Domain>/manage` oder deine `TIVIO_PUBLIC_URL` gefolgt von
`/manage`; `tivio credentials` gibt sie aus). Bis es Root gibt, führt jede
Seite zur Einrichtung: Code, Benutzername (zum Beispiel `root`) und ein
langes, zufälliges Passwort eingeben, etwa aus einem Passwort-Manager. Danach
meldet sich Root auf der normalen Anmeldeseite mit seinem Benutzernamen an.
Root-Passwort vergessen:

```sh
docker exec -it tivio tivio root-password
```

Details: [Verwaltung](/Tivio/de/guides/administration/#erste-einrichtung).
Root legt alle anderen Konten mit Einladungslinks an. Dein Nuvio-Cloud-Konto
übernimmst du mit `docker exec -it tivio tivio import-account`.

`docker exec tivio tivio credentials` gibt Backend-Adresse und
Publishable Key für die Apps aus, siehe [Apps verbinden](/Tivio/de/guides/connect-apps/).

## HTTPS-Modus

Ohne Reverse Proxy kann der Container ein eigenes Zertifikat holen. Er braucht
dafür die Ports 80 und 443 für sich allein. Gib ihm also eine eigene
IP-Adresse (ein macvlan- oder ipvlan-Netz, `br0` in Unraid) oder
veröffentliche beide Ports, wenn nichts anderes auf dem Host sie nutzt. Setze:

| Variable | Wert |
| --- | --- |
| `TIVIO_PROXY_MODE` | `bundled` |
| `TIVIO_DOMAIN` | dein Hostname, zum Beispiel `tivio.example.com` |

Veröffentliche die Ports `80` und `443` (`-p 80:80 -p 443:443`), lass die
Domain auf diese Adresse zeigen und mach die Ports aus dem Internet
erreichbar. Caddy fordert das Zertifikat an und legt es in `/config/caddy` ab.
In diesem Modus steht genau ein Proxy (Caddy) vor Tivio; `TIVIO_PROXY_HOPS`
wird automatisch auf `1` gesetzt.

:::caution[Host-Netzwerk vermeiden]
Mit `--network host` hören alle internen Dienste des Containers auf dem
Loopback-Interface des Hosts:

| Port | Dienst |
| --- | --- |
| `3000` | PostgREST (sein Admin-Port `3001` auf `::1`) |
| `5000` | Storage |
| `5001` | imgproxy |
| `5432` | Postgres |
| `8000` | API-Gateway |
| `8080` | Tivio |
| `9000` | Edge Functions |
| `9999` | GoTrue |

Sie hören nur auf Loopback, aber jedes andere Programm auf dem Host kann sie
erreichen. Caddy selbst hört auf `80` (und im HTTPS-Modus auf `443`) auf allen
Interfaces. Nimm lieber veröffentlichte Ports oder eine eigene IP-Adresse;
nutze Host-Netzwerk nur, wenn du das in Kauf nimmst und keiner dieser Ports
schon belegt ist.
:::

## Im Alltag

| Aufgabe | Befehl |
| --- | --- |
| Zustand prüfen | `docker exec tivio tivio doctor` (`--public` prüft auch die öffentliche URL) |
| Sichern | `docker exec tivio tivio backup`, die Dateien liegen in `/config/backups` |
| Wiederherstellen | `docker exec tivio tivio restore NAME --yes` |
| Zugangsdaten für die Apps | `docker exec tivio tivio credentials` |
| Log lesen | `docker logs tivio` |

Aktualisiere, indem du das neuere Image holst und den Container neu
erstellst, siehe [Aktualisieren](/Tivio/de/operations/updating/). Die
Migrationen laufen beim Start. Sichere vorher.

Ändert sich die Domain oder die öffentliche URL, ändert sich der Aussteller
aller Tokens. Danach müssen sich alle Geräte neu anmelden.

Wie du Tivio auf einen anderen Host bringst, steht unter
[Auf einen anderen Host umziehen](/Tivio/de/operations/backup-restore/#auf-einen-anderen-host-umziehen).

## Einstellungen

Alle Einstellungen der [Konfigurationsseite](/Tivio/de/reference/configuration/)
lassen sich als Container-Variablen mit demselben Namen setzen, zum Beispiel
`TIVIO_TIMEZONE`. Die Variable `TZ` dient als Zeitzone. Einstellungen,
die du lieber in einer Datei hältst, gehören in `/config/overrides.env` (eine
Zeile `KEY=value` je Eintrag). Jeder Name, der keine Einstellung der
Konfigurationsseite ist, wird mit einer Warnung im Log übersprungen.
Geheimnisse werden erzeugt und in `/config/secrets.env` aufbewahrt. Bewahre
eine Kopie von `/config` oder wenigstens dieser Datei bei deinen Sicherungen
auf: Ohne `TIVIO_SECRET_KEY` lassen sich die gespeicherten Zugangsdaten der
Quellen nicht mehr lesen. Solange Root nicht eingerichtet ist, kann so eine
Kopie `/config/tivio/setup-code` enthalten; der Code ist nutzlos, sobald es
Root gibt, und jeder Start ohne Root erzeugt einen neuen.

## Besitzer in `/config`

Der Container setzt die Besitzer in `/config` bei jedem Start:

| Pfad | Besitzer (uid:gid) |
| --- | --- |
| `/config`, `backups`, `exports`, die `.env`-Dateien | `PUID:PGID` (99:100 auf Unraid) |
| `postgres` | 100:101 |
| `storage` | 9103:9103 |
| `caddy` | 9106:9106 |
| `cache` | 9105:9105 |
| `tivio` (der Einrichtungscode, bis es Root gibt) | 9107:9107 |

Die `.env`-Dateien direkt in `/config` (`secrets.env`, `overrides.env`,
`import.env`) müssen `PUID` gehören oder einem anderen gewöhnlichen Benutzer
des Hosts; dann ersetzt der Container ihn durch `PUID`. Eine Datei, die root
oder einem der Dienst-Benutzer oben gehört, stoppt den Start: Dateien von root
gibt er nicht an `PUID`, denn der Besitzer von `/config` könnte eine Datei von
root dorthin verschoben haben. Eine Datei, die du als root anlegst (etwa mit
`cp` im Unraid-Terminal), ist so eine Datei. Gib sie deshalb gleich `PUID`:

```sh
chown 99:100 /mnt/cache/appdata/tivio-aio/overrides.env
```

Einen Dienst-Ordner (`postgres`, `storage`, `caddy`, `cache`, `tivio`)
übernimmt der Container nur in zwei Fällen: Der Ordner gehört schon diesem Dienst, oder er
ist leer (neu, oder ein Ordner, den du vorher angelegt hast). Einen leeren
Ordner von jemand anderem entfernt er und legt ihn für den Dienst neu an, damit
seine Rechte und ACLs nicht mitkommen. Außerdem entfernt der Container bei
jedem Start ACLs in den Dienst-Ordnern. Ein nicht leerer
Ordner, der jemand anderem gehört, stoppt den Start. Das gilt auch für eine
Datei darin, die `PUID` oder einem anderen Benutzer gehört. Der Container gibt
solche Dateien nicht an die Datenbank oder das Gateway weiter, denn der
Besitzer von `/config` könnte sie dort abgelegt haben. Das Log nennt den Ordner
und die Abhilfe, zum Beispiel:

```text
tivio-aio: error: /config/postgres belongs to PUID (uid 99), not to postgres (uid 100), and is not empty; only an empty directory is used (it is created again). If it really is the data of postgres (...), run on the host: chown -R 100:101 <host folder of /config>/postgres (see the README). ...
```

Das passiert vor allem, nachdem `/config` kopiert wurde. Ein Werkzeug, das als
`nobody:users` läuft, macht jeden Ordner zu 99:100, und eine Kopie von einem
anderen Host kann andere uids mitbringen. Enthält der Ordner wirklich die Daten
dieses Dienstes, führe den Befehl aus dem Log auf dem Host als root aus, mit
dem Host-Ordner von `/config`. Auf Unraid:

```sh
chown -R 100:101 /mnt/cache/appdata/tivio-aio/postgres
chown -R 9103:9103 /mnt/cache/appdata/tivio-aio/storage
chown -R 9106:9106 /mnt/cache/appdata/tivio-aio/caddy
chown -R 9105:9105 /mnt/cache/appdata/tivio-aio/cache
chown -R 9107:9107 /mnt/cache/appdata/tivio-aio/tivio
```

Danach den Container wieder starten. Um `/config` auf einen anderen Host zu
bringen, kopiere es als root und behalte die Besitzer (`cp -a`, `rsync -a`
oder `tar` als root), oder führe diese Befehle nach dem Kopieren aus. Hast du
nichts kopiert und weißt nicht, woher der Ordner kommt, führe den Befehl nicht
aus. Verschiebe den Ordner und sieh ihn dir zuerst an.

## Grenzen

- Opake `sb_…`-API-Schlüssel und `JWT_KEYS`/JWKS werden in Version 1 nicht
  unterstützt.
- Studio und Realtime sind nicht enthalten. Realtime antwortet wie ein
  abgeschalteter Dienst.
- Ein Container, eine Instanz: kein Cluster.

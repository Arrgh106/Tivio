---
title: All-in-One-Container
description: Das ganze Tivio-Backend in einem Docker-Container betreiben, mit der Unraid-Vorlage oder auf jedem Docker-Host.
---

Das **All-in-One-Image** `ghcr.io/arrgh106/tivio-aio` führt das komplette
Tivio-Backend in einem einzigen Container aus: Datenbank, Anmeldung,
API-Gateway, Storage, Bild-Proxy, Edge Functions und die Tivio-Weboberfläche.
Es ist für Plattformen gedacht, die genau einen Container erwarten, etwa
Unraid, und steht für `amd64` und `arm64` bereit. Die
[Installation mit Compose](/Tivio/de/install/docker-compose/) bleibt die
Variante für die Entwicklung und für Server, auf denen du getrennte Dienste
bevorzugst. Beide nutzen dieselben Versionen, Migrationen und Regeln.

## Was du brauchst

- Ein 64-Bit-Linux-System mit Docker (`amd64` oder `arm64`). Auf einem
  Raspberry Pi heißt das: ein 64-Bit-Betriebssystem. Ein 32-Bit-System kann
  das Image nicht starten.
- Einen Reverse Proxy für HTTPS, zum Beispiel Nginx Proxy Manager, und eine
  Domain, die darauf zeigt. Ohne Proxy nimmst du den [HTTPS-Modus](#https-modus).
- Einen Ordner für `/config` auf einer Platte oder einem Cache-Pool. Unter
  Unraid nicht `/mnt/user`: Dieser Pfad läuft über die FUSE-Schicht, die
  langsam ist und das Datei-Locking der Datenbank stören kann.

## Auf Unraid installieren

1. Öffne den Reiter **Docker** und klicke auf **Add Container**.
2. Wähle bei **Template** den Eintrag **tivio-aio**, sobald Tivio in den
   Community Applications gelistet ist. Bis dahin fügst du diesen Link in das
   Template-Feld am Ende der Liste ein und bestätigst:

   ```text
   https://raw.githubusercontent.com/Arrgh106/Tivio/main/unraid/tivio-aio.xml
   ```

   (oder du kopierst `unraid/tivio-aio.xml` aus dem Repository nach
   `/boot/config/plugins/dockerMan/templates-user/`).
3. Fülle die Felder aus:

   | Feld | Wert |
   | --- | --- |
   | Web port | `8080`: dorthin schickt dein Reverse Proxy den Verkehr |
   | Config / data | `/mnt/cache/appdata/tivio-aio` |
   | Domain | `tivio.example.com`, der Hostname deines Reverse Proxys, ohne `https://` |
   | Admin e-mail | zunächst leer lassen, siehe [Erster Admin](#erster-admin) |

   Alles andere kann bleiben. `PUID` 99 und `PGID` 100 sind `nobody:users` von
   Unraid. Die Vorlage enthält keine Geheimnisse: Tivio erzeugt seine Schlüssel
   beim ersten Start und legt sie in `/config/secrets.env` ab.
4. Klicke auf **Apply**. Der erste Start dauert eine Minute: Die Datenbank wird
   angelegt und die Migrationen laufen. Der Container ist bereit, wenn
   `docker exec tivio-aio tivio doctor` keinen Fehler meldet.

Die Vorlage setzt den Zusatzparameter `--stop-timeout 60`. Beim Stoppen
schreibt Postgres einen Checkpoint und fährt sauber herunter. Die 10 Sekunden
von Docker reichen auf schneller Hardware, auf einer langsamen Platte oder
einem Raspberry Pi kann die Datenbank aber mitten im Herunterfahren beendet
werden. Der nächste Start spielt dann das Write-ahead-Log ab, was funktioniert,
aber länger dauert. Lass den Parameter drin. Auch das eigene Limit von Unraid
gilt, wenn das Array stoppt: Lass unter **Settings → Disk Settings** das
**Shutdown time-out** auf 60 Sekunden oder mehr.

### Warum `/mnt/cache/appdata/tivio-aio`

Nimm den Cache- oder Plattenpfad direkt (`/mnt/cache/...`, `/mnt/disk1/...`
oder den Namen deines Pools), nie `/mnt/user/...`. Liegt dein `appdata` nur im
Array, nimm `/mnt/disk1/appdata/tivio-aio`. Der Ordnername `tivio-aio` ist
Absicht: Ein vorhandener Compose-Ordner heißt oft `tivio` und soll nicht mit
dem neuen Datenordner verwechselt werden.

### Reverse Proxy

Lege in Nginx Proxy Manager einen Proxy-Host an:

| Feld | Wert |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | die IP des Unraid-Servers, oder `tivio-aio` in einem gemeinsamen Docker-Netz |
| Forward Port | `8080` (Container-Port `80` im gemeinsamen Netz) |
| Websockets Support | an |
| SSL | Zertifikat anfordern oder wählen, Force SSL einschalten |

Tivio vertraut dem Header `X-Forwarded-For` über zwei Stationen (dein Proxy und
das eigene Caddy), um die Client-IP für die Begrenzung fehlgeschlagener
Anmeldungen zu kennen. Deshalb sollte nur der Reverse Proxy den HTTP-Port des
AIO-Containers erreichen. Sonst könnte ein Gerät im LAN den Port direkt
aufrufen, seine Adresse fälschen und die Begrenzung umgehen. Am saubersten ist
ein eigenes Docker-Netz, in dem nur Nginx Proxy Manager und Tivio liegen, ohne
veröffentlichten Port: Dann erreicht ihn sonst niemand. Veröffentlichst du den
Port, sperre ihn per Firewall so, dass nur der Proxy-Rechner zugreifen darf.

### Ohne Domain

Setze statt `TIVIO_DOMAIN` die Variable `TIVIO_PUBLIC_URL` (zum Beispiel
`http://192.168.1.10:8080`). Steht kein Reverse Proxy davor, setze zusätzlich
`TIVIO_PROXY_HOPS=1`.

## Erster Admin

Die öffentliche Registrierung ist aus, das erste Konto braucht deshalb einen
Umweg, wie bei [Konten und Profile](/Tivio/de/guides/accounts-and-profiles/#der-erste-admin):

1. Lege dein eigenes Konto an. Importiere es entweder aus der offiziellen
   Nuvio-Cloud:

   ```sh
   docker exec -it tivio-aio tivio import-account
   ```

   oder füge dem Container die Variable `DISABLE_SIGNUP` mit dem Wert `false`
   hinzu, registriere dich in einer Nuvio-App an diesem Server und entferne die
   Variable danach wieder.
2. Trage bei **Admin e-mail** in der Vorlage diese Adresse ein und wende die
   Änderung an. Bei jedem Start wird dieses Konto Super-Admin, wenn es
   bestätigt und nicht gesperrt ist.
3. Öffne die Weboberfläche (`/manage`), melde dich an und leere das Feld wieder.

`docker exec tivio-aio tivio credentials` gibt Backend-Adresse und
Publishable Key für die Apps aus, siehe [Apps verbinden](/Tivio/de/guides/connect-apps/).

## HTTPS-Modus

Ohne Reverse Proxy kann der Container ein eigenes Zertifikat holen. Er braucht
dafür die Ports 80 und 443 für sich allein. Gib ihm also eine eigene
IP-Adresse (eigenes Netz oder `br0` in Unraid) oder nimm Host-Netzwerk, wenn
nichts anderes diese Ports nutzt. Setze:

| Variable | Wert |
| --- | --- |
| `TIVIO_PROXY_MODE` | `bundled` |
| `TIVIO_DOMAIN` | dein Hostname, zum Beispiel `tivio.example.com` |

Veröffentliche die Ports `80` und `443`, lass die Domain auf diese Adresse
zeigen und mach die Ports aus dem Internet erreichbar. Caddy fordert das
Zertifikat an und legt es in `/config/caddy` ab. In diesem Modus steht genau
ein Proxy (Caddy) vor Tivio; der Wert wird automatisch gesetzt.

:::caution
Mit Host-Netzwerk liegen alle internen Dienste des Containers (Postgres auf
`5432`, Tivio auf `3000`, das Gateway auf `8000`, `9999` und weitere) auf dem
Loopback-Interface des Hosts. Sie hören nur auf `127.0.0.1`, aber jedes andere
Programm auf dem Host kann sie erreichen. Nimm lieber eine eigene IP-Adresse;
nutze Host-Netzwerk nur, wenn du das in Kauf nimmst und keiner dieser Ports
schon belegt ist.
:::

## Von Compose umziehen

Eine vorhandene Compose-Installation (gleiche Schlüssel, gleiche Daten) lässt
sich in den All-in-One-Container umziehen. Behalte die Domain, dann bleiben die
Geräte angemeldet.

1. Auf dem alten Server: `./tivio backup`.
2. Lege den Ordner für `/config` an, zum Beispiel
   `/mnt/cache/appdata/tivio-aio`, und kopiere hinein:
   - die alte `.env` als `import.env`,
   - den Sicherungsordner (`backups/tivio-…`) nach `backups/`.
3. Starte den Container mit der Vorlage und derselben Domain. Beim ersten Start
   übernimmt er Schlüssel und Einstellungen aus `import.env` und benennt die
   Datei in `import.env.done` um.
4. Stelle die Daten wieder her:

   ```sh
   docker exec tivio-aio tivio restore tivio-20261128T091500Z-a1b2c3 --yes
   ```

5. Stoppe den Compose-Stack, wenn alles funktioniert (`./tivio down`).

Eine Wiederherstellung nimmt nur Sicherungen, die mit denselben Schlüsseln
gemacht wurden. Spiel nur Sicherungen ein, denen du vertraust: Die
Wiederherstellung läuft als Datenbank-Superuser, und der Schlüssel-Fingerabdruck
ist eine Verträglichkeitsprüfung, keine Authentifizierung. Siehe
[Sichern und wiederherstellen](/Tivio/de/operations/backup-restore/). Dasselbe
Format funktioniert auch in die Gegenrichtung, von All-in-One zu Compose.

## Im Alltag

| Aufgabe | Befehl |
| --- | --- |
| Zustand prüfen | `docker exec tivio-aio tivio doctor` (`--public` prüft auch die öffentliche URL) |
| Sichern | `docker exec tivio-aio tivio backup`, die Dateien liegen in `/config/backups` |
| Wiederherstellen | `docker exec tivio-aio tivio restore NAME --yes` |
| Zugangsdaten für die Apps | `docker exec tivio-aio tivio credentials` |

Aktualisiere, indem du das neuere Image holst (Unraid: **Check for updates**,
dann **apply update**). Die Migrationen laufen beim Start. Sichere vorher.

Ändert sich die Domain oder die öffentliche URL, ändert sich der Aussteller
aller Tokens. Danach müssen sich alle Geräte neu anmelden.

## Einstellungen

Alle Einstellungen der [Konfigurationsseite](/Tivio/de/reference/configuration/)
lassen sich als Container-Variablen mit demselben Namen setzen, zum Beispiel
`TIVIO_TIMEZONE`. Die Unraid-Variable `TZ` dient als Zeitzone. Einstellungen,
die du lieber in einer Datei hältst, gehören in `/config/overrides.env` (eine
Zeile `KEY=value` je Eintrag). Jeder Name, der keine Einstellung der
Konfigurationsseite ist, wird mit einer Warnung im Log übersprungen.
Geheimnisse werden erzeugt und in `/config/secrets.env` aufbewahrt. Bewahre
eine Kopie von `/config` oder wenigstens dieser Datei bei deinen Sicherungen
auf: Ohne `TIVIO_SECRET_KEY` lassen sich die gespeicherten Zugangsdaten der
Quellen nicht mehr lesen.

## Grenzen

- Opake `sb_…`-API-Schlüssel und `JWT_KEYS`/JWKS werden in Version 1 nicht
  unterstützt (wie im Compose-Stack).
- Studio und Realtime sind nicht enthalten. Realtime antwortet wie ein
  abgeschalteter Dienst.
- Ein Container, eine Instanz: kein Cluster.

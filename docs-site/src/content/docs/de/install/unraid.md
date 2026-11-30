---
title: Unraid
description: Tivio auf Unraid mit der Vorlage installieren, hinter Nginx Proxy Manager.
---

Auf Unraid ist Tivio ein Container, den du wie jede andere App über die
Docker-Seite einrichtest. Das Image `ghcr.io/arrgh106/tivio` enthält das ganze
Backend: Datenbank, Anmeldung, API-Gateway, Storage, Edge Functions und die
Weboberfläche. Was darin läuft und was auf jedem Host gleich ist, steht unter
[Docker-Container](/Tivio/de/install/all-in-one/).

## Mit der Vorlage installieren

1. Öffne den Reiter **Docker** und klicke auf **Add Container**.
2. Wähle bei **Template** den Eintrag **tivio**, sobald Tivio in den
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
   | Name | `tivio` (lass ihn so: die Befehle dieser Dokumentation nutzen ihn) |
   | Network Type | `bridge` |
   | Web port | ein freier Host-Port, zum Beispiel `8080`, oder `8088`, wenn `8080` belegt ist; der Container-Port ist `80` |
   | Config / data | `/mnt/cache/appdata/tivio-aio` |
   | Domain | `tivio.example.com`, der Hostname deines Reverse Proxys, ohne `https://` |

   Alles andere kann bleiben. `PUID` 99 und `PGID` 100 sind `nobody:users` von
   Unraid. Die Vorlage enthält keine Geheimnisse: Tivio erzeugt seine Schlüssel
   beim ersten Start und legt sie in `/config/secrets.env` ab.
4. Klicke auf **Apply**. Der erste Start dauert eine Minute: Die Datenbank wird
   angelegt und die Migrationen laufen. Der Container ist bereit, wenn
   `docker exec tivio tivio doctor` keinen Fehler meldet.
5. Klicke auf der Docker-Seite auf das Log-Symbol des Containers und such die
   Zeile mit `TIVIO EINRICHTUNGSCODE`: Das ist der **Einrichtungscode** für das
   Root-Konto (oder `docker exec tivio tivio setup-code`). Öffne die
   Weboberfläche über deine Domain (unten) und richte damit Root ein, siehe
   [Root einrichten](/Tivio/de/install/all-in-one/#root-einrichten).

### Die Weboberfläche über die Domain öffnen

Öffne die Weboberfläche über deine öffentliche HTTPS-Adresse, zum Beispiel
`https://tivio.example.com/manage` (`docker exec tivio tivio credentials`
gibt sie aus). Nur dort funktioniert die Anmeldung: Tivio nimmt das
Anmeldeformular nur von seiner eigenen öffentlichen Adresse an
(`TIVIO_PUBLIC_URL`, aus der Domain abgeleitet). Über
`http://<Unraid-IP>:8080/manage` lädt die Seite zwar, die Anmeldung scheitert
aber mit „Die Anfrage kam nicht von dieser Seite“. Der Web-Port ist nur für
den Reverse Proxy da.

Der **WebUI**-Link auf der Docker-Seite zeigt standardmäßig auf
`http://[IP]:[PORT:80]/manage`, weil eine Unraid-Vorlage den Link nicht aus der
Domain-Variable bilden kann. Stell ihn einmal um: Schalte die
Bearbeiten-Seite des Containers auf **Advanced View** und setze **WebUI** auf
`https://tivio.example.com/manage`.

Die Vorlage setzt den Zusatzparameter `--stop-timeout 60`. Beim Stoppen
schreibt Postgres einen Checkpoint und fährt sauber herunter. Die 10 Sekunden
von Docker reichen auf schneller Hardware, auf einer langsamen Platte kann die
Datenbank aber mitten im Herunterfahren beendet werden. Der nächste Start
spielt dann das Write-ahead-Log ab, was funktioniert, aber länger dauert. Lass
den Parameter drin. Auch das eigene Limit von Unraid gilt, wenn das Array
stoppt: Lass unter **Settings → Disk Settings** das **Shutdown time-out** auf
60 Sekunden oder mehr.

### Der Pfad für `/config`

Nimm den Cache- oder Plattenpfad direkt (`/mnt/cache/...`, `/mnt/disk1/...`
oder den Namen deines Pools), nie `/mnt/user/...`. Dieser Pfad läuft über die
FUSE-Schicht, die langsam ist und das Datei-Locking der Datenbank stören kann.
Liegt dein `appdata` nur im Array, nimm `/mnt/disk1/appdata/tivio-aio`. Der
Ordnername ist nur der Vorschlag der Vorlage; jeder neue, leere Ordner geht.

## Nginx Proxy Manager

Die empfohlene Einrichtung: Der Container bleibt im Netz `bridge` mit
veröffentlichtem Web-Port, und Nginx Proxy Manager leitet an die IP des
Unraid-Servers und diesen Port weiter. Lege einen Proxy-Host an:

| Feld | Wert |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | die IP des Unraid-Servers, zum Beispiel `192.168.1.10` |
| Forward Port | der Web-Port der Vorlage, zum Beispiel `8080` |
| Websockets Support | an |
| SSL | Zertifikat anfordern oder wählen, Force SSL einschalten |

:::caution[Nur der Proxy sollte den Port erreichen]
Tivio begrenzt fehlgeschlagene Anmeldungen je Client-IP und liest diese IP aus
`X-Forwarded-For`; es vertraut dabei zwei Stationen (deinem Proxy und dem
eigenen Caddy). Ein Gerät, das den Web-Port direkt aufruft, kann eine
beliebige Adresse in diesen Header schreiben und die Begrenzung umgehen.
Leite den Web-Port nie ins Internet weiter. Halte ihn nur für den Proxy
erreichbar oder wenigstens nur für dein LAN, zum Beispiel mit einer
Firewall-Regel oder einem VLAN, das Gäste nicht erreichen.
:::

### Alternative: ein eigenes Docker-Netz

Soll der Port ganz zu sein, lege Nginx Proxy Manager und Tivio in ein eigenes
Docker-Netz (zum Beispiel `docker network create tivio-net`, dann in beiden
Vorlagen als **Network Type** wählen) und entferne den Web-Port aus der
Tivio-Vorlage. Nginx Proxy Manager leitet dann an `tivio`, Port `80`, weiter,
und sonst erreicht im LAN niemand den HTTP-Port von Tivio. Ohne
veröffentlichten Port funktioniert der WebUI-Link auf der Docker-Seite nicht;
öffne die Weboberfläche über deine Domain.

## Nach einem Neustart

Unraid startet den Container mit dem Array, wenn **Autostart** für ihn an ist.
Prüfe nach einem Neustart mit `docker exec tivio tivio doctor`, ob alles
läuft.

## Aktualisieren und sichern

Aktualisiere über die Docker-Seite: **Check for Updates**, dann
**apply update**. Sichere vorher (`docker exec tivio tivio backup`). Siehe
[Aktualisieren](/Tivio/de/operations/updating/) und
[Sichern und wiederherstellen](/Tivio/de/operations/backup-restore/).

## Nächste Schritte

- [Root einrichten](/Tivio/de/install/all-in-one/#root-einrichten), dann die
  Konten und [Root-Quellen](/Tivio/de/guides/administration/#root-quellen)
  anlegen.
- [Die Apps verbinden](/Tivio/de/guides/connect-apps/).
- Bei Bedarf [die Einstellungen](/Tivio/de/reference/configuration/) anpassen.

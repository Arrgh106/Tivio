---
title: Unraid
description: Tivio auf Unraid mit der All-in-One-Vorlage oder mit dem Compose-basierten Startskript installieren.
---

Am einfachsten läuft Tivio auf Unraid mit der **All-in-One-Vorlage**: ein
Container mit dem kompletten Backend, eingerichtet über die Docker-Seite von
Unraid wie jede andere App. Sie funktioniert mit Nginx Proxy Manager oder jedem
anderen Reverse Proxy. Folge der Seite [All-in-One-Container](/Tivio/de/install/all-in-one/):
Sie behandelt die Vorlage, den Pfad für `/config` (ein Cache- oder
Plattenpfad, nicht `/mnt/user`), das Stopp-Timeout, den ersten Admin, den
HTTPS-Modus und den Umzug von Compose.

Tivio ist noch nicht in den Community Applications gelistet. Bis dahin fügst
du die Vorlage mit ihrem Link hinzu: `https://raw.githubusercontent.com/Arrgh106/Tivio/main/unraid/tivio-aio.xml`.

## Alternative: Docker Compose

Bevorzugst du getrennte Dienste oder betreibst Tivio schon mit Compose, wird
Tivio auf Unraid genauso installiert wie auf jedem Linux-Server: mit dem
Repository und dem Startskript `./tivio`, das Docker Compose nutzt. Der Rest
dieser Seite beschreibt diese Variante.

### Bevor du anfängst

Öffne ein Terminal auf dem Unraid-Server (Web-Terminal oder SSH) und prüfe die
Werkzeuge, die das Startskript braucht:

```sh
docker compose version
git --version
openssl version
curl --version
```

Alle vier müssen funktionieren. Fehlt `docker compose`, installiere ein
Plugin, das die Docker-Compose-CLI mitbringt, zum Beispiel
**Docker Compose Manager** aus Community Applications.

### Installieren

Klone das Repository auf das Array oder einen Pool, nicht ins
Root-Dateisystem, das Unraid im RAM hält. Ein `appdata`-Share ist ein guter
Ort:

```sh
cd /mnt/user/appdata
git clone https://github.com/Arrgh106/Tivio tivio
cd tivio
```

Mach dann bei [Docker Compose](/Tivio/de/install/docker-compose/) ab Schritt 3
weiter. Die Datenbank liegt in `volumes/db/data/` in diesem Ordner und die
Sicherungen in `backups/`, beides bleibt also auf dem Share.

Für ein lokal gebautes Image (`TIVIO_IMAGE=tivio:local` in der `.env`) führst du vor `./tivio up` zuerst `docker build -t tivio:local services/tivio` aus, sonst versucht Compose, es herunterzuladen.

### Mit Nginx Proxy Manager auf Unraid

Auf den meisten Unraid-Servern läuft schon ein Reverse Proxy wie Nginx Proxy
Manager auf den Ports 80 und 443. Nimm dann den Modus mit externem Proxy:

```sh
./tivio setup --domain tivio.example.com --proxy external
./tivio up
docker network connect tivio-proxy <npm-container>
```

Leite in Nginx Proxy Manager den Host an `tivio-gateway` weiter, Port `80`,
Scheme `http`, mit eingeschaltetem Websockets Support. Details stehen unter
[Hinter einem vorhandenen Reverse Proxy](/Tivio/de/install/external-proxy/#nginx-proxy-manager).

:::caution
`docker network connect` hängt den laufenden Container an. Erstellt Unraid
den Container von Nginx Proxy Manager neu, etwa nach einem Update oder einer
Änderung der Vorlage, prüf, ob er noch im Netz `tivio-proxy` ist, und
verbinde ihn bei Bedarf erneut.
:::

### Start nach einem Neustart

Die Tivio-Container haben die Restart-Policy `unless-stopped`. Docker startet
sie also wieder, sobald der Docker-Dienst hochkommt. Prüf nach einem Neustart
mit `./tivio doctor`, ob alles in Ordnung ist.

### Updates und Sicherungen

Die Docker-Seite von Unraid zeigt die Tivio-Container an. Aktualisiere oder
erstelle sie dort aber nicht neu. Nimm das Startskript, wie unter
[Aktualisieren](/Tivio/de/operations/updating/) und
[Sichern und wiederherstellen](/Tivio/de/operations/backup-restore/)
beschrieben.

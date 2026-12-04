---
title: Fehlerbehebung
description: Die Installation mit tivio doctor prüfen, das Log lesen und die häufigsten Probleme lösen.
---

## Mit `tivio doctor` anfangen

```sh
docker exec tivio tivio doctor
```

Es prüft die Dienste im Container und dann jeden Teil des Backends, eine
Zeile pro Prüfung:

```text
OK  Services running (s6)
OK  Tivio
OK  Backend Discovery
OK  Auth
OK  Database and REST API
OK  Storage
OK  Edge Functions
OK  Proxy upstream (container port 80)
OK  Database extensions (at the versions of this image)
OK  Public sign-up disabled
```

Die erste fehlgeschlagene Prüfung beendet den Lauf und zeigt auf den defekten
Teil. `doctor` prüft standardmäßig über den eigenen Port des Containers; mit
`--public` testest du zusätzlich die öffentliche HTTPS-Route durch deinen
Reverse Proxy.

`Database extensions` schlägt fehl, wenn eine Erweiterung der Datenbank
nicht die Version des Images hat. Jeder Start aktualisiert sie, also starte
den Container neu (`docker restart tivio`). Schlägt die Prüfung danach noch
fehl, nennt das Log die Erweiterung, die nicht aktualisiert werden konnte
(eine Zeile mit `extension` und `WARNING`). `tivio backup` und
`tivio restore` warnen nur davor: Ihr Ergebnis hängt nicht davon ab.

## Das Log

```sh
docker logs tivio            # alles seit dem Start
docker logs -f tivio         # mitlesen
```

Alle Dienste des Containers schreiben in dieses eine Log; die Zeilen des
Startskripts beginnen mit `tivio-aio:`. Auf Unraid zeigt das Log-Symbol auf
der Docker-Seite dasselbe.

Für Uptime-Monitore nimm `/health` (beantwortet Caddy, immer `200`) oder
`/manage/healthz` (Tivio und seine Datenbank). Die Domain-Wurzel `/` antwortet
mit einer Weiterleitung auf `/manage`.

## Häufige Probleme

### Der Container stoppt gleich nach dem Start

Lies die letzten Zeilen von `docker logs tivio`: Das Startskript nennt das
Problem und, wo es eine gibt, die Abhilfe. Die häufigsten:

- `set TIVIO_DOMAIN (host name of the reverse proxy) or TIVIO_PUBLIC_URL`:
  Der Container hat noch keine öffentliche Adresse.
- Eine Datei oder ein Ordner in `/config` mit falschem Besitzer, oft nachdem
  `/config` kopiert oder eine Datei als root angelegt wurde. Siehe
  [Besitzer in `/config`](/Tivio/de/install/all-in-one/#besitzer-in-config).
- Eine Container-Variable mit einem Geheimnis, das von `/config/secrets.env`
  abweicht: Sobald die Datei existiert, gilt sie. Entferne die Variable.

### Tivio startet nicht: `JWT_KEYS muss leer sein`

Tivio prüft Tokens nur mit `JWT_SECRET` (HS256) und startet nicht, wenn
`JWT_KEYS` auf etwas anderes als leer oder `[]` gesetzt ist. Entferne
`JWT_KEYS` aus den Container-Variablen und aus `/config/overrides.env`.

### Tivio startet nach einer Änderung von `TIVIO_TIMEZONE` nicht

Ein unbekannter Zonenname verhindert den Start. Nimm einen IANA-Namen wie
`Europe/Berlin` oder `America/New_York` (in `TIVIO_TIMEZONE` oder `TZ`).

### QR-Anmeldung am Fernseher scheitert: „Anonymous sign-ins are disabled“

Das ist mit `ENABLE_ANONYMOUS_USERS=false` so gewollt. Nimm den Reiter
E-Mail. Siehe
[Apps verbinden](/Tivio/de/guides/connect-apps/#mit-e-mail-und-passwort-anmelden).

### Ein Profil zeigt keine Tivio-Streams

- Dem Profil ist keine Quelle zugewiesen, oder sein Zugang fehlt
  („Zugewiesen · ohne Zugang, keine Streams“).
- Das Profil nutzt in der App die Add-ons von Profil 1. Die Übersicht zeigt
  eine Warnung. Schalte in der App eigene Add-ons für das Profil ein.
- Der Titel ist neu. Titel von Jellyfin und Plex erscheinen nach spätestens
  15 Minuten, Xtream-Titel nach spätestens 6 Stunden.
- Die App fragt per IMDb-ID an, und die Quelle kennt nur die TMDB-ID. Trag
  als Root unter **Verwaltung → Integrationen** einen TMDB-Schlüssel ein (oder setz `TMDB_API_KEY` als
  Rückfall).

### „Adresse nicht erlaubt“ bei einer Quelle

Nur Root-Quellen dürfen private Adressen (LAN) erreichen. Ein Server zu Hause
gehört unter **Verwaltung → Alle Quellen → Neue Quelle**. Siehe
[Welche Adressen Tivio erreichen darf](/Tivio/de/guides/sources/#welche-adressen-tivio-erreichen-darf).

### Nach ein paar fehlgeschlagenen Anmeldungen ist niemand mehr drin

`TIVIO_PROXY_HOPS` ist kleiner als die Zahl der Proxys vor Tivio, deshalb
teilen sich alle Clients eine Adresse für die Begrenzung. Siehe
[`TIVIO_PROXY_HOPS`](/Tivio/de/reference/configuration/#tivio_proxy_hops).

### `WARN DISABLE_SIGNUP is not true`

Jeder, der die Domain erreicht, könnte ein Konto anlegen. Entferne die
Variable `DISABLE_SIGNUP` (Standard ist `true`) oder setze sie auf `true` und
erstelle den Container neu.

### Anmeldung scheitert: „Die Anfrage kam nicht von dieser Seite“

Die Weboberfläche wurde über eine andere Adresse als die öffentliche von
Tivio geöffnet, meist `http://<Host-IP>:<Port>/manage`. Tivio nimmt das
Anmeldeformular (und die Formulare zum Setzen eines Passworts aus einer
Einladung, zum Ändern des Passworts und zum Löschen des Kontos) nur von
seiner öffentlichen Adresse an (`TIVIO_PUBLIC_URL`, aus `TIVIO_DOMAIN`
abgeleitet) und lehnt sie von jeder anderen Herkunft ab.
Öffne die Weboberfläche über die öffentliche HTTPS-Adresse, zum Beispiel
`https://tivio.example.com/manage`; `docker exec tivio tivio credentials` gibt
sie aus. Der Host-Port ist nur für den Reverse Proxy da. Unter Unraid stellst
du den **WebUI**-Link des Containers auf diese Adresse, siehe
[Unraid](/Tivio/de/install/unraid/#die-weboberfläche-über-die-domain-öffnen).
Kommt der Fehler auch über die öffentliche Adresse, passt `TIVIO_DOMAIN` oder
`TIVIO_PUBLIC_URL` nicht zur Adresse im Browser (anderer Host-Name, `http`
statt `https` oder ein Port).

### Der Port ist schon belegt

Den Host-Port des Containers (zum Beispiel `8080`) nutzt schon ein anderes
Programm. Veröffentliche einen anderen Host-Port (`-p 8088:80` oder der
**Web port** in der Unraid-Vorlage) und lass den Reverse Proxy darauf zeigen.
Der HTTPS-Modus braucht die Ports `80` und `443`; hält dein Reverse Proxy sie,
nimm den Standard-Proxy-Modus, siehe
[Hinter einem vorhandenen Reverse Proxy](/Tivio/de/install/external-proxy/).

### Wo steht der Einrichtungscode?

Die Weboberfläche zeigt die Einrichtungsseite, bis es das Root-Konto gibt.
Der Code steht im Container-Log, in der Zeile mit `TIVIO EINRICHTUNGSCODE`
(Unraid: das Log-Symbol des Containers), oder:

```sh
docker exec tivio tivio setup-code
```

Jeder Start ohne Root erzeugt einen neuen Code, nimm also die neueste Zeile.
Zu viele falsche Codes von einer Adresse werden für ein paar Minuten
gebremst. Siehe
[Erste Einrichtung](/Tivio/de/guides/administration/#erste-einrichtung).

### Root-Passwort vergessen

```sh
docker exec -it tivio tivio root-password
```

setzt ein neues und meldet Root überall ab, siehe
[Root-Passwort zurücksetzen](/Tivio/de/guides/administration/#root-passwort-zurücksetzen).

### Das bisherige Admin-Konto hat keine Verwaltung mehr

Seit es das Root-Konto gibt, hat kein normales Konto Verwaltungsrechte.
Richte Root ein (nach dem Update zeigt die Weboberfläche die
Einrichtungsseite) und melde dich mit seinem Benutzernamen an. Siehe
[Umstieg von einer älteren Version](/Tivio/de/guides/administration/#umstieg-von-einer-älteren-version).

### Ein Einladungslink meldet „Dieser Link ist ungültig oder abgelaufen“

Links funktionieren einmal und laufen standardmäßig nach 24 Stunden ab.
Erstell unter **Verwaltung → Konten** mit **Reset-Link** einen neuen.

## Einen Fehler melden

Eröffne ein Issue auf [GitHub](https://github.com/Arrgh106/Tivio/issues) mit
der Tivio-Version (dem Image-Tag), dem Host (Unraid oder ein anderer
Docker-Host) und den passenden Logzeilen. Sicherheitsprobleme meldest du
vertraulich, siehe [Sicherheit](/Tivio/de/reference/security/).

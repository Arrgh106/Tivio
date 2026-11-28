---
title: Fehlerbehebung
description: Die Installation mit ./tivio doctor prüfen, die Logs lesen und die häufigsten Probleme lösen.
---

## Mit `./tivio doctor` anfangen

```sh
./tivio doctor
```

Es prüft jeden Teil der Installation und gibt pro Prüfung eine Zeile aus:

```text
OK  Tivio
OK  Backend Discovery
OK  Auth
OK  Database and REST API
OK  Storage
OK  Edge Functions
OK  Public sign-up disabled
```

Die Prüfung der Registrierung läuft nur bei Installationen mit Domain. Die
erste fehlgeschlagene Prüfung beendet den Lauf und zeigt auf den defekten
Teil. Im Modus mit externem Proxy prüft `./tivio up` das lokale Gateway; mit
`./tivio doctor` testest du die öffentliche HTTPS-Route durch deinen Proxy.

## Status und Logs

```sh
./tivio status          # all services and their health
./tivio logs tivio      # follow the Tivio service
./tivio logs caddy      # follow the gateway
./tivio logs            # follow everything
```

Die Container heißen `tivio-<service>-1`, zum Beispiel `tivio-tivio-1`,
`docker logs tivio-tivio-1` funktioniert also auch.

Für Uptime-Monitore nimm `/health` (beantwortet Caddy, immer `200`) oder
`/manage/healthz` (Tivio und seine Datenbank). Die Domain-Wurzel `/` antwortet
mit einer Weiterleitung auf `/manage`.

## Häufige Probleme

### `./tivio pull` scheitert mit `unauthorized` oder `denied`

Das Image-Paket auf GHCR ist nicht öffentlich, oder du bist nicht angemeldet.
Siehe [Image von GHCR](/Tivio/de/operations/updating/#image-von-ghcr), oder bau
das Image lokal.

### Tivio startet nicht: `JWT_KEYS muss leer sein`

Tivio prüft Tokens nur mit `JWT_SECRET` (HS256) und startet nicht, wenn
`JWT_KEYS` auf etwas anderes als leer oder `[]` gesetzt ist. Leere `JWT_KEYS`
in der `.env` und starte `./tivio up`.

### Tivio startet nach einer Änderung von `TIVIO_TIMEZONE` nicht

Ein unbekannter Zonenname verhindert den Start. Nimm einen IANA-Namen wie
`Europe/Berlin` oder `America/New_York`.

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
- Die App fragt per IMDb-ID an, und die Quelle kennt nur die TMDB-ID. Setz
  `TMDB_API_KEY`.

### „Adresse nicht erlaubt“ bei einer Quelle

Nur Quellen von Admins dürfen private Adressen (LAN) erreichen. Siehe
[Welche Adressen Tivio erreichen darf](/Tivio/de/guides/sources/#welche-adressen-tivio-erreichen-darf).

### Nach ein paar fehlgeschlagenen Anmeldungen ist niemand mehr drin

`TIVIO_PROXY_HOPS` ist kleiner als die Zahl der Proxys vor Tivio, deshalb
teilen sich alle Clients eine Adresse für die Begrenzung. Siehe
[`TIVIO_PROXY_HOPS`](/Tivio/de/reference/configuration/#tivio_proxy_hops).

### `WARN DISABLE_SIGNUP is not true`

Jeder, der die Domain erreicht, könnte ein Konto anlegen. Setz
`DISABLE_SIGNUP=true` in der `.env` und starte `./tivio up`.

### Das Setup meldet einen belegten Port

Das mitgelieferte Caddy braucht die Ports `80` und `443`. Das Setup nennt den
Prozess, der sie nutzt. Ist es dein Reverse Proxy, nimm den
[Modus mit externem Proxy](/Tivio/de/install/external-proxy/). Im externen
Modus wählst du mit `--proxy-port PORT` einen anderen Gateway-Port.

### Ein Einladungslink meldet „Dieser Link ist ungültig oder abgelaufen“

Links funktionieren einmal und laufen standardmäßig nach 24 Stunden ab.
Erstell unter **Verwaltung → Konten** mit **Reset-Link** einen neuen.

## Einen Fehler melden

Eröffne ein Issue auf [GitHub](https://github.com/Arrgh106/Tivio/issues) mit
der Tivio-Version, der Installationsart und den passenden Logzeilen.
Sicherheitsprobleme meldest du vertraulich, siehe
[Sicherheit](/Tivio/de/reference/security/).

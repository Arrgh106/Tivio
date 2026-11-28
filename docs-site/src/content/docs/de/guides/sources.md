---
title: Quellen
description: Jellyfin-, Plex- und Xtream-Server hinzufügen, jedem Profil einen eigenen Zugang geben und interne Adressen verstehen.
---

Eine **Quelle** ist einer deiner Medienserver. Tivio unterstützt **Jellyfin**,
**Plex** und **Xtream** (IPTV-VOD mit Filmen und Serien). Quellen fügst du
unter **Quellen → Quelle hinzufügen** hinzu und weist sie Profilen zu.
Zuweisungen gelten in den Apps sofort.

## Adressen

Jede Quelle hat zwei Adressen:

- **Öffentliche Adresse.** Diese Adresse bekommen die Geräte in den
  Stream-Adressen, zum Beispiel `https://jellyfin.example.com`. Sie muss von
  überall erreichbar sein, wo die Apps abspielen.
- **Interne Adresse (optional).** Nur der Tivio-Server nutzt sie für seine
  eigenen Abfragen, zum Beispiel `http://192.168.1.10:8096`. Ist sie leer,
  nimmt Tivio die öffentliche Adresse.

### Welche Adressen Tivio erreichen darf

Tivio ruft Daten von den Servern ab, die du einträgst. Damit niemand über ein
Konto dein Netz ausspähen kann, gilt:

- Quellen von Konten **ohne Admin-Recht** dürfen nur **öffentliche** Adressen
  erreichen. Das wird nach der DNS-Auflösung geprüft. Private, Loopback- und
  Link-Local-Adressen werden abgelehnt, Weiterleitungen werden nicht
  verfolgt. Der Verbindungstest meldet dann „Adresse nicht erlaubt“.
- Nur **Admins** können eine interne Adresse festlegen, und nur Quellen, die
  einem Admin gehören, dürfen private Adressen (LAN) erreichen.

Quellen von Admins dürfen LAN-Adressen immer nutzen. Ein Admin, der die
Server des Haushalts einträgt, braucht also nichts weiter.

#### Private Adressen allen Konten erlauben

Der Tivio-Dienst liest außerdem `TIVIO_ALLOW_PRIVATE_SOURCES=true`. Damit
dürfen die Quellen **jedes** Kontos private Adressen erreichen. Die
Einstellung ist für Tests und lokale Entwicklung gedacht. Mit ihr kann jedes
Konto deinen Server Anfragen in dein lokales Netz schicken lassen.

Sie ist absichtlich **keine** `.env`-Einstellung: `compose.yml` reicht sie
nicht an den Container weiter, eine Zeile in der `.env` wirkt also nicht.
Willst du sie trotzdem setzen, leg neben `compose.yml` eine
`compose.override.yml` an:

```yaml title="compose.override.yml"
services:
  tivio:
    environment:
      TIVIO_ALLOW_PRIVATE_SOURCES: "true"
```

Docker Compose lädt diese Datei nicht von selbst, weil die `.env`
`COMPOSE_FILE` setzt. Häng sie dort an, mit einem Doppelpunkt getrennt, zum
Beispiel im lokalen Modus:

```sh
COMPOSE_FILE=compose.yml:compose.local.yml:compose.override.yml
```

Lass die schon eingetragenen Dateien stehen (`compose.production.yml` mit dem
mitgelieferten Caddy, `compose.external-proxy.yml` mit externem Proxy) und
häng `compose.override.yml` ans Ende. Starte dann `./tivio up`.
`./tivio setup` und `./tivio set-domain` schreiben `COMPOSE_FILE` neu, häng
die Datei danach also erneut an. Zum Rückgängigmachen nimm die Datei wieder
aus `COMPOSE_FILE` heraus und starte `./tivio up`.

## Zugang pro Profil

Jedes Profil bekommt einen eigenen, eingeschränkten Zugang zu einer Quelle.
Die Admin-Zugangsdaten des Eigentümers verlassen den Server nie.

| Typ | Zugang |
| --- | --- |
| Jellyfin | Ein Jellyfin-Benutzer pro Profil |
| Plex | Ein Plex-Token pro Profil |
| Xtream | Ein Zugang für alle Profile, optional einer pro Profil |

Auf der Seite der Quelle zeigt jedes Profil seinen Zustand, zum Beispiel
„Zugewiesen · eigener Zugang“ oder „Zugewiesen · ohne Zugang, keine Streams“.
Mit **Zugang ändern** legst du ihn fest.

### Jellyfin

Eine Jellyfin-Quelle braucht einen **Admin-API-Schlüssel**. Tivio nutzt ihn
nur, um die Jellyfin-Benutzer aufzulisten, damit du einen pro Profil
auswählen kannst. Der Schlüssel verlässt den Server nie.

Wähl für jedes Profil einen Jellyfin-Benutzer und gib einmal dessen Passwort
ein. Tivio meldet sich damit an, behält nur das Zugangstoken und speichert
das Passwort nicht. Gib jedem Profil einen Jellyfin-Benutzer, der nur die
Bibliotheken sieht, die er sehen soll.

### Plex

Plex-Tokens werden pro Profil hinterlegt, sobald die Quelle angelegt ist.
Nimm den Token eines **eingeschränkten** Plex-Benutzers: eines
Home-Mitglieds oder eines Freundes mit freigegebenen Bibliotheken.

Gibst du den Token des Server-Eigentümers ein, warnt Tivio dich: Ein Profil
mit diesem Token hat Vollzugriff auf alle Bibliotheken und Einstellungen des
Plex-Servers. Um ihn trotzdem zu speichern, musst du den Token erneut
eingeben und bestätigen.

### Xtream

Eine Xtream-Quelle hat einen Zugang des Anbieters. Er gilt für alle Profile,
die keinen eigenen haben. Unter **Zugang ändern** kannst du einem Profil einen
eigenen Zugang geben.

## Verbindung testen

**Verbindung testen** auf der Seite der Quelle prüft die Adresse und die
gespeicherten Zugangsdaten. Typische Antworten:

| Meldung | Bedeutung |
| --- | --- |
| Verbunden | Adresse und Zugangsdaten funktionieren |
| Server nicht erreichbar | Adresse und Netzwerk prüfen |
| Anmeldung abgelehnt | Zugangsdaten prüfen |
| Unerwartete Antwort vom Server | Adresse und Typ prüfen |
| Adresse nicht erlaubt | Für diese Quelle sind nur öffentliche Adressen zugelassen (siehe oben) |

## So erscheinen Streams in den Apps

Jedes Profil mit mindestens einer Quelle bekommt das verwaltete
**Tivio**-Add-on. Die Apps listen seine Streams unter dem Namen „Tivio“, mit
dem Namen der Quelle, der Auflösung, HDR oder Dolby Vision und den
Tonsprachen, zum Beispiel:

```text
Jellyfin · 1080p · DE
Plex · 2160p HDR · DE, EN
```

In der Add-on-Liste der Weboberfläche ist das Add-on ausgeblendet, weil Tivio
es selbst verwaltet. In den Apps kannst du es verschieben oder deaktivieren,
die Synchronisation löscht es aber nicht.

Die Apps fragen Titel über ihre IMDb- oder TMDB-ID an. Setz `TMDB_API_KEY`
(einen API-Schlüssel für TMDB v3), damit Tivio IMDb-IDs in TMDB-IDs umrechnen
kann. Ohne ihn werden Titel, die per IMDb-ID angefragt werden, nur in Quellen
gefunden, die diese IMDb-ID selbst kennen.

### Wann neue Titel erscheinen

Tivio hält einen Index der Bibliothek jeder Quelle, um Anfragen schnell zu
beantworten:

- **Jellyfin und Plex:** Der Index wird alle 15 Minuten aufgefrischt. Ein
  gerade hinzugefügter Titel erscheint nach spätestens 15 Minuten in den Apps.
- **Xtream:** Der Katalog wird beim ersten Zugriff geladen und alle 6 Stunden
  im Hintergrund aufgefrischt.

## Bearbeiten und löschen

Änderungen an einer Quelle gelten sofort für alle Profile, denen sie
zugewiesen ist. Löschst du eine Quelle, verschwindet sie mit allen
Zuweisungen und Angeboten, auch aus den Profilen der Konten, denen du sie
angeboten hast.

Wie du eine Quelle mit einem anderen Konto teilst, steht unter
[Angebote](/Tivio/de/guides/offers/).

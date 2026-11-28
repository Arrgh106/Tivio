---
title: Quellen
description: Jellyfin-, Plex- und Xtream-Server hinzufügen, ihre Zugänge verwalten, sie Profilen zuweisen und interne Adressen verstehen.
---

Eine **Quelle** ist einer deiner Medienserver. Tivio unterstützt **Jellyfin**,
**Plex** und **Xtream** (IPTV-VOD mit Filmen und Serien). Quellen fügst du
unter **Quellen → Quelle hinzufügen** hinzu, legst für jede einen oder mehrere
Zugänge an und weist sie deinen Profilen zu.

Die Seite **Quellen** listet deine eigenen Quellen mit Status, Adresse,
Zugängen und Profilen, darunter die **Dir vergebenen Quellen** vom
Super-Admin. Von diesen siehst du Name, Typ und deine Zugänge, aber weder
Adresse noch Zugangsdaten.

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

Quellen von Admins dürfen LAN-Adressen immer nutzen. Ein Admin, der seine
eigenen Server einträgt, braucht also nichts weiter. Das gilt auch für
Quellen, die der Super-Admin für ein anderes Konto anlegt. Eine Quelle eines
Kontos ohne Admin-Recht bleibt auch nach der Annahme auf öffentliche Adressen
beschränkt.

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

## Zugänge

Eine Quelle hat einen Vorrat an **Zugängen**. Jeder Zugang ist ein eigener
Login am Server, mit einer Bezeichnung wie „Niklas“ oder „gast2“, die pro
Quelle eindeutig ist. Sein Inhalt wird verschlüsselt gespeichert und nie
wieder angezeigt; du kannst ihn nur überschreiben.

| Typ | Ein Zugang ist |
| --- | --- |
| Jellyfin | Ein Jellyfin-Benutzer (Tivio behält das Zugangstoken, nicht das Passwort) |
| Plex | Ein Plex-Token, am besten eines eingeschränkten Benutzers |
| Xtream | Benutzername und Passwort beim Anbieter |

Klicke auf der Seite der Quelle unter **Zugänge** auf **Zugang anlegen**.
Jeder Zugang zeigt seinen Zustand:

| Zustand | Bedeutung |
| --- | --- |
| Frei | Noch nutzt ihn niemand |
| An dich vergeben | Du kannst ihn für deine eigenen Profile wählen |
| Verteilt | Der Super-Admin hat ihn an ein anderes Konto vergeben. An welches, siehst du nie |

**An mich vergeben** nimmt einen freien Zugang für dein eigenes Konto,
**Zurücknehmen** gibt ihn wieder frei (Profile, die ihn nutzen, verlieren die
Quelle). **Überschreiben** ersetzt den gespeicherten Login, Zuweisungen
bleiben. **Löschen** entfernt den Zugang samt Vergabe und allen Zuweisungen,
auch bei anderen Konten: Es ist dein Server.

### Jellyfin

Wähl einen Jellyfin-Benutzer und gib einmal dessen Passwort ein. Tivio meldet
sich damit an, behält nur das Zugangstoken und speichert das Passwort nicht.
Gib jedem Zugang einen Jellyfin-Benutzer, der nur die Bibliotheken sieht, die
er sehen soll.

Der **Admin-API-Schlüssel** einer Jellyfin-Quelle ist optional. Tivio nutzt
ihn nur, um beim Anlegen eines Zugangs die Jellyfin-Benutzer aufzulisten, und
er verlässt den Server nie. Ohne ihn tippst du den Benutzernamen selbst ein.

### Plex

Nimm den Token eines **eingeschränkten** Plex-Benutzers: eines
Home-Mitglieds oder eines Freundes mit freigegebenen Bibliotheken.

Gibst du den Token des Server-Eigentümers ein, warnt Tivio dich: Wer diesen
Zugang nutzt, hat Vollzugriff auf alle Bibliotheken und Einstellungen des
Plex-Servers. Um ihn trotzdem zu speichern, musst du den Token erneut
eingeben und bestätigen.

### Xtream

Jeder Zugang ist ein Login beim Anbieter. Tivio prüft ihn vor dem Speichern.
Erlaubt der Anbieter mehrere Verbindungen, kannst du einen Zugang pro Profil
anlegen oder einen Zugang für mehrere Profile deines Kontos nutzen.

## Profile zuweisen

Wähle auf der Seite der Quelle unter **Profile** für jedes Profil einen der
Zugänge, die dir vergeben sind, und klicke auf **Zuweisen**. **Vorausgewählt
ist nichts**: Eine Quelle erreicht nur Profile, die du selbst anhakst, ein
Kinderprofil bekommt also nie aus Versehen eine Quelle. Ein Zugang darf
mehrere Profile deines Kontos versorgen; ein Profil nutzt pro Quelle höchstens
einen Zugang. **Wechseln** ändert den Zugang, **Entfernen** nimmt dem Profil
die Quelle.

Zuweisungen gelten in den Apps sofort.

## Status

Jede Quelle hat einen Status, der auf ihrer Seite steht:

| Status | Bedeutung |
| --- | --- |
| Privat | Nur du nutzt sie |
| Eingereicht | Wartet auf die Entscheidung des Super-Admins |
| Angenommen | Der Super-Admin darf ihre Zugänge an andere Konten vergeben |
| Abgelehnt | Der Super-Admin hat abgelehnt. Du nutzt sie weiter und kannst sie erneut einreichen |

Deine eigenen Vergaben und Zuweisungen gelten in jedem Status. Quellen eines
Super-Admins sind immer angenommen. Wie du eine Quelle mit anderen Konten
teilst, steht unter
[Quellen teilen: Einreichen und Vergeben](/Tivio/de/guides/sharing/).

## Verbindung testen

**Verbindung testen** auf der Seite der Quelle prüft die Adresse und bei
Jellyfin den Admin-API-Schlüssel. Logins werden beim Anlegen eines Zugangs
geprüft. Typische Antworten:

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
zugewiesen ist. Umbenennen lässt den Status, wie er ist. Änderst du Adresse
oder Admin-API-Schlüssel einer **angenommenen** Quelle, geht sie zurück auf
**Eingereicht**: Der Super-Admin muss sie erneut ansehen, und Vergaben an
andere Konten fallen samt ihrer Zuweisungen weg.

Löschst du eine Quelle, verschwindet sie mit allen Zugängen, Vergaben und
Zuweisungen, auch aus den Profilen anderer Konten, denen ein Zugang vergeben
war.

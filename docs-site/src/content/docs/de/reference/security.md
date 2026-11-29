---
title: Sicherheit
description: Wie du eine Sicherheitslücke meldest, die Checkliste für die Installation und das Sicherheitsmodell von Tivio.
---

## Eine Sicherheitslücke melden

[Melde eine Sicherheitslücke vertraulich über GitHub Security Advisories](https://github.com/Arrgh106/Tivio/security/advisories/new).
Gib die betroffene Version, die Schritte zum Nachstellen und die möglichen
Auswirkungen an. Bitte eröffne für Sicherheitsprobleme kein öffentliches
Issue.

## Checkliste für die Installation

- Erzeuge mit `./tivio setup` eigene Geheimnisse für die Installation.
- Halte `.env`, Sicherungen, Datenbankdateien und Storage-Dateien aus Git
  heraus.
- Gib die Ports `80` und `443` über das mitgelieferte Caddy oder einen
  vorhandenen HTTPS-Reverse-Proxy frei.
- Im Modus mit externem Proxy holt und erneuert dieser Proxy das
  TLS-Zertifikat.
- Lass das Gateway für den externen Proxy an localhost oder an das eigene
  Docker-Proxy-Netz gebunden (`TIVIO_PROXY_NETWORK`, Standard `tivio-proxy`).
- Veröffentliche den Postgres-Port nicht: Die Datenbank ist nur im
  Compose-Netz erreichbar.
- Behalte `SERVICE_ROLE_KEY`, `SUPABASE_SECRET_KEY` und die
  Datenbank-Zugangsdaten auf dem Server.
- Nimm in den Apps den Publishable Key, den `./tivio credentials` anzeigt.
- Lass die öffentliche Registrierung auf einer öffentlichen Domain aus
  (`DISABLE_SIGNUP=true`, der Standard für neue Installationen).
  `./tivio doctor` warnt sonst.
- Führ `./tivio doctor` nach der Installation, nach Änderungen an den
  Einstellungen und nach Updates aus.
- Erstelle und prüfe vor einem Update eine Sicherung.
- Bewahr Sicherungen sicher auf. Sie enthalten Kontodaten und
  Storage-Dateien.
- Behalte die automatische Sicherheitskopie, bis eine Wiederherstellung
  geprüft ist.
- Halte Betriebssystem und Docker Engine des Hosts aktuell.

## All-in-One-Container

Der [All-in-One-Container](/Tivio/de/install/all-in-one/) braucht einige
zusätzliche Vorkehrungen. Im Proxy-Modus vertraut Tivio `X-Forwarded-For` über
zwei Stationen, deshalb darf nur der Reverse Proxy seinen HTTP-Port erreichen,
zum Beispiel über ein gemeinsames Docker-Netz ohne veröffentlichten Port oder
per Firewall-Regel. Sonst könnte ein Gerät im LAN seine Adresse fälschen und
die Begrenzungen umgehen. Meide Host-Netzwerk: Es legt die Ports der internen
Dienste (`5432`, `3000`, `9999` und weitere) auf das Loopback-Interface des
Hosts. Die Geheimnisse liegen in `/config/secrets.env`; halte `/config` auf
einem Platten- oder Cache-Pfad. Spiel nur Sicherungen ein, denen du vertraust.

## Geheimnisse

`./tivio setup` erzeugt für jede Installation neue Geheimnisse und schreibt sie
mit den Dateirechten `0600` in die `.env`. Der Service-Role-Key und die
Datenbank-Zugangsdaten geben Verwaltungszugriff auf alle Kontodaten.

`TIVIO_SECRET_KEY` verschlüsselt die gespeicherten Zugangsdaten der Quellen
und das Sitzungs-Cookie. Sichere ihn zusammen mit der `.env` und ändere ihn
nie: Mit einem anderen Schlüssel lassen sich die verschlüsselten Daten in der
Datenbank und in Sicherungen nicht mehr lesen.

## Der Tivio-Dienst

Das Image des Tivio-Dienstes (gebaut aus `services/tivio`) ist distroless, läuft als
Benutzer ohne Root-Rechte und enthält keine Shell. Im lokalen Modus lauscht
sein Port auf `127.0.0.1`. Mit Domain erreichen Anfragen ihn nur über das
Gateway.

- **Anmeldegrenzen.** Fehlgeschlagene Anmeldungen und Einladungsversuche sind
  pro E-Mail-Adresse und pro Client-IP begrenzt. Die Client-IP kommt aus
  `X-Forwarded-For`, deshalb muss
  [`TIVIO_PROXY_HOPS`](/Tivio/de/reference/configuration/#tivio_proxy_hops)
  zur Zahl der Proxys passen.
- **Einladungs- und Reset-Links** funktionieren einmal und laufen ab. Proxys
  schreiben sie unter Umständen ins Log; halte Zugriffslogs privat.
- **Zugangsdaten der Quellen** sind mit AES-256-GCM verschlüsselt und an
  ihre Zeile gebunden. In der Weboberfläche kann sie niemand zurücklesen,
  auch der Super-Admin nicht; sie lassen sich nur überschreiben. Der
  Jellyfin-Admin-API-Schlüssel einer Quelle verlässt den Server nie, und
  Jellyfin-Passwörter werden gar nicht gespeichert.
- **Konten bleiben getrennt.** Kein Konto sieht Name, E-Mail oder Existenz
  eines anderen Kontos. Der Inhaber einer Quelle sieht pro Zugang nur, ob er
  frei, an ihn vergeben oder verteilt ist; ein Empfänger sieht Name und Typ
  der Quelle, nie Adresse, Inhaber oder Zugangsdaten.
- **Profile werden ausdrücklich angehakt.** Keine Quelle erreicht ein Profil,
  ohne dass der Inhaber oder der Super-Admin sie für dieses Profil gewählt
  hat.
- **Netzwerkzugriff.** Quellen von Konten ohne Admin-Recht dürfen nur
  öffentliche Adressen erreichen, geprüft nach der DNS-Auflösung und ohne
  Weiterleitungen zu folgen, auch nach der Annahme durch den Super-Admin. Nur
  Quellen von Admins (auch solche, die der Super-Admin für ein Konto anlegt)
  dürfen private Adressen erreichen. Siehe
  [Quellen](/Tivio/de/guides/sources/#welche-adressen-tivio-erreichen-darf).

## Das Add-on und die direkte Wiedergabe

Der Schlüssel in einer Add-on-Adresse (`/addon/<key>/manifest.json`) ist die
einzige Authentifizierung des Add-ons. Behandle ihn wie ein Passwort.

Streams laufen direkt vom Medienserver zum Gerät. Die Geräte eines Profils
bekommen deshalb die öffentliche Adresse des Servers und den Token oder
Login des Zugangs, der ihm zugewiesen ist. Tivio sorgt dafür, dass ein Gerät
nur den Zugang bekommt, der seinem eigenen Profil zugewiesen ist, nie den
Admin-Schlüssel des Inhabers oder den Zugang eines anderen Kontos. Nutze für
jeden Zugang einen eingeschränkten Benutzer und vergib Zugänge nur an Konten,
denen du sie anvertraust.

## Anmeldung per E-Mail

Standardmäßig bestätigt das Backend neue E-Mail-Adressen automatisch. Um
Bestätigungs-, Passwort-Wiederherstellungs- und E-Mail-Änderungsmails zu
verschicken, richte die `SMTP_*`-Einstellungen in der `.env` ein, setz
`ENABLE_EMAIL_AUTOCONFIRM=false` und starte `./tivio up`.

## Kontoübernahme

Starte `./tivio import-account` in einem vertrauenswürdigen Terminal auf dem
Server. Das Importskript fragt dein Passwort interaktiv ab und schickt es
direkt an die Anmeldung der Nuvio Cloud und an den lokalen Anmeldedienst.
Temporäre Tokens und Kontodaten hält es in einem privaten Verzeichnis und
entfernt sie beim Beenden.

Gibt es dieselbe E-Mail-Adresse schon auf dem Server, fragt das Importskript
nach, bevor es das lokale Passwort zurücksetzt und die App-Daten ersetzt. Es
überträgt Profile, Add-ons, Plugins, Bibliotheksdaten, Fortschritt,
Einstellungen, Sammlungen, Tracker-Einstellungen, Avatare und Cover. Melde
dich danach in jeder App an und verbinde Sicherheitsfaktoren, Geräte, Tracker
und Anbieter neu.

## API-Zugriff

Angemeldete Konten haben Zugriff auf ihr eigenes Konto und ihre Sync-Daten.
Die Service-Rolle übernimmt die Wartung. Öffentliche Endpunkte liefern den
Gesundheitszustand der Dienste, den Avatar-Katalog, die TV-Anmeldung und die
Backend-Discovery. Die Discovery gibt die öffentliche URL, den Publishable Key
und Funktionsmerkmale zurück, nie Verwaltungszugangsdaten.

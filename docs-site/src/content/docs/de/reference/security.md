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

- Lass den Container seine Geheimnisse beim ersten Start erzeugen; schreib
  nie Geheimnisse in eine Vorlage, eine Datei in Git oder einen Screenshot.
- Halte `/config` auf einer lokalen Platte oder einem Cache-Pfad und bewahre
  eine Kopie von `/config/secrets.env` getrennt von den Sicherungen auf.
- Lass deinen Reverse Proxy HTTPS beenden und das Zertifikat erneuern, oder
  nimm den [HTTPS-Modus](/Tivio/de/install/all-in-one/#https-modus).
- Leite den HTTP-Port des Containers nie ins Internet weiter. Nur der Reverse
  Proxy sollte ihn erreichen: Veröffentliche ihn auf Loopback, nimm ein
  gemeinsames Docker-Netz oder sperre ihn wenigstens für Gäste und nicht
  vertrauenswürdige Geräte im LAN.
- Meide Host-Netzwerk: Es legt die Ports der internen Dienste (`5432`,
  `3000`, `9999` und weitere) auf das Loopback-Interface des Hosts.
- Nimm in den Apps den Publishable Key, den
  `docker exec tivio tivio credentials` anzeigt. Behalte `SERVICE_ROLE_KEY`
  und die Datenbank-Passwörter auf dem Server.
- Lass die öffentliche Registrierung auf einer öffentlichen Domain aus
  (`DISABLE_SIGNUP=true`, der Standard). `tivio doctor` warnt sonst.
- Führ `docker exec tivio tivio doctor` nach der Installation, nach
  Änderungen an den Einstellungen und nach Updates aus.
- Erstelle und prüfe vor einem Update eine Sicherung. Bewahr Sicherungen
  sicher auf: Sie enthalten Kontodaten und Storage-Dateien.
- Behalte die automatische Sicherheitskopie, bis eine Wiederherstellung
  geprüft ist, und spiel nur Sicherungen ein, denen du vertraust.
- Halte Betriebssystem und Docker Engine des Hosts aktuell.

## Der Container

Alle Dienste des Containers lauschen im Container auf Loopback; von außen
erreichbar ist nur sein Caddy, auf Port `80` (und im HTTPS-Modus `443`). Jeder
Dienst läuft als eigener Benutzer ohne Root-Rechte. Postgres wird nie
veröffentlicht. Jeder Dienst meldet sich außerdem mit einer eigenen Rolle und
einem eigenen Passwort an der Datenbank an; das Passwort der Administratoren
(`POSTGRES_PASSWORD`) kennt nur der Datenbankdienst.

- **Client-Adressen.** Im Proxy-Modus vertraut Tivio `X-Forwarded-For` über
  zwei Stationen, deinem Proxy und seinem eigenen Caddy. Ein Client, der den
  Port des Containers direkt erreicht, könnte seine Adresse fälschen und die
  Begrenzungen umgehen.
- **`/config` ist nicht vertrauenswürdig.** Sein Besitzer (`PUID`) ist im
  Container nicht root. Das Startskript öffnet die Dateien dort, ohne Links
  zu folgen, liest nur die dokumentierten Einstellungen daraus und lehnt
  Dateien und Ordner mit unerwartetem Besitzer ab, siehe
  [Besitzer in `/config`](/Tivio/de/install/all-in-one/#besitzer-in-config).
- **Sicherungen** werden vollständig geprüft, bevor sich etwas ändert:
  Prüfsummen, Version, Schlüssel-Fingerabdruck und der Inhalt des
  Storage-Archivs. Der Fingerabdruck ist eine Verträglichkeitsprüfung, keine
  Authentifizierung: Eine Wiederherstellung läuft als Datenbank-Superuser.

## Geheimnisse

Der Container erzeugt beim ersten Start neue Geheimnisse und legt sie in
`/config/secrets.env` ab, lesbar nur für `PUID`. Der Service-Role-Key und die
Datenbank-Zugangsdaten geben Verwaltungszugriff auf alle Kontodaten.

`TIVIO_SECRET_KEY` verschlüsselt die gespeicherten Zugangsdaten der Quellen
und das Sitzungs-Cookie. Sichere ihn zusammen mit `secrets.env` und ändere
ihn nie: Mit einem anderen Schlüssel lassen sich die verschlüsselten Daten in
der Datenbank und in Sicherungen nicht mehr lesen.

## Der Tivio-Dienst

Tivio läuft als eigener Benutzer ohne Root-Rechte und ist nur über das Caddy
des Containers erreichbar.

- **Root.** Das eine Verwaltungskonto ist kein App-Konto: Es hat keine
  GoTrue-Identität, kann sich also nicht in den Apps anmelden, und kein Konto
  hat Verwaltungsrechte. Angelegt wird es einmal mit einem Einrichtungscode,
  den nur das Container-Log und `docker exec tivio tivio setup-code` zeigen
  (nur bis es Root gibt, nie in einer Sicherung). Sein Passwort lässt sich nur
  mit `docker exec -it tivio tivio root-password` zurücksetzen, das jede
  Root-Sitzung beendet. Gespeichert wird es als Argon2id-Hash. Nimm ein
  langes, zufälliges Passwort.
- **Anmeldegrenzen.** Fehlgeschlagene Anmeldungen und Einladungsversuche sind
  pro E-Mail-Adresse und pro Client-IP begrenzt. Root-Anmeldungen und
  Einrichtungscodes sind pro Client-IP begrenzt, damit Fremde Root nicht
  aussperren können. Die Client-IP kommt aus
  `X-Forwarded-For`, deshalb muss
  [`TIVIO_PROXY_HOPS`](/Tivio/de/reference/configuration/#tivio_proxy_hops)
  zur Zahl der Proxys passen.
- **Einladungs- und Reset-Links** funktionieren einmal und laufen ab. Proxys
  schreiben sie unter Umständen ins Log; halte Zugriffslogs privat.
- **Zugangsdaten der Quellen** sind mit AES-256-GCM verschlüsselt und an
  ihre Zeile gebunden. In der Weboberfläche kann sie niemand zurücklesen,
  auch Root nicht; sie lassen sich nur überschreiben. Der
  Jellyfin-Admin-API-Schlüssel einer Quelle verlässt den Server nie, und
  Jellyfin-Passwörter werden gar nicht gespeichert.
- **Konten bleiben getrennt.** Kein Konto sieht Name, E-Mail oder Existenz
  eines anderen Kontos. Der Inhaber einer Quelle sieht pro Zugang nur, ob er
  frei, an ihn vergeben oder verteilt ist; ein Empfänger sieht Name und Typ
  der Quelle, nie Adresse, Inhaber oder Zugangsdaten.
- **Profile werden ausdrücklich angehakt.** Keine Quelle erreicht ein Profil,
  ohne dass der Inhaber oder Root sie für dieses Profil gewählt hat.
- **Netzwerkzugriff.** Quellen von Konten dürfen nur öffentliche Adressen
  erreichen, geprüft nach der DNS-Auflösung und ohne Weiterleitungen zu
  folgen, auch nachdem Root sie angenommen oder für das Konto angelegt hat.
  Nur Root-Quellen dürfen private Adressen erreichen. Siehe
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

Geräte von Heimnetz-Konten bekommen zu Hause stattdessen die
Heimnetz-Adresse: Das Add-on listet einen versiegelten Abspiel-Link auf
Tivio, der an den Add-on-Schlüssel gebunden und 30 Tage gültig ist, und Tivio
beantwortet ihn mit einer Weiterleitung (302) zur Heimnetz- oder zur
öffentlichen Adresse; Konto, Zuweisung und Zugang prüft Tivio bei jeder
Wiedergabe neu. Siehe [Heimnetz-Wiedergabe](/Tivio/de/guides/home-network/).

## Anmeldung per E-Mail

Standardmäßig bestätigt das Backend neue E-Mail-Adressen automatisch. Um
Bestätigungs-, Passwort-Wiederherstellungs- und E-Mail-Änderungsmails zu
verschicken, richte die [`SMTP_*`-Einstellungen](/Tivio/de/reference/configuration/#e-mail)
ein, setz `ENABLE_EMAIL_AUTOCONFIRM=false` und starte den Container neu.

## Kontoübernahme

Starte `docker exec -it tivio tivio import-account` in einem
vertrauenswürdigen Terminal auf dem Server. Das Importskript fragt dein
Passwort interaktiv ab und schickt es direkt an die Anmeldung der Nuvio Cloud
und an den lokalen Anmeldedienst. Temporäre Tokens und Kontodaten hält es in
einem privaten Verzeichnis und entfernt sie beim Beenden.

Gibt es dieselbe E-Mail-Adresse schon auf dem Server, fragt das Importskript
nach, bevor es das lokale Passwort zurücksetzt und die App-Daten ersetzt. Es
überträgt Profile, Add-ons, Bibliotheksdaten, Fortschritt, Einstellungen,
Sammlungen, Tracker-Einstellungen, Avatare und Cover. Plugins der
Nuvio Cloud überträgt es nicht, Tivio synchronisiert sie nicht. Melde
dich danach in jeder App an und verbinde Sicherheitsfaktoren, Geräte, Tracker
und Anbieter neu.

## API-Zugriff

Angemeldete Konten haben Zugriff auf ihr eigenes Konto und ihre Sync-Daten.
Die Service-Rolle übernimmt die Wartung. Öffentliche Endpunkte liefern den
Gesundheitszustand der Dienste, den Avatar-Katalog, die TV-Anmeldung und die
Backend-Discovery. Die Discovery gibt die öffentliche URL, den Publishable Key
und Funktionsmerkmale zurück, nie Verwaltungszugangsdaten.

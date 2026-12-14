---
title: Was ist Tivio?
description: Selbst gehostetes Backend für die Tivio-Apps – für deine Familie, deine Freunde oder alle, mit denen du deine Medien teilst.
---

Selbst gehostetes Backend für die Tivio-Apps – für deine Familie, deine Freunde oder alle, mit denen du deine Medien teilst.

Tivio betreibt das Backend für die Tivio-Apps auf deinem eigenen Server. Es
passt für eine Familie, einen Freundeskreis oder einen kleinen privaten
Anbieter gleichermaßen. Du lädst die Leute ein, mit denen du teilst. Jede
Person bekommt ein Konto mit Profilen, und jedes Profil sieht genau die
Jellyfin-, Plex- und IPTV-Quellen, die für es ausgewählt sind. Die Apps
übernehmen diese Quellen von selbst. Auf dem Fernseher oder Handy musst du
nichts einrichten.

## Was Tivio kann

- **Konten und Profile.** Du als Betreiber verwaltest den Server als
  **Root**, einem eigenen Konto nur für die Weboberfläche. Du lädst
  Leute mit einem Einladungslink ein, die öffentliche Registrierung bleibt
  aus. Jedes Konto hat bis zu 6 Profile, und sein Inhaber verwaltet sie
  selbst.
- **Quellen und Zugänge.** Ein Kontoinhaber fügt Jellyfin-, Plex- und
  Xtream-Server (IPTV-VOD mit Filmen und Serien) hinzu. Jede Quelle hat einen
  Vorrat an **Zugängen**: je einen Jellyfin-Benutzer, den Plex-Token eines
  eingeschränkten Benutzers oder einen Xtream-Login. Der Inhaber vergibt
  Zugänge an sich selbst und hakt die Profile an, die sie nutzen.
  Vorausgewählt ist nichts, ein Kinderprofil bekommt also nie aus Versehen
  eine Quelle.
- **Einreichen und Vergeben.** Ein Inhaber kann eine Quelle samt ihrem
  Zugangsvorrat bei Root einreichen. Root nimmt sie an oder lehnt sie
  ab und vergibt einzelne Zugänge an andere Konten. Konten sehen sich
  gegenseitig nie: Der Inhaber sieht nur, ob ein Zugang frei, an ihn vergeben
  oder verteilt ist, und der Empfänger sieht Name und Typ der Quelle, nie
  Adresse oder Zugangsdaten.
- **Verwaltung.** Root legt Konten an, sperrt und löscht sie, gibt
  Einladungs- und Reset-Links heraus, trägt die Server deines Heimnetzes als
  Root-Quellen ein und vergibt ihre Zugänge,
  verwaltet Profile, Quellen, Vergaben und Profilzuweisungen jedes Kontos und
  liest das Protokoll. Nur die privaten Sync-Daten der Apps bleiben Root
  verschlossen.
- **Sync-Daten der Apps.** Add-ons, Fortschritt, Bibliothek,
  Sammlungen, Gesehenes, TV- und Mobile-Einstellungen und Geräte der
  Tivio-Apps bleiben auf deinem Server. Du kannst sie in der Weboberfläche
  ansehen und bearbeiten.

## Wie die Apps an deine Medien kommen

Tivio installiert in jedes Profil, das mindestens eine Quelle hat, ein
verwaltetes Add-on. Fragt eine App nach einem Film oder einer Episode, sucht
das Add-on den Titel über seine IMDb- oder TMDB-ID in den Quellen des Profils
und gibt direkte Stream-Adressen zurück. Die App spielt das Video dann direkt
von deinem Medienserver ab. Das Video läuft nie über Tivio.

In der App erscheinen diese Streams unter dem Namen **Tivio**, mit dem Namen
der Quelle und der Qualität, zum Beispiel `Jellyfin · 1080p · DE`.

Hat Root die Quelle **Mediathek** angelegt, bietet das Add-on zusätzlich die
Streams der deutschsprachigen öffentlich-rechtlichen Sender zu Filmen und
Folgen an, die es sicher zuordnen kann, zum Beispiel
`Mediathek · 3sat · 1080p`. Auch sie spielen direkt vom Server des Senders,
und nicht jeder läuft in jedem Land (siehe
[Quellen](/Tivio/de/guides/sources/#mediathek)).

## Was Tivio nicht macht

- Kein Debrid, keine Torrents, kein Usenet. Tivio kennt nur die Server, die du
  hinzufügst, und, wenn Root sie anlegt, die Mediathek der öffentlich-rechtlichen
  Sender.
- Kein Transcoding und kein Stream-Proxy. Dein Medienserver liefert das Video.
- Kein Medien-Hosting. Tivio stellt keine Medien bereit.
- Keine E-Mails. Einladungs- und Reset-Links zeigt die Weboberfläche einmal
  an, und du gibst sie selbst weiter.

## Die Bausteine

Tivio läuft als ein einzelner [Docker-Container](/Tivio/de/install/all-in-one/),
auf [Unraid](/Tivio/de/install/unraid/) oder jedem anderen Docker-Host. Das Backend, mit dem
die Apps sprechen, ist ein Supabase-Stack (GoTrue, PostgREST, Storage, Edge
Functions und Postgres 17) hinter einem API-Gateway (Caddy, Dienst `gateway`)
und dem vorderen Caddy. Tivio selbst ist ein einzelner
Rust-Dienst daneben; das Image `ghcr.io/arrgh106/tivio` führt alles in einem
Container aus. Tivio liefert die Weboberfläche unter `/manage` und das
Add-on unter `/addon` aus. Das Werkzeug im Container
(`docker exec tivio tivio …`) prüft die ganze Installation, sichert sie und
stellt sie wieder her.

Details stehen unter [Architektur](/Tivio/de/reference/architecture/).

## Sprache der Weboberfläche

Die Weboberfläche gibt es auf Deutsch und Englisch. Sie folgt der Sprache
deines Browsers und fällt auf Deutsch zurück. Diese Dokumentation verwendet
die deutschen Bezeichnungen.

## Verhältnis zu Nuvio

Tivio basiert auf [NuvioMedia/self-host](https://github.com/NuvioMedia/self-host)
und funktioniert mit den Tivio-Apps. Die Nuvio-Apps verbinden sich nicht mit
einem Tivio-Server. Ein Konto aus der offiziellen Nuvio Cloud übernimmst du
mit `tivio import-account`; eine Kontosicherung im Nuvio-Format
(`nuvio_account_backup`) lässt sich einspielen. Tivio ist ein unabhängiges
Projekt und weder mit Nuvio verbunden noch von Nuvio unterstützt.

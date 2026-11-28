---
title: Was ist Tivio?
description: Tivio ist ein selbst gehostetes Haushalts-Backend für die Nuvio-Apps, mit deinen eigenen Jellyfin-, Plex- und IPTV-Servern.
---

Tivio betreibt das Backend für die Nuvio-Apps auf deinem eigenen Server. Dein
Haushalt bekommt Konten und Profile, und du legst fest, welche deiner
Medienserver jedes Profil sieht. Die Apps übernehmen diese Quellen von selbst.
Auf dem Fernseher oder Handy musst du nichts einrichten.

## Was Tivio kann

- **Konten und Profile.** Jedes Konto hat bis zu 6 Profile. Profil 1 ist das
  Hauptprofil. Konten legt ein Admin mit einem Einladungslink an, die
  öffentliche Registrierung bleibt aus.
- **Quellen.** Wer ein Konto besitzt, fügt Jellyfin-, Plex- und Xtream-Server
  (IPTV-VOD mit Filmen und Serien) hinzu und weist sie Profilen zu. Jedes
  Profil bekommt einen eigenen, eingeschränkten Zugang: einen
  Jellyfin-Benutzer, den Plex-Token eines eingeschränkten Benutzers oder einen
  Xtream-Zugang.
- **Angebote.** Du kannst eine Quelle einem anderen Konto anbieten. Das
  Empfänger-Konto entscheidet, welche seiner Profile sie bekommen, sieht aber
  nie die Adresse oder die Zugangsdaten.
- **Verwaltung.** Ein Instanz-Admin legt Konten an, sperrt und löscht sie,
  gibt Einladungs- und Reset-Links heraus, macht andere Konten zu Admins,
  sieht eine Liste aller Quellen und liest das Protokoll.
- **Sync-Daten der Apps.** Add-ons, Plugins, Fortschritt, Bibliothek,
  Sammlungen, Gesehenes, TV- und Mobile-Einstellungen und Geräte der
  Nuvio-Apps bleiben auf deinem Server. Du kannst sie in der Weboberfläche
  ansehen und bearbeiten.

## Wie die Apps an deine Medien kommen

Tivio installiert in jedes Profil, das mindestens eine Quelle hat, ein
verwaltetes Add-on. Fragt eine App nach einem Film oder einer Episode, sucht
das Add-on den Titel über seine IMDb- oder TMDB-ID in den Quellen des Profils
und gibt direkte Stream-Adressen zurück. Die App spielt das Video dann direkt
von deinem Medienserver ab. Das Video läuft nie über Tivio.

In der App erscheinen diese Streams unter dem Namen **Tivio**, mit dem Namen
der Quelle und der Qualität, zum Beispiel `Jellyfin · 1080p · DE`.

## Was Tivio nicht macht

- Kein Debrid, keine Torrents, kein Usenet. Tivio kennt nur die Server, die du
  hinzufügst.
- Kein Transcoding und kein Stream-Proxy. Dein Medienserver liefert das Video.
- Kein Medien-Hosting. Tivio stellt keine Medien bereit.
- Keine E-Mails. Einladungs- und Reset-Links zeigt die Weboberfläche einmal
  an, und du gibst sie selbst weiter.

## Die Bausteine

Tivio ist eine einzige Docker-Compose-Installation. Das Backend, mit dem die
Apps sprechen, ist ein Supabase-Stack (Kong, GoTrue, PostgREST, Storage, Edge
Functions und Postgres 17) hinter Caddy. Tivio selbst ist ein einzelner
Rust-Dienst daneben (Image `ghcr.io/arrgh106/tivio`). Er liefert die
Weboberfläche unter `/manage` und das Add-on unter `/addon` aus. Das
Startskript `./tivio` richtet die ganze Installation ein, startet und prüft
sie, sichert sie und stellt sie wieder her.

Details stehen unter [Architektur](/Tivio/de/reference/architecture/).

## Sprache der Weboberfläche

Die Weboberfläche gibt es auf Deutsch und Englisch. Sie folgt der Sprache
deines Browsers und fällt auf Deutsch zurück. Diese Dokumentation verwendet
die deutschen Bezeichnungen.

## Verhältnis zu Nuvio

Tivio basiert auf [NuvioMedia/self-host](https://github.com/NuvioMedia/self-host)
und funktioniert mit den Nuvio-Apps. Es ist ein unabhängiges Projekt und weder
mit Nuvio verbunden noch von Nuvio unterstützt. Betreibst du heute Nuvio
self-host, lies [Umstieg von Nuvio self-host](/Tivio/de/upgrade-from-nuvio/).

---
title: Datenschutz
description: Vorlage für die Datenschutzhinweise eines privat betriebenen Tivio-Servers – vom Betreiber anzupassen.
---

:::caution[Vorlage – vom Betreiber anzupassen]
Diese Seite ist eine Vorlage der Tivio-Dokumentation, keine Rechtsberatung
und keine Erklärung eines bestimmten Servers. Wer einen Tivio-Server
betreibt, passt sie an (Name, Kontakt, eigene Zusätze wie Backups oder einen
vorgeschalteten Proxy) und veröffentlicht sie selbst; mit
`TIVIO_PRIVACY_URL` zeigt `/privacy` dann auf die eigene Seite (siehe
[Einstellungen](/Tivio/de/reference/configuration/#tivio)). Begriffe in
eckigen Klammern sind zu ersetzen.
:::

## Wer verantwortlich ist

**[Name und Anschrift des Betreibers]** („Betreiber“) betreibt diesen
Medienserver privat für Familie und Freunde, mit der Open-Source-Software
[Tivio](https://github.com/Arrgh106/Tivio). Kontakt:
**[E-Mail-Adresse]**.

## Welche Daten verarbeitet werden

| Daten | Wozu |
| --- | --- |
| E-Mail-Adresse und Passwort (nur als Hash gespeichert) | Anmeldung an deinem Konto |
| Profile (Name, Avatar, Einstellungen, ggf. PIN als Hash) | Profile der Apps und der Weboberfläche |
| Wiedergabefortschritt, Gesehen-Verlauf, Bibliothek, Sammlungen | Abgleich zwischen deinen Geräten |
| Angemeldete Geräte und Sitzungen (Gerätename, App, Version, System, Zeitpunkte) | Übersicht und Abmelden unter **Geräte**, Sicherheit |
| Anfragen an Radarr/Sonarr, wenn der Betreiber sie freigibt (Titel, Profil, Zeitpunkt) | Bearbeiten und Nachverfolgen deiner Anfragen |
| Server-Protokolle (u. a. IP-Adresse, Zeitpunkt, aufgerufene Adresse) | Betrieb, Fehlersuche, Schutz vor Missbrauch (z. B. Anmeldebremse) |
| Zugangsdaten zu Diensten, die du selbst einträgst (z. B. Trakt, eigene Schlüssel) | die jeweilige Funktion |

Es gibt **kein Tracking, keine Werbung und keine Analyse-Dienste**.

## Wo die Daten liegen

Alle Daten liegen auf dem Server des Betreibers
(**[Standort, z. B. „im Haushalt des Betreibers in Deutschland“]**). Sie
werden nicht verkauft und nicht für andere Zwecke genutzt.

## Dienste Dritter

Für Infos, Bilder und Untertitel fragt **der Server** – nicht dein Gerät –
diese Dienste an:

- **TMDB** (The Movie Database): Titel, Beschreibungen, Bilder, Bewertungen;
- **TheTVDB**: Folgenlisten von Serien;
- **OpenSubtitles v3** (öffentliches Stremio-Add-on): Untertitel-Listen.

Dabei werden Kennungen der Titel übertragen (etwa IMDb-, TMDB- oder
TVDB-IDs), keine Konto- oder Profildaten. Bilder (Poster, Hintergründe) und
Untertitel-Dateien lädt deine App direkt von den Servern dieser Dienste; dabei
sehen diese deine IP-Adresse. Videos kommen von den Medienservern des
Betreibers.

## Wie lange Daten bleiben und wie du sie löschst

- Deine Daten bleiben, solange dein Konto besteht.
- Dein Konto mit allen Profilen, Verläufen und Geräten kannst du in der
  Weboberfläche unter **Konto** selbst löschen, oder du bittest den
  Betreiber darum.
- Server-Protokolle löscht der Betreiber nach **[Frist, z. B. 14 Tagen]**;
  Sicherungen nach **[Frist]**.

## Deine Rechte

Du kannst Auskunft über deine Daten, ihre Berichtigung oder Löschung und die
Einschränkung ihrer Verarbeitung verlangen und einer Verarbeitung
widersprechen. Wende dich dazu an den Betreiber (Kontakt oben). Du kannst
dich auch bei einer Datenschutz-Aufsichtsbehörde beschweren.

Stand: **[Datum]**

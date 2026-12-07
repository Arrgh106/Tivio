---
title: Datenschutzhinweise
description: Das Tivio-Projekt verarbeitet keine Daten von Nutzerinnen und Nutzern eines Tivio-Servers. Verantwortlich ist, wer den Server betreibt.
---

:::note[Du bist über eine Tivio-App hier gelandet?]
Dann gehört der Server, mit dem deine App verbunden ist, **nicht** zum
Tivio-Projekt. Verantwortlich für deine Daten ist die Person, die ihn
betreibt. Sie hat keine eigene Datenschutzerklärung hinterlegt – wende dich
mit Fragen und Anliegen zu deinen Daten direkt an sie.
:::

Stand: [TT.MM.JJJJ]

## 1. Das Tivio-Projekt erhebt keine Daten

Tivio ist [Open-Source-Software zum Selbsthosten](/Tivio/de/terms/). Das
Projekt betreibt keine Server für Nutzerinnen und Nutzer und hat keinen
Zugriff auf Tivio-Server anderer Personen.

- Weder der Tivio-Server noch die Tivio-Apps senden Daten an das
  Tivio-Projekt: keine Telemetrie, keine Nutzungsstatistik, keine
  Absturzberichte, keine Werbung.
- Die Apps verbinden sich nur mit dem Server, dessen Adresse du selbst
  einträgst, und mit den Diensten, die dieser Server vorgibt.

## 2. Wer für deine Daten verantwortlich ist

Alle Daten, die bei der Nutzung eines Tivio-Servers anfallen – Konto,
Profile, Fortschritt, Geräte, Protokolle –, liegen ausschließlich auf
diesem Server. **Verantwortlicher** im Sinne der DSGVO ist allein, wer ihn
betreibt. An ihn richtest du Auskunfts-, Lösch- und alle anderen Anliegen.

## 3. Hinweise für Betreiber

Als Betreiber eines Tivio-Servers bist du für den Datenschutz auf deinem
Server selbst verantwortlich und solltest eine eigene Datenschutzerklärung
veröffentlichen (in Tivio einstellbar über `TIVIO_PRIVACY_URL`, siehe
[Einstellungen](/Tivio/de/reference/configuration/#tivio)). Als Grundlage:
Die Software verarbeitet typischerweise

- Konten (E-Mail-Adresse, Passwort nur als Hashwert),
- Profile (Name, Avatar, optionale PIN als Hashwert), Wiedergabefortschritt,
  Gesehen-Markierungen, Bibliothek, Sammlungen und App-Einstellungen,
- angemeldete Geräte und Sitzungen (App, Version, System, Zeitpunkte),
- Anfragen nach Titeln, wenn du sie freigibst,
- Server-Protokolle (u. a. IP-Adresse, Zeitpunkt, aufgerufene Adresse),
- nur technisch notwendige Cookies der Weboberfläche (keine Analyse- oder
  Werbe-Cookies).

Je nach deiner Einrichtung fragt dein Server Informationen bei TMDB und
TheTVDB und Untertitel über OpenSubtitles ab (übermittelt werden Kennungen
von Titeln, keine Nutzerdaten); Bilder und Untertiteldateien laden die Apps
direkt bei diesen Diensten. Optional verknüpfen Nutzer selbst Dienste wie
Trakt. Was davon auf deinem Server zutrifft, wie lange du Daten und
Sicherungen aufbewahrst und wo dein Server steht, bestimmst du.

## 4. Diese Website

Diese Dokumentation wird über GitHub Pages bereitgestellt. Beim Aufruf
verarbeitet GitHub technisch notwendige Daten wie deine IP-Adresse; es
gilt die [Datenschutzerklärung von GitHub](https://docs.github.com/de/site-policy/privacy-policies/github-general-privacy-statement).
Das Tivio-Projekt setzt auf dieser Website keine Cookies, keine Analyse und
keine eingebetteten Dienste Dritter ein.

## 5. Kontakt zum Projekt

Fragen zur Software selbst laufen öffentlich über
[GitHub](https://github.com/Arrgh106/Tivio). Anliegen zu Daten auf einem
bestimmten Tivio-Server kann das Projekt nicht beantworten – dafür ist
dessen Betreiber zuständig.

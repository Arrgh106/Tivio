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

Stand: 07.12.2026

## 1. Das Tivio-Projekt erhebt keine Daten

Tivio ist [Open-Source-Software zum Selbsthosten](/Tivio/de/terms/). Das
Projekt betreibt keine Server für Nutzerinnen und Nutzer und hat keinen
Zugriff auf Tivio-Server anderer Personen.

- Weder der Tivio-Server noch die Tivio-Apps senden Daten an das
  Tivio-Projekt: keine Telemetrie, keine Nutzungsstatistik, keine
  Absturzberichte, keine Werbung. Die Apps lesen keine Werbe- oder
  Gerätekennungen aus.
- An den Server, dessen Adresse du einträgst, senden die Apps die Daten
  deines Kontos sowie eine von der App erzeugte Installationskennung,
  App-Name und -Version, System und Gerätemodell.

## 2. Direkte Verbindungen der Apps zu Drittanbietern

Neben dem Server und den Diensten, die er vorgibt, verbinden sich die Apps
direkt mit Drittanbietern, wenn du eine Funktion nutzt, die das braucht.
Diese sehen dabei deine IP-Adresse und die genannten Angaben:

| Funktion | Anbieter | Wann | Was übertragen wird |
| --- | --- | --- | --- |
| Bilder (Poster, Hintergründe, Besetzung) | TMDB (`image.tmdb.org`), weitere Bild-Hosts aus den Daten des Servers (z. B. TheTVDB) | beim Anzeigen | Bildadresse |
| Untertitel-Dateien | OpenSubtitles über Stremio (z. B. `subs5.strem.io`) | beim Laden eines Untertitels | Datei-Adresse |
| Jugendschutz-Hinweise | tiffara.com | beim Abspielen; standardmäßig an, in den Einstellungen abschaltbar | IMDb-Nummer des Titels |
| Intro-Zeiten bei Anime | aniskip.com | beim Abspielen von Anime; „Intro überspringen“ standardmäßig an | MyAnimeList-Nummer, Folge |
| Trailer | YouTube | wenn du einen Trailer abspielst oder Trailer angezeigt werden | Video-Kennung; YouTube kann Cookies setzen |
| Audio-Untertitel-Sync | GitHub bzw. Hugging Face (Sprachmodell), OpenSubtitles | nur wenn du die Funktion startest | Modell-Download; Titel- und Folgenkennung |
| P2P-Streams | öffentliche BitTorrent-Tracker und andere Teilnehmer | nur beim Abspielen eines solchen Streams | Info-Hash; die IP-Adresse ist für andere Teilnehmer sichtbar |
| Nach Updates suchen (Android) | GitHub | auf Knopfdruck oder wenn du die automatische Prüfung einschaltest | Anfrage nach der neuesten Version |
| Anime Skip, MDBList, TMDB, Trakt, Simkl | jeweiliger Anbieter | nur wenn du sie selbst verbindest oder einen Schlüssel einträgst | Zugangsdaten, Kennungen von Titeln, bei Trakt und Simkl Gesehen- und Fortschrittsdaten |

Für diese Anbieter gelten deren Datenschutzbestimmungen. Das Tivio-Projekt
erhält von diesen Verbindungen nichts.

## 3. Wer für deine Daten verantwortlich ist

Alle Daten, die bei der Nutzung eines Tivio-Servers anfallen – Konto,
Profile, Fortschritt, Geräte, Protokolle –, liegen ausschließlich auf
diesem Server. **Verantwortlicher** im Sinne der DSGVO ist allein, wer ihn
betreibt. An ihn richtest du Auskunfts-, Lösch- und alle anderen Anliegen.

## 4. Hinweise für Betreiber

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
TheTVDB, Untertitel über OpenSubtitles, Listen von MDBList, Trakt und TMDB
für die Startseite und Altersfreigaben bei Wikidata ab (nur für Deutschland; die Freigabelisten der Länder kommen von TMDB, ohne Nutzerdaten; übermittelt werden Kennungen
von Titeln und die Adressen der Listen, die du einträgst, keine
Nutzerdaten); Bilder und Untertiteldateien laden die Apps
direkt bei diesen Diensten. Optional verknüpfen Nutzer selbst Dienste wie
Trakt. Was davon auf deinem Server zutrifft, wie lange du Daten und
Sicherungen aufbewahrst und wo dein Server steht, bestimmst du.

## 5. Diese Website

Diese Dokumentation wird über GitHub Pages bereitgestellt. Beim Aufruf
verarbeitet GitHub technisch notwendige Daten wie deine IP-Adresse; es
gilt die [Datenschutzerklärung von GitHub](https://docs.github.com/de/site-policy/privacy-policies/github-general-privacy-statement).
Das Tivio-Projekt setzt auf dieser Website keine Cookies, keine Analyse und
keine eingebetteten Dienste Dritter ein.

## 6. Kontakt zum Projekt

Fragen zur Software selbst laufen öffentlich über
[GitHub](https://github.com/Arrgh106/Tivio). Anliegen zu Daten auf einem
bestimmten Tivio-Server kann das Projekt nicht beantworten – dafür ist
dessen Betreiber zuständig.

---
title: Quellen
description: Jellyfin-, Plex- und Xtream-Server sowie die Mediathek der öffentlich-rechtlichen Sender hinzufügen, ihre Zugänge verwalten, sie Profilen zuweisen und interne Adressen verstehen.
---

Eine **Quelle** ist einer deiner Medienserver. Tivio unterstützt **Jellyfin**,
**Plex**, **Xtream** (IPTV-VOD mit Filmen und Serien) und die **Mediathek**
der öffentlich-rechtlichen Sender. Quellen fügst du
unter **Quellen → Quelle hinzufügen** hinzu, legst für jede einen oder mehrere
Zugänge an und weist sie deinen Profilen zu.

Die Seite **Quellen** listet deine eigenen Quellen mit Status, Adresse,
Zugängen und Profilen, darunter die **Dir vergebenen Quellen** von Root.
Von diesen siehst du Name, Typ und deine Zugänge, aber weder
Adresse noch Zugangsdaten.

## Adressen

Jede Quelle hat zwei Adressen:

- **Öffentliche Adresse.** Diese Adresse bekommen die Geräte in den
  Stream-Adressen, zum Beispiel `https://jellyfin.example.com`. Sie muss von
  überall erreichbar sein, wo die Apps abspielen.
- **Interne Adresse (optional, unter „Erweitert“).** Nur der Tivio-Server
  nutzt sie für seine eigenen Abfragen, zum Beispiel `http://jellyfin:8096`.
  Ist sie leer, nimmt Tivio die Adresse im Heimnetz (nur Root-Quellen, siehe
  [Heimnetz-Wiedergabe](/Tivio/de/guides/home-network/)), sonst die
  öffentliche Adresse.

### Welche Adressen Tivio erreichen darf

Tivio ruft Daten von den Servern ab, die du einträgst. Damit niemand über ein
Konto dein Netz ausspähen kann, gilt:

- Quellen von **Konten** dürfen nur **öffentliche** Adressen
  erreichen. Das wird nach der DNS-Auflösung geprüft. Private, Loopback- und
  Link-Local-Adressen werden abgelehnt, Weiterleitungen werden nicht
  verfolgt. Der Verbindungstest meldet dann „Adresse nicht erlaubt“.
- Nur **Root-Quellen** dürfen eine interne Adresse haben und private
  Adressen (LAN) erreichen.

Die Server in deinem Heimnetz trägt Root also als eigene Quellen ein (siehe
[Root-Quellen](/Tivio/de/guides/administration/#root-quellen)) und braucht
nichts weiter. Eine Quelle eines Kontos bleibt auch nach der Annahme durch
Root auf öffentliche Adressen beschränkt, auch wenn Root sie für dieses Konto
angelegt hat.

#### Kein Schalter für alle Konten

Das Tivio-Programm kennt zwar einen Schalter,
`TIVIO_ALLOW_PRIVATE_SOURCES=true`, mit dem die Quellen **jedes** Kontos
private Adressen erreichen dürfen. Er ist nur für Tests und lokale
Entwicklung gedacht: Mit ihm könnte jedes Konto deinen Server Anfragen in
dein lokales Netz schicken lassen. Der Container reicht ihn nie an Tivio
weiter, keine Container-Variable und keine Zeile in `/config/overrides.env`
schaltet ihn also ein.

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
| Mediathek | Nichts einzugeben: ein Zugang ohne Zugangsdaten, siehe [Mediathek](#mediathek) |

Klicke auf der Seite der Quelle unter **Zugänge** auf **Zugang anlegen**.
Jeder Zugang zeigt seinen Zustand:

| Zustand | Bedeutung |
| --- | --- |
| Frei | Noch nutzt ihn niemand |
| An dich vergeben | Du kannst ihn für deine eigenen Profile wählen |
| Verteilt | Root hat ihn an ein anderes Konto vergeben. An welches, siehst du nie |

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

### Mediathek

Die Quelle **Mediathek** liefert Streams der deutschsprachigen öffentlich-rechtlichen
Sender (ARD und Landesrundfunkanstalten, ZDF, 3sat, ARTE, ORF, SRF, KiKA,
Phoenix) als zusätzliche Streams neben denen deiner anderen Quellen, zum
Beispiel `Mediathek · 3sat · 1080p` neben `Jellyfin · 1080p`. Die App spielt
direkt vom Server des Senders; Tivio gibt nur die Adresse heraus und hostet
nichts, das Video läuft nicht über Tivio, auch nicht bei Konten im Heimnetz.

- **Nur zugeordnete Titel.** Die Mediathek liefert nur Streams zu Filmen und
  Folgen, die Tivio sicher einem Titel bei TMDB oder TVDB zuordnen kann. Es
  gibt keinen Katalog, keine Reihe auf der Startseite und kein Durchstöbern,
  keine Nachrichten, Magazine oder Regionalsendungen. Ist die Zuordnung
  unklar (mehrere Filme mit gleichem Titel, ein Remake, mehrere verschiedene
  Folgen), gibt es keinen Stream: Lieber kein Stream als ein falscher.
- **Einrichten.** Nur Root legt die Quelle an, mit der Schaltfläche
  **Mediathek hinzufügen** unter **Verwaltung → Alle Quellen** (nicht über
  **Quelle hinzufügen**). Es gibt höchstens eine pro Installation, sie
  braucht weder Adresse noch Zugangsdaten. Beim Anlegen entsteht ein Zugang
  „Mediathek“. Wie jeden anderen Zugang vergibt Root ihn an Konten und weist
  ihn Profilen zu; für weitere Konten legt Root weitere Mediathek-Zugänge an.
  Mediathek-Zugänge lassen sich nicht einreichen. Den Stand der Filmliste
  (geladen am, Anzahl Einträge, letzter Fehler) zeigt ein Feld auf der Seite
  der Quelle; einen Verbindungstest gibt es für die Mediathek nicht.
  Eine neue Zuweisung kommt ans Ende der Reihenfolge des Profils, Root kann
  sie umsortieren.
- **Schlüssel.** Die Zuordnung nutzt TMDB und TVDB, beide optional:

  | Schlüssel | Was die Mediathek liefert |
  | --- | --- |
  | TMDB und TVDB | Filme und Folgen; Folgennamen aus beiden Diensten |
  | Nur TMDB | Filme und Folgen; Folgennamen nur von TMDB |
  | Nur TVDB | Nur Folgen mit TVDB-ID; keine Filme (Laufzeit und Jahr kommen von TMDB) |
  | Keiner | Nichts |

  TMDB heißt: der Schlüssel des Profils oder von Root, sonst `TMDB_API_KEY`;
  TVDB ist Tivios TVDB-Zugang. Die Seite der Quelle zeigt einen Hinweis, wenn
  kein TMDB-Schlüssel verfügbar ist.
- **Geosperre.** Viele Sendungen laufen nur in einigen Ländern. Tivio
  entscheidet nach dem Land des Geräts und bietet einen Stream nur an, wo er
  läuft. Das Land stammt aus einer Offline-Datenbank, die im Image
  mitgeliefert wird (keine Abfrage bei Dritten); ein Gerät im Heimnetz gilt
  als im Land des Servers. Lässt sich das Land nicht bestimmen, wird der
  Stream angeboten. Ein beschränkter Stream trägt einen Hinweis im Namen,
  zum Beispiel `Mediathek · 3sat · 1080p · nur DACH` oder `nur DE`; Streams
  von SRF gelten als `nur CH`.
- **Fassungen.** Neben der normalen Fassung bietet Tivio weitere mit Hinweis
  an: `AD` (Audiodeskription), `Klare Sprache`, `DGS` (Gebärdensprache) und
  `OV` (Originalfassung). Die normale Fassung steht vorn.
- **Inhalte verschwinden.** Die Sender halten Titel nur befristet online.
  Läuft die Verfügbarkeit ab, ist der Stream weg, und damit auch der
  Mediathek-Stream des Titels in der App.
- **Filmliste.** Tivio ruft die Filmliste des Projekts
  [MediathekView](https://mediathekview.de) alle 6 Stunden schonend ab (nur
  bei Änderung), hält einen Index im Speicher und behält den alten, wenn ein
  Abruf scheitert. Nach außen geht nur dieser Abruf, dazu wie gewohnt die
  Anfragen an TMDB und TVDB; was dein Haushalt sucht, erfährt kein
  Mediathek-Dienst. Direkt nach einem Neustart liefert die Mediathek nichts,
  bis die Liste geladen ist; die anderen Quellen werden nicht verzögert.
  Scheitert das erste Laden, versucht Tivio es nach 5, 15 und 30 Minuten und
  dann stündlich erneut. Löschst du die Quelle, gibt Tivio den Index frei.
- **Stand einer Anfrage.** Die Stand-Seite einer Anfrage zählt eine Folge,
  die es nur in der Mediathek gibt, nicht immer als verfügbar; sie kann sie
  weiter als anfragbar zeigen, obwohl die Stream-Liste einen
  Mediathek-Stream hat. Das ist Absicht: lieber vorsichtig als falsch.
- **Image und Namensnennung.** Die Länder-Datenbank ist DB-IP Lite
  (CC BY 4.0): IP Geolocation by [DB-IP](https://db-ip.com). Sie wird mit dem
  Image aktualisiert; siehe
  [NOTICE](https://github.com/Arrgh106/Tivio/blob/main/NOTICE).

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
| Eingereicht | Wartet auf die Entscheidung von Root |
| Angenommen | Root darf ihre Zugänge an andere Konten vergeben |
| Abgelehnt | Root hat abgelehnt. Du nutzt sie weiter und kannst sie erneut einreichen |

Deine eigenen Vergaben und Zuweisungen gelten in jedem Status. Root-Quellen
sind immer angenommen. Wie du eine Quelle mit anderen Konten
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

Tivio verwaltet das Add-on selbst; die Weboberfläche hat keine
Add-on-Liste. In den Apps kannst du es verschieben oder deaktivieren, die
Synchronisation löscht es aber nicht. Solange Root **Infos liefern**
eingeschaltet hat, ist es das einzige Add-on jedes Profils, und die
Apps können es nicht ändern (siehe
[Was Tivio an die Apps liefert](/Tivio/de/guides/administration/#was-tivio-an-die-apps-liefert)).

Profile mit dem Recht zum Anfragen bekommen das Add-on auch ohne Quelle,
solange Radarr oder Sonarr eingerichtet ist. Hat keine ihrer Quellen einen
Titel, enthält die Liste dann Anfrage- oder Stand-Einträge statt Streams;
siehe [Anfragen](/Tivio/de/guides/requests/).

Die Apps fragen Titel über ihre IMDb- oder TMDB-ID an. Um IMDb-IDs in TMDB-IDs
umzurechnen, nimmt Tivio den TMDB-Schlüssel (v3) des Profils, sonst den zentralen
Schlüssel von Root (**Verwaltung → Integrationen**), sonst den von Profil 1, sonst `TMDB_API_KEY`. Ohne Schlüssel werden Titel, die
per IMDb-ID angefragt werden, nur in Quellen gefunden, die diese IMDb-ID selbst
kennen.

### Serien in DVD- oder absoluter Reihenfolge

Hat Root einen TVDB-Zugang hinterlegt (**Verwaltung → Integrationen → TVDB**),
ordnet Tivio die Folgen einer Serie in Jellyfin und Plex über die TVDB-Folgen-ID
zu statt über Staffel- und Folgennummer. So spielt eine Serie, die in der Quelle
in DVD- oder absoluter Reihenfolge liegt, die richtige Datei.

- **Jellyfin:** Die Folgen brauchen die TVDB-ID (`ProviderIds.Tvdb`), meist
  über das TVDB-Plugin von Jellyfin.
- **Plex:** Die Folgen brauchen eine `tvdb://`-GUID.
- Doppelfolgen (zwei Teile in einer Datei, etwa ein zweiteiliger Pilotfilm)
  erkennt Tivio an Ausstrahlungsdatum und Länge: Die Datei lief am Tag beider
  Teile (ein Tag Toleranz, weil Quellen Daten je nach Zeitzone verschieben),
  trägt die TVDB-ID des ersten Teils oder einen reinen DVD-Eintrag von TVDB und
  ist mindestens 1,5-mal so lang wie die übrigen Folgen der Staffel. Eine Folge
  mit reinem DVD-Eintrag (nicht in der Ausstrahlungsreihenfolge) wird weiter
  über ihre Nummer gefunden. Ist nichts eindeutig und trägt die Folge mit der
  angefragten Nummer die TVDB-ID einer anderen ausgestrahlten Folge, liefert
  diese Quelle keinen Stream statt einer falschen Folge.
- Ohne hinterlegten Schlüssel, wenn die Folgen der Serie in der Quelle keine
  TVDB-IDs tragen, bei langsamem oder nicht erreichbarem TVDB und bei Xtream-Quellen
  ordnet Tivio wie bisher über Staffel- und Folgennummer zu.
- Die TVDB-Abfrage dauert höchstens etwa 2 Sekunden und zählt zum üblichen
  Zeitlimit jeder Quelle: Eine Streamliste dauert insgesamt nie länger als
  ohne TVDB. Die Antworten von TVDB werden zwischengespeichert (Serien
  7 Tage, Folgenlisten 1 Tag, Fehlschläge 2 Minuten), spätere Anfragen
  warten also kaum.
- Die Apps sind nicht betroffen und brauchen keine Änderung.

### Folgenlisten von Serien

Mit einem TVDB-Zugang liefert das Tivio-Add-on auch die **Folgenliste** einer
Serie selbst (die Ressource `meta`, siehe
[App-Vertrag für Serien](/Tivio/de/reference/app-contract-series/)). Die Liste
enthält alle Folgen, die TVDB kennt, in der Reihenfolge der Serie, jede mit der
Kennzeichnung **vorhanden** oder nicht. Jede Folge hat eine feste Kennung, die
App spielt also genau die Folge, die sie zeigt. Die Apps bekommen diese Listen
erst, wenn Root **Infos liefern** einschaltet (Integrationen → Einstellungen,
anfangs aus; siehe
[Verwaltung](/Tivio/de/guides/administration/#was-tivio-an-die-apps-liefert)).

- **Reihenfolge erkennen.** Tivio vergleicht die Bibliothek aller Jellyfin- und
  Plex-Quellen der Instanz (Staffel, Folge, TVDB-ID) mit den Reihenfolgen von
  TVDB (Ausstrahlung, DVD, absolut) und nimmt die mit den meisten Treffern; bei
  Gleichstand oder ohne Bibliothekstreffer die Ausstrahlung. Das Ergebnis gilt
  einen Tag. Die Reihenfolge ist für alle Konten gleich. Antwortet eine Quelle
  nicht (Fehler oder keine Antwort binnen 6 Sekunden), ist die Erkennung
  unvollständig: Nichts wird gespeichert, 2 Minuten gilt die zuletzt
  gespeicherte Reihenfolge (sonst Ausstrahlung). Die Erkennung läuft je Serie
  einmal im Hintergrund; eine Stream-Anfrage startet nie eine (sie nimmt die
  gespeicherte Reihenfolge).
- **Selbst festlegen.** Root kann die Reihenfolge je Serie auf der Seite
  **Verwaltung → Serien-Reihenfolge** festlegen (siehe
  [Verwaltung](/Tivio/de/guides/administration/#serien-reihenfolge)). Eine
  Festlegung schlägt die Erkennung und gilt sofort.
- **Streams.** Eine Anfrage mit Folgenkennung wird in jeder Quelle in deren
  eigener Zählung gesucht: Jellyfin und Plex über die TVDB-ID der Folge, sonst
  über die Nummer in der Reihenfolge dieser Quelle.
- **Xtream.** Xtream-Anbieter zählen meist nach TMDB. Tivio ordnet die
  TVDB-Folge der TMDB-Folge über das Ausstrahlungsdatum zu (Staffellisten von
  TMDB, zentraler TMDB-Schlüssel von Root; bei Gleichstand über die Position am
  Tag). Fasst TMDB zwei TVDB-Teile zu einer Folge zusammen, zeigen beide Teile
  auf diese eine. Folgen im Tagesabstand (tägliche Sendungen) werden nur
  zugeordnet, wenn TMDB dort genau gleich viele an denselben Tagen führt; eine
  um einen Tag verschobene TMDB-Liste gilt als unklar. Ausstrahlungsnummern gelten nur, wenn gar keine
  TMDB-Zuordnung möglich ist (kein zentraler Schlüssel, TMDB kennt die Serie
  nicht, Staffel unbekannt).
- **Sicherheitsregel.** Ist die Zuordnung unklar oder scheitert TMDB, gibt es
  **keinen** Xtream-Stream: Kein Stream ist besser als ein falscher.
- **Vorhanden.** Die Kennzeichnung wird je Profil aus den eigenen Quellen des
  Profils (Jellyfin, Plex, Xtream) berechnet und kann einige Stunden alt sein
  (6 Stunden zwischengespeichert, 2 Minuten, wenn eine Quelle nicht lesbar
  war).
- **Ohne TVDB.** Ohne TVDB-Zugang und bei einer Serie, die TVDB nicht kennt,
  liefert das Add-on stattdessen TMDBs Folgenliste (Staffeln und Nummern von
  TMDB, zentraler TMDB-Schlüssel von Root). Ihre Folgen findet Tivio in den
  Quellen über das Ausstrahlungsdatum: über die passende TVDB-Folge, wo es
  eine gibt, sonst Jellyfin und Plex nur, wenn ihr Datum höchstens einen Tag
  von TMDBs abweicht, Xtream über TMDBs Nummern. Lieber kein Stream als ein
  falscher.
- Bei einem TVDB-Fehler oder nach 4 Sekunden antwortet das Add-on auf `meta`
  mit 404, und die App weicht auf ihr nächstes Metadaten-Add-on aus, falls sie
  eines hat.

### Infos, Kataloge und Untertitel

Außer Streams und Folgenlisten kann das Tivio-Add-on auch die Infoseiten von
Filmen (TMDB), die Reihen der Startseite und die Suche (TMDB), saisonale
Sammlungen und Untertitel (OpenSubtitles v3) liefern. Root schaltet die
Infos (und mit ihnen Reihen, Suche und Sammlungen) und die Untertitel unter
**Verwaltung → Integrationen → Einstellungen** ein; siehe
[Was Tivio an die Apps liefert](/Tivio/de/guides/administration/#was-tivio-an-die-apps-liefert).
Die Quellen liefern weiterhin nur die Streams: Reihen und Suche zeigen, was
TMDB führt, und die Infoseite kennzeichnet, ob eine Quelle des Profils den
Titel hat (**vorhanden**). Untertitel findet Tivio über die IMDb-ID des
Titels und bei Folgen über Staffel und Folge.

### Wann neue Titel erscheinen

Tivio hält einen Index der Bibliothek jeder Quelle, um Anfragen schnell zu
beantworten:

- **Jellyfin und Plex:** Der Index wird alle 15 Minuten aufgefrischt. Ein
  gerade hinzugefügter Titel erscheint nach spätestens 15 Minuten in den Apps.
- **Xtream:** Der Katalog wird beim ersten Zugriff geladen und alle 6 Stunden
  im Hintergrund aufgefrischt.
- **Mediathek:** Die Filmliste wird alle 6 Stunden abgerufen, siehe
  [Mediathek](#mediathek).

## Bearbeiten und löschen

Änderungen an einer Quelle gelten sofort für alle Profile, denen sie
zugewiesen ist. Umbenennen lässt den Status, wie er ist. Änderst du Adresse
oder Admin-API-Schlüssel einer **angenommenen** Quelle, geht sie zurück auf
**Eingereicht**: Root muss sie erneut ansehen, und Vergaben an
andere Konten fallen samt ihrer Zuweisungen weg.

Löschst du eine Quelle, verschwindet sie mit allen Zugängen, Vergaben und
Zuweisungen, auch aus den Profilen anderer Konten, denen ein Zugang vergeben
war.

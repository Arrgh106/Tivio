---
title: Anfragen
description: Profile können fehlende Filme, Folgen und Staffeln aus den Apps anfragen. Radarr und Sonarr anbinden, festlegen, wer anfragen darf, und wie die Anfrage-Einträge aussehen.
---

Fehlt ein Film oder eine Folge in allen Quellen eines Profils, kann Tivio
anbieten, sie anzufragen. Tivio legt den Titel dann in **Radarr** (Filme)
bzw. **Sonarr** (Serien) an und startet die Suche. Sobald der Download
importiert ist und dein Medienserver ihn listet, erscheint der Titel als
normaler Stream im Tivio-Add-on.

Das erledigt Tivio selbst. Seerr, Overseerr oder ein anderes Anfrage-Programm
brauchst du dafür nicht.

Einrichten kann das nur **Root**, unter **Verwaltung → Anfragen**. Ohne
vollständig eingerichteten Dienst und für Profile ohne das Recht ändert sich
in den Apps nichts.

## Radarr und Sonarr einrichten

Die Seite hat zwei Reiter: **Dienste** und **Rechte**. Der Reiter **Rechte**
zeigt als Zahl, wie viele Profile anfragen dürfen. Ohne JavaScript stehen
beide Bereiche untereinander.

Unter **Dienste** hat jeder Dienst eine Zeile: links Logo, Name und wofür er
da ist (**Radarr** – Filme, **Sonarr** – Serien), rechts seine Felder. Jeder
Dienst ist unabhängig: Du kannst auch nur einen einrichten.

1. Trage die **Adresse (URL)** des Dienstes ein, zum Beispiel
   `http://radarr:7878` oder `http://sonarr:8989`. Root darf hier eine Adresse
   im Heimnetz angeben; die hier eingetragene Adresse ist die einzige private
   Adresse, die Tivio dafür anspricht.
2. Trage den **API-Schlüssel** ein (in Radarr bzw. Sonarr unter Einstellungen →
   Allgemein). Er wird verschlüsselt gespeichert und nie wieder angezeigt:
   Ein gespeicherter Schlüssel erscheint als Punkte mit seinen letzten vier
   Zeichen und „hinterlegt“. Mit **Ändern** gibst du einen neuen ein. Einzeln
   entfernen lässt er sich nicht, weil ein Dienst ohne Schlüssel nicht
   funktioniert; dafür gibt es **Anbindung entfernen** (siehe unten).
3. Klicke auf **Verbindung testen**. Das Ergebnis steht neben dem Knopf. Bei
   Erfolg liest Tivio die Auswahl aus dem Dienst und bietet sie an; vorher
   zeigen die Zeilen die gespeicherten Werte („Nach dem Test wählbar.“).
4. Wähle das **Qualitätsprofil** und den **Stammordner** für neue Titel. Bei
   Radarr wählst du zusätzlich die **Mindestverfügbarkeit** (**angekündigt**,
   **im Kino** oder **veröffentlicht**; Vorgabe **veröffentlicht**): ab wann
   Radarr einen Film als verfügbar ansieht und nach ihm sucht.
5. Sobald etwas geändert ist, erscheint unten die Leiste **Ungespeicherte
   Einstellungen**. Klicke dort auf **Änderungen speichern**. Gespeichert wird
   nur der Dienst, an dem du etwas geändert hast (bei Änderungen an beiden
   beide). Wird einer abgelehnt, zum Beispiel weil der Schlüssel fehlt, wird
   nichts gespeichert und die Meldung steht beim betroffenen Dienst.

Ein Dienst ohne vollständige Einrichtung (Adresse, Schlüssel, Qualitätsprofil
und Stammordner) zeigt den Hinweis „Nicht vollständig eingerichtet – keine
Anfragen dieses Typs.“ und bietet keine Anfragen an.

Gut zu wissen:

- Der gespeicherte API-Schlüssel wird nur an die gespeicherte Adresse
  geschickt. Änderst du die Adresse, musst du den Schlüssel neu eingeben;
  Tivio sagt dir „Für eine geänderte Adresse bitte den API-Schlüssel erneut
  eingeben.“
- Lässt sich ein gespeicherter Schlüssel nicht lesen (zum Beispiel nach einem
  geänderten Server-Geheimnis), zeigt das Schlüsselfeld „nicht lesbar“ und
  „Nicht nutzbar – bitte den API-Schlüssel neu eingeben.“ Bis dahin gilt der
  Dienst als nicht eingerichtet.
- **Anbindung entfernen** (unter dem Namen des Dienstes, nach einer
  Rückfrage) löscht Adresse, Schlüssel und Auswahl des Dienstes aus Tivio.
  Titel, die schon in Radarr oder Sonarr liegen, bleiben dort.

## Wer darf anfragen

Der Reiter **Rechte** listet jedes Profil jedes Kontos (Konto · Profil) mit
einem Schalter **darf anfragen**. Er ist für alle Profile aus, bis du ihn
einschaltest. Nur Profile mit dem Recht sehen in den Apps Anfrage-Einträge;
der Schalter gilt sofort, ohne Speichern. Auf dem Handy steht jedes Profil
als eigener Block untereinander.

Ein Profil mit dem Recht bekommt das verwaltete Tivio-Add-on auch ohne
zugewiesene Quelle, sofern mindestens ein Dienst eingerichtet ist.

Anfrage-Einträge brauchen einen TMDB-Schlüssel (siehe unten). Hat ein Profil
mit dem Recht keinen und ist auch kein serverweiter Schlüssel gesetzt, steht
bei ihm „Kein TMDB-Schlüssel – keine Anfrage-Einträge“.

## Wie es in den Apps aussieht

Die Einträge erscheinen in der normalen Streamliste des Tivio-Add-ons unter
dem Namen „Tivio“, aber nur, wenn alles Folgende zutrifft:

- Das Profil darf anfragen und der passende Dienst ist vollständig
  eingerichtet.
- **Alle** Quellen des Profils haben geantwortet und keine hat den Titel. Ist
  eine Quelle ausgefallen oder zu langsam, gibt es gar keine Anfrage-Einträge;
  so führt ein Ausfall nicht zu sinnlosen Anfragen.
- Der Titel ist bei TMDB bekannt, und eine Serie hat auch eine TVDB-ID (Sonarr
  braucht sie). Ohne sie bekommt der Titel keine Einträge.
- Tivio kann TMDB fragen: Dafür braucht es einen TMDB-Schlüssel, den des
  Profils (in der App hinterlegt), sonst den zentralen Schlüssel, den Root
  unter **Verwaltung → Integrationen** hinterlegt, sonst den von Profil 1 des
  Kontos, oder den serverweiten Schlüssel
  [`TMDB_API_KEY`](/Tivio/de/reference/configuration/). Ohne Schlüssel gibt es
  keine Anfrage-Einträge.

| Lage | Eintrag (Deutsch / Englisch) |
| --- | --- |
| Film nicht in Radarr | **Film anfragen** / Request movie |
| Folge einer Serie, Folge, Staffel oder Serie nicht überwacht | **Folge N anfragen** / Request episode N und **Staffel N anfragen** / Request season N |
| In der Warteschlange | **Wird geladen – 45 %**, mit Restzeit, wenn bekannt |
| Download fertig, wird übernommen | **Wird übernommen** |
| Angefragt, wird gesucht | **Angefragt – wird gesucht** |
| Noch nicht erschienen oder ausgestrahlt | **Angefragt – erscheint am …** |
| Datei vorhanden, noch keine Quelle listet sie | **Vorhanden – erscheint in Kürze** |

Bei **Vorhanden – erscheint in Kürze** frischt Tivio im Hintergrund die
Bibliotheksübersicht der Quellen des Profils auf (Jellyfin, Plex; je Quelle
höchstens einmal pro Minute). Sobald der Medienserver die Datei eingelesen
hat, erscheint der Titel meist innerhalb etwa einer Minute. Eine Serie, die
der Medienserver vorher nicht kannte, kann einige Minuten länger brauchen,
weil er erst ihre Metadaten holt und die ganze Bibliothek durchsucht.

Die Texte folgen der Sprache des Profils (Deutsch oder Englisch, andere
Sprachen bekommen Englisch). Bei einer Serie zeigt der Stand die **geöffnete
Folge**: Ist diese Folge schon überwacht (auch in einer sonst nicht
überwachten Staffel), wird sie geladen oder ist sie da, siehst du den Stand
statt der Anfrage-Einträge. Ist die Serie selbst in Sonarr nicht überwacht,
sucht Sonarr nichts; dann gibt es wieder Anfrage-Einträge. **Staffel N
anfragen** schaltet dann die Überwachung der Serie ein, **Folge N anfragen**
nicht: Eine pausierte Serie bleibt pausiert, nur die Folge wird überwacht
und einmal gesucht.

**Folge N anfragen** lässt Sonarr nur diese eine Folge überwachen und suchen.
Kennt Sonarr die Serie noch nicht, legt Tivio sie mit lauter nicht
überwachten Staffeln an und schaltet danach nur die Folge ein; an den
Staffeln einer schon vorhandenen Serie ändert es nichts. **Staffel N
anfragen** überwacht und sucht die ganze Staffel der geöffneten Folge. Eine
ganze Serie lässt sich nicht mehr auf einmal anfragen. Eine von Tivio neu
angelegte Serie überwacht spätere neue Staffeln nicht von selbst; bei einer
schon vorhandenen Serie bleibt diese Einstellung, wie sie ist.

Eine Anfrage, die im Hintergrund noch läuft, meldet **Angefragt – wird
gesucht**, damit der Eintrag nicht wieder zum Knopf wird.

### In den Tivio-Apps

Die Tivio-Apps erkennen diese Einträge an einer Markierung. Sie zeigen einen
Knopf, schicken die Anfrage beim Antippen im Hintergrund ab, zeigen den Stand
live („Wird geladen – 45 %“ usw.) und starten die Wiedergabe, sobald eine
Quelle den Titel hat. Den technischen Vertrag für App-Entwickler findest du
als
[`docs/app-request-contract.md`](https://github.com/arrgh106/Tivio/blob/main/docs/app-request-contract.md)
im Repository.

Für die Live-Anzeige halten die Apps, solange die Seite offen ist, eine
Verbindung offen (Server-Sent Events): Der Fortschritt erscheint innerhalb
von Sekunden, ohne dass die App ständig neu fragt; ohne diese Verbindung
fragt sie alle 10–30 Sekunden. Läuft Tivio hinter einem eigenen
Reverse-Proxy, muss er solche Datenströme ungepuffert durchlassen: Nginx
Proxy Manager tut das von selbst, weil Tivio `X-Accel-Buffering: no`
mitschickt. Ein Proxy, der puffert oder lange Verbindungen kappt, macht die
Anzeige nur träger; Anfragen funktionieren weiter.

### In anderen Apps

Apps, die die Markierung nicht kennen (die originalen Nuvio-Apps), zeigen
dieselben Einträge als gewöhnliche Streams. Antippen spielt einen **kurzen
stummen Clip** ab, der die Anfrage ausführt und das Ergebnis nennt, zum
Beispiel „Angefragt“. Den Clip gibt es in der Sprache des Profils; er zeigt
eine Überschrift und eine Zeile darunter:

| Fall | Clip (Deutsch) | Clip (Englisch) |
| --- | --- | --- |
| Angefragt | **✓ Angefragt** – Erscheint hier, sobald der Titel geladen ist. | **✓ Requested** – It will show up here once it has been downloaded. |
| Wird schon geladen | **Wird schon geladen** – Erscheint hier, sobald der Titel da ist. | **Already downloading** – It will show up here once it is ready. |
| Schon vorhanden | **Schon vorhanden** – Erscheint in Kürze. | **Already there** – It will show up shortly. |
| Fehlgeschlagen | **Anfrage fehlgeschlagen** – Bitte später erneut versuchen. | **Request failed** – Please try again later. |
| Zu viele Anfragen | **Zu viele Anfragen** – Bitte später erneut versuchen. | **Too many requests** – Please try again later. |
| Anfrage läuft noch (Ergebnis steht noch aus) | **Anfrage läuft …** – Der Stand steht gleich in der Liste. | **Request in progress …** – Check the list for its status in a moment. |
| Stand-Eintrag geöffnet (löst nichts aus) | **Noch nicht da** – Der Stand steht in der Liste. | **Not there yet** – The list shows its status. |
| Autoplay (siehe unten) | **Noch nicht angefragt** – Zum Anfragen bitte „… anfragen“ auswählen. | **Not requested yet** – To request it, choose “Request …”. |

Manche Apps starten von selbst den ersten Stream der Liste (Autoplay). Das
löst bei Tivio keine Anfrage aus: Wird der Eintrag innerhalb von etwa einer
Sekunde nach dem Ausliefern der Liste geöffnet, sagt der Clip nur, dass du
den Anfrage-Eintrag **bitte auswählen** sollst. Tippe ihn danach bewusst an.

## Grenzen

- Angefragt wird eine einzelne **Folge** oder eine **Staffel**, nie die
  ganze Serie auf einmal.
- Es gibt keinen Anime-Typ: Serien werden als Standardserien angelegt.
- Es gibt keine Freigabe. Jedes Profil mit dem Recht fragt sofort an. Je
  Profil sind 20 Anfragen pro Stunde erlaubt; danach sagen Clip und Apps „Zu
  viele Anfragen“.
- Dieselbe Anfrage (gleiches Profil, gleicher Titel, gleicher Umfang) wird
  innerhalb von 10 Minuten nur einmal ausgeführt; wiederholtes Antippen
  liefert das Ergebnis der ersten.
- Bestehende Einstellungen in Radarr und Sonarr werden nicht überschrieben:
  Tivio ergänzt nur seinen Tag und überwacht, was du angefragt hast.
  Qualitätsprofil und Ordner eines schon vorhandenen Titels bleiben.
- Der kurze Bestätigungsclip kann in „Weiterschauen“ einer App auftauchen oder
  an Trakt gemeldet werden. Tivio kann das nicht verhindern.
- Antworten Radarr oder Sonarr nicht, verzögert das die Streamliste nicht: Die
  Standabfrage gibt nach 2 Sekunden auf, und es erscheinen die
  Anfrage-Einträge.

## Sicherheit

- Die API-Schlüssel werden mit dem Server-Geheimnis verschlüsselt gespeichert
  und tauchen nie in Seiten, Logs, Links oder Fehlermeldungen auf.
- Ein Anfrage-Link gilt 24 Stunden und ist an den Add-on-Schlüssel des Profils
  gebunden. Er enthält nur Art, Titel-ID, Staffel, Folge und Profil und führt daher
  nicht zu anderen Endpunkten von Radarr oder Sonarr. Bei jedem Aufruf wird neu
  geprüft: Recht und Einrichtung müssen noch bestehen.
- Jede ausgeführte Anfrage bekommt in Radarr bzw. Sonarr einen Tag, der das
  Profil ohne persönliche Daten kennzeichnet (`tivio-…`). Wer dahinter steht,
  zeigt das [Protokoll](/Tivio/de/guides/administration/#protokoll) in Tivio.

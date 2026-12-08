---
title: Verwaltung
description: Root, das eine Verwaltungskonto, verwaltet Konten, Einladungs- und Reset-Links, Einreichungen, eigene Quellen, Quellen und Vergaben jedes Kontos und das Protokoll.
---

Ein Tivio-Server wird von genau einem **Root**-Konto (Super-Admin)
verwaltet. Root ist kein App-Konto: Es meldet sich nur in der
Weboberfläche an, mit einem Benutzernamen statt einer E-Mail-Adresse, und hat
keine Profile, keine App-Daten und keine Quellen zum Schauen. Alle anderen
Konten sind normale Konten mit Profilen und haben keinerlei
Verwaltungsrechte.

Root legst du einmal an, beim ersten Aufruf der Weboberfläche, mit dem
Einrichtungscode aus dem Container-Log; siehe
[Erste Einrichtung](#erste-einrichtung).

## Rollen

| Rolle | Darf |
| --- | --- |
| Root | Konten anlegen, sperren und löschen, Einladungs- und Reset-Links erstellen. Eigene Quellen (Root-Quellen) anlegen, ihre Zugänge anlegen und an beliebige Konten vergeben. Eingereichte Quellen annehmen oder ablehnen und ihre Zugänge vergeben. Profile, Quellen, Vergaben und Profilzuweisungen jedes Kontos verwalten und das Protokoll lesen. Radarr und Sonarr anbinden und festlegen, welche Profile Titel anfragen dürfen. Standards für die Integrationen (TMDB, MDBList, Anime Skip, IntroDB) für alle Profile festlegen und Tivios TVDB-Zugang eintragen. Festlegen, was Tivio den Apps liefert (Infos samt Katalogen und Suche, Untertitel), und die Startseite (Reihen, Listen, Filter, Sammlungen) pflegen. Root kann sich nicht in den Tivio-Apps anmelden. |
| Kontoinhaber | Die eigenen Profile und Quellen verwalten, Zugänge anlegen, an sich selbst vergeben und den eigenen Profilen zuweisen, eine Quelle bei Root einreichen oder zurückziehen und ihm vergebene Quellen den eigenen Profilen zuweisen. |
| Profil (in der App) | Bekommt über das Add-on nur Streams aus den Zugängen, die ihm zugewiesen sind. |

Root kann jede Quelle umbenennen und ihre Adressen ändern, gespeicherte
Zugangsdaten aber nie lesen, nur überschreiben. Zugänge einer eingereichten
Quelle löschen kann nur der Inhaber. Die Sync-Daten der Apps (Bibliothek,
Fortschritt, Add-ons, Einstellungen) der Konten sieht und ändert Root nicht.

Konten sehen sich gegenseitig nie: Außerhalb der Verwaltung gibt es keine
Kontenliste, und ein Inhaber erfährt nie, wer einen Zugang seiner Quelle
hat.

## Erste Einrichtung

Ein neuer Container, und eine bestehende Installation beim ersten Start mit
dieser Version, hat noch kein Root. Bis es Root gibt, führt jede Seite der
Weboberfläche zur Einrichtungsseite (`/manage/einrichtung`).

1. Such den **Einrichtungscode**. Der Container schreibt ihn in einer Zeile
   ins Log:

   ```text
   ==== TIVIO EINRICHTUNGSCODE: ABCD-EFGH-JKLM-NPQR-STUV-WXYZ-2345-6789 ==== …
   ```

   Unter Unraid klickst du auf das Log-Symbol des Containers (oder auf das
   Container-Symbol, dann **Logs**). Auf jedem anderen Host hilft
   `docker logs tivio`, oder du lässt dir nur den Code ausgeben:

   ```sh
   docker exec tivio tivio setup-code
   ```

2. Öffne `https://<deine Domain>/manage` und gib den Code, einen
   Benutzernamen (Vorschlag `root`; 3 bis 32 Zeichen, Kleinbuchstaben,
   Ziffern, Punkt, Unterstrich und Bindestrich, kein `@`) und zweimal ein
   Passwort ein.
3. **Root-Konto anlegen** meldet dich als Root an.

Nimm ein langes, zufälliges Passwort, zum Beispiel aus einem
Passwort-Manager. Root darf auf dem Server alles, und seine Anmeldeseite ist
aus dem Internet erreichbar.

Der Code gilt nur, bis es Root gibt, und jeder Start des Containers ohne Root
erzeugt einen neuen (es zählt die neueste Zeile im Log). Er liegt als Datei
im eigenen Ordner des Containers `/config/tivio/` und ist nie Teil einer
`tivio backup`-Sicherung (eine rohe Kopie von `/config` kann ihn enthalten,
siehe [Einstellungen](/Tivio/de/install/all-in-one/#einstellungen)). Falsche Codes werden gebremst. Root einrichten kann nur, wer das
Container-Log lesen oder `docker exec` ausführen kann.

## Als Root anmelden

Du meldest dich auf der normalen Anmeldeseite an: Root-**Benutzername** in
das Feld **E-Mail oder Benutzername**, dann das Passwort. Eine Eingabe ohne
`@` wird gegen Root geprüft, eine E-Mail-Adresse gegen die Konten. Falscher
Benutzername und falsches Passwort bekommen dieselbe Antwort, und wiederholte
Fehlversuche werden gebremst.

Root sieht nur die Verwaltung. Nach der Anmeldung, und immer wenn es
`/manage` öffnet, landet es auf **Verwaltung → Übersicht**. Seiten der Konten
(Profile, Sync-Daten, deren eigene Quellenansicht) gibt es für Root nicht;
direkt aufgerufen antworten sie mit „nicht gefunden“. Der Knopf **Root** oben
öffnet ein Menü mit den Verwaltungsseiten, GitHub und **Abmelden**.

Ein Browser hat entweder eine Root-Sitzung oder eine Konto-Sitzung: Wer sich
als das eine anmeldet, meldet das andere ab. Eine Root-Sitzung endet nach
2 Stunden ohne Nutzung, spätestens nach 12 Stunden.

## Root-Passwort zurücksetzen

Root hat keine E-Mail-Adresse und keinen Reset-Link. Ein neues Passwort
setzt du im Container:

```sh
docker exec -it tivio tivio root-password
```

Der Befehl fragt das neue Passwort zweimal ab, ohne es anzuzeigen
(mindestens 12 Zeichen). Soll Tivio eines erzeugen und einmal ausgeben:

```sh
docker exec tivio tivio root-password --generate
```

Beides meldet Root sofort in allen Browsern ab und hebt die Anmeldebremse für
Root auf. Der Benutzername bleibt. Root lässt sich weder löschen noch
sperren.

## Übersicht

**Verwaltung → Übersicht** zeigt die Zahl der Konten (und wie viele gesperrt
sind), die offenen Einreichungen, alle Quellen (und wie viele davon Root
gehören) und die letzten Einträge des Protokolls.

## Konten

**Verwaltung → Konten** listet alle Konten des Servers. Root selbst steht
nicht in der Liste.

- **Konto anlegen.** E-Mail und Anzeigenamen eingeben. Tivio zeigt einmal
  einen Einladungslink an. Siehe
  [Einladungslinks und Reset-Links](/Tivio/de/guides/accounts-and-profiles/#einladungslinks-und-reset-links).
- **Reset-Link.** Erstellt einen neuen Link für ein vergessenes Passwort.
- **Profile verwalten.** Öffnet die Profile dieses Kontos.
- **Quellen verwalten.** Öffnet die eigenen Quellen des Kontos und die
  Quellen, deren Zugänge ihm vergeben sind. Dort hakst du seine Profile an;
  vorausgewählt ist nichts. **Quelle hinzufügen** legt eine Quelle an, die dem
  Konto gehört und sofort angenommen ist.
- **Heimnetz** (Schalter). Kennzeichnet ein Konto deines
  eigenen Haushalts: Seine Geräte spielen Root-Quellen zu Hause über deren
  Heimnetz-Adresse ab, unterwegs über die öffentliche Adresse. Konten von
  Freunden bleiben öffentlich (Standard) und spielen immer über die
  öffentliche Adresse ab. Siehe
  [Heimnetz-Wiedergabe](/Tivio/de/guides/home-network/).
- **Sperren.** Beendet die Anmeldung sofort. Keines seiner Profile bekommt
  dann noch Streams. Alle Daten bleiben erhalten, **Entsperren** gibt den
  Zugang zurück.
- **Löschen.** Löscht das Konto endgültig, mit allen Profilen, Quellen,
  Vergaben und App-Daten.

## Root-Quellen

Die eigenen Server von Root, zum Beispiel das Jellyfin zu Hause, sind
**Root-Quellen**. Du legst sie unter **Verwaltung → Alle Quellen → Neue
Quelle** an.

- Eine Root-Quelle ist sofort **angenommen** und darf eine **interne
  Adresse** und Adressen im Heimnetz (LAN) nutzen; siehe
  [Welche Adressen Tivio erreichen darf](/Tivio/de/guides/sources/#welche-adressen-tivio-erreichen-darf).
- Auf ihrer Seite legst du pro Konto oder Person einen **Zugang** an (zum
  Beispiel je einen Jellyfin-Benutzer) und **vergibst** jeden Zugang an ein
  Konto.
- Den Profilen weist du sie unter **Verwaltung → Konten → Quellen
  verwalten** des Kontos zu, oder der Kontoinhaber hakt seine Profile unter
  **Quellen → Dir vergebene Quellen** an. Vorausgewählt ist nichts.
- Bei Jellyfin kann Root den Admin-API-Schlüssel einer Root-Quelle auf ihrer
  Seite ersetzen; angezeigt wird er nie.
- **Adresse im Heimnetz (für Geräte, optional).** Geräte von Heimnetz-Konten
  spielen zu Hause über diese Adresse ab, zum Beispiel
  `http://192.168.1.10:8096`. Die Seite der Quelle zeigt unter **Status**, ob
  die Heimnetz-Wiedergabe aktiv ist. Siehe
  [Heimnetz-Wiedergabe](/Tivio/de/guides/home-network/).

## Einreichungen

**Verwaltung → Einreichungen** listet die Quellen, die Konten eingereicht
haben, mit einer Zahl in der Navigation, solange welche offen sind. Dort
nimmst du sie an oder lehnst sie ab. Siehe
[Quellen teilen: Einreichen und Vergeben](/Tivio/de/guides/sharing/#annehmen-und-vergeben-root).

## Alle Quellen

**Verwaltung → Alle Quellen** listet zuerst die Quellen von Root, dann die
Quellen aller Konten, mit Name, Typ, Status, Inhaber, Profilen und Vergaben.
Adressen und Zugangsdaten werden hier nicht angezeigt. **Öffnen** führt zur
Verwaltungsseite der Quelle. Dort änderst du Name und Adressen, nimmst sie an
oder lehnst sie ab und legst Zugänge an und vergibst sie.

## Anfragen

**Verwaltung → Anfragen** bindet Radarr und Sonarr an (Reiter **Dienste**)
und legt fest, welche Profile fehlende Titel in den Apps anfragen dürfen
(Reiter **Rechte**). Siehe
[Anfragen](/Tivio/de/guides/requests/).

## Integrationen

**Verwaltung → Integrationen** (`/manage/verwaltung/integrationen`) legt die
Integrationen TMDB, MDBList, Anime Skip und IntroDB einmal für **alle Profile
aller Konten** fest. Die Seite ersetzt den früheren Menüpunkt *Services*, den
jedes Profil einzeln pflegen musste.

- **Drei Reiter.** **Zugänge** enthält nur Zugangsdaten: die Schlüssel der
  Integrationen und Tivios TVDB-Zugang, jeweils mit **Verbindung testen**.
  **Einstellungen** (früher „Standards für Apps“; alte Links auf
  `#standards` führen dorthin) zeigt je Integration eine aufklappbare Karte
  mit ihren Standards für die Apps, darunter die Karten **TVDB** und
  **OpenSubtitles** mit Tivios eigenen Schaltern (siehe
  [Was Tivio an die Apps liefert](#was-tivio-an-die-apps-liefert));
  zugeklappt zeigt jede Karte eine Zusammenfassung wie „an · Deutsch, English“.
  **Abweichungen** listet die Profile, die gerade anders eingestellt sind.
  Ohne JavaScript stehen die drei Teile untereinander.
- **Schalter und Auswahllisten wie in den Einstellungen.** Jede Einstellung
  ist ein normaler Schalter (An/Aus) oder eine Auswahlliste. Hat Root einen
  Wert noch nie geändert, zeigt die Seite den Standardwert der Apps; Tivio
  verteilt ihn nicht. Erst ein Wert, den Root ändert und speichert, wird zum
  Standard und verteilt – auch wenn er wieder dem Standardwert der Apps
  entspricht. Ein gesetzter Standard lässt sich nicht mehr auf „nicht
  festgelegt“ zurücknehmen. Geschlossene Karten fassen den Hauptschalter
  und die Sprache zusammen, etwa „an · Deutsch“ oder „aus“.
- **Schlüssel sind nur schreibbar.** Ein Schlüssel wird nie angezeigt, nur sein
  Zustand: **Schlüssel hinterlegt**, **Nicht gesetzt** oder **Schlüssel nicht lesbar**
  (er wurde mit einem anderen `TIVIO_SECRET_KEY` versiegelt und muss neu
  eingegeben oder gelöscht werden). Er steht nicht in Logs und nicht im
  Protokoll, dort nur „gesetzt“ oder „entfernt“.
- **Verbindung testen** neben den Schlüsseln von TMDB und MDBList prüft den
  *gespeicherten* Standardschlüssel, nicht den Inhalt des Formulars:
  **Verbunden** (bei MDBList mit dem Kontonamen) oder ein Fehlertext
  (Schlüssel nicht akzeptiert, nicht erreichbar, unerwartete Antwort, kein
  Schlüssel hinterlegt, Schlüssel nicht lesbar). Ein nicht lesbarer
  Schlüssel wird nicht gesendet.
- **Speichern.** Sobald etwas geändert ist, erscheint unten die Leiste der
  ungespeicherten Änderungen mit **Änderungen speichern** und **Zurücksetzen**; der
  Seitenkopf hat keine Knöpfe. Ohne JavaScript hat das Formular einen
  eigenen **Speichern**-Knopf.
- **Speichern überschreibt.** Speichern überschreibt die geänderten Werte
  und Schlüssel in **allen** Profilen aller Konten; danach gilt, was zuletzt
  geändert wurde – in der App oder hier. Werte und Schlüssel, die Root beim
  Speichern nicht geändert hat, verteilt Tivio nicht erneut. Um unveränderte
  Standards erneut zu verteilen: **Abweichungen** → **Auf Standard
  zurücksetzen**.
  Tivio dreht einen Wert nie im Hintergrund zurück, auch wenn eine App ihn
  später ändert; erst eine neue Änderung von Root überschreibt ihn wieder.
  Neue Profile und neue Geräte bekommen den aktuellen Stand. Ein Wert, den
  Root nie geändert hat, schreibt nie etwas. Ist eine App beim Speichern gerade selbst
  am Schreiben, holt Tivio den Wert in der nächsten Runde (spätestens nach
  einer Minute) nach. Ältere App-Versionen können kurz nach dem Speichern
  ihren alten Wert zurückschreiben; das zeigt der Reiter **Abweichungen**,
  **Auf Standard zurücksetzen** verteilt erneut.
- **Schlüssel.** Root legt einen Schlüssel in allen Profilen ab. Löscht Root
  ihn, entfernt Tivio ihn nur in Profilen, in denen noch der zuletzt von Root
  verteilte Schlüssel liegt; ein anderer Schlüssel bleibt. Wer keinen
  Schlüssel will, schaltet die Integration aus.
- **Beim Update ändern sich bestehende Profile nicht.** Erst wenn Root
  einen Wert oder Schlüssel ändert, schreibt Tivio ihn in bestehende Profile.
  Neue Profile und neue Geräte bekommen die aktuellen Standards.

### Land und Sprache

Die erste Karte auf dem Reiter **Einstellungen** legt das **Land** und die
**Inhaltssprache** des Servers fest (Vorgabe Deutschland und `de-DE`). Beide
wählst du aus den Listen von TMDB; ist TMDB nicht erreichbar, gibt es eine
kurze feste Auswahl mit Hinweis.

- **Land** bestimmt bei TMDB die Region der Kinolisten (im Kino,
  demnächst), die Streaming-Anbieter und den
  Erscheinungsstatus eines Films (erst die Erscheinungsdaten dieses Landes,
  dann die der USA, sonst irgendeines) sowie die **Altersfreigabe**: Tivio
  nimmt die Freigaben dieses Landes aus TMDB und ordnet sie nach der Reihenfolge,
  die TMDB für das Land angibt (die Leiter). Platzhalter wie `NR`,
  `Unrated`, `Not Rated` oder `Exempt` zählen nie als Freigabe. Hat ein Titel
  neben einer echten Freigabe auch eine Veröffentlichung „Unrated“ oder
  `NR`, gilt seine echte Freigabe. Wikidata fragt Tivio nur für Deutschland
  (FSK) ab.
- **Inhaltssprache** ist die Sprache der Titel und Beschreibungen von TMDB, wo
  die App keine eigene Sprache mitschickt und kein TMDB-Sprachstandard
  gesetzt ist. Schickt eine App ihre Sprache mit, bleibt es dabei.

**Beim Wechsel des Landes** leert Tivio die betroffenen Zwischenspeicher
(Freigaben, Erscheinungsstatus, Anbieter, die Liste „Ohne Freigabe“).
Altersgrenzen von Reihen und Ordnern für ein anderes Land bleiben
gespeichert, blenden aber alle Titel aus, bis du eine Stufe des neuen Landes
wählst; die Karte zeigt eine Warnung. Von Hand eingetragene Freigaben eines
anderen Landes bleiben gespeichert, werden aber nicht beachtet: es gilt die
TMDB-Freigabe des neuen Landes. Außerhalb Deutschlands ist die Grenze einer
gemischten Reihe (Filme und Serien) eine Filmstufe: Serien werden
ausgeblendet, außer die gleiche Stufe gibt es auch in der Leiter der Serien.
Ist die Datenbank kurz nicht lesbar, nimmt der Server für diesen Moment
Deutschland und `de-DE` und behält keine Liste, die in dieser Zeit entsteht.

### Trakt (Listen)

Die Karte **Trakt (Listen)** auf **Zugänge** trägt die **Client-ID** einer
eigenen Trakt-API-Anwendung ein. Tivio nutzt sie nur, um öffentliche
Trakt-Listen für die [Startseite](#startseite) zu lesen; sie wird nicht an
Apps oder Profile verteilt und ist unabhängig von der Trakt-Anmeldung der
Profile. So legst du sie kostenlos an:

1. Bei [trakt.tv](https://trakt.tv) anmelden und
   <https://trakt.tv/oauth/applications/new> öffnen.
2. Einen **Namen** vergeben (zum Beispiel „Tivio“) und bei **Redirect URI**
   `urn:ietf:wg:oauth:2.0:oob` eintragen; die übrigen Felder dürfen leer
   bleiben. Speichern.
3. Die **Client-ID** der Anwendung kopieren und in die Karte eintragen. Das
   **Client Secret** braucht Tivio nicht.

Die Client-ID ist nur schreibbar wie die anderen Schlüssel und hat **Verbindung
testen**. Der **MDBList-Schlüssel** wird jetzt auch zum Lesen von
MDBList-Listen genutzt, der TMDB-Schlüssel für TMDB-Listen. Nach dem
Speichern versucht Tivio zuvor gescheiterte Listen sofort wieder.

### Abweichungen

Unter **Abweichungen** zeigt die Seite je Integration, welche Profile gerade
anders eingestellt sind als die Standards („3 Profile weichen ab“),
aufklappbar mit Konto, Profil und den betroffenen Werten. Das ist nur eine
Ansicht. **Auf Standard zurücksetzen** ist eine neue Änderung von Root für
dieses Profil und überschreibt seine Werte; **Alle auf Standard
zurücksetzen** tut das (nach einer Bestätigung) für alle Profile; das
wirkt sich nur auf die abweichenden aus, die übrigen haben die Standards
schon. Schlüssel, die Root entfernt hat und die ein Profil danach
selbst neu eingegeben hat, entfernt ein Zurücksetzen nicht erneut.

### TVDB

Die Gruppe **TVDB** ist ein Zugang **nur für Tivio**: Er wird nicht an
Profile oder Apps verteilt. TVDB ist die Grundlage für Serien-Metadaten,
vor allem die Folgen-Reihenfolgen (Ausstrahlung, DVD, absolut). Tivio nutzt
den Zugang, um Folgen in Jellyfin und Plex zuzuordnen (siehe
[Serien in DVD- oder absoluter Reihenfolge](/Tivio/de/guides/sources/#serien-in-dvd--oder-absoluter-reihenfolge)).

- **API-Schlüssel** von [TheTVDB](https://thetvdb.com/api-information)
  eintragen. Die **Abo-PIN** ist optional und nur für Zugänge mit Abo-PIN
  nötig.
- Beide sind nur schreibbar wie die anderen Schlüssel (**Schlüssel
  hinterlegt**, **Nicht gesetzt**, **Schlüssel nicht lesbar**; **Entfernen**)
  und stehen im Protokoll nur als „gesetzt“ oder „entfernt“.
- **Verbindung testen** prüft den *gespeicherten* Zugang: Anmeldung bei TVDB
  und Abruf einer bekannten Serie. Ergebnis ist „Verbunden (Breaking Bad)“
  oder ein Fehlertext (Schlüssel oder PIN nicht akzeptiert, TVDB nicht
  erreichbar, unerwartete Antwort, kein Schlüssel hinterlegt). Neu
  eingetragene Werte also erst speichern.

### Was Tivio an die Apps liefert

Zwei Schalter von Root in den Karten **TVDB** und **OpenSubtitles** (Reiter
**Einstellungen**) legen fest, was das Tivio-Add-on außer den Streams
liefert. Beide sind **anfangs aus**, werden nicht an Profile verteilt, und
eine Änderung steht als `integrations.update` mit `tivio_settings` im
Protokoll. Die Schnittstelle, der die Apps folgen, ist der
[App-Vertrag für Kataloge, Infos und Untertitel](/Tivio/de/reference/app-contract-teil-c/).

:::note[Vorläufig]
Die Schalter gibt es für die Einführung und zum Testen. Geplant ist, dass
Tivio später immer alles liefert und die Schalter wegfallen.
:::

- **Infos liefern** (früher „Folgenlisten an Apps liefern“ in der Zeile
  TVDB): Tivio liefert den Apps die Infoseiten von Filmen und Serien
  (Beschreibung, Besetzung, Bilder, Trailer, TMDB-Bewertung, ob eine Quelle
  des Profils den Titel hat) und bei Serien die Folgenliste in der
  Reihenfolge eurer Bibliothek (siehe
  [Folgenlisten von Serien](/Tivio/de/guides/sources/#folgenlisten-von-serien)).
  Serien, die TVDB nicht kennt – ohne TVDB-Zugang alle Serien –, bekommen
  TMDBs Folgenliste. Mit den Infos liefert Tivio immer auch die Reihen der
  Startseite (Seite [Startseite](#startseite)), die Suche nach Filmen und Serien
  und die saisonalen [Sammlungen](#sammlungen); sie brauchen die Infos und
  haben keinen eigenen Schalter. Tivio ist dann das einzige Add-on der Apps,
  siehe die Warnung unten. Aus: Das Manifest nennt weder `meta` noch
  `catalog`, Info-Anfragen ergeben 404 und die Apps behalten ihre bisherigen
  Infos und Folgenlisten; Streams mit fester Folgenkennung funktionieren
  trotzdem. **Erst einschalten, wenn alle Apps aktualisiert sind** – ältere
  Apps können mit Tivios Folgenlisten falsche Folgen zeigen.
- **Untertitel liefern** (unabhängig von **Infos liefern**): Tivio liefert den Apps Untertitel zu Filmen und Serienfolgen.
  Sie kommen vom öffentlichen Stremio-Add-on OpenSubtitles v3 – ohne Konto
  und ohne Schlüssel; Tivio reicht die Adressen nur weiter und lädt selbst
  nichts herunter. **Sprachen der Untertitel**: die Sprachen ankreuzen
  (Vorgabe Deutsch und Englisch); höchstens zehn Untertitel je Sprache, in
  der Reihenfolge der Liste. Aus: Die Apps nutzen ihre eigenen
  Untertitelquellen.

:::danger[Infos liefern löscht alle anderen Add-ons]
Beim Einschalten werden **alle anderen Add-ons aller Profile gelöscht** (etwa
Cinemeta, Nuvio Catalog, OpenSubtitles), im selben Speichern; Tivio fragt
vorher nach. Solange der Schalter an ist, können die Apps keine Add-ons
wieder hinzufügen (sie sehen nur Tivios Add-on), und aktualisierte Apps
blenden ihre Add-on-Verwaltung aus. Späteres Ausschalten stellt nichts
wieder her; ab dann können die Apps wieder Add-ons hinzufügen.
Synchronisiert gerade eine App ihre Add-ons, wird nichts gespeichert, und
die Seite bittet, es gleich noch einmal zu versuchen.

**Beim Update:** Ist **Infos liefern** schon an, gilt das ab dem Update:
Tivio löscht die anderen Add-ons aller Profile sofort beim Start der neuen
Version (Protokoll `integrations.update` mit `addons_deleted`), ohne
Nachfrage, und jedes Profil bekommt binnen einer Minute das Tivio-Add-on.
Ist der Schalter aus, wird nichts gelöscht.
:::

Direkt nach dem Einschalten von **Infos liefern** und nach jedem
Start des Containers, solange der Schalter an ist, bereitet Tivio im
Hintergrund die erste Seite jeder Reihe und jedes Sammlungsordners vor,
damit die erste Startseite nicht auf TMDB wartet. Eine Reihe, die älter als
3 Stunden ist, kommt trotzdem sofort und wird im Hintergrund erneuert. Die Sammlungen erreichen
die Profile binnen einer Minute.

Solange der Schalter an ist, hat **jedes Profil jedes Kontos das
Tivio-Add-on**, auch eines ohne Quelle und ohne Recht zum Anfragen: Dasselbe
Speichern gibt es jedem Profil, dem es fehlte, und Profile, die später in
einer App angelegt werden, bekommen es binnen einer Minute. Ein solches
Profil bekommt Reihen, Suche, Infos, Sammlungen und Untertitel; es findet
nur keine Streams. Wieder ausgeschaltet, verliert ein Profil ohne Quelle und
ohne Recht zum Anfragen das Add-on bei seiner nächsten Änderung, wie bisher.

Tivio fragt TMDB für all das mit Roots **zentralem TMDB-Schlüssel** (sonst
`TMDB_API_KEY`), in Roots TMDB-Sprache (sonst Deutsch), und taktet seine
Anfragen (etwa 40 pro Sekunde). Jeder Add-on-Schlüssel darf nur eine
begrenzte Zahl von Katalogseiten, Infoseiten und Untertitellisten pro
Sekunde abrufen (ein kurzer Schwall ist in Ordnung); Streams sind nie
begrenzt. Stößt ein Schlüssel an die Grenze, steht das im Container-Log
(„Begrenzung greift“, höchstens einmal pro Minute und Schlüssel, nur mit den
ersten Ziffern des Schlüssel-Hashs). Antworten werden zwischengespeichert: Reihen und Sammlungsordner
3 Stunden, Infos 1 Tag, Suche 15 Minuten, Untertitel 6 Stunden.

**Fällt TMDB aus** – nicht erreichbar, zu langsam oder Schlüssel abgelehnt –,
liefert Tivio den letzten guten Stand (Reihen, Ordner, Infos, bis zu 7 Tage
alt) statt einer leeren Seite. Dasselbe gilt, wenn du den **zentralen
TMDB-Schlüssel absichtlich entfernst** (und kein `TMDB_API_KEY` gesetzt
ist): Die Apps behalten bis zu 7 Tage den letzten guten Stand, neue Titel
bekommen nichts. Ebenso die Folgenlisten von TVDB: Fällt TVDB aus oder ist
der Zugang abgelehnt oder entfernt, behält eine Serie die letzte Liste, die
TVDB gab (bis zu 7 Tage). Die Zwischenspeicher liegen im Arbeitsspeicher: Ein
Neustart des Containers beginnt leer, und die erste Startseite danach dauert
etwas länger.

### Tivios eigener TMDB-Schlüssel

Tivio selbst (Anfragen, Umrechnen von IMDb-IDs) nimmt den TMDB-Schlüssel in
dieser Reihenfolge: Schlüssel des Profils, zentraler Schlüssel von Root,
Schlüssel von Profil 1 desselben Kontos, `TMDB_API_KEY`. Infos, Startseite,
Suche und Sammlungen (siehe oben) nutzen nur Roots zentralen Schlüssel,
sonst `TMDB_API_KEY`.

Das Protokoll kennt dazu `integrations.update` (Root hat gespeichert) und
`integrations.reset` (Profile zurückgesetzt), ohne Schlüsselinhalte.

## Serien-Reihenfolge

Die Seite **Serien-Reihenfolge** (`/manage/verwaltung/serien-reihenfolge`,
unter Verwaltung, unterhalb von Integrationen) legt fest, in welcher Folgenreihenfolge Tivio eine Serie zeigt:
Ausstrahlung, DVD oder absolut. Tivio erkennt sie selbst aus der
Haushaltsbibliothek (siehe
[Folgenlisten von Serien](/Tivio/de/guides/sources/#folgenlisten-von-serien));
hier kann Root sie für alle Konten festlegen.

- **Serie suchen** per Name, IMDb-Kennung (`tt…`) oder TVDB-Nummer. Das braucht
  den TVDB-Zugang unter Integrationen; ohne ihn weist die Seite darauf hin und
  listet trotzdem die bereits festgelegten Reihenfolgen.
- Jede Zeile zeigt die **erkannte** oder die **festgelegte** Reihenfolge.
  Läuft die Erkennung noch (oder war sie unvollständig, weil eine Quelle
  nicht antwortete), steht dort **Erkennt …** mit der vorläufigen
  Reihenfolge; die Erkennung läuft im Hintergrund weiter.
  Auswahl: **Automatisch**, **Ausstrahlung**, **DVD** oder **Absolut**; es
  stehen nur Reihenfolgen zur Wahl, die TVDB für die Serie kennt. Gespeichert
  wird über die Leiste für ungespeicherte Änderungen.
- **Festgelegte Serien** listet alle fixierten Serien. Eine Änderung gilt sofort
  für alle Konten; die zwischengespeicherte Folgenliste wird verworfen.
  Auch die gemerkte Erkennung wird verworfen: Stellt Root eine Serie zurück
  auf **Automatisch**, erkennt Tivio sie neu, etwa nachdem die Kennungen in
  Jellyfin oder Plex korrigiert wurden.
- **Alle neu erkennen** verwirft die gemerkten Erkennungen aller Serien, etwa
  nach größeren Änderungen in Jellyfin oder Plex. Tivio erkennt jede Serie
  neu, sobald sie das nächste Mal geöffnet wird (bis dahin gilt die bisherige
  Reihenfolge); festgelegte Reihenfolgen bleiben. Protokoll:
  `series_order.redetect`.

## Startseite

Die Seite **Startseite** (`/manage/verwaltung/startseite`, unter Verwaltung)
legt fest, was auf der Startseite der Apps steht. Sie ersetzt die früheren
Seiten **Kataloge** und **Sammlungen**; die alten Adressen
(`/manage/verwaltung/kataloge` und `…/sammlungen`) leiten auf den passenden
Reiter weiter. Alles gilt für alle Profile und erscheint nur, solange
**Infos liefern** an ist (siehe
[Was Tivio an die Apps liefert](#was-tivio-an-die-apps-liefert)); die Inhalte
kommen aus TMDB oder aus Listen, nicht aus euren Bibliotheken (die liefern
die Streams). Drei Reiter, jeweils mit eigener Adresse und auch ohne
JavaScript bedienbar:

- **Reihen:** die Reihen der Startseite.
- **Sammlungen:** Sammlungen mit Ordnern und Reihen (saisonal oder dauerhaft, auch als eigene Startseiten).
- **Ohne Freigabe:** Titel, deren Altersfreigabe Tivio nicht kennt (siehe
  [Altersfreigabe](#altersfreigabe-fsk)); gemeint ist die Freigabe des
  eingestellten Landes.

### Reihen

- Die Reihen stehen gruppiert nach **Filme**, **Serien** und – nur wenn es
  welche gibt – **Gemischt**, jede als aufklappbare Karte in der Reihenfolge
  der Apps. Zehn Standardreihen bringt Tivio mit (im Trend, beliebt, im Kino,
  demnächst, bestbewertet; bei Serien auch laufende Serien und heute im TV).
- Je Reihe: **Name** (wie die Apps ihn zeigen), **Anzeigen** (Schalter),
  die **Quelle**, die **Filter**, eine **Vorschau** der ersten 20 Titel,
  Pfeile zum Verschieben innerhalb der Gruppe und **Löschen** (nach
  Rückfrage). Standardreihen lassen sich nicht löschen, nur ausschalten.
- **Quelle.** Bei den Standardreihen und bei Reihen aus einer TMDB-Vorlage
  ist die Quelle fest; nur die Filter lassen sich ändern. Für eine andere
  Quelle legst du die Reihe neu an. Bei einer Reihe aus einer Liste kannst du
  die Adresse ändern (Tivio prüft sie vor dem Speichern).
- **Reihe hinzufügen** entweder aus einer **Liste** oder aus einer
  **TMDB-Vorlage**: **Jahr** (von/bis), **Sprache** (Originalsprache,
  zweistelliger Code wie `ko` oder `ja`), **Anbieter** (Streamingdienst in
  Deutschland, aus TMDBs Liste) oder **Genre**, jeweils für Filme oder
  Serien. Höchstens 100 Reihen.
- Die Apps können jede Reihe nach Genre einschränken, außer den Listen mit
  Zeitfenster (im Kino, demnächst, heute im TV, laufende Serien) und den
  Reihen aus Listen von MDBList, Trakt oder TMDB.
- Eine Reihe hat höchstens 500 Titel, eine Seite 100. Gespeichert wird über
  die Leiste für ungespeicherte Änderungen; jede Änderung verwirft die
  zwischengespeicherten Seiten der Reihe und steht im Protokoll
  (`catalog_row.update`, `.create`, `.delete`; geänderte Quelle und Filter
  stehen dabei).

### Listen von MDBList, Trakt und TMDB

Statt einer Vorlage kann eine Reihe (und ein Sammlungsordner) eine Liste
zeigen, die jemand anderes pflegt. Du fügst die **Adresse** der Liste ein:

| Anbieter | Adresse | Zugang (Integrationen → Zugänge) |
| --- | --- | --- |
| MDBList | `mdblist.com/lists/<Benutzer>/<Liste>` | MDBList-Schlüssel |
| Trakt | `trakt.tv/users/<Benutzer>/lists/<Liste>` | Trakt (Listen): Client-ID |
| TMDB | `themoviedb.org/list/<Nummer>` | TMDB-Schlüssel |

Tivio erkennt den Anbieter an der Adresse (mit oder ohne `https://` und
`www.`), prüft die Liste beim Speichern und zeigt ihren Namen, einen Link und
eine Vorschau. Es meldet ausdrücklich, wenn die Adresse unbekannt ist, der
Zugang fehlt (mit Link zu **Integrationen → Zugänge**), die Liste nicht
gefunden wird oder nicht antwortet, leer ist oder keine Titel der gewählten
Art enthält; dann wird nichts gespeichert. Die Liste muss für Tivio lesbar sein;
Tivio liest höchstens die ersten 500 Einträge.

Die **Art** der Reihe legst du beim Anlegen fest; sie bleibt danach fest
(zum Ändern Reihe löschen und neu anlegen):

- **Film** oder **Serie:** nur Titel dieser Art; eine Liste mit beiden Arten
  wird entsprechend gefiltert.
- **Filme und Serien getrennt:** Tivio legt zwei Reihen an, „Name (Filme)“
  und „Name (Serien)“, mit derselben Quelle.
- **Filme und Serien gemischt:** eine Reihe mit beiden Arten durcheinander,
  in der Reihenfolge der Liste. Die Apps zeigen gemischte Reihen erst nach
  einem App-Update (Hinweis auf der Seite; siehe
  [App-Vertrag](/Tivio/de/reference/app-contract-teil-c/#katalog)).

„Getrennt“ und „gemischt“ gibt es nur bei Listen, nicht bei Vorlagen. Ohne
Namen übernimmt Tivio den Namen der Liste. Fremde Listen ändern sich, wenn
ihr Besitzer sie ändert: Tivio behält eine Liste 3 Stunden und liefert bei
einem Ausfall des Anbieters bis zu 7 Tage lang den letzten guten Stand.

### Filter

Jede Reihe (und jeder Sammlungsordner) hat dieselben Filter, gleich ob die
Quelle eine TMDB-Vorlage oder eine Liste ist. Leere Felder filtern nicht;
bei den Standardreihen ist ohne Filter alles wie zuvor. Was eine Karte nicht
anbietet (zum Beispiel Erscheinen bei einer Serienreihe), lässt sie
unverändert. Ungültige Eingaben lehnt die Seite mit einer Meldung ab und
behält deine Eingabe.

- **Erscheinen** (nur Filme): **Egal** (auch künftige Titel), **Schon
  erschienen** (digital, Blu-ray/DVD oder TV), **Erschienen oder im Kino**
  und **Nur im Kino**. Tivio liest TMDBs Erscheinungsdaten zuerst für
  das eingestellte Land (Vorgabe Deutschland), fehlen sie dort für die USA,
  sonst für irgendein Land. Ein
  Kinostart, der länger als 365 Tage zurückliegt und zu dem es keine andere
  Veröffentlichung gibt, gilt als erschienen, nicht mehr als „im Kino“.
- **Höchste Altersfreigabe:** die Freigabe des eingestellten Landes (in
  Deutschland FSK 0, 6, 12, 16 oder 18); siehe
  [Altersfreigabe](#altersfreigabe-fsk). Titel ohne bekannte Freigabe werden
  ausgeblendet.
- **Mindestbewertung** (0–10, TMDB) und **Mindestzahl Stimmen**.
- **Erscheinungsjahr von / bis.**
- **Originalsprache:** zweistelliger Code wie `ko`, `ja` oder `de`.
- **Genres:** je Genre **mit** (der Titel hat mindestens eines der gewählten
  Genres) oder **ohne** (er hat keines davon). Eine gemischte Reihe bietet die Genres
  der Filme und der Serien an (TMDB nummeriert sie getrennt, etwa „Action“
  bei Filmen, „Action & Adventure“ bei Serien): Film-Genres wirken auf die
  Filme, Serien-Genres auf die Serien – für beide also beide wählen.
- **Höchstens Titel** (1 bis 500).
- **Titel ohne Poster ausblenden.**
- **Sortierung** (Wie die Quelle, Beliebtheit, Bewertung, Erscheinungsdatum):
  nur bei Reihen aus einer TMDB-Suchvorlage (Jahr, Sprache, Anbieter, Genre).
  Feste Listen (im Trend, beliebt, …) und fremde Listen behalten ihre
  Reihenfolge, deshalb bietet die Seite die Sortierung dort nicht an.

**Auffüllen.** Filter streichen Titel aus der Quelle. Damit eine Seite
trotzdem voll wird, liest Tivio weiter in der Quelle, bis genug Titel übrig
sind, die Quelle zu Ende ist oder die Obergrenze erreicht ist: höchstens 25
TMDB-Seiten bei gefilterten TMDB-Reihen, höchstens 500
Einträge bei Listen. Lässt ein Filter fast nichts durch, ist die Reihe also
kurz oder leer; das ist kein Fehler.

**Zeitbudget.** Eine Anfrage der App darf höchstens etwa 8 Sekunden am Aufbau
einer gefilterten Reihe oder einer Reihe aus einer Liste arbeiten (auch das
Abrufen der Liste und das Nachschlagen ihrer Titel); was bis dahin fertig
ist, liefert Tivio und baut beim nächsten Abruf weiter – auch nach einer
Minute wird nur hinten angefügt, nichts neu aufgebaut. Eine frisch angelegte
oder geänderte Reihe füllt sich deshalb über einige Anfragen (das Blättern
ergänzt sie hinten, es rutscht nichts). Ein Titel, dessen Prüfung gerade
fehlschlug, fehlt bis zum nächsten Neuaufbau nach drei Stunden (im
Hintergrund, mit bis zu einer Minute Zeit). Die Vorschau der Seite zeigt nach höchstens 10 Sekunden, was bis
dahin da ist, und bittet dann, es gleich noch einmal zu versuchen.

### Altersfreigabe (FSK)

Die Freigabe richtet sich nach dem eingestellten [Land](#land-und-sprache);
FSK gilt nur für Deutschland, anderswo die Freigaben dieses Landes (etwa
MPA in den USA).

Der Filter **Höchste Altersfreigabe** braucht zu jedem Titel eine bekannte
Freigabe. Tivio nimmt in dieser Reihenfolge die erste, die es findet:

1. Roots eigene Eintragung (Reiter **Ohne Freigabe**),
2. die Freigabe des eingestellten Landes aus TMDB (in Deutschland die FSK),
3. nur in Deutschland: die Freigabe aus Wikidata (nur über die IMDb-Kennung
   des Titels).

Ohne bekannte Freigabe gilt ein Titel als „unbekannt“ und wird bei diesem
Filter ausgeblendet; im Zweifel sieht ein Kind also lieber zu wenig. Der
Reiter **Ohne Freigabe** (mit Zahl am Reiter) listet die Titel, die zuletzt
deshalb ausgeblendet wurden, mit Poster, Name und Jahr. Dort wählst du je
Titel eine Freigabe der Leiter des Landes (in Deutschland FSK 0, 6, 12, 16
oder 18); die Eintragung gilt sofort in allen Reihen
und Ordnern. Du kannst auch über eine TMDB-Suche (Filme oder Serien) die
Freigabe eines beliebigen Titels eintragen, und deine Eintragungen (bis zu
100) lassen sich ändern oder mit **Zurücksetzen** entfernen. Die Liste der
Titel ohne Freigabe liegt im Arbeitsspeicher und füllt sich nach einem
Neustart erst wieder, wenn die gefilterten Reihen neu aufgebaut werden. Die
Eintragungen selbst bleiben (Protokoll `title_rating.set` und `.clear`).

### Sammlungen

Der Reiter **Sammlungen** (früher die Seite *Sammlungen*) enthält die
Sammlungen der Startseite: saisonale, zum Beispiel Weihnachten im Dezember,
und dauerhafte, zum Beispiel „Streamingdienste“. Sie erscheinen in den Apps
als Sammlung mit Ordnern auf der Startseite – nur, solange **Infos liefern**
an ist, und nur in ihrem Zeitraum (ohne Zeitraum: immer).

- **Sammlung:** **Titel**, **Hintergrundbild** (Adresse mit `https://` oder
  `http://`, optional), **Von** und **Bis** als `TT.MM.` (jedes Jahr zwischen
  diesen beiden Tagen einschließlich, auch über den Jahreswechsel, etwa
  01.12. bis 06.01.; beide leer: immer) und **Anzeigen**. Die Tage richten
  sich nach der Zeitzone des Servers (`TIVIO_TIMEZONE`). Eine Sammlung ohne
  Ordner erscheint nicht.
- **Ansicht in den Apps:** **Raster** – die Ordner öffnen sich wie bisher als
  Raster – oder **Eigene Startseite** – jeder Ordner öffnet sich als eigene
  Startseite mit seinen Reihen, zum Beispiel ein Streamingdienst.
- **Kachel des Ordners:** Jeder Ordner hat eine Kachel mit **Name**,
  **Kachelform** – Hochformat (2:3) oder Querformat (16:9) – und einem
  **Kachelbild**, das auf einem von drei Wegen entsteht:
  - **Logo wählen** (Standard): Tivio erzeugt das Kachelbild selbst – das
    Logo mittig auf der Kachelfarbe, im Seitenverhältnis der Kachel, so dass
    die Kachel immer randlos gefüllt ist. Die Logos kommen von TMDB: zuerst
    die Schriftzüge der TV-Netzwerke, als Rückfall die App-Symbole der
    Streamingdienste. Ohne Suchbegriff zeigt das Raster die Streamingdienste
    des eingestellten Landes A–Z, jeweils mit dem Schriftzug des
    gleichnamigen Netzwerks, wenn es einen gibt; das **Suchfeld** findet
    Netzwerke und Dienste nach Namen (schon beim Tippen; A–Z, Netzwerke
    zuerst, mit ihrem Land). Ohne JavaScript speichert der Knopf **Suchen**
    die Seite und zeigt die Treffer zur Auswahl.
  - **Eigene Bildadresse:** ein fertiges Bild als vollständige
    `https://`-Adresse, am besten im Seitenverhältnis der Kachel.
  - **Keins:** Die App zeigt den Titel.

  **Kachelfarbe** als `#RRGGBB` mit Farbwähler; mit **Keine Farbe** wählt
  Tivio passend zum Logo dunkles oder helles Grau. Beim Wählen eines Logos
  schlägt Tivio die **Markenfarbe** bekannter Dienste vor (zum Beispiel
  Netflix Schwarz, Disney+ Dunkelblau, ZDF Orange), wenn das Feld leer ist
  oder noch den letzten Vorschlag enthält; eine selbst eingetragene Farbe
  wird nie ersetzt. Die **Vorschau der Kachel** zeigt das echte Bild – das
  gespeicherte oder, bei ungespeicherten Änderungen, eines, das nur für die
  Vorschau gezeichnet wird.

  Die Logos sind Marken der jeweiligen Anbieter. Tivio liefert sie nicht mit:
  Es lädt sie beim Zeichnen bei TMDB und legt die fertigen Bilder in
  `/config/tivio/tiles` ab. Kann TMDB ein Logo nicht liefern, zeigen die
  Apps bis dahin den Titel des Ordners.
- **Reihen eines Ordners:** Ein Ordner hat bis zu 20 Reihen, die die App
  untereinander zeigt. Eine Reihe hat einen eigenen **Titel** (so steht sie in
  der App), eine Quelle, optional Filter und lässt sich nach oben oder unten
  **verschieben** und **löschen**. **Reihe anlegen** fügt eine hinzu. Ein
  neuer Ordner bekommt gleich seine erste Reihe (**Art** und Quelle wie
  unten); ein Ordner ohne Reihe zeigt in den Apps nichts.
- **Quelle einer Reihe** (beim Anlegen gewählt): eine **TMDB-Regel** oder eine
  **Liste** per Adresse. Die Regel hat **Jahr von/bis**, **Sortierung**
  (Beliebtheit, Bewertung – nur Titel mit genug Stimmen – oder Neu, bis
  heute), **Genres** (je Genre **mit** – der Titel hat alle so gewählten –
  oder **ohne**) und **Stichwörter** (TMDB-Stichwörter wie „christmas“ auf der
  Seite suchen; ein Titel muss alle gewählten Stichwörter haben). Bei einer
  Regel stehen Jahre, Genres und Sortierung nur in der Regel; die Filter
  bieten dann nur die übrigen an. **Art**: Filme oder Serien; bei einer Liste
  auch **Filme und Serien getrennt** (zwei Reihen in einem Ordner, mit den
  Zusätzen „(Filme)“ und „(Serien)“) oder **gemischt** (eine Reihe mit
  beidem). Die Art einer Reihe ist nach dem Anlegen fest; zum Ändern die Reihe
  neu anlegen. Ohne eingetippten Titel nimmt eine Liste ihren eigenen Namen.
- **Anbieter:** Eine TMDB-Regel lässt sich auf einen Streamingdienst
  einschränken (sonst **Alle Anbieter**): nur Titel, die dort im
  eingestellten Land laufen (TMDB). So ergibt ein Ordner je Dienst eine
  Dienst-Startseite wie „Netflix“ mit den Reihen „Filme“, „Serien“ oder
  „Aktuell beliebt“.
- **Filter** wie bei den Reihen, aber nur für die Titel der Quelle: Ergänzte
  Titel erscheinen immer, ausgeschlossene nie.
- **Titel ergänzen** (stehen immer vorn, in dieser Reihenfolge) und **Titel
  ausschließen** (erscheinen nie): Titel auf der Seite suchen; je höchstens
  100. Eine Reihe zeigt höchstens 300 Titel.
- **Vorschau** zeigt die ersten 20 Titel des gespeicherten Stands.
- Grenzen: 50 Sammlungen, 30 Ordner je Sammlung, 20 Reihen je Ordner, 20
  Stichwörter je Reihe.
- Speichern bringt die Sammlungen sofort in alle Profile (spätere Änderungen
  binnen einer Minute). Diese Sammlungen gehören in den Profilen Tivio: Die
  Weboberfläche der Konten zeigt sie als „Vom Server verwaltet“ und nur zum
  Ansehen, und eine Änderung durch eine App ersetzt Tivio in der nächsten
  Runde. Alles steht im Protokoll (`central_collection.create`, `.update`,
  `.delete`, `.folder_create`, `.folder_update`, `.folder_delete`,
  `.row_create`, `.row_update`, `.row_delete`).
- Für die eigenen Startseiten brauchen die Apps ein Update; ältere Apps zeigen
  die Ordner wie bisher im Raster, mit allen Reihen als Quellen. Der alte
  Ordnerkatalog (`tivio-coll-…`, für andere Stremio-Apps) liefert immer die
  erste Reihe des Ordners; wer sie verschiebt oder löscht, ändert also, was er
  zeigt.
- Dieses Update lässt sich nicht an Ort und Stelle zurücknehmen: Migration 40
  macht aus den Regeln der Ordner Reihen. Zurück geht es nur mit der Sicherung
  von vor dem Update.

## Protokoll

**Verwaltung → Protokoll** zeigt alle Änderungen, die neuesten zuerst, mit
Zeit, Wer (ein Konto oder Root), Aktion, Ziel und Details.

Anfragen bringen diese Aktionen dazu: `request.movie`, `request.episode` und
`request.season` (eine ausgeführte Anfrage, mit Profil, Dienst, Titel und
Ergebnis; ältere Einträge können auch `request.series` heißen), `request_service.update` und `request_service.delete` (Radarr oder
Sonarr geändert oder entfernt) und `profile.request_right` (das Recht eines
Profils umgeschaltet).

## Umstieg von einer älteren Version

Vor dieser Version war der Super-Admin ein normales Konto, das
`TIVIO_BOOTSTRAP_ADMIN_EMAIL` zum Admin machte. Diese Variable gibt es nicht
mehr. Ab dem ersten Start der neuen Version gilt:

- Die Weboberfläche ist im Einrichtungsmodus, bis du Root einrichtest.
- Das bisherige Admin-Konto verliert seine Verwaltungsrechte und ist ein
  normales Konto, mit seinen Profilen, Quellen, Vergaben und App-Daten.
- Quellen gehen **nicht** auf Root über. Die Quellen des bisherigen Admins
  bleiben seine eigenen und folgen sofort den Regeln für Konten: **Quellen
  mit einer internen Adresse oder einem Hostnamen, der ins Heimnetz
  auflöst, liefern direkt nach dem Update keine Streams mehr**, bis du sie
  als Root-Quellen neu anlegst (Zugänge, Vergaben, Profile).

Geh in dieser Reihenfolge vor, damit der Ausfall kurz bleibt:

1. Sichern und das Image aktualisieren.
2. Den Einrichtungscode aus dem Log lesen (`docker logs tivio`, Unraid: das
   Log-Symbol) oder mit `docker exec tivio tivio setup-code`.
3. Root einrichten, siehe [Erste Einrichtung](#erste-einrichtung).
4. Als Root die Server zu Hause neu als [Root-Quellen](#root-quellen)
   anlegen: Zugänge anlegen, an die Konten vergeben und die Profile
   zuweisen.
5. Die alten Quellen des bisherigen Admin-Kontos löschen: angemeldet als
   dieses Konto, oder als Root unter **Verwaltung → Alle Quellen**; dort
   musst du eine angenommene Quelle erst **ablehnen**, dann kannst du sie
   **löschen**.
6. `TIVIO_BOOTSTRAP_ADMIN_EMAIL` aus den Container-Einstellungen entfernen
   (unter Unraid hat die Vorlage das Feld nicht mehr).

Einen Weg zurück zum alten Admin-Modell gibt es nicht.

## Änderungen außerhalb von Tivio

- `tivio import-account` in ein Konto, das schon Tivio-Zuweisungen hat,
  entfernt diese. Der Import löscht die Profile und Add-ons des Kontos und
  legt sie neu an, und mit einem Profil verschwinden auch seine Zuweisungen
  und sein Add-on-Schlüssel. Weise die Quellen danach erneut zu.
- Löschst du ein Konto in einer Tivio-App, geht das an Tivio vorbei. Root ist
  kein App-Konto und davon nie betroffen.

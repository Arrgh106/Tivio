# Teil C: Tivio liefert alles – Entwurf

Stand: 2026-12-06. Dritter Teil des TVDB-Fahrplans (`2026-12-05-tvdb-fahrplan-design.md`), baut auf Teil B auf (`2026-12-05-tvdb-schritt-b-design.md`).

## Warum

Der Betreiber will, dass die Apps aus einer Hand versorgt werden: Ein neues Profil funktioniert ohne Einrichtung, alles wird zentral im Backend gesteuert. Heute hängen die Profile an drei Add-ons:

| Add-on | liefert |
|---|---|
| Tivio | Streams aus den Haushaltsquellen, seit Teil B die Folgenlisten von Serien |
| Nuvio Catalog (`catalog.nuvio.tv`) | Startseiten-Reihen (27 Kataloge auf TMDB-Basis: Trending, Beliebt, Neu, nach Jahr/Sprache/Anbieter …), Suche, Infos zu Filmen und Serien |
| OpenSubtitles v3 | Untertitel |

Nach Teil C liefert das Tivio-Add-on all das selbst. Die übrigen Add-ons werden im Backend und in den Apps ausgeblendet.

## Vom Betreiber entschieden

- **Startseite wie Cinemeta / Nuvio Catalog:** Reihen nach Aktualität und Beliebtheit („Neueste Filme“, „Neueste Serien“, „Beliebte Serien“ …). Inhalte kommen aus TMDB (und TVDB für Folgen), **nicht** aus Jellyfin, Plex oder IPTV. Die Bibliotheken liefern nur Streams.
- **Infos zu Filmen und Serien** liefert Tivio selbst, aufgebaut wie bei Cinemeta.
- **Einstellmöglichkeit im Backend:** Root legt fest, welche Reihen es gibt und in welcher Reihenfolge.
- **Eigene Sammlungen** (z. B. Weihnachten, Halloween) legt Root im Backend an. Sie sind **nur zu ihrer Zeit sichtbar**.
- Sammlungen gehören **zu Teil C**; es gibt **einen** App-Prompt für ganz Teil C.
- **Weg A:** Tivio holt die Daten bei Bedarf selbst (TMDB live mit Zwischenspeicher, TVDB wie in Teil B). Kein fremdes Katalog-Add-on als Grundlage, kein eigener TMDB-Spiegel.

## Ansätze (erwogen)

- **A) Bei Bedarf selbst von TMDB/TVDB (gewählt).** Keine Abhängigkeit von fremden Add-ons; nutzt vorhandene Bausteine (zentraler TMDB-Schlüssel und -Sprache, Zwischenspeicher, zentrale Verteilung an Profile). Größter Bauaufwand.
- **B) Nuvio Catalog / Cinemeta weiterleiten und anpassen.** Schnell, aber Tivio bliebe von fremden Diensten abhängig; fällt `catalog.nuvio.tv` aus, ist die Startseite leer. Widerspricht „aus einer Hand“.
- **C) Eigener Datenbestand (täglicher TMDB-Abgleich).** Schnell und ausfallsicher, aber viel Speicher und Pflege – für einen Familienserver unverhältnismäßig.

## Ziele

### 1. Infos zu Filmen und Serien (`meta`)

- `meta` für **Filme** neu: Titel, Beschreibung, Poster, Hintergrund, Logo, Jahr, Laufzeit, Genres, Besetzung/Regie, Trailer (sofern TMDB sie hat), Bewertung (TMDB-Wert, ehrlich als TMDB beschriftet – keine als IMDb ausgegebene Zahl, siehe Teil B Entscheidung 9). Sprache: zentraler TMDB-Sprach-Standard, sonst Deutsch.
- `meta` für **Serien** wie Teil B (TVDB-Folgenliste in der Reihenfolge der Bibliothek). **Neu:** Kennt TVDB eine Serie nicht oder ist kein TVDB-Zugang da, liefert Tivio die Serie aus TMDB (Staffeln/Folgen in TMDB-Zählung, Folgen-Kennungen in der bisherigen Form `tt…:S:E`), statt 404 – sonst fehlt der Serie ohne Cinemeta jede Detailseite.
- **Kennungen:** IMDb (`tt…`) wo vorhanden (für Trakt, Fortschritt, Gesehen und bestehende Daten), sonst `tmdb:<id>`. Alle Ressourcen (meta, stream, subtitles) verstehen beide.

### 2. Kataloge (Startseiten-Reihen) und Suche

- Tivio-Add-on bietet Kataloge im Stil von Nuvio Catalog / Cinemeta, für Filme und Serien getrennt. Grundausstattung (Vorlagen, von Root ein-/ausschaltbar):
  - Trending (Woche), Beliebt, Neu erschienen / im Kino, Demnächst, Bestbewertet, Neue und laufende Serien, Heute ausgestrahlt; jeweils mit Genre-Filter, wo TMDB das hergibt (`extra: genre`), und Blättern (`skip`).
  - Nach Jahr, nach Sprache, nach Anbieter (Netflix, Disney+, Prime Video …, Region DE) – als Vorlagen mit Parameter.
- **Suche** (`extra: search`) für Filme und Serien.
- Alle Reihen sind für **alle Profile gleich**.
- **Root-Seite „Kataloge“** (unter Verwaltung): Reihen ein/aus, Reihenfolge, Name ändern, neue Reihe aus Vorlage (z. B. „Filme 1990er“, „Serien auf Netflix“). Gespeichert wie die anderen Root-Seiten (Leiste für ungespeicherte Änderungen, ohne JavaScript nutzbar, Protokoll).

### 3. Eigene Sammlungen (saisonal)

- Root legt Sammlungen an: Name, Hintergrundbild (optional), **Zeitraum** (jährlich wiederkehrend, Tag/Monat bis Tag/Monat, z. B. 1.12.–6.1.; oder „immer“).
- **Befüllung (Entscheidung beim Ausarbeiten, vom Betreiber nicht widersprochen):** eine **Regel** füllt die Sammlung (TMDB-Suche nach Stichwörtern/Genres/Jahren, Sortierung), Root kann **einzelne Titel ergänzen oder ausschließen**.
- Eine Sammlung kann mehrere **Ordner** haben (z. B. „Weihnachtsfilme“, „Weihnachtsserien“, „Für Kinder“), jeder mit eigener Regel und Ergänzungen/Ausschlüssen.
- **Darstellung in den Apps:** als Nuvio-**Sammlung** (die Apps kennen Sammlungen schon: Block auf der Startseite mit Ordnern, Quelle je Ordner ein Add-on-Katalog). Tivio verteilt die Sammlung zentral in `collections_json` jedes Profils; jeder Ordner zeigt auf einen Katalog des Tivio-Add-ons.
- **Nur zu ihrer Zeit:** Außerhalb des Zeitraums nimmt Tivio die Sammlung aus den Profilen heraus und ihre Kataloge aus dem Manifest; innerhalb fügt es sie hinzu. Die Prüfung läuft im regelmäßigen Abgleich (wie bei den zentralen Integrationen).

### 4. Untertitel

- `subtitles`-Ressource im Tivio-Add-on über die OpenSubtitles-Schnittstelle (REST, `api.opensubtitles.com`).
- Zugang (API-Schlüssel, ggf. Benutzer/Passwort für Downloads) als neue Gruppe auf der Root-Seite **Integrationen**, „nur Tivio“, versiegelt wie TVDB, mit „Verbindung testen“.
- Sprachen: Root-Standard (Vorgabe Deutsch, Englisch).

### 5. Andere Add-ons ausblenden

- Root-Schalter **„Nur das Tivio-Add-on“** (Integrationen oder eigene Stelle), Standard **aus**.
- An: Der Abgleich liefert den Apps nur noch die Tivio-Zeile; die Backend-Seite „Add-ons“ zeigt nur Tivio. Root kann einzelne Add-ons ausdrücklich **zulassen** (Liste von Manifest-URLs).
- Die Apps blenden die Add-on-Verwaltung aus, solange der Schalter an ist (App-Vertrag).
- Gespeicherte Fremd-Add-ons werden nicht gelöscht, nur nicht ausgeliefert – Schalter aus stellt den alten Zustand wieder her.

### 6. Einführung

- Alles hinter Root-Schaltern, Standard **aus**, damit nicht angepasste Apps nichts verlieren: „Kataloge und Suche liefern“, „Filminfos liefern“ (bzw. der Schalter aus Teil B wird zu „Infos liefern“ erweitert), „Untertitel liefern“, „Nur das Tivio-Add-on“.
- Reihenfolge im Backend: (1) Filminfos + Serien-Rückfall + Suche, (2) Kataloge + Root-Seite, (3) Sammlungen, (4) Untertitel, (5) Ausblenden. Jeder Abschnitt einzeln auslieferbar.
- **Missbrauchsschutz** (offener Punkt aus Teil B): Anfragen je Add-on-Schlüssel begrenzen, bevor Tivio für Kataloge/Suche/Infos viele TMDB/TVDB-Anfragen stellt.

## Nicht-Ziele

- Reihen aus der eigenen Bibliothek (Jellyfin/Plex/IPTV) – ausdrücklich nicht gewünscht.
- Eigener TMDB-Spiegel, Trakt-Listen als Quelle, Debrid.
- Unterschiedliche Reihen je Profil (z. B. Kinderprofil) – später möglich, jetzt nicht.

## Anti-Ziele

- **Leere Startseite**, weil TMDB kurz nicht antwortet: Tivio liefert dann den letzten guten Stand aus dem Zwischenspeicher.
- Schlüssel in URLs, Logs oder Seiten.
- Apps, die vor ihrem Update Inhalte verlieren.
- Ein Root-Speichern, das von Hand angepasste Profile ungefragt umbaut – außer bei den von Tivio verwalteten Sammlungen (siehe unten).

## Rahmen

- Image bleibt allgemein (kein Bezug auf diesen Haushalt).
- TMDB-Nutzungsbedingungen: TMDB-Hinweis/Logo wie TVDB-Hinweis in den Apps.
- Rust-Backend, bestehende Muster (Root-Seiten, `tivio.tivio_settings`, versiegelte Schlüssel, Zwischenspeicher `TtlCache`, Abgleich alle 60 s).

## Dem Bauenden überlassen bzw. beim Ausarbeiten entschieden

- **Von Tivio verwaltete Sammlungen** sind in `collections_json` markiert (z. B. Id-Präfix `tivio-`). Sie gehören Tivio: Änderungen in der App an diesen Einträgen werden beim nächsten Abgleich überschrieben; alles andere in `collections_json` bleibt unberührt.
- Konkrete TMDB-Endpunkte je Vorlage, Seitengröße (Stremio üblich 100 Einträge je Seite, `skip`), Zwischenspeicherzeiten (Kataloge Stunden, Suche Minuten, Infos ein Tag).
- Ob saisonale Kataloge außerhalb ihrer Zeit nur leer sind oder aus dem Manifest verschwinden, nach Verhalten der Apps (App-Vertrag klärt, wie oft die Apps das Manifest neu laden).

## Nach der Prüfung entschieden (beim Ausarbeiten, vom Betreiber gegenzulesen)

1. **Kennungen in Katalogen und Suche:** TMDB liefert dort nur TMDB-Nummern. Tivio löst jede auf IMDb (`tt…`) auf (TMDB `external_ids`) und merkt sich die Zuordnung **dauerhaft** in einer Tabelle (sie ändert sich praktisch nie); parallel begrenzt, damit eine kalte Seite nicht 100 Anfragen auf einmal stellt. Nur Titel ohne IMDb-Nummer erscheinen als `tmdb:<id>`. Grund: dieselbe Serie darf nicht unter zwei Kennungen auftauchen (Fortschritt, Gesehen, Trakt laufen über `tt…`).
2. **Serien ohne TVDB:** Folgen bekommen eine eigene Form **`<serie>:tmdb:<TMDB-Folgen-Id>`** (nicht `tt…:S:E`, das bleibt wie in Teil A/B nach TVDB-Ausstrahlung). Streams dazu über Ausstrahlungsdatum wie bei Xtream. Hat eine `tmdb:`-Serie keine IMDb-Nummer, sucht Tivio die TVDB-Serie über TMDBs `external_ids` (TVDB-Nummer) und nutzt sie, wenn vorhanden.
3. **Schalter:** Der Teil-B-Schalter „Folgenlisten an Apps liefern“ wird zu **„Infos liefern“** (Filme und Serien, inkl. TMDB-Rückfall für Serien). **„Kataloge und Suche liefern“** lässt sich nur einschalten, wenn „Infos liefern“ an ist (und schaltet sich mit ihm aus) – sonst öffnen die Apps `tmdb:`-Titel bei einem Add-on, das sie nicht kennt. „Untertitel liefern“ und „Nur das Tivio-Add-on“ sind unabhängig.
4. **Untertitel:** Die Liste enthält **Tivio-Adressen**; erst beim Öffnen lädt Tivio die Datei bei OpenSubtitles und speichert sie zwischen (Tage). So zählt nur, was wirklich angesehen wird, gegen das Tageskontingent. Suche über IMDb/TMDB plus Staffel/Folge (kein Datei-Hash). Root sieht auf der Integrationen-Seite das verbleibende Tageskontingent.
5. **„Nur das Tivio-Add-on“:** Solange der Schalter an ist, **ignoriert das Backend Add-on-Listen, die Apps hochschicken** (die gespeicherten Fremd-Add-ons bleiben unangetastet). So stellt „aus“ den alten Zustand garantiert wieder her.
6. **Regel einer Sammlung:** Ein Ordner ist **entweder Filme oder Serien**. Stichwörter wählt Root über eine TMDB-Stichwortsuche auf der Seite (gespeichert werden TMDB-Stichwort-Nummern), dazu Genres, Jahre, Sortierung; plus ergänzte und ausgeschlossene Titel.
7. **Filme in `meta`:** wie Serien in Teil B mit `available` (vorhanden in einer Quelle des Profils) und der Anfrage-Funktion (Radarr). Bewertung **nicht** in `imdbRating`, sondern in `behaviorHints.tivio.rating` mit Quelle (`"tmdb"`).

## Änderung 2026-12-06: Untertitel ohne Konto

Die offizielle OpenSubtitles-API verlangt einen API-Schlüssel, den der Betreiber nur mit VIP bekäme. Entschieden: Tivio holt Untertitel beim öffentlichen Stremio-Add-on **OpenSubtitles v3** und reicht sie über das Tivio-Add-on weiter (Sprachfilter durch Root). Kein Konto, keine Integrationen-Gruppe, kein Kontingent. Abschnitt 4, Ziel 4 und Entscheidung 4 oben sind dadurch ersetzt. Ein späterer Umstieg auf die offizielle API bleibt möglich.

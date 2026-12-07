# Startseite: Reihen, Sammlungen, fremde Listen und Filter – Entwurf

Stand: 2026-12-07. Baut auf Teil C auf (`2026-12-06-teil-c-tivio-liefert-alles-design.md`): Kataloge (`tivio.catalog_rows`, Seite „Kataloge“) und saisonale Sammlungen (`tivio.central_collections*`, Seite „Sammlungen“).

## Warum

Der Betreiber findet die saisonalen Sammlungen nicht (eigene Seite, in den Apps nur im Zeitraum sichtbar) und will die Startseite viel genauer steuern: Reihen aus von anderen gepflegten Listen (MDBList, Trakt, TMDB) und Filter je Reihe, z. B. ob „Beliebte Filme“ Titel enthalten darf, die nur im Kino laufen, oder ob sie schon digital erschienen sein müssen.

## Vom Betreiber entschieden

- Fremde Quellen sind **Listen** von **MDBList**, **Trakt** und **TMDB**. **Keine** Kataloge fremder Add-ons.
- Eine Seite **„Startseite“** (Verwaltung) mit zwei Reitern **„Reihen“** und **„Sammlungen“** ersetzt die Seiten „Kataloge“ und „Sammlungen“.
- Quelle einer Reihe und eines Sammlungsordners frei wählbar: TMDB-Vorlage (wie bisher) oder fremde Liste per **Adresse einfügen** (`mdblist.com/lists/<user>/<liste>`, `trakt.tv/users/<user>/lists/<liste>`, `themoviedb.org/list/<id>`); Tivio erkennt den Anbieter und zeigt Name und Vorschau zur Kontrolle.
- **Filter je Reihe** (gleich für TMDB-Quellen und fremde Listen): Erscheinungsstatus (schon digital/Blu-ray/TV erschienen · darf im Kino sein · nur Kino), Mindestbewertung und Mindestzahl Stimmen, Erscheinungsjahr von–bis, Originalsprache, Genres ein- und ausschließen, höchste Altersfreigabe (deutsche FSK), Sortierung (Beliebtheit · Bewertung · Erscheinungsdatum · Listenreihenfolge), ohne Poster ausblenden, höchstens N Titel.
- **Zugänge:** MDBList nutzt den vorhandenen MDBList-Schlüssel (Integrationen → Zugänge); TMDB-Listen den vorhandenen TMDB-Schlüssel; **Trakt** bekommt ein neues Feld **Client-ID** (eigene, kostenlose Trakt-API-Anwendung), nur für Tivio, nicht an Apps verteilt.
- Reihen gelten für alle Profile gleich (Reihen je Profil sind ein eigenes späteres Projekt).
- Apps ändern sich nicht: für sie bleiben es Kataloge `tivio-row-*` bzw. `tivio-coll-*`.

## Ansätze

- **A) Filter in TMDB-Abfragen, fremde Listen eigenständig (gewählt):** TMDB-Vorlagen werden zu Discover-Abfragen mit allen Filtern (TMDB kann Erscheinungsart, Daten, Bewertung, Stimmen, Sprache, Genres, Altersfreigabe DE direkt). Fremde Listen liefern Titel samt IDs; Tivio ergänzt fehlende Angaben über TMDB-Details (Erscheinungsdaten DE, Freigabe, Bewertung, Genres) und filtert selbst. Vorteil: TMDB-Reihen schnell und vollständig; Listen exakt gefiltert.
- B) Alles nachträglich selbst filtern: einfacher, aber TMDB-Reihen würden nach dem Filtern dünn (100er-Seiten leer) – verworfen.
- C) Nur fremde Listen ohne Filter: erfüllt den Wunsch nach Filtern nicht – verworfen.

## Ziele

1. **Datenmodell:** Reihen und Sammlungsordner bekommen eine gemeinsame Quellenbeschreibung `source` (`tmdb` mit Vorlage/Parametern wie bisher, oder `list` mit `provider` ∈ {mdblist, trakt, tmdb} und Listenkennung) und ein gemeinsames Filterobjekt `filters`. Bestehende Reihen und Ordner werden ohne Verhaltensänderung übernommen (Migration).
2. **Fremde Listen:** Abruf über die jeweilige API (MDBList mit Schlüssel, Trakt mit Client-ID, TMDB mit Schlüssel), alle Einträge mit IMDb/TMDB-IDs; auf Tivios Kennungen (`tt…`/`tmdb:`) abbilden; Name der Liste speichern. Zwischenspeicher wie bei Katalogen (3 h, letzter guter Stand 7 Tage); Fehler → letzter guter Stand bzw. leere Reihe, nie 5xx. Listen-Adresse wird beim Speichern geprüft (erreichbar, Anbieter erkannt, nicht leer).
3. **Filter:**
   - TMDB-Quellen: Discover-Parameter (`with_release_type`, `release_date.lte/gte` bzw. `first_air_date`, `vote_average.gte`, `vote_count.gte`, `with_original_language`, `with_genres`/`without_genres`, `certification_country=DE` + `certification.lte`, `sort_by`). Vorlagen, die TMDB nur als feste Listen kennt (Trending), filtert Tivio nachträglich.
   - Listen: Tivio holt je Titel die nötigen TMDB-Details (gecacht, dauerhaft wo sinnvoll) und filtert; „Erscheinungsstatus“ über die deutschen Release-Dates von TMDB (Typ 4 digital, 5 physisch, 6 TV vs. 2/3 Kino), Altersfreigabe über die deutsche Zertifizierung.
   - Serien: Erscheinungsstatus entfällt (nicht sinnvoll), Freigabe über TMDB-Content-Ratings DE.
4. **Seite „Startseite“** (ersetzt „Kataloge“ und „Sammlungen“, alte Adressen leiten weiter): Reiter „Reihen“ und „Sammlungen“; je Reihe/Ordner Quelle (Vorlage oder Listen-Adresse), Filter in einer aufklappbaren Karte im Stil der Integrationen-Seite, Vorschau der ersten 20 Titel; Sammlungen wie bisher mit Zeitraum. Hinweis, wenn Zugänge fehlen (MDBList-Schlüssel, Trakt-Client-ID).
5. **Zugänge:** Trakt-Client-ID auf Integrationen → Zugänge (versiegelt, nur Tivio, „Verbindung testen“).
6. **Doku** de/en.

## Nicht-Ziele

- Kataloge fremder Add-ons, Reihen je Profil, eigene Listen-Pflege in Tivio (Listen werden beim Anbieter gepflegt).

## Rahmen

- Image bleibt allgemein; keine Schlüssel in Logs/Antworten; bestehende Begrenzung, Pacer und Spuren (bulk) für alle neuen TMDB-Abrufe nutzen.
- Bestehende Reihen/Sammlungen verhalten sich nach der Migration genauso wie vorher (keine Filter gesetzt).

## Dem Bauenden überlassen

- Genaue Form von `source`/`filters` (JSON in bestehenden Tabellen oder neue Spalten), Seitengrößen, Cache-Schlüssel (müssen Filter enthalten), wie viele TMDB-Details pro Liste höchstens nachgeladen werden (Listen begrenzen, z. B. 500 Einträge).

## Nach der Prüfung entschieden

1. **Gemischte Listen (Betreiber):** Bei einer Liste wählt Root je Reihe/Ordner die Art: **Filme**, **Serien**, **beides getrennt** (Tivio legt zwei Reihen an, „… (Filme)“ / „… (Serien)“) oder **gemischt** (eine Reihe mit Filmen und Serien). Für „gemischt“ liefert Tivio einen Katalog, dessen Einträge jeweils ihren eigenen `type` tragen (Stremio-Form); ob die Apps solche Reihen anzeigen und öffnen, klärt die App-Session (App-Vertrag ergänzen). Bis zur Bestätigung zeigt die Seite bei „gemischt“ einen Hinweis.
2. **Fehlende deutsche Freigabe (Betreiber: „selbst nachliefern“):** Quelle der Altersfreigabe in dieser Reihenfolge:
   1. TMDB, deutsche Freigabe (`release_dates`/`content_ratings`, Land DE),
   2. **Wikidata** (frei, CC0): FSK-Freigabe (Eigenschaft P1981) über die IMDb-Nummer (P345), per SPARQL, dauerhaft zwischengespeichert,
   3. **manuell durch Root**: Freigabe je Titel auf der Seite „Startseite“ setzbar (überstimmt 1 und 2).
   Ohne Freigabe aus allen drei Quellen wird ein Titel bei aktivem FSK-Filter **ausgeblendet** (sicher) und auf der Seite unter „Ohne Freigabe“ aufgelistet, damit Root sie nachtragen kann. Die offizielle FSK-Datenbank hat nur eine kostenpflichtige Schnittstelle (FSK-API) – nicht Teil dieses Projekts.
3. **Erscheinungsstatus (Betreiber, nur Filme):** „egal“ (kein Filter, auch künftige Titel) · „schon erschienen“ = digital, Blu-ray/DVD oder TV erschienen · „auch Kino“ = schon erschienen oder im Kino gestartet · „nur Kino“ = im Kino gestartet, aber noch nicht digital/Blu-ray/TV. Maßgeblich sind deutsche Erscheinungsdaten; fehlen sie, die der USA, sonst die frühesten eines beliebigen Landes.
4. **Auffüllen (Entscheidung beim Ausarbeiten):** Nach dem Filtern holt Tivio weitere Seiten bzw. Listeneinträge nach, bis die Reihe ihre Größe erreicht oder die Quelle erschöpft ist, höchstens 25 TMDB-Seiten bzw. 500 Listeneinträge, über die vorhandene Bulk-Spur und den Pacer.
5. **Eingebaute Reihen (Entscheidung beim Ausarbeiten):** behalten ihre TMDB-Quelle (nicht auf Liste umstellbar), Filter sind einstellbar.
6. **Sammlungsordner (Entscheidung beim Ausarbeiten):** ergänzte und ausgeschlossene Titel bleiben; Filter gelten nur für die Titel aus der Quelle, **nicht** für von Root ergänzte Titel.
7. **Genre-Auswahl der Apps (Entscheidung beim Ausarbeiten):** nur bei TMDB-Reihen mit Discover-Abfrage wie bisher; Listen-Reihen bieten keine Genre-Auswahl an.

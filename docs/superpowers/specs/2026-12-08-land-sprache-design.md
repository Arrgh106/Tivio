# Land und Sprache – Entwurf

Stand: 2026-12-08. Tivio wird auch außerhalb Deutschlands betrieben. Bisher ist Deutschland an mehreren Stellen fest eingebaut: TMDB-Region (`REGION = "DE"`, Streaming-Anbieter `watch_region`), Standardsprache `de-DE`, Erscheinungsstatus (DE → US → beliebig), Altersfreigabe (TMDB DE, Wikidata FSK P1981, manuelle Freigaben in FSK-Stufen, Filter `max_fsk`).

## Vom Betreiber entschieden

- Neue Server-Einstellung **Land** (ISO 3166-1, z. B. `DE`, `AT`, `US`) und **Sprache** (z. B. `de-DE`, `en-US`) unter Integrationen → Einstellungen; Standard für bestehende Server: `DE` / `de-DE` (für diesen Server ändert sich nichts).
- Streaming-Anbieter und Erscheinungsstatus richten sich nach dem Land (Land → US → beliebig).
- Altersfreigabe nach dem System des Landes: Stufen aus TMDB (`/certification/movie/list`, `/certification/tv/list`, nach `order`). Wikidata (P1981, FSK) nur, wenn das Land `DE` ist.
- Bestehende Filter „höchstens FSK n“ und manuelle Freigaben werden als Land `DE` übernommen.
- Wechselt das Land, passen gespeicherte Altersfilter/-freigaben eines anderen Landes nicht: Filter mit fremdem Land blenden aus Sicherheitsgründen **alles** aus, was nicht sicher passt (= Titel ausgeblendet), und die Seite „Startseite“ weist darauf hin; manuelle Freigaben eines anderen Landes zählen nicht.

## Ziele

1. Einstellungen `country` / `content_language` in `tivio.tivio_settings` (Validierung: zwei Großbuchstaben aus TMDBs Länderliste bzw. `xx-XX`), Karte „Land und Sprache“ auf Integrationen → Einstellungen (Auswahl aus TMDB `configuration/countries` / `configuration/primary_translations`, Rückfall auf feste Liste), Protokoll.
2. Alle TMDB-Aufrufe nutzen Land/Sprache aus der Einstellung statt fester Werte (Discover `watch_region`/Anbieterlisten, Standardsprache, wo bisher `de-DE` als Vorgabe galt – nicht dort, wo die App ihre Sprache mitschickt).
3. Erscheinungsstatus: Land → US → beliebig.
4. Altersfreigabe verallgemeinert:
   - Filter `max_rating { country, certification }` statt `max_fsk` (Migration 39 wandelt `max_fsk: n` in `{country:"DE", certification:"n"}`; `max_fsk` wird beim Lesen weiter verstanden).
   - Manuelle Freigaben mit Land + Stufe (Migration 39: bestehende als `DE`).
   - Vergleich über die Reihenfolge der TMDB-Stufen des Landes (gecacht, letzter guter Stand); unbekannte Stufe = unbekannt = ausgeblendet.
   - Wikidata nur bei `DE`.
   - Seite „Startseite“: Auswahl der Stufen des eingestellten Landes; Seite „Ohne Freigabe“ ebenso.
5. Doku de/en (Einstellung, Wirkung, Landwechsel).

## Nicht-Ziele

- Land/Sprache je Profil (später, zusammen mit Kinderprofil).
- Weitere Wikidata-Systeme (MPAA P1657 usw.).

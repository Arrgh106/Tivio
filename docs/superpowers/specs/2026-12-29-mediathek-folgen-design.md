# Mediathek: Serienfolgen zuverlässig finden – Entwurf

Stand 2026-12-29. Folgt auf `2026-12-13-mediathek-quelle-design.md` (PR #19).

## Anlass

Ein Test mit der echten App gegen den laufenden Server (Image `sha-43a5962`) zeigte: Filme aus der Mediathek kommen an und spielen, **Serienfolgen nie**. Geprüft mit drei Folgen, die laut Filmliste gerade online sind:

| Folge | Name bei TVDB | Eintrag in der Filmliste |
|---|---|---|
| Tatort „Dann sind wir Helden“ | `Eisner & Fellner - 63 - Dann sind wir Helden` | ARD, Thema `Tatort`, Titel `Dann sind wir Helden`; ORF, Thema `Tatort aus Österreich`, Titel `Tatort: Dann sind wir Helden` |
| Tatort „Siebenschläfer“ | `Winkler & Schnabel - 19 - Siebenschläfer` | MDR, Thema `Tatort`, Titel `Siebenschläfer` |
| Rosenheim-Cops „Abwärts in den Tod“ | `Abwärts in den Tod` | ORF, Thema `Die Rosenheim-Cops Staffel 4`, Titel `Die Rosenheim-Cops (24/30): Abwärts in den Tod` (HLS) |

Ursachen (Code-Stand `43a5962`):
1. `match_episode` verlangt exakt gleiche Folgen-Schlüssel; TVDB stellt bei Reihen wie Tatort `Team - Nr - ` voran.
2. Der Folgen-Schlüssel eines Eintrags entfernt `<Thema>: ` nur bei exakt gleichem Kopf; `Die Rosenheim-Cops (24/30): …` und `Tatort: …` unter `Tatort aus Österreich` bleiben stehen.
3. `by_topic` findet nur exakt gleiche Themen; `Tatort aus Österreich`, `Die Rosenheim-Cops Staffel 4` werden für `Tatort` bzw. `Die Rosenheim-Cops` nie gefunden.
4. TMDB- und TVDB-Abrufe laufen nacheinander im 1,5-s-Budget; bei einer großen, kalten Folgenliste (Tatort ~1.400 Folgen) läuft die Zeit ab und das Ergebnis sieht aus wie „kein Treffer“.

Nicht Teil dieses Entwurfs (eigener PR danach): Meta 404 für manche IMDb-IDs (`tt0806910`, `tt0203259`) und die zentrale ID-Zuordnung IMDb/TMDB/TVDB.

## Ziel

Serienfolgen werden gefunden, wenn Mediathek und TMDB/TVDB dieselbe Folge nur unterschiedlich **schreiben** – allgemein, nicht für einzelne Titel. Der Grundsatz bleibt: **Ein falscher Treffer ist schlimmer als keiner.** Bestehende Quellen bleiben unverändert.

## Lösung

**Kern-Namen auf beiden Seiten.** Statt eines Schlüssels hat jede Seite eine kleine Menge Kandidaten (normalisiert mit `normalize::key`); eine Folge passt, wenn sich die Mengen überschneiden.
- TMDB/TVDB-Folgenname: der volle Name; bei zwei oder mehr ` - `-Abschnitten zusätzlich der letzte Abschnitt (`Eisner & Fellner - 63 - Dann sind wir Helden` → `Dann sind wir Helden`); jeweils ohne Zähler `(n/m)`, `(Sxx/Eyy)`, `SxxEyy`, `#n`.
- Mediathek-Titel (ohne Fassungszusatz wie heute): der volle Titel; ohne einen führenden Kopf `<Kopf>:`, wenn der Kopf (ohne Zähler) dem Thema, dem Serientitel oder dem Anfang des Themas entspricht (`Tatort: X` unter `Tatort aus Österreich`, `Die Rosenheim-Cops (24/30): X`); ohne Zähler `(n/m)`, `(Sxx/Eyy)`.
- Generische Namen (`Folge 1`, `Teil 2`, bloße Zahlen) zählen auf keiner Seite (wie heute).

**Thema mit Zusatz.** Ein Eintrag gehört zur Serie, wenn sein Thema gleich einem Serientitel ist (wie heute) **oder** mit dem Serientitel plus Leerzeichen beginnt (`tatort aus osterreich`, `die rosenheim cops staffel 4`).

**Bestätigung für gelockerte Treffer.** Ein Treffer ist *streng*, wenn Thema und Folgen-Schlüssel exakt gleich sind wie bisher; er gilt ohne weitere Prüfung (Jahr wie heute). Jeder andere Treffer (Thema mit Zusatz oder nur über einen Kern-Namen) braucht **eine** Bestätigung, sonst zählt er nicht:
- Laufzeit: TMDB/TVDB kennen die Laufzeit der Folge, und die Dauer des Eintrags liegt innerhalb ±15 % (schließt z. B. die 44-min-Doku-Reihe `Tatort Syrien` gegen 88-min-Tatorte aus), oder
- Nummern: Thema enthält `Staffel S` und der Titel `(E/…)`, und S/E sind gleich den TVDB-Aired-Nummern bzw. TMDB-Nummern der Folge, oder
- Datum: das Sendedatum der Filmliste (Spalte `Datum`, wird künftig eingelesen) liegt höchstens 14 Tage nach der Erstausstrahlung laut TMDB/TVDB.
Mehrdeutigkeit wie heute: Bleiben Einträge mit verschiedenen Kern-Namen übrig → nichts.

**Zeit.** TMDB- und TVDB-Abrufe der Folgen-Daten laufen parallel. Läuft das 1,5-s-Budget ab, wird der Abruf im Hintergrund zu Ende geführt (die Caches sind danach warm), die Anfrage selbst antwortet wie bisher „nichts gefunden“.

**Diagnose.** Pro Mediathek-Anfrage ein Protokolleintrag (debug), warum nichts geliefert wurde: keine Daten, kein Thema, kein Name passt, ohne Bestätigung, mehrdeutig, Geosperre, Zeitlimit.

## Tests

Regressionstests mit genau den echten Namen oben, plus:
- `Tatort Syrien` (Thema mit Zusatz, 44 min) liefert für einen Tatort gleichen Namens nichts.
- Zwei verschiedene Folgen, deren Kern-Namen gleich sind, ergeben nichts.
- Streng passende Folgen verhalten sich wie bisher (bestehende Tests bleiben grün).

## Abweichungen von den Wünschen des Berichts

- TMDB-Folgenzuordnung über das Ausstrahlungsdatum und die zentrale ID-Zuordnung kommen mit dem zweiten PR (Meta 404). *(Entscheidung Claude.)*
- Kein Hinweis in der Verwaltung für vergebene, aber nicht zugewiesene Zugänge in diesem PR. *(Entscheidung Claude.)*

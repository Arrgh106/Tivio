# Serien-Meta: Zeitlimit ist nicht „nicht gefunden“ – Entwurf

Stand 2026-12-29.

## Anlass

Die App zeigt für manche Serien „Keine Details verfügbar“, wenn sie über die IMDb-ID (`tt…`, wie sie die Tivio-Suche ausgibt) geöffnet werden, z. B. Tatort `tt0806910`, Law & Order: SVU `tt0203259`. Belege vom laufenden Server (Image `sha-43a5962`):

- Die Zuordnung ist vorhanden: `tivio.tmdb_ids` kennt beide IDs mit TMDB- und TVDB-ID.
- Bei kaltem Cache braucht `meta/series/tt0203259` genau 4,03 s (= `META_BUDGET`) und antwortet **404**. Ursache: Zeitlimit → `MetaError::Unavailable`; der Add-on-Handler macht aus jedem Fehler 404 (`addon.rs`).
- Der Fehler wird `FAILURE_TTL` = 120 s gespeichert; so lange 404 in 0,03 s. Danach 200, weil die TVDB-Abfragen im Hintergrund weitergelaufen sind.
- `tvdb:75692` und `tmdb:2734` (dieselbe Serie) antworten in derselben Zeit mit 200.
- Auf Stufe `info` ist nichts davon im Log; `RUST_LOG` erreicht den Dienst im AIO-Image nicht.

## Ziel

Eine Serie, die es gibt, bekommt nie ein 404, nur weil eine Abfrage langsam war; die nächste Anfrage bekommt die fertige Liste. Bestehende Antworten für gefundene Serien bleiben byte-gleich.

## Lösung

1. **Status:** `meta` antwortet nur bei bestätigtem `NotFound` mit 404. `Unavailable` (Zeitlimit, Ausfall) → **503** mit `Retry-After: 5`. Filme (`movie_meta`) gleich behandeln, sofern sie diese Unterscheidung schon kennen; sonst unverändert.
2. **Zeitlimit nicht als Fehler speichern:** Läuft `fresh` über das Budget, wird er nicht abgebrochen, sondern im Hintergrund zu Ende geführt (höchstens einer je Cache-Schlüssel gleichzeitig, mit Obergrenze und Gesamt-Zeitlimit wie bei der Mediathek); sein Ergebnis landet normal im Cache. Bis dahin wird für diesen Schlüssel kein Fehler gespeichert; Folgeanfragen warten bis zu ihrem eigenen Budget auf denselben laufenden Abruf (kein zweiter Abruf). Ein echter Fehler (`NotFound`, TVDB-Ausfall) wird wie bisher `FAILURE_TTL` gespeichert.
3. **Gespeicherte Zuordnung schneller nutzen:** In `fresh_imdb` läuft die TVDB-Remote-ID-Suche gleichzeitig mit dem Lesen der gespeicherten Zuordnung. Antwortet die Suche nicht innerhalb von 1 s und nennt die gespeicherte Zuordnung eine TVDB-ID, wird diese genommen (die Folgen-IDs `tt…:tvdb:<folge>` sind dieselben, solange beide dieselbe Serie nennen – der Normalfall). Antwortet die Suche rechtzeitig, gilt ihre Antwort wie bisher.
4. **Zuordnung, die nicht weiterführt:** Nennt eine gespeicherte Zuordnung eine TMDB-ID, die TMDB nicht kennt (404), wird TMDBs IMDb-Suche (`/find`) als nächster Weg versucht, statt aufzugeben. (Behebt auch die drei seit längerem roten Tests in `series_meta_tmdb`, deren Ursache eine von einem anderen Test gespeicherte Zuordnung ist; die Tests werden zusätzlich voneinander isoliert.)
5. **Sichtbarkeit:** Zeitüberschreitung beim Serien-Meta und „keine Meta“ wegen Ausfall auf Stufe `info` (ohne URLs und Schlüssel). Der AIO-Dienststart reicht `RUST_LOG` aus den Laufzeit-Einstellungen an Tivio durch (wenn gesetzt), dokumentiert in der Konfigurationsanleitung (de/en).

## Tests

- Langsamer TVDB-Stub (> 4 s): `tt…` → 503 mit `Retry-After`, kein 404; nach Ende des Hintergrund-Abrufs → 200; zwei gleichzeitige Anfragen → ein Abruf.
- Bestätigtes `NotFound` bleibt 404.
- Remote-ID-Suche langsam (> 1 s), gespeicherte Zuordnung mit TVDB-ID → Liste mit denselben Folgen-IDs wie über die Suche.
- Gespeicherte Zuordnung mit unbekannter TMDB-ID → `/find` wird versucht.
- Die drei Tests in `series_meta_tmdb` sind grün.

## Nicht Teil

- Aufwärmen von Serien, die Kataloge als `tt…` ausgeben (Punkt 4 des Berichts) – kann folgen. *(Entscheidung Claude.)*
- App-seitiger Wiederholversuch bei 503 (Sache der App).

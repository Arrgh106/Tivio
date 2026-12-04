# TVDB als Tivio-Integration (Schritt 1) – Entwurf

Stand: 2026-12-04. Kleiner Schritt; vom Betreiber freigegeben.

## Warum

Langfristig soll nur noch das Tivio-Add-on laufen und alles liefern: Streams, Kataloge und Metadaten (Ersatz für Cinemeta), angereichert aus TVDB, TMDB, IMDb usw. Andere Add-ons werden in Backend und Apps ausgeblendet (Apps werden dafür später umgebaut). TVDB ist für Serien wichtig, weil es die Folgen-Reihenfolgen (Ausstrahlung, DVD, absolut) zuverlässig liefert. Schritt 1 baut nur die Grundlage: Zugang einrichten, testen, Backend-Anschluss.

## Entschieden

- **Ansatz a) „nur Grundlage“** (empfohlen und gewählt). Verworfen für jetzt: b) Add-on liefert schon Serien-Metadaten aus TVDB – gehört in einen eigenen Entwurf zum Cinemeta-Ersatz (Zusammenspiel mit Apps und TMDB-Anreicherung, Kataloge).
- **TVDB-Zugang ist ein reiner Tivio-Zugang:** API-Schlüssel und optional Abo-PIN werden auf der Root-Seite *Verwaltung → Integrationen* eingetragen, versiegelt gespeichert, nur schreibbar, **nie an Profile/Apps verteilt** (Kennzeichnung „nur Tivio“).
- **PIN optional:** Der Zugang des Betreibers funktioniert ohne PIN (getestet 2026-12-04: Login, Serie 81189, Reihenfolgen default/dvd/absolute mit deutschen Titeln, IMDb→TVDB über `search/remoteid`). Zugänge mit Abo-PIN sollen trotzdem gehen.
- Knopf **„Verbindung testen“**: Anmeldung + Abruf einer bekannten Serie; Ergebnis „verbunden“ oder Fehlertext ohne Schlüssel.

## Ziele

1. **Speicher:** neue Tabelle für reine Tivio-Schlüssel (Migration 28), versiegelt wie die anderen Schlüssel (`crate::crypto::seal`, AAD je Name), Zugriff nur über `tivio_app`.
2. **TVDB-Anschluss im Backend (API v4, `https://api4.thetvdb.com/v4`):**
   - `POST /login {apikey, pin?}` → Token (gültig rund 1 Monat); im Speicher halten, bei 401 oder nach 25 Tagen neu anmelden; Schlüsseländerung verwirft das Token.
   - `series_episodes(series_id, order, lang)` mit `order ∈ {default, official, dvd, absolute, …}` wie TVDB sie anbietet (`/series/{id}/episodes/{order}/{lang}`, seitenweise), Ergebnis: Staffel, Folge, absolute Nummer, Titel, Ausstrahlungsdatum.
   - `series_for_remote_id(imdb|tmdb)` über `/search/remoteid/{id}`.
   - Zwischenspeicher und Zeitlimits wie beim TMDB-Anschluss (`tmdb.rs`), Netzrichtlinie wie dort; nie Schlüssel/Token im Log.
   - Wird in diesem Schritt nur vom Verbindungstest benutzt.
3. **Root-Seite:** Gruppe TVDB (Logo/Monogramm wie die anderen) mit „API-Schlüssel“ und „Abo-PIN (optional)“, Hinweis „nur Tivio – wird nicht an Apps verteilt“, Knopf „Verbindung testen“ (Muster: Test auf der Anfragen-Seite). Speichern in derselben Transaktion wie die übrigen Werte, Audit ohne Inhalte.
4. **Doku** de + en (Verwaltung → Integrationen: TVDB, Zweck, PIN optional, nicht verteilt).

## Nicht-Ziele

Add-on-Metadaten, Kataloge, Ausblenden anderer Add-ons, App-Änderungen, Nutzung von TVDB in Anfragen (Sonarr bekommt die TVDB-Nummer weiter über TMDB).

## Randbedingungen

Image generisch; bestehende Migrationen nicht ändern; Texte de + en; Schlüssel nie im Klartext in HTML, Logs, Fehlern, Audit, Commits; Tests ohne echten TVDB-Zugang (wiremock).

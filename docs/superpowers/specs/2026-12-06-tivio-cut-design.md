# Klarer Schnitt: Tivio statt Nuvio – Entwurf

Stand: 2026-12-06. Vom Betreiber entschieden: volle Umstellung auf Tivio, **ohne Übergangszeit, ohne alte Adressen**. Die Apps werden gleichzeitig angepasst.

## Ziele (Backend)

1. **Discovery:** nur noch `GET /.well-known/tivio` mit `{"version":1,"service":"tivio","self_hosted":true,"backend_url":…,"publishable_key":…,"capabilities":{…}}`. `/.well-known/nuvio` entfällt (404) – in Edge- und Gateway-Caddyfile, Smoke-Tests, Doku.
2. **App-Kennungen (Sitzungen):** nur noch `Tivio TV`, `Tivio Mobile`, `Tivio Web`, `Tivio Desktop`; die Nuvio-Namen werden abgelehnt (Fehlermeldung „Unsupported Tivio client“). Sitzungs-IDs mit Präfix `tivio-session-`. Bestehende Sitzungseinträge mit alten Namen werden in der Migration umbenannt (Nuvio X → Tivio X).
3. **Standard-Add-ons:** neue Konten und Profile bekommen keine fremden Add-ons mehr (Nuvio Catalog, OpenSubtitles v3); die Einstellung `default_catalog_url` entfällt. Die Tivio-Zeile kommt wie gehabt über Tivio.
4. **Konto-Sicherung (Export der App/des Dashboards):** Format `tivio_account_backup`. Einspielen akzeptiert zusätzlich `nuvio_account_backup` (Datei-Format, keine Adresse – damit Umsteiger ihre Daten mitnehmen können).
5. **Texte:** „Tivio-App“ statt „Nuvio-App“ in Oberfläche, Doku, Fehlermeldungen; Trakt-Option „Bibliothek: Nuvio“ heißt „Tivio-Bibliothek“ (gespeicherter Wert `NUVIO` bleibt, weil die Apps ihn so speichern).
6. **Bleibt:** Sync-Funktionen `sync_*` und Tabellen (tragen den Namen nicht); `tivio import-account` holt ein Konto vom offiziellen Nuvio-Dienst (Text „Konto von Nuvio importieren“). Code-Kommentare, die die Herkunft (Kompatibilität mit Nuvio-Clients) erklären, dürfen bleiben.

## Folgen

- Nach dem Update finden nicht angepasste Apps den Server nicht mehr und können keine Sitzung anlegen. Backend-Update und App-Rollout gehören zusammen.

## Apps (eigener Prompt)

Discovery `/.well-known/tivio`, `service: "tivio"`; Gerätenamen `Tivio …`; User-Agent `Tivio/…`; alle sichtbaren „Nuvio“-Texte; Export `tivio_account_backup`, Import beider Formate; Trakt-Bibliotheksquelle als „Tivio-Bibliothek“ beschriften (Wert `NUVIO` unverändert).

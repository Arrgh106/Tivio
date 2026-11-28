---
title: Sichern und wiederherstellen
description: Datenbank (mit Tivio) und Storage mit ./tivio backup sichern und mit ./tivio restore wiederherstellen.
---

## Eine Sicherung erstellen

```sh
./tivio backup
```

Das Startskript hält alle Dienste außer der Datenbank an, schreibt die
Sicherung, startet den Stack wieder und führt `./tivio doctor` aus. Rechne
mit einer kurzen Ausfallzeit.

Jede Sicherung ist ein Ordner unter `backups/` mit dem Namen
`tivio-<time>-<id>`, zum Beispiel `backups/tivio-20261128T091500Z-a1b2c3`:

| Datei | Inhalt |
| --- | --- |
| `database.dump` | PostgreSQL-Daten (Konten, Sync-Daten der Apps, Storage-Metadaten und das Schema `tivio` mit Quellen, Zugängen, Vergaben, Zuweisungen, Add-on-Schlüsseln, Admins und Protokoll) |
| `storage.tar.gz` | Die hochgeladenen Dateien (Avatare, Cover) |
| `manifest.env` | Formatversion, Erstellungszeit, Git-Commit, Anzahl der Migrationen und ein Schlüssel-Fingerabdruck |
| `SHA256SUMS` | Prüfsummen der drei Dateien |

Ordner und Dateien sind nur für den Eigentümer lesbar.

### Die `.env` getrennt sicher aufbewahren

Die Sicherung enthält die `.env` **nicht**. Die Zugangsdaten der Quellen
bleiben im Dump mit `TIVIO_SECRET_KEY` verschlüsselt, und dieser Schlüssel
steht in der `.env`. Ohne denselben Schlüssel lassen sie sich nach einer
Wiederherstellung nicht mehr lesen. Bewahr eine Kopie der `.env` an einem
sicheren Ort auf, getrennt von den Sicherungen.

Sicherungen enthalten Kontodaten und Storage-Dateien. Bewahr sie sicher auf.

## All-in-One-Container

Im [All-in-One-Container](/Tivio/de/install/all-in-one/) entstehen dieselben
Sicherungen mit `docker exec tivio-aio tivio backup` und
`docker exec tivio-aio tivio restore NAME --yes`. Sie liegen in
`/config/backups`, und das Format ist in beiden Richtungen gleich, so ziehst
du auch zwischen Compose und All-in-One um. Die Geheimnisse stehen in
`/config/secrets.env` statt in der `.env`: Sichere auch diese Datei getrennt.
Spiel nur Sicherungen ein, denen du vertraust: Die Wiederherstellung läuft als
Datenbank-Superuser, und der Schlüssel-Fingerabdruck ist eine
Verträglichkeitsprüfung, keine Authentifizierung.

## Eine Sicherung wiederherstellen

```sh
./tivio restore backups/tivio-20261128T091500Z-a1b2c3 --yes
```

Die Wiederherstellung:

Alle Prüfungen kommen vor der ersten Änderung; schlägt eine fehl, bleibt alles
unverändert.

1. prüft, ob alle vier Dateien vorhanden sind und die Prüfsummen stimmen;
2. lehnt eine Sicherung mit einer anderen Anzahl von Migrationen ab: in
   dieselbe Version wiederherstellen;
3. lehnt eine Sicherung ab, die mit anderen Schlüsseln erstellt wurde. Der
   Schlüssel-Fingerabdruck deckt `JWT_SECRET`, `ANON_KEY` und
   `TIVIO_SECRET_KEY` ab; er ist ein gesalzener Hash, nicht die Schlüssel.
   Stell in eine Installation wieder her, die mit der `.env` der gesicherten
   eingerichtet wurde. Eine Sicherung ohne Fingerabdruck wird ebenfalls
   abgelehnt;
4. erstellt eine **Sicherheitskopie** des aktuellen Stands, ebenfalls unter
   `backups/`;
5. ersetzt die Daten (in einer Transaktion: schlägt sie fehl, bleibt die
   Datenbank unverändert) und die Storage-Dateien;
6. startet den Stack wieder, wendet die Instanz-Einstellungen an und führt
   `./tivio doctor` aus.

Behalte die Sicherheitskopie, bis du die Wiederherstellung geprüft hast.

Stell nur Sicherungen wieder her, denen du vertraust: Die Wiederherstellung
läuft als Datenbank-Superuser, und der Fingerabdruck ist eine
Verträglichkeitsprüfung, kein Herkunftsnachweis.

## Vor einem Update

Erstell die Sicherung immer **bevor** du den Checkout aktualisierst.
`./tivio backup` startet den Stack aus den aktuellen Compose-Dateien neu. Ist
der Checkout neuer als der laufende Stack, würde Tivio starten, bevor seine
Migrationen gelaufen sind. Siehe [Aktualisieren](/Tivio/de/operations/updating/).

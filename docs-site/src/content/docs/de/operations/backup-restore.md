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
| `database.dump` | PostgreSQL-Daten (Konten, Sync-Daten der Apps, Storage-Metadaten und das Schema `tivio` mit Quellen, Angeboten, Zuweisungen, Add-on-Schlüsseln, Admins und Protokoll) |
| `storage.tar.gz` | Die hochgeladenen Dateien (Avatare, Cover) |
| `manifest.env` | Formatversion, Erstellungszeit, Git-Commit und Anzahl der Migrationen |
| `SHA256SUMS` | Prüfsummen der drei Dateien |

Ordner und Dateien sind nur für den Eigentümer lesbar.

### Die `.env` getrennt sicher aufbewahren

Die Sicherung enthält die `.env` **nicht**. Die Zugangsdaten der Quellen
bleiben im Dump mit `TIVIO_SECRET_KEY` verschlüsselt, und dieser Schlüssel
steht in der `.env`. Ohne denselben Schlüssel lassen sie sich nach einer
Wiederherstellung nicht mehr lesen. Bewahr eine Kopie der `.env` an einem
sicheren Ort auf, getrennt von den Sicherungen.

Sicherungen enthalten Kontodaten und Storage-Dateien. Bewahr sie sicher auf.

## Eine Sicherung wiederherstellen

```sh
./tivio restore backups/tivio-20261128T091500Z-a1b2c3 --yes
```

Die Wiederherstellung:

1. prüft, ob alle vier Dateien vorhanden sind und die Prüfsummen stimmen;
2. lehnt eine Sicherung aus einem neueren Datenbankschema ab (dann zuerst den
   Checkout aktualisieren);
3. erstellt eine **Sicherheitskopie** des aktuellen Stands, ebenfalls unter
   `backups/`;
4. ersetzt die Daten und die Storage-Dateien;
5. startet den Stack wieder, spielt neuere Migrationen ein und führt
   `./tivio doctor` aus.

Behalte die Sicherheitskopie, bis du die Wiederherstellung geprüft hast.

Sicherungen aus der Zeit vor der Umbenennung von Nuvio self-host heißen
`nuvio-…`. Sie haben denselben Aufbau und werden genauso wiederhergestellt.
Eine Sicherung aus der Zeit vor Tivio wird mit leeren Tivio-Tabellen
wiederhergestellt.

## Vor einem Update

Erstell die Sicherung immer **bevor** du den Checkout aktualisierst.
`./tivio backup` startet den Stack aus den aktuellen Compose-Dateien neu. Ist
der Checkout neuer als der laufende Stack, würde Tivio starten, bevor seine
Migrationen gelaufen sind. Siehe [Aktualisieren](/Tivio/de/operations/updating/).

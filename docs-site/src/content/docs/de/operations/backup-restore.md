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
| `storage-xattrs.jsonl` | Die Metadaten, die Storage an jeder Datei ablegt (Content-Type, Cache-Control) und die das Archiv nicht aufnehmen kann |
| `manifest.env` | Formatversion, Erstellungszeit, Git-Commit, Anzahl der Migrationen und ein Schlüssel-Fingerabdruck |
| `SHA256SUMS` | Prüfsummen der vier Dateien |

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

1. kopiert die Dateien der Sicherung einmal in ein privates Verzeichnis,
   das danach gelöscht wird: bei Compose `backups/.restore.*` neben den
   Sicherungen, im All-in-One-Container `/run/tivio/restore.*`, das in der
   beschreibbaren Schicht des Containers liegt (unter Unraid: `docker.img`),
   nicht auf dem Datenträger von `/config`. Dort braucht es Platz für eine
   weitere Kopie der Sicherung; die Wiederherstellung prüft das zuerst und
   bricht sonst mit einer Meldung ab. Dann prüft sie dort, ob alle Dateien
   vorhanden sind und die Prüfsummen stimmen. Jeder weitere Schritt liest
   nur diese Kopie, eine während der Wiederherstellung geänderte Datei kommt
   also nicht an den Prüfungen vorbei;
2. lehnt eine Sicherung mit einer anderen Anzahl von Migrationen ab: in
   dieselbe Version wiederherstellen;
3. lehnt eine Sicherung ab, die mit anderen Schlüsseln erstellt wurde. Der
   Schlüssel-Fingerabdruck deckt `JWT_SECRET`, `ANON_KEY` und
   `TIVIO_SECRET_KEY` ab; er ist ein gesalzener Hash, nicht die Schlüssel.
   Stell in eine Installation wieder her, die mit der `.env` der gesicherten
   eingerichtet wurde. Eine Sicherung ohne Fingerabdruck wird ebenfalls
   abgelehnt; außerdem prüft sie, dass das Storage-Archiv nur einfache
   Dateien und Verzeichnisse unterhalb seiner Wurzel enthält (keine
   symbolischen oder harten Links, Geräte, FIFOs, absoluten Pfade oder
   `..`), und `storage-xattrs.jsonl` Zeile für Zeile gegen das Archiv.
   Objektnamen mit Zeilenumbruch werden wie alle anderen wiederhergestellt;
4. erstellt eine **Sicherheitskopie** des aktuellen Stands, ebenfalls unter
   `backups/`;
5. ersetzt die Daten (in einer Transaktion: schlägt sie fehl, bleibt die
   Datenbank unverändert) und die Storage-Dateien samt ihren Metadaten
   (Besitzer werden nicht aus dem Archiv übernommen, Set-User/Group-ID-Bits
   entfernt, und alles außer Dateien und Verzeichnissen nach dem Entpacken
   bricht die Wiederherstellung ab);
6. setzt Content-Type und Cache-Control jeder Storage-Datei, der sie noch
   fehlen, aus der wiederhergestellten Datenbank (die Ausgabezeile
   `OK  Storage metadata checked for N objects, M files repaired`);
7. startet den Stack wieder, wendet die Instanz-Einstellungen an und führt
   `./tivio doctor` aus.

Behalte die Sicherheitskopie, bis du die Wiederherstellung geprüft hast.

### Sicherungen von vor Format 2

Sicherungen älterer Versionen (Format 1, ohne `storage-xattrs.jsonl`)
werden weiter wiederhergestellt. In ihrem Archiv fehlen die Metadaten der
Dateien, ohne Schritt 6 antwortete deshalb jede hochgeladene Datei nach der
Wiederherstellung mit HTTP 500; jetzt baut die Wiederherstellung sie aus der
Datenbank neu auf. Startskripte und Images älter als diese Version lehnen
eine Sicherung im Format 2 ab (`backup SHA256SUMS must list exactly
database.dump, storage.tar.gz and manifest.env`): Stell mit derselben
Version wieder her, die die Sicherung erstellt hat.

### Hochgeladene Dateien antworten mit HTTP 500

In einer Installation, die mit einer älteren Version wiederhergestellt wurde,
fehlen den Dateien ihre Metadaten: Jede hochgeladene Datei (eigene Avatare,
Cover) antwortet mit HTTP 500, und `doctor` meldet `Storage answers HTTP 500
...`. Die Reparatur braucht keine Sicherung und ergänzt nur, was fehlt:

```sh
./tivio storage-repair                       # Compose
docker exec tivio-aio tivio storage-repair   # All-in-One
```

`./tivio up` (auch `migrate`, `backup` und `restore`) und der
All-in-One-Container führen sie außerdem bei jedem Start aus, bevor die
Katalog-Avatare angelegt werden.

Stell nur Sicherungen wieder her, denen du vertraust: Die Wiederherstellung
läuft als Datenbank-Superuser, und der Fingerabdruck ist eine
Verträglichkeitsprüfung, kein Herkunftsnachweis.

## Vor einem Update

Erstell die Sicherung immer **bevor** du den Checkout aktualisierst.
`./tivio backup` startet den Stack aus den aktuellen Compose-Dateien neu. Ist
der Checkout neuer als der laufende Stack, würde Tivio starten, bevor seine
Migrationen gelaufen sind. Siehe [Aktualisieren](/Tivio/de/operations/updating/).

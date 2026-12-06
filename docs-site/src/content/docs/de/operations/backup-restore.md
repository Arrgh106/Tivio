---
title: Sichern und wiederherstellen
description: Datenbank (mit Tivio) und Storage mit tivio backup sichern, mit tivio restore wiederherstellen und Tivio auf einen anderen Host umziehen.
---

## Eine Sicherung erstellen

```sh
docker exec tivio tivio backup
```

Das Werkzeug stoppt alle Dienste außer der Datenbank, schreibt die Sicherung,
startet sie wieder und führt `doctor` aus. Rechne mit einer kurzen
Unterbrechung.

Jede Sicherung ist ein Ordner unter `/config/backups/` mit dem Namen
`tivio-<zeit>-<id>`, zum Beispiel `tivio-20261128T091500Z-a1b2c3`:

| Datei | Inhalt |
| --- | --- |
| `database.dump` | PostgreSQL-Daten (Konten, Sync-Daten der Apps, Storage-Metadaten und das Schema `tivio` mit Quellen, Zugängen, Vergaben, Zuweisungen, Add-on-Schlüsseln und Protokoll, dazu das Root-Konto mit Benutzername und Passwort-Hash, ohne seine Sitzungen) |
| `storage.tar.gz` | Die hochgeladenen Dateien (Avatare, Cover) |
| `storage-xattrs.jsonl` | Die Metadaten, die Storage an jeder Datei speichert (Content-Type, Cache-Control) und die das Archiv nicht aufnehmen kann |
| `manifest.env` | Formatversion, Erstellungszeit, Git-Commit des Images, Zahl der Migrationen, die Migrationsstände von Storage und Auth und ein Schlüssel-Fingerabdruck |
| `SHA256SUMS` | Prüfsummen der vier Dateien |

Ordner und Dateien kann nur `PUID` lesen.

### `secrets.env` getrennt sicher aufbewahren

Die Sicherung enthält die Geheimnisse **nicht**. Die Zugangsdaten der Quellen
bleiben im Dump mit `TIVIO_SECRET_KEY` verschlüsselt, und der liegt in
`/config/secrets.env`. Ohne denselben Schlüssel lassen sie sich nach einer
Wiederherstellung nicht lesen, und die Wiederherstellung lehnt eine Sicherung
mit anderen Geheimnissen ab. Bewahre eine Kopie von `secrets.env` an einem
sicheren Ort auf, getrennt von den Sicherungen.

Sicherungen enthalten Kontodaten und Storage-Dateien. Bewahre sie sicher auf
und kopiere sie vom Server weg: `/config/backups` liegt auf derselben Platte
wie die Daten.

## Eine Sicherung wiederherstellen

```sh
docker exec tivio tivio restore tivio-20261128T091500Z-a1b2c3 --yes
```

`BACKUP` ist ein Name in `/config/backups`, ein Pfad relativ zu `/config` oder
ein absoluter Pfad im Container. Die Wiederherstellung braucht nur die
laufende Datenbank und funktioniert deshalb auch nach einer gescheiterten
Wiederherstellung.

Jede Prüfung kommt vor der ersten Änderung; schlägt eine fehl, ändert sich
nichts. Die Wiederherstellung:

1. kopiert die Dateien der Sicherung einmal in ein privates Verzeichnis,
   `/run/tivio/restore.*`, das danach entfernt wird. Es liegt in der
   beschreibbaren Schicht des Containers (auf Unraid: `docker.img`), nicht auf
   der Platte von `/config`, und braucht Platz für eine weitere Kopie der
   Sicherung; das prüft die Wiederherstellung zuerst und bricht sonst mit
   einer Meldung ab. Dort prüft sie dann, ob alle Dateien da sind und die
   Prüfsummen stimmen. Jeder spätere Schritt liest nur diese Kopie, eine
   während der Wiederherstellung geänderte Datei kommt also nicht an den
   Prüfungen vorbei;
2. lehnt eine Sicherung mit einer anderen Zahl von Migrationen ab: Spiel sie
   in dieselbe Version ein. Ebenso lehnt sie eine Sicherung ab, deren
   Datenbankschema von Storage oder Auth neuer ist, als dieses Image kennt
   (von einem neueren Image gemacht), mit einer Meldung, die beide Stände
   nennt, und bevor sie etwas ändert. Eine Sicherung mit älterem Storage- oder
   Auth-Schema wird eingespielt; Storage und Auth bringen es beim nächsten
   Start auf den aktuellen Stand. Sicherungen, die vor diesen Ständen gemacht
   wurden, prüft sie wie bisher nur an der Zahl der Migrationen;
3. lehnt eine Sicherung ab, die mit anderen Geheimnissen gemacht wurde. Der
   Schlüssel-Fingerabdruck umfasst `JWT_SECRET`, `ANON_KEY` und
   `TIVIO_SECRET_KEY`; er ist ein gesalzener Hash, nicht die Schlüssel. Spiel
   sie in eine Installation mit den Geheimnissen der gesicherten ein (siehe
   [Auf einen anderen Host umziehen](#auf-einen-anderen-host-umziehen)). Eine
   Sicherung ohne Fingerabdruck wird ebenfalls abgelehnt. Außerdem prüft sie,
   dass das Storage-Archiv nur normale Dateien und Ordner unterhalb seiner
   Wurzel enthält (keine symbolischen oder harten Links, Geräte, FIFOs,
   absoluten Pfade oder `..`), und `storage-xattrs.jsonl` Zeile für Zeile
   gegen das Archiv. Objektnamen mit einem Zeilenumbruch werden wie alle
   anderen wiederhergestellt;
4. legt eine **Sicherheitskopie** des aktuellen Stands an, ebenfalls unter
   `/config/backups/`;
5. ersetzt die Daten (in einer Transaktion: Scheitert sie, bleibt die
   Datenbank, wie sie war) und die Storage-Dateien mit ihren Metadaten
   (Besitzer werden nicht aus dem Archiv übernommen, Set-User/Group-ID-Bits
   entfernt, und alles außer Dateien und Ordnern nach dem Entpacken stoppt die
   Wiederherstellung);
6. setzt Content-Type und Cache-Control jeder Storage-Datei, der sie noch
   fehlen, aus der wiederhergestellten Datenbank (die Ausgabezeile
   `OK  Storage metadata checked for N objects, M files repaired`);
7. startet die Dienste wieder, wendet die Instanzeinstellungen an und führt
   `doctor` aus.

Behalte die Sicherheitskopie, bis du die Wiederherstellung geprüft hast.
Scheitert der Datenbankschritt, bleiben die Dienste gestoppt, und die Meldung
nennt die Sicherheitskopie, die `tivio restore NAME --yes` sofort
wiederherstellt.

Spiel nur Sicherungen ein, denen du vertraust: Eine Wiederherstellung läuft
als Datenbank-Superuser, und der Fingerabdruck ist eine
Verträglichkeitsprüfung, kein Herkunftsnachweis.

### Sicherungen vor Format 2

Sicherungen vor Format 2 (ohne `storage-xattrs.jsonl`) werden weiterhin
wiederhergestellt. Ihrem Archiv fehlen die Datei-Metadaten, ohne Schritt 6
hätte deshalb jede hochgeladene Datei nach der Wiederherstellung mit HTTP 500
geantwortet; die Wiederherstellung baut sie jetzt aus der Datenbank neu auf.
Images, die älter als Format 2 sind, lehnen eine Sicherung im Format 2 ab
(`backup SHA256SUMS must list exactly database.dump, storage.tar.gz and
manifest.env`): Spiel sie mit derselben Version ein, die sie gemacht hat.

### Hochgeladene Dateien verlieren ihren Content-Type

Einer Installation, die mit einer älteren Version wiederhergestellt wurde,
fehlen die Metadaten ihrer Dateien: Jede hochgeladene Datei (eigene Avatare,
Cover) kommt als `application/octet-stream` mit `Cache-Control: no-cache`
(Storage 1.60 und älter: HTTP 500), und `doctor` meldet
`Storage serves avatars/... as application/octet-stream, not image/png ...`.
Die Reparatur braucht keine Sicherung und
ergänzt nur, was fehlt:

```sh
docker exec tivio tivio storage-repair
```

Der Container führt sie außerdem bei jedem Start aus, bevor die
Katalog-Avatare angelegt werden.

## Auf einen anderen Host umziehen

Es gibt zwei Wege, Tivio auf einen anderen Host zu bringen oder auf einem
neuen Server wieder einzurichten. Behalte die Domain, dann bleiben die Geräte
angemeldet.

### Das ganze `/config` kopieren

Der einfachste Weg, solange der alte Host noch läuft:

1. Stoppe den Container (`docker stop tivio`).
2. Kopiere den Ordner `/config` auf den neuen Host, **als root und mit
   Besitzern**, zum Beispiel mit `rsync -a` oder `tar` als root. Die
   Dienst-Ordner darin (`postgres`, `storage`, …) gehören den Benutzern des
   Images, siehe
   [Besitzer in `/config`](/Tivio/de/install/all-in-one/#besitzer-in-config).
3. Starte auf dem neuen Host dieselbe Image-Version mit diesem Ordner als
   `/config`, derselben Domain und denselben `PUID`/`PGID`.

### Eine Sicherung auf einem neuen Server einspielen

Das geht mit nichts als einer Sicherung und der alten `secrets.env`, zum
Beispiel wenn der alte Server verloren ist. Der neue Container muss die
Geheimnisse bei seinem **ersten** Start übernehmen: Hat er einmal seine eigene
`secrets.env` erzeugt, ignoriert er eine `import.env`.

1. **Nimm dieselbe Version** wie die Sicherung. Die Wiederherstellung lehnt
   eine Sicherung mit einer anderen Zahl von Migrationen ab. `GIT_COMMIT=` in
   der `manifest.env` der Sicherung nennt die Version; ihr Image ist
   `ghcr.io/arrgh106/tivio:sha-<commit>`. Das frühere Image
   `ghcr.io/arrgh106/tivio-aio` (Sicherungen von vor Commit `e90faab`) wird
   nicht mehr veröffentlicht; nimm ein `tivio`-Image mit derselben Zahl von
   Migrationen.
   Ist das neueste Image schon neuer,
   starte diesen Tag, spiel die Sicherung ein und aktualisiere danach.
2. **Bereite ein leeres `/config` vor**, vor dem ersten Start. Leg die alte
   `secrets.env` dort als `import.env` ab und den Ordner der Sicherung in
   `backups/`. Beides muss `PUID` gehören: Der Container lehnt eine
   `import.env` ab, die root oder einem Dienst-Benutzer gehört, und das
   Werkzeug liest Sicherungen als `PUID`. Dateien, die du als root kopierst
   (wie im Unraid-Terminal), gehören root, gib sie also weiter. Auf Unraid
   (`PUID` 99, `PGID` 100):

   ```sh
   mkdir -p /mnt/cache/appdata/tivio-aio/backups
   cp /pfad/zur/alten/secrets.env /mnt/cache/appdata/tivio-aio/import.env
   cp -R /pfad/zu/alten/backups/tivio-20261128T091500Z-a1b2c3 /mnt/cache/appdata/tivio-aio/backups/
   chown 99:100 /mnt/cache/appdata/tivio-aio/import.env
   chown -R 99:100 /mnt/cache/appdata/tivio-aio/backups
   ```

   Auf einem anderen Host nimm dessen `PUID:PGID`. `import.env` muss eine
   normale Datei sein, kein Link. Einstellungen aus einer `overrides.env`
   kannst du genauso mitnehmen.
3. **Starte den Container** mit derselben Domain wie bisher. Beim ersten Start
   übernimmt er die Geheimnisse aus `import.env`, legt deren übrige
   Einstellungen in `imported.env` ab und benennt die Datei in
   `import.env.done` um. Warte, bis `docker exec tivio tivio doctor` keinen
   Fehler mehr meldet.
4. **Stelle die Daten wieder her:**

   ```sh
   docker exec tivio tivio restore tivio-20261128T091500Z-a1b2c3 --yes
   ```

5. **Lass den Reverse Proxy** auf den neuen Container zeigen und prüfe es:

   ```sh
   docker exec tivio tivio doctor --public
   ```

   Melde dich unter `/manage` an und öffne eine Tivio-App: Sie sollte noch
   angemeldet sein und ihre Profile und ihren Fortschritt zeigen.

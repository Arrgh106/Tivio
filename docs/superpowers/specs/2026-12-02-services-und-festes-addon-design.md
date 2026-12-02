# Services-Seite und festes Tivio-Addon – Entwurf

Stand: 2026-12-02. Zwei Teile, getrennt ausgeliefert: zuerst Teil A, dann Teil B.

## Warum

**Teil A.** Das Tivio-Addon (die verwaltete Addon-Zeile `managed_by = 'tivio'`) ist auf der Addon-Seite im Backend ausgeblendet. In den Nuvio-Apps erscheint es aber, und dort lässt es sich verschieben und ausschalten. Beim Betreiber steht es deshalb an Platz 2 hinter dem Nuvio-Katalog. Das Backend soll zeigen, was die Apps sehen. Das Tivio-Addon ist der Kern des Dienstes: Es soll immer an erster Stelle stehen, immer eingeschaltet sein und sich weder bearbeiten noch löschen noch verschieben lassen.

**Teil B.** Integrationen (TMDB, MDBList, Anime Skip) und Tracking (Trakt-Optionen) gelten in der Sache für beide Geräte. Heute sind sie doppelt einstellbar: unter TV-Einstellungen und unter Mobil-Einstellungen, jeweils anders benannt und verteilt (Anime Skip steckt am Handy unter „Wiedergabe“). Der Betreiber will sie an einer Stelle im Backend einstellen, so wie die Apps einen Bereich „Services“ mit „Integrationen“ und „Tracking“ haben. Außerdem soll Tivios eigener TMDB-Schlüssel (Bilder und Titel in Fortschritt und Gesehen, IMDb→TMDB im Addon) im Backend eintragbar sein. Heute geht das nur über die Variable `TMDB_API_KEY` in der Unraid-Vorlage.

## Vom Betreiber entschieden

- Das Tivio-Addon wird auf der Addon-Seite wieder angezeigt: fest oben, ohne Bearbeiten, Löschen oder Verschieben.
- Es steht serverseitig immer an erster Stelle und ist immer eingeschaltet, egal was eine App schickt.
- Neuer Menüpunkt **Services** mit den Bereichen **Integrationen** und **Tracking**.
- Eine Einstellung unter Services gilt **pro Profil für TV und Handy zugleich**. Weg 1 „gemeinsame Zuordnung“: Jede Einstellung, die beide Geräte kennen, steht einmal da und wird in beide Gerätestände geschrieben. Was nur ein Gerät kennt, steht mit dem Hinweis „nur TV“ bzw. „nur Handy“ dabei.
- TV- und Mobil-Einstellungen bleiben für alles Gerätespezifische (Layout, Wiedergabe usw.). Was nach Services wandert, verschwindet dort, damit nichts doppelt einstellbar ist.
- **Debrid** (Torbox, Premiumize, Real-Debrid, Stream-Filter) kommt nicht nach Services. Tivio hat Debrid bewusst draußen. Mit dem Wegfall der Kategorie Integrationen ist Debrid im Backend dann gar nicht mehr einstellbar.
- **Anime Skip** gehört zu Integrationen, für beide Geräte.
- Die Trakt-**Anmeldung** bleibt in der App. Services stellt nur die Trakt-Optionen ein.
- **Tivios TMDB-Schlüssel ist im Backend eintragbar.** Die Variable in der Unraid-Vorlage ist nicht mehr nötig.

## Ziele

### Teil A – festes Tivio-Addon

1. **Datenbank (neue Migration):** `sync_push_addons` behandelt die verwaltete Zeile so:
   - `enabled` bleibt immer `true`;
   - `sort_order` ist immer `0`, alle anderen Zeilen des Profils stehen ab `1`. Keine negativen Werte, weil unklar ist, ob die Apps sie annehmen. *(Entscheidung beim Ausarbeiten.)*
   Was die App für diese Zeile schickt, wird ignoriert. Kommen andere Zeilen mit `sort_order 0` oder doppelten Werten, werden sie in ihrer Reihenfolge ab `1` durchnummeriert. Zusätzlich legt die Migration bestehende verwaltete Zeilen auf diesen Stand und nummeriert die übrigen um. `addon_rows.rs` legt neue Zeilen gleich so an und schiebt vorhandene nach hinten.
   - **Doppel-Erkennung:** `sync_push_addons` vergleicht heute einen Hash der eingehenden Liste mit dem gespeicherten, um gleiche Wiederholungen zu überspringen. Die eingehenden Werte müssen *vor* dem Hash genauso normalisiert werden, sonst schreibt jeder App-Abgleich eine Audit-Zeile.
   - Ein Trigger oder eine Prüfung, die auch direkte Tabellenzugriffe abfängt, ist dem Bauenden überlassen. Mindestens der Weg über `sync_push_addons` muss es erzwingen.
2. **Addon-Seite (`/manage/addons`):** Die verwaltete Zeile wird wieder gelistet, immer als erste. Sie bekommt:
   - den Namen „Tivio“, eine Markierung wie „Standard“ mit Schloss und eine kurze Erklärung („Liefert die Streams aus deinen Quellen. Kann nicht entfernt oder verschoben werden.“);
   - keine Knöpfe zum Bearbeiten, Löschen, Ein/Aus oder Verschieben.
   - **Ihre URL wird nie angezeigt**, nicht in Formularen und nicht in Logs, denn sie enthält den Profilschlüssel. Das gilt weiter.
   - Die Nachbarzeilen können nicht über sie hinweg nach oben verschoben werden: Die zweite Zeile hat keinen „nach oben“-Knopf, bzw. er bleibt wirkungslos.
   - Zähler und „Alle löschen“ zählen sie nicht mit. Der Badge im Menü bleibt wie heute.
3. Profile ohne zugewiesene Quelle haben weiterhin keine Tivio-Zeile. Die Seite zeigt dann nichts Zusätzliches. Ein Profil, das die Addons von Profil 1 nutzt (`uses_primary_addons`, Liste nur lesbar), zeigt die feste Tivio-Zeile von Profil 1 oben, denn genau die sieht die App. *(Entscheidung beim Ausarbeiten.)*
4. **Hinweis für die Apps:** Verschiebt jemand die Zeile in der App, setzt der Server sie beim nächsten Abgleich zurück. Die App kann das lokal kurz anders anzeigen. Das ist hinnehmbar und wird nicht weiter verfolgt.

### Teil B – Services

1. **Menü:** neuer Punkt **Services** im Profilbereich der Seitenleiste, bei den TV- und Mobil-Einstellungen. Darunter zwei Seiten bzw. Abschnitte, **Integrationen** und **Tracking**, im Aufbau wie die bestehenden Einstellungsseiten (Kategorien, Schalter, Auswahlkacheln, ohne JavaScript nutzbar).
2. **Gemeinsame Zuordnung:** eine neue Beschreibung (Datei oder Abschnitt im Einstellungs-Schema) für jede Services-Einstellung. Sie enthält:
   - Bezeichnung und Hilfetext (de/en), Art (bool, choice, int, secret …), Auswahlwerte;
   - den Pfad im TV-Stand und den Pfad im Handy-Stand. Einer davon darf fehlen, dann bekommt die Einstellung den Hinweis „nur TV“ bzw. „nur Handy“.
   - Bezeichnungen, Hilfetexte und Auswahlwerte werden aus den vorhandenen `tv.json`/`mobile.json` übernommen, wo es sie gibt.
3. **Inhalt Integrationen:**
   - **TMDB:** Anreicherung an/aus, Sprache, Schlüssel, die elf `tmdb_use_*`-Schalter, die beide Geräte haben.
     - Nur TV: „Auf der modernen Startseite“, „Weiterschauen anreichern“. Nur Handy: `tmdb_use_season_posters`.
     - Der **Schlüssel** gilt für beide Geräte und für Tivio selbst (B.8). Er bekommt deshalb keinen „nur Handy“-Hinweis, sondern „gilt für alle Geräte und für Tivio“.
     - **Sprache:** Die Listen unterscheiden sich (TV hat `en-AU`, `en-CA`, `en-GB`, kein `none`; das Handy hat `none`). Angeboten wird die Vereinigung. Ein Wert, den ein Gerät nicht kennt, wird dort durch den nächstliegenden ersetzt, z. B. `en-GB` → `en` am Handy. Bei `none` bleibt der TV-Wert unverändert, mit Hinweis. Die Einzelheiten regelt der Bauende. *(Entscheidung beim Ausarbeiten.)*
   - **MDBList:** an/aus, Schlüssel, Bewertungsquellen. Die Namen unterscheiden sich: `mdblist_show_*` auf TV, `mdblist_use_*` am Handy, also paarweise zuordnen (je acht).
   - **Anime Skip:** an/aus und Client-ID. TV: `animeskip_settings.*`, Handy: `player_settings.animeskip_*`.
   - **IntroDB-Schlüssel** (`player_settings.introdb_api_key`, nur Handy): wandert ebenfalls nach Integrationen, weil es ein Dienst-Schlüssel ist. Der Schalter „Intro überspringen“ bleibt unter Wiedergabe. *(Entscheidung beim Ausarbeiten.)*
4. **Inhalt Tracking:** alle Trakt-Optionen beider Geräte:
   - Quelle der Bibliothek, Quelle des Fortschritts, Zeitraum „Weiterschauen“, Kommentare, Quelle „Ähnliche Titel“, bevorzugte Anime-ID;
   - Quelle der Bibliothek: TV `TRAKT`/`NUVIO` („Nuvio-Bibliothek“), Handy `TRAKT`/`LOCAL` („Lokal“). Beides meint die eigene, über Tivio synchronisierte Bibliothek und wird als Paar zugeordnet. *(Entscheidung beim Ausarbeiten; vor dem Bau in den App-Quellen bzw. am Verhalten prüfen. Falls es nicht dasselbe ist: zwei Einstellungen „nur TV“/„nur Handy“.)*
   - TV-only: unausgestrahlte nächste Episoden, „Als Nächstes“ ab der weitesten Episode.
   - Achtung: Der Zeitraum ist am Handy eine Auswahl (14 Tage … gesamter Verlauf), auf TV eine Zahl. Die gemeinsame Einstellung zeigt die Auswahl und schreibt in den TV-Stand die passende Zahl (für „gesamter Verlauf“ den Wert, den die TV-App dafür nutzt).
5. **Schlüssel:** API-Schlüssel und Client-IDs liegen wie heute in den Zugangsdaten des Profils (`provider_credentials`), die schon für beide Geräte gelten. Weiter gilt:
   - nur schreiben; die Seite zeigt nur „hinterlegt“;
   - leeres Feld behält den Schlüssel, „Entfernen“ löscht ihn;
   - gespiegelte Schlüssel im Stand werden wie heute in Zugangsdaten überführt.
6. **Speichern:** Die Seite lädt beide Gerätestände des Profils und zeigt den Wert. Steht in TV und Handy Verschiedenes, gilt der des Handy-Stands, mit dem Hinweis „TV weicht ab“.
   - Beim Speichern werden nur geänderte Einstellungen in beide Stände geschrieben, über den vorhandenen abgesicherten Weg (`sync_push_profile_settings_blob_guarded` mit dem jeweiligen `updated_at`).
   - Hat ein Gerät noch gar keinen Stand, wird für dieses Gerät nichts geschrieben, mit Hinweis.
   - Lehnt einer der beiden Schreibvorgänge wegen einer zwischenzeitlichen Änderung ab, zeigt die Seite das und bietet wie heute „Meine Änderungen auf den neuen Stand anwenden“ an. Der andere Stand ist dann schon geschrieben. Das ist hinnehmbar, die Seite sagt klar, welches Gerät noch fehlt.
7. **TV-/Mobil-Einstellungen:** Die Kategorien Integrationen (TV), Integrationen und Trakt (Handy) entfallen dort. Die Anime-Skip-Felder fallen aus „Wiedergabe“ (Handy) heraus. Die Suche auf diesen Seiten findet sie nicht mehr. Stattdessen verweist dort ein kurzer Hinweis „Integrationen und Tracking findest du unter Services“.
8. **Tivios TMDB-Schlüssel:**
   - Tivio verwendet für Bilder, Titel und Inhalt in Fortschritt, Bibliothek und Gesehen sowie für IMDb→TMDB im Addon den **TMDB-Schlüssel aus den Zugangsdaten des betroffenen Profils**.
   - Fehlt er dort, nimmt Tivio den von **Profil 1 des Kontos, dem das Profil gehört**, sonst die Variable `TMDB_API_KEY`, falls gesetzt. Auch bei Quellen, die Root mit anderen Konten teilt, zählt das schauende Konto, nicht der Besitzer der Quelle. *(Entscheidung beim Ausarbeiten.)*
   - Tivio liest den Schlüssel direkt aus `public.provider_credentials` (Anbieter `tmdb`). Im Addon-Weg gibt es kein Benutzer-Token.
   - Die Zwischenspeicher bleiben schlüsselunabhängig, sie hängen nur an der Titel-ID. Ein Fehlschlag wegen eines ungültigen Schlüssels (401) darf nicht als „nicht gefunden“ gespeichert werden.
   - Die Vorlage braucht die Variable nicht mehr. Die Doku nennt sie nur noch als Rückfall für Betreiber, die einen Schlüssel für alle setzen wollen.
   - Ein Schlüssel wird nie geloggt und nie in eine Seite geschrieben.

## Nicht-Ziele

- Keine Trakt-, Simkl-, MAL-Anmeldung im Backend.
- Keine Debrid-Einstellungen im Backend.
- Kein geräteübergreifendes Zusammenlegen anderer Kategorien (Layout, Wiedergabe usw.).
- Keine Einstellung „für alle Profile des Kontos“.
- Keine Änderung an den Nuvio-Apps.

## Anti-Ziele

- Die Addon-URL oder ein Schlüssel taucht irgendwo sichtbar oder im Log auf.
- Eine Services-Änderung überschreibt andere Einstellungen eines Gerätestands. Nur die geänderten Pfade dürfen sich ändern, wie heute.
- Eine Einstellung ist nach dem Umbau an zwei Stellen einstellbar, oder gar nicht mehr (außer Debrid).
- Das Image wird betreiberspezifisch. Es muss für andere Unraid-Nutzer generisch bleiben.

## Wege (betrachtet)

1. **Gemeinsame Zuordnung (gewählt):** jede Einstellung einmal, in beide Stände geschrieben, gerätespezifische mit Hinweis. Echt zentral, braucht eine Zuordnungstabelle und zwei Schreibvorgänge.
2. **Zwei Spalten TV | Handy:** leicht zu bauen, aber nicht zentral. Verworfen.
3. **Handy als Vorlage, TV kopiert:** bricht bei Einstellungen, die nur ein Gerät kennt, und bei unterschiedlichen Namen und Wertarten. Verworfen.

Für Teil A gibt es einen sinnvollen Weg: Der Server erzwingt die Regel, die Seite zeigt sie. Nur die Seite zu ändern reicht nicht, weil die Apps die Reihenfolge sonst weiter verschieben.

## Dem Bauenden überlassen

- Ob Services eine Seite mit zwei Abschnitten ist oder zwei Unterseiten. Das Menü nennt „Services“ und führt zu Integrationen und Tracking.
- Pfade der neuen Seiten (deutsch, wie die übrigen, z. B. `/manage/services/integrationen`, `/manage/services/tracking`).
- Form der Zuordnungsbeschreibung (JSON neben `tv.json`/`mobile.json` oder Rust-Tabelle), solange Texte nicht doppelt gepflegt werden müssen, wo es vermeidbar ist.
- Genaue Gestaltung der festen Addon-Zeile, im vorhandenen Stil der Addon-Liste.

## Ablauf

Wie immer: Review und CI. Teil A zuerst, mit lokaler Vorschau der Addon-Seite. Dann Teil B. Merge nach `main` jeweils nur nach Freigabe des Betreibers.

# Zentrale Integrationen (Root) und Tracking unter Sync-Daten – Entwurf

Stand: 2026-12-04. Teil 1 von 2. Teil 2 (TVDB für Serien) folgt danach mit eigenem Entwurf.

## Warum

Das Backend soll so viel wie möglich für die Apps einrichten, damit eine App in jedem Profil „out of the box“ funktioniert und dort möglichst wenig eingestellt werden muss. Die Integrationen, die Filme und Serien mit Informationen anreichern (TMDB, MDBList, Anime Skip, IntroDB), stellt heute jedes Profil einzeln ein (Menüpunkt *Services → Integrationen*, pro Profil, Schlüssel pro Profil). Der Betreiber will sie **einmal zentral als Root** festlegen, und Tivio verteilt sie an **alle Profile aller Konten**. Wer will, kann in seiner App trotzdem individuell abweichen.

## Vom Betreiber entschieden

- **Weg B „Standards mit eigener Anpassung“:** Root legt Standardwerte fest (Schalter und Schlüssel der Integrationen). Tivio schreibt sie in jedes Profil, **außer** ein Profil hat den betreffenden Wert selbst geändert. Eigene Anpassungen bleiben erhalten, auch wenn Root später neu speichert. Root sieht, welche Profile abweichen, und kann sie zurücksetzen.
  - Verworfen: A (Speichern durch Root überschreibt alles – wischt Anpassungen weg), C (Root erzwingt, App-Änderungen werden zurückgestellt – widerspricht „individuell anpassbar“).
- Gilt für **alle Konten und alle Profile** auf dem Server, auch neu angelegte.
- **Menü:** Der Menüpunkt *Services* verschwindet. Die Integrationen werden eine Seite im Root-Bereich (Verwaltung). **Tracking** (Trakt-Optionen, weiterhin pro Profil) wird ein Menüpunkt unter **Sync-Daten**. Reihenfolge unter Sync-Daten: **Add-ons, Fortschritt, Gesehen, Bibliothek, Sammlungen, Tracking.**
- **TVDB** kommt in Teil 2, getrennt (die Apps kennen TVDB bisher nicht; ob Einbau in den Apps oder Lieferung über das Tivio-Add-on, wird dann recherchiert und entschieden).

## Wie es heute ist (für den Bauenden)

- `services/tivio/src/web/services.rs` + `src/settings_schema/services.json`: Seite `/manage/services` mit Abschnitten *integrationen* und *tracking*. Eine Einstellung hat einen Pfad im TV- und/oder Handy-Einstellungsstand (`tv.json`/`mobile.json`); gespeichert wird per abgesichertem Push in beide Gerätestände des Profils (`profile_settings`, je `updated_at`). Ein Gerät ohne Stand (App nie gestartet) bleibt außen vor.
- Schlüssel (TMDB, MDBList, Anime Skip, IntroDB) liegen pro Profil in `provider_credentials` (`sync_pull_provider_credentials` liest die App). „Für alle Profile übernehmen“ gibt es heute nur innerhalb eines Kontos.
- Tivio selbst nutzt den TMDB-Schlüssel des Profils, sonst Profil 1, sonst `TMDB_API_KEY` (`db.rs` ~2323, `tmdb.rs`, `db/requests.rs` ~456).
- Root ist ein eigenes Verwaltungskonto ohne Profile und Sync-Daten (`layout.rs`: Root sieht nur die Gruppe „Verwaltung“).

## Ziele

### 1. Zentrale Standards (Datenhaltung)

- Neue Server-Tabelle(n) für die **Standards**: je Integrations-Einstellung aus `services.json` (Abschnitt *integrationen*) ein Standardwert, je Schlüssel ein (verschlüsselter) Standardschlüssel. Schlüssel verschlüsselt wie die Radarr/Sonarr-Schlüssel (Sealed, AAD je Anbieter), nie im Klartext in Logs, Formularen oder Antworten.
- **Buchführung pro Profil und Wert:** Was Tivio zuletzt in dieses Profil verteilt hat (Wert bzw. Hash beim Schlüssel). Damit gilt:
  - Gerätestand-Wert == zuletzt verteilt → Profil **folgt dem Standard** → bekommt bei Änderung den neuen Standard.
  - Gerätestand-Wert ≠ zuletzt verteilt → **eigene Anpassung** → bleibt unangetastet.
  - Noch nie verteilt (Profil/Gerät neu) → bekommt den Standard.
- Unterscheidung je Gerät (TV/Handy), weil die Werte in zwei Ständen liegen; ein Wert, den nur ein Gerät kennt, wird nur dort verteilt (Übersetzung wie heute `services::to_platform`).

**Präzisierungen (Entscheidungen beim Ausarbeiten):**

- **Alte Rückschriebe zählen als „folgt“.** Apps schreiben ihren Einstellungsstand ohne `updated_at`-Prüfung zurück (`sync_push_profile_settings_blob`), auch einen veralteten. Deshalb merkt sich die Buchführung **alle bisher an dieses Profil verteilten Werte** (je Einstellung und Gerät), nicht nur den letzten. Steht im Gerätestand irgendein früher verteilter Wert, folgt das Profil dem Standard und bekommt den aktuellen erneut. Erst ein Wert, den Tivio nie verteilt hat, ist eine eigene Anpassung.
- **„Nicht festgelegt“ ist ein eigener Zustand.** Ein Standard gilt nur für Werte, die Root ausdrücklich festlegt. Alle anderen Werte (Grundzustand nach dem Update) sind „nicht festgelegt“: Tivio verteilt sie nicht, die App entscheidet. Die Root-Seite zeigt je Wert „Standard: …“ oder „nicht festgelegt (App entscheidet)“ und kann einen Wert wieder auf „nicht festgelegt“ stellen. Danach verteilt Tivio ihn nicht mehr, setzt aber bereits verteilte Werte auch nicht zurück.
- **Schlüssel löschen.**
  - Löscht Root den zentralen Schlüssel, entfernt Tivio ihn bei allen Profilen, die ihn noch unverändert vom Standard haben.
  - Fehlt einem Profil der Schlüssel (in der App gelöscht, Neuinstallation o. ä.), gilt das **nicht** als eigene Anpassung: Tivio legt den Standardschlüssel wieder hin. Eigene Anpassung ist nur ein *anderer* Schlüssel. Begründung: Ziel „out of the box“. Wer gar keinen Schlüssel will, schaltet die Integration aus.
- **Neue Gerätestände.** Der erste Stand eines Geräts (neues Profil, App neu installiert) zählt als „nie verteilt“, unabhängig davon, welche Grundwerte die jeweilige App mitschickt. Damit hängt nichts an den Grundwerten der einzelnen Apps.
- **Erste Einführung, bestehende Gerätestände.** Ein Wert gilt als „folgt“, wenn er leer ist oder dem Grundwert aus `tv.json`/`mobile.json` entspricht, sonst als eigene Anpassung. Weichen Apps in Einzelfällen davon ab, erscheinen die Profile als abweichend und lassen sich mit „Alle auf Standard zurücksetzen“ einmalig einfangen.

### 2. Verteilen

- **Wann:** (a) wenn Root speichert; (b) wenn ein Gerätestand eines Profils zum ersten Mal entsteht oder ein neues Profil/Konto angelegt wird (die App hat dann ihre Grundwerte geschickt – diese gelten als „noch nie verteilt“ und werden durch den Standard ersetzt); (c) beim Schlüssel: sobald das Profil existiert (Schlüssel brauchen keinen Gerätestand).
- Wie (b) ausgelöst wird (DB-Trigger auf `profile_settings`/`profiles`, Hintergrundaufgabe beim Start + in Abständen, oder Haken im Sync-Pfad), ist dem Bauenden überlassen – Anforderung: ein frisch eingerichtetes Profil hat spätestens nach dem ersten App-Abgleich + kurzer Zeit die Standards, und die App bekommt sie beim nächsten Abgleich.
- Schreiben in fremde Konten geschieht serverseitig (Tivio hat DB-Zugriff), mit denselben Konfliktregeln wie heute (`updated_at`), ohne Gerätestände anderer Einstellungen zu verändern. Ein Konflikt wird später erneut versucht, nicht verworfen.
- Es wird nie ein Wert überschrieben, den das Profil selbst geändert hat (Regel aus 1).

### 3. Root-Seite „Integrationen“ (Verwaltung)

- Neuer Punkt in der Gruppe *Verwaltung*, gleiche Darstellung wie die heutige Integrationen-Seite (Gruppen TMDB, MDBList, Anime Skip, IntroDB; Unterschalter live ein/aus; „nur TV“/„nur Handy“-Hinweise).
- Schlüssel wie heute: nur schreibbar, Anzeige „hinterlegt“, Löschen möglich.
- **Abweichungen:** Je Integration eine Zeile wie „3 Profile weichen ab“ (aufklappbar: Konto · Profil · welche Werte), je Profil „Auf Standard zurücksetzen“ und oben „Alle auf Standard zurücksetzen“ (mit Bestätigung). Zurücksetzen schreibt den Standard und markiert ihn als verteilt.
- **Erste Einführung:** Beim ersten Speichern gibt es noch keine Buchführung. Bestehende Profile mit eigenen Werten gelten dann als „eigene Anpassung“ und werden **nicht** überschrieben; die Seite zeigt sie als abweichend, Root kann sie gezielt oder alle zurücksetzen. *(Entscheidung beim Ausarbeiten: kein stilles Überschreiben bestehender Werte.)* Leere Werte bzw. Werte gleich dem App-Grundwert gelten als „folgt“ und bekommen den Standard. *(Entscheidung beim Ausarbeiten.)*

### 4. Tivios eigener TMDB-Schlüssel

Reihenfolge wird: Schlüssel des Profils → **zentraler Standardschlüssel** → Schlüssel von Profil 1 desselben Kontos → `TMDB_API_KEY`. Die Stufe „Profil 1“ bleibt, damit nach dem Update keine Lücke entsteht, solange Root noch keinen zentralen Schlüssel hinterlegt hat. *(Entscheidung beim Ausarbeiten.)* Hinweise auf der Anfragen-Seite („Profil ohne nutzbaren TMDB-Schlüssel“) entsprechend anpassen.

### 5. Menü und Tracking

- `/manage/services` und der Menüpunkt *Services* entfallen; alte URL leitet für Konten auf `/manage/tracking` um (Lesezeichen).
- Neue Seite **Tracking** (`/manage/tracking`) unter *Sync-Daten* mit dem bisherigen Abschnitt *tracking* (Trakt-Optionen pro Profil, TV + Handy zugleich, wie heute).
- Sync-Daten-Reihenfolge: Add-ons, Fortschritt, Gesehen, Bibliothek, Sammlungen, Tracking.
- Für Konten gibt es keine Integrationen-Seite mehr; individuelle Abweichungen macht man in der App.
- TV-/Mobil-Einstellungen: unverändert (Integrationen sind dort heute schon herausgenommen).

### 6. Doku

docs-site (de + en): Administration (neue Root-Seite, Verhalten „Standard / eigene Anpassung / zurücksetzen“), Konto-Handbuch (Tracking unter Sync-Daten, Integrationen kommen vom Server), README-Absatz; Screenshots, die das Menü zeigen, neu aufnehmen.

## Nicht-Ziele

- Keine Sperre gegen Änderungen in der App (Weg C).
- Keine zentrale Verwaltung von Tracking (Trakt bleibt pro Profil, Anmeldung in der App).
- Keine TVDB-Integration (Teil 2).
- Keine Änderung an den Apps.
- Debrid bleibt draußen.

## Anti-Ziele (wäre ein Fehlschlag, auch wenn es technisch läuft)

- Ein Speichern durch Root überschreibt die eigene Einstellung eines Familienmitglieds.
- Ein Schlüssel taucht im Klartext in HTML, Logs oder Fehlermeldungen auf.
- Ein Gerätestand verliert andere Einstellungen oder ein App-Abgleich gerät in eine Schleife (Tivio schreibt → App schreibt zurück → …).
- Ein neues Profil bleibt ohne Integrationen, bis jemand Root-Speichern drückt.

## Randbedingungen

- Image bleibt generisch (kein Bezug auf diesen Server).
- Bestehende Migrationen nicht ändern; neue Migration(en) ab 27.
- Schreibzugriffe in fremde Konten nur serverseitig durch Tivio, protokolliert wie andere Root-Aktionen (Audit), ohne Schlüsselinhalte.
- Sprache der Oberfläche de + en.

## Dem Bauenden überlassen

- Tabellenschema der Standards und der Buchführung; Auslöser für „neuer Gerätestand“ (siehe 2).
- Ob die Abweichungsliste beim Seitenaufruf berechnet oder gespeichert wird (Größenordnung: wenige Konten, je ≤ 6 Profile).
- Weiterverwendung von `services.rs`-Logik (Formular, Bedingungen, Übersetzung je Gerät) für die Root-Seite statt Neuschreiben.

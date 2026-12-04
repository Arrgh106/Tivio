# Root-Seite „Integrationen“: neue Aufteilung – Entwurf

Stand: 2026-12-04. Kleine UI-Umgestaltung; Idee vom Betreiber anhand einer klickbaren Vorschau freigegeben („Idee gut, sieht noch unsauber aus“).

## Warum

Die Seite `/manage/verwaltung/integrationen` stellt heute alles untereinander dar (Schlüssel, rund 30 Auswahllisten, Abweichungen). Das ist lang und schwer zu überblicken.

## Entschieden

Drei Reiter: **Zugänge**, **Standards für Apps**, **Abweichungen** (mit Zähler-Abzeichen, wenn > 0).

1. **Zugänge:** alle Schlüssel in einer Karte, je Zeile: Logo + Name, Verwendung („für Apps + Tivio“ bei TMDB, „für Apps“, „nur Tivio“ bei TVDB, Hinweis „nur Handy“ bei IntroDB), das Schlüsselfeld im neuen Stil (Punkte + letzte 4 + „hinterlegt“, Ändern/Entfernen; Abo-PIN von TVDB in derselben Zeile darunter), und **Testen** für TVDB (vorhanden) – Testen für TMDB/MDBList ist optional, nur wenn mit wenig Aufwand machbar (sonst weglassen und im Bericht nennen).
2. **Standards für Apps:** je Integration eine zuklappbare Karte (`<details>`), zugeklappt mit Zusammenfassung (z. B. „an · Deutsch · 4 festgelegt“ bzw. „nicht festgelegt“). Werte als **Umschalter mit drei Stellungen „App · An · Aus“** (App = nicht festgelegt) statt Auswahllisten; Auswahlwerte mit mehr Optionen (Sprache) bleiben Auswahlliste mit „App entscheidet“ als erstem Eintrag. Live-Bedingungen (Unterschalter nur sichtbar, wenn Hauptschalter nicht „Aus“) wie bisher.
3. **Abweichungen:** Tabelle Konto · Profil | Integration | weicht ab bei | Zurücksetzen; oben „Alle auf Standard zurücksetzen“; Bestätigungsdialoge wie bisher.
- Eine gemeinsame Speicher-Leiste unten (wie bisher, neuer Stil schon in main); Speichern speichert alle Reiter auf einmal. Der aktive Reiter steht im Hash (`#zugaenge`, `#standards`, `#abweichungen`) und bleibt nach dem Speichern erhalten.
- Ohne JavaScript: alle drei Bereiche untereinander sichtbar (Reiter sind nur Anker), Umschalter sind echte Radiobuttons.

## Verbesserungen gegenüber der Vorschau („unsauber“)

- **Einspaltige Liste** innerhalb jeder Karte (keine zwei Spalten mit Umschaltern in der Mitte); jede Zeile gleich hoch (≈ 48 px), Beschriftung links, Umschalter rechtsbündig, feine Trennlinien wie die übrigen Einstellungsseiten.
- Umschalter im Tivio-Stil: gleiche Höhe wie Knöpfe/Eingaben, ausgewählte Stellung klar (An/Aus kräftig, „App“ dezent, aber eindeutig als gewählt erkennbar), Fokusrahmen sichtbar, Tastatur (Pfeiltasten) bedienbar.
- Auswahlliste gleich hoch wie Umschalter.
- Echte Logos (vorhanden), Aufklapp-Pfeil gut sichtbar, Zwischenüberschriften wie bisher.
- Handy: Reiter horizontal scrollbar, Zeilen umbrechen sauber (Beschriftung oben, Umschalter darunter rechtsbündig unter ~400 px).

## Nicht-Ziele

Keine Änderung an Logik, Speicherung, Abgleich, Rechten, Audit. Keine Änderung an anderen Seiten außer geteilten Helfern, die verhaltensgleich bleiben müssen.

## Randbedingungen

Texte de + en; Image generisch; Schlüssel nie im Klartext; bestehende Tests bleiben grün (Formularfelder-Namen und Server-Verhalten unverändert, also `v:<id>` o. ä. weiter wie bisher – Umschalter liefern dieselben Werte wie die Auswahllisten heute).

# „Wer zuletzt ändert, gewinnt“ – Abgleich Backend ↔ Apps – Entwurf

Stand: 2026-12-05. Vom Betreiber freigegeben („Ok“). Ersetzt Weg B aus `2026-12-04-zentrale-integrationen-design.md`.

## Warum

Der Betreiber will Einstellungen im Backend machen können, die in den Apps landen, sobald sich die App meldet – und umgekehrt sollen Änderungen in der App gelten und im Backend sichtbar sein. Es soll keine Auswahl „Standard gegen eigene Anpassung“ mehr geben: **wer zuletzt ändert – Backend oder App –, dessen Wert gilt** und wird zum anderen gespiegelt. Das gilt überall (zentrale Integrationen von Root und Einstellungen eines Profils).

## Entschieden

### 1. Zentrale Integrationen (Root, `/manage/verwaltung/integrationen`)
- **Root speichert** → Tivio schreibt die festgelegten Werte und Schlüssel **sofort in alle Profile aller Konten**, auch in solche mit abweichendem Wert (Root war zuletzt). Konflikte (App schreibt gleichzeitig) werden in der nächsten Runde erneut versucht – aber nur für *diese* Root-Änderung (siehe unten), nicht dauerhaft.
- **App ändert danach** → ihr Wert gilt; Tivio schreibt ihn **nicht** zurück. Der Abgleich alle 60 s versorgt nur noch **neue Profile und neue Gerätestände** (erstmals gesehen) mit dem aktuellen Stand, und Profile ohne Schlüssel bekommen den zentralen Schlüssel (wie bisher), solange Root einen festgelegt hat. (Offen, Betreiber überlegt: Schlüssel künftig nur zentral, App-Eingabe entfernen – nicht Teil dieses Schritts.)
- **Nicht festgelegt** ist ein Wert, bis Root ihn ändert: die Seite zeigt dann den Standardwert der Apps, Tivio schreibt ihn nie. Erst ein von Root geänderter und gespeicherter Wert wird Standard; einen Standard auf „nicht festgelegt“ zurücknehmen geht auf der Seite nicht (Schalter An/Aus statt „App“/An/Aus).
- **Reiter „Abweichungen“** bleibt als Übersicht „gerade anders eingestellt“ (aktueller Profilwert ≠ zentraler Standard); „Auf Standard zurücksetzen“ (einzeln/alle) ist eine Root-Änderung und überschreibt.
- **Weg-B-Buchführung entfällt**: kein „folgt/eigene Anpassung“, keine 10-Minuten-Kulanz, keine Ledger-Hashes zur Entscheidung. Was bleibt: wissen, welche Root-Änderung (Version/Zeitpunkt) an welchen Gerätestand bereits ausgeliefert wurde, damit (a) eine Root-Änderung bei Konflikt nachgeholt wird, (b) sie danach **nicht erneut** geschrieben wird, und (c) neue Gerätestände erkannt werden. Schema dafür dem Bauenden überlassen (Migration 27/Tabellen dürfen per neuer Migration umgebaut werden; bestehende Migrationen nicht ändern).
- Schlüssel: Root speichert/ändert Schlüssel → in alle Profile; Root entfernt Schlüssel → in allen Profilen entfernen, die noch **diesen** Schlüssel haben (andere Schlüssel = später in der App eingetragen → bleiben).

### 2. Einstellungen eines Profils (TV, Mobil, Tracking)
- Im Backend gilt „zuletzt gewinnt“ bereits (ein Stand je Profil/Gerät).
- **Neu:** Hat die App gespeichert, während die Seite offen war (heute Fehlermeldung „auf einem anderen Gerät geändert“), übernimmt Tivio nur die Werte, die im Formular wirklich geändert wurden, auf den frischen Stand und speichert ohne Fehlermeldung; nicht geänderte Werte behalten den App-Stand. (Die Seiten haben teils schon eine „reapplied“-Logik – erweitern statt neu bauen.)

### 3. Apps (eigene Session, nicht Teil dieses Backend-Schritts)
- Prompt für die App-Session: Beim Start/Anmelden und bei Rückkehr in den Vordergrund Einstellungen und Schlüssel vom Server holen und übernehmen (Server-Stand gewinnt, wenn er neuer ist als der lokale), lokale Änderungen sofort hochladen; zeitbasiert über `updated_at` der Gerätestände.

## Nicht-Ziele
App-Änderungen; Entfernen der App-Schlüsselfelder; Änderungen an Anfragen/Quellen.

## Anti-Ziele
- Eine App-Änderung wird vom Backend im Hintergrund zurückgedreht (außer durch eine *neuere* Root-Änderung).
- Eine Root-Änderung erreicht ein Profil nie (z. B. wegen eines Konflikts).
- Gerätestände verlieren andere Einstellungen.
- Schlüssel im Klartext in HTML/Logs/Audit.

## Dem Bauenden überlassen
Datenmodell für „ausgelieferte Root-Version je Gerätestand“, Umbau/Abbau der Weg-B-Teile (decide.rs/ledger), Migrationsweg für die bestehenden Daten, Doku-Anpassung (de+en).

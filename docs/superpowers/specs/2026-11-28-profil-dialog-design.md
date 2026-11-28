# Profil-Dialog wie im Original – kurzer Entwurf und Plan

Stand: 2026-11-28. Kleine Änderung: Tivio holt nach, was der Profil-Dialog des Original-Nuvio-Dashboards kann. Das ist eine Lücke aus der Angleichung vom 2026-11-28 morgens.

## Warum

Der Nutzer kann in Tivio keinen Avatar für Profile wählen. Der Vergleich mit dem Original-Dashboard (lokal gestartet, Dialog „Edit profile“) zeigt vier fehlende Teile. Vorgabe des Nutzers von 2026-11-27 war: „Erstmal alles von Nuvio einplanen.“

## Ziele

1. **Avatar**
   - Drei Wege:
     - „Initialen verwenden“ (Fallback-Farbe);
     - eine Figur aus dem Avatar-Katalog (`public.avatar_catalog` / `public.get_avatar_catalog()`), gruppiert nach `category` (im Original: Animation, Anime, Gaming, Linear, Movie, Tv), als Bildergitter;
     - eigene Bild-URL (`avatar_url`).
   - Die Bilder liegen im öffentlichen Storage-Bucket `avatars` (Pfad aus `storage_path`, URL-Schema wie `seed_avatar_assets` im Launcher: `<storage>/object/public/avatars/<datei>`).
   - Gespeichert werden `avatar_id` bzw. `avatar_url` am Profil, genau mit der Semantik der bestehenden Sync-Funktionen (Baseline: URL schlägt ID; ID wird geleert, wenn eine URL gesetzt ist).
2. **Vorschau**
   - Kopf des Dialogs zeigt das Profil, wie es in den Apps erscheint: Avatar oder Initialen auf der Farbe, Name.
   - Auch die Profilkarten und Profil-Chips überall in Tivio zeigen das gewählte Avatarbild statt nur Initialen.
3. **Gemeinsame Einrichtung**
   - Für Profile 2–6 zwei Schalter: „Add-ons des Hauptprofils verwenden“ (`uses_primary_addons`) und „Plugins des Hauptprofils verwenden“ (`uses_primary_plugins`).
   - Die Synchronisation der von Tivio verwalteten Add-on-Zeile muss beim Umschalten stimmen (Ruling R19 der Vorgänger-Spec: `uses_primary_addons` bei Profilen 2–6).
4. **PIN setzen**
   - Der Kontoinhaber kann für seine Profile eine PIN setzen, ändern und entfernen, über dieselben RPCs wie das Original: `set_profile_pin`, `clear_profile_pin`, `clear_profile_pin_with_account_password`, aufgerufen als angemeldeter Nutzer über Kong (Ruling R28).
   - Der Super-Admin behält bei fremden Konten das bisherige „PIN zurücksetzen“. Er kann dort keine PIN setzen, weil die RPCs `auth.uid()` nutzen.

## Nicht-Ziele

- Neue Avatar-Bilder.
- Hochladen eigener Bilder (das Original kann nur URL).
- „Membership backgrounds“ (laut Migration 10 auf Self-Host nicht vorhanden).

## Festlegungen (korrigierbar)

- **Schreibweg Kontoinhaber, eigene Profile:** über die RPC, die das Original-Dashboard nutzt (siehe `database/migrations/00000000000010_dashboard_profile_patch.sql`), als angemeldeter Nutzer.
- **Schreibweg Super-Admin, fremde Konten:** wie bisher direkt über die DB-Funktionen mit `&Actor`-Prüfung. Dabei gilt dieselbe Semantik für Avatar-ID und -URL.
- **Eigene Avatar-URL:**
  - nur `https://`, Länge begrenzt;
  - wird von Tivio nicht abgerufen (kein SSRF-Weg), nur im Browser und in den Apps angezeigt;
  - die Content-Security-Policy der Seiten muss Bilder von dort erlauben oder die Vorschau zeigt Initialen. Der Umsetzer prüft die CSP und wählt eine sichere Lösung (z. B. `img-src https:`).
- **Gestaltung:** wie im bestehenden Designsystem, der Dialog orientiert sich am Original (Vorschau oben, Profildetails, Avatar-Gitter, gemeinsame Einrichtung). Texte DE/EN, Begriffe Konto/Profil.

## Plan (eine Aufgabe)

**Task 1: Profil-Dialog nachziehen** — `services/tivio/src/web/profiles.rs`, `templates/profiles.html` (+ Chips/Karten-Partials, `layout`/Übersicht wo Avatare erscheinen), `src/db.rs` (Profil-Lesen/Schreiben für Admin), `src/sync_api.rs` (RPC-Aufrufe), `src/i18n/*`, ggf. CSP in der Middleware, Tests `tests/web_profiles.rs`.

1. **Tests zuerst:**
   - Avatar per Katalog-ID speichern und anzeigen (Bild-URL im HTML);
   - eigene URL (https erzwungen, `http`/`javascript:` abgelehnt);
   - zurück zu Initialen leert beide Felder;
   - `uses_primary_addons`/`plugins` umschalten, verwaltete Add-on-Zeile korrekt;
   - PIN setzen/ändern/entfernen als Inhaber (Kong-Mock, RPC-Namen und Parameter wie im Original);
   - Admin auf fremdem Konto: Avatar und Schalter ja, PIN setzen nein (nur Zurücksetzen);
   - CSRF auf allen POSTs;
   - kein fremdes Konto sichtbar.
2. **Umsetzen.**
3. **Sichtprüfung:**
   - lokale Vorschau mit den Mocks aus `scripts/screenshots/`, Screenshots hell und dunkel bei 1440 und 390;
   - die Screenshots unter `.github/assets/screenshots/` neu aufnehmen, falls Profile darauf zu sehen sind (Seed um Avatare ergänzen).
4. **Abschluss:** `cargo test` (alles), clippy, fmt. Commit.

Danach: Prüfung, CI-Branch, `main`, Ausrollen nach Ankündigung.

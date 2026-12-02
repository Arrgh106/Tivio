# Geräte-Markierung und „Einstellungen kopieren“ – Entwurf (kurz)

Stand 2026-12-02. Gehört zur Runde „Übersichtlichkeit“ (Punkte 5 und 6). Vom User per Skizze im Chat freigegeben („ok, arbeite erstmal die punkte 1-6 ab“).

## Teil 6 – Geräte-Seite: eigener Browser und tvOS-App

**Warum:** Auf der Geräte-Seite fehlt die Markierung „Dieses Gerät · Jetzt in Benutzung“ wie bei Nuvio, und die tvOS-App taucht nicht auf. Ursache: Die Liste (`list_my_sessions`) zeigt nur Anmeldungen mit Gerätedaten in `public.user_session_devices`, und `register_current_device` nimmt nur die Namen „Nuvio Web/Mobile/TV/Desktop“ an. Das Tivio-Backend meldet seine eigene Browser-Anmeldung nie an; die tvOS-App auch nicht.

**Was:**
- Migration 23: `register_current_device` und `list_my_sessions` lassen zusätzlich „Tivio Web“ und „Tivio TV“ zu (sonst unverändert, Rechte wie bisher).
- Backend: Nach erfolgreichem Login meldet Tivio die neue Anmeldung per `register_current_session` an: Name „Tivio Web“, Version = Tivio-Version, Gerät = Browser (Chrome, Edge, Firefox, Safari, …), System = Betriebssystem (Windows, macOS, iOS, iPadOS, Android, Linux), beides aus dem User-Agent mit einfacher eigener Erkennung (unbekannt → leer). Schlägt das fehl, bleibt der Login gültig (nur Log-Warnung). Anmeldungen von vor dem Update: Die Geräte-Seite meldet die eigene Anmeldung nach, wenn sie nicht in der Liste steht, und lädt die Liste danach neu.
- Ergebnis: eigene Anmeldung oben, grün markiert „Dieses Gerät“, rechts „Jetzt in Benutzung“ (Vorlage gibt es schon).
- tvOS-App (Repo NuvioTVOSxIPTV, eigener Zweig ab Standardzweig, nicht im laufenden Arbeitszweig des Users): nach Anmeldung und beim App-Start mit gültiger Sitzung `register_current_session` mit „Tivio TV“, App-Version, „tvOS <Version>“, Gerätename (z. B. „Wohnzimmer“). Fehler werden ignoriert (ältere Backends lehnen den Namen ab). Bauprüfung über die vorhandene macOS-CI.

**Nicht:** Anzeige, was gerade abgespielt wird (eigene, spätere Idee). Kein automatisches Aufräumen alter Anmeldungen.

## Teil 5 – „Einstellungen kopieren“ auf der Profilseite

**Warum:** Nuvio bietet es; einmal sauber eingestelltes Profil (z. B. Hauptprofil) auf weitere Profile übertragen, statt alles neu zu klicken.

**Was:**
- Profilseite: Knopf „Einstellungen kopieren“ an jedem Profil (nur wenn das Konto mehr als ein Profil hat). Er öffnet einen Dialog „Einstellungen nach <Ziel> kopieren“:
  - Quelle: Auswahl unter den anderen Profilen (vorausgewählt: Hauptprofil, sonst das erste andere) → Ziel (fest).
  - Häkchen: „TV-Einstellungen“ (an), „Handy-Einstellungen“ (an), „Schlüssel (TMDB, MDBList, AnimeSkip, IntroDB)“ (aus) mit Unterhäkchen „Vorhandene Schlüssel in <Ziel> überschreiben“ (aus, nur aktiv wenn Schlüssel gewählt).
  - Hinweisbox: Gewählte Einstellungen in <Ziel> werden ersetzt. Startseite, Verlauf, Bibliothek, Sammlungen, Add-ons, Quellen, Profildaten und PIN bleiben unverändert. Trakt und andere Anmeldungen werden nicht kopiert.
  - Knöpfe: „Abbrechen“, „Auswahl kopieren“.
- TV/Handy: Snapshot der Quelle (`sync_pull_profile_settings_blob`, Plattform tv/mobile) wird beim Ziel als ganzer Snapshot geschrieben. Darin gespiegelte Schlüssel werden entfernt, außer Schlüssel sind gewählt (dann gilt die Schlüssel-Regel). Hat die Quelle für ein Gerät keinen Snapshot, wird dieses Gerät übersprungen und das in der Meldung genannt.
- Schlüssel: Zugangsdaten-Zeilen der genannten Anbieter (Debrid nicht, Trakt/OAuth nicht) von der Quelle zum Ziel. Ohne „überschreiben“ nur dort, wo das Ziel keinen hat. Schlüssel, die nur das Ziel hat, bleiben immer.
- Danach Erfolgsmeldung mit dem, was kopiert wurde; bei Teilfehlern konkrete Nennung (wie auf Services). Abgelaufene Sitzung → Login.
- Nichts gewählt → Feldfehler, nichts passiert. Quelle = Ziel → abgelehnt.

**Nicht:** Desktop (gibt es bei Tivio nicht), Debrid (entfernt), Add-ons/Quellen/Sammlungen/Verlauf.

## Ansätze (kurz)
- Gewählt: alles serverseitig im Tivio-Backend mit den vorhandenen Sync-RPCs (wie die Services-Seite). Nuvio macht es im Browser; Tivio hat dafür keine Client-Logik und die RPCs reichen.
- Verworfen: eigene SQL-Funktion zum Kopieren – mehr Migration, gleicher Effekt, schwerer zu testen gegen die Snapshot-Regeln (gespiegelte Schlüssel).

# Root-Konto – Entwurf

Stand: 2026-11-30.

## Warum

Heute ist der Super-Admin ein ganz normales Konto mit Profilen, das über `TIVIO_BOOTSTRAP_ADMIN_EMAIL` zusätzlich Admin-Rechte bekommt (beim Betreiber: `eckmeck10`). Der Betreiber möchte Verwaltung und Nutzung trennen:

- **Genau ein Root-Konto** (Super-Admin) als reines Verwaltungskonto: keine Profile, nicht zum Schauen, keine Anmeldung in den Nuvio-Apps.
- **Alle anderen Konten sind reine Nutzerkonten** mit eigenen Profilen (bis zu 6), angelegt vom Root.
- Root wird **beim ersten Aufruf der Weboberfläche** nach dem Erstellen des Containers angelegt – egal ob Unraid oder ein anderer Docker-Host.

## Vom Betreiber entschieden

- Ein einziges Root-Konto; alle anderen sind Nutzerkonten.
- Erste Einrichtung über einen **Einrichtungscode**, den der Container ins Log schreibt (Schutz davor, dass jemand Fremdes bei einer schon öffentlichen Adresse zuvorkommt).
- **Ansatz A:** Root ist ein **Tivio-eigenes Konto**, kein GoTrue-Nutzer. Anmeldung mit Benutzername und Passwort auf derselben Anmeldeseite; Passwort-Reset über einen Befehl im Container. Dadurch kann Root sich technisch nicht in den Apps anmelden.

- **Quellen:** Root legt die Quellen des Servers an (z. B. „Jellyfin Zuhause“), pflegt deren Zugänge und weist sie Konten bzw. Profilen zu. **Zusätzlich** können Nutzerkonten wie heute eigene Quellen für ihr eigenes Konto und ihre eigenen Profile anlegen (Individualisierung), weiterhin mit Einreichen beim Root.
- Root lässt sich nicht löschen, nur sein Passwort zurücksetzen.
- Der Umbau ist eine Einbahnstraße (Testumgebung, niemand sonst nutzt Tivio).
- Seiten, die Root nicht braucht (Profile, Sync-Seiten …), werden in der Root-Oberfläche **gar nicht angezeigt** – keine Umleitung, kein Menüeintrag. Direkt aufgerufen antworten sie für Root mit „nicht gefunden“.
  - **Ausnahme Einstieg (angenommen nach Task 3):** `/manage` ist der Einstieg der Weboberfläche (auch `/` leitet dorthin). Für Root leitet `/manage` mit 303 auf die Verwaltungsübersicht `/manage/verwaltung` weiter, statt 404 zu antworten; sonst bekäme Root beim Aufruf der Domain „nicht gefunden“. Alle anderen Nutzerseiten bleiben für Root 404.

## Ziele

1. **Einrichtung:**
   - Solange kein Root existiert, erzeugt der Container einen zufälligen Einrichtungscode, schreibt ihn ins Container-Log (deutlich erkennbar) und zeigt ihn auch über `docker exec tivio tivio setup-code`.
   - Jeder Aufruf der Weboberfläche führt dann auf eine Einrichtungsseite: Einrichtungscode, Benutzername (Vorschlag `root`), Passwort + Wiederholung.
   - Nach erfolgreicher Einrichtung ist der Code ungültig; ab dann gibt es die Seite nicht mehr.
2. **Root-Anmeldung:**
   - Auf der normalen Anmeldeseite: gibt jemand den Root-Benutzernamen statt einer E-Mail ein, prüft Tivio gegen das Root-Konto, sonst wie heute gegen GoTrue.
   - Root-Sitzungen sind eigene Tivio-Sitzungen (HttpOnly/Secure-Cookie, CSRF wie heute), mit Anmeldebremse gegen Durchprobieren.
3. **Root-Oberfläche:**
   - Kein Profilmenü, keine Sync-Seiten (Fortschritt, Bibliothek …), keine eigenen Quellen-Zugänge zum Schauen.
   - Obere Leiste: „tivio“, Mond, Knopf „Root“ mit Menü (Verwaltung, GitHub, Abmelden).
   - Startseite nach der Anmeldung (und Ziel von `/manage`) ist die Verwaltung: Konten (anlegen, sperren, löschen, Profil-PIN zurücksetzen), Einreichungen, Alle Quellen (inkl. Zugänge/Vergaben), Protokoll – alles, was der Super-Admin heute darf. Private Sync-Daten der Nutzer bleiben wie heute außen vor.
4. **Nutzerkonten:** Haben keinerlei Verwaltungsrechte mehr. Der Menüpunkt „Verwaltung“ entfällt für sie; alle Admin-Routen prüfen serverseitig, dass eine Root-Sitzung vorliegt.
5. **Passwort-Reset für Root:** `docker exec tivio tivio root-password` (fragt neues Passwort ab oder erzeugt eines und zeigt es einmal an); meldet alle Root-Sitzungen ab.
6. **Bestehende Installationen (auch der Server des Betreibers):**
   - Beim ersten Start der neuen Version gibt es noch kein Root → Einrichtungsmodus mit Code im Log.
   - Admin-Rechte bisheriger Nutzerkonten entfallen (das Admin-Kennzeichen wird nicht mehr ausgewertet und per Migration entfernt); Konten, Profile, Quellen, Zugänge, Vergaben und Einreichungen bleiben unverändert.
   - `TIVIO_BOOTSTRAP_ADMIN_EMAIL` entfällt (aus Einstellungsliste, Vorlage, Doku).
7. **Backup/Restore:** Das Root-Konto (Benutzername, Passwort-Hash) liegt in der Datenbank und reist mit dem Backup. Der Einrichtungscode ist nicht Teil des Backups.
8. **Doku EN/DE**, Unraid-Vorlage und README beschreiben die Einrichtung (Code im Log finden) und den Passwort-Reset.

9. **Quellen-Besitz und Netzwerk:**
   - Root kann Quellen besitzen. Root-Quellen gelten sofort als angenommen und dürfen Adressen im Heimnetz ansprechen (wie heute Admin-Quellen); Nutzer-Quellen wie bisher nur mit `TIVIO_ALLOW_PRIVATE_SOURCES`.
   - **Keine Übernahme beim Umbau (Betreiber-Entscheidung):** Quellen bisheriger Admin-Konten bleiben ganz normale Quellen ihres Kontos und unterliegen danach den Nutzer-Regeln. Der Betreiber legt „Jellyfin Zuhause“ nach dem Umbau sauber neu als Root-Quelle an. Kein Migrationscode für Quellen-Besitz.
   - Alle heutigen Regeln „Besitzer ist Admin“ werden zu „Besitzer ist Root“.

## Festlegungen nach der Builder-Prüfung (meine Entscheidungen, korrigierbar)

- **Root im Datenmodell:** eigener Akteur-Typ (`Actor::Root` bzw. gleichwertig), keine GoTrue-Identität. Wo heute eine Nutzer-ID als Besitzer/Akteur steht (Quellen, Protokoll, Vergaben), wird Root über eine feste Kennung oder eigene Spalte abgebildet; Fremdschlüssel auf `auth.users` werden dafür angepasst. Details dem Umsetzer.
- **Root-Sitzungen:** serverseitig in einer Tabelle in `tivio_private` (ermöglicht Abmelden aller Root-Sitzungen beim Passwort-Reset), eigenes HttpOnly/Secure-Cookie, CSRF wie heute; Root- und Nutzer-Sitzung schließen sich im selben Browser aus.
- **Root-Benutzername:** ohne `@`, damit die Anmeldeseite eindeutig zwischen Root und E-Mail unterscheidet. Gleiche Antwortzeit und Meldung für unbekannten Namen und falsches Passwort; Anmeldebremse.
- **Einrichtungscode:** als Datei im Container-Zustand unter `/config` (nicht Teil des Backups, das nur Datenbank und Dateien enthält), bei jedem Start ohne Root neu erzeugt; `tivio setup-code` liest ihn; falsche Codes werden gebremst; „nur ein Root“ ist in der Datenbank erzwungen.
- **„Letzter Admin“-Schutz** entfällt; Root ist nicht in der Kontenliste und weder sperr- noch löschbar.
- **Kontenverwaltung über GoTrue** läuft (wie heute) mit dem Service-Schlüssel; wo heute die Identität des handelnden Admins genutzt wird, tritt Root an deren Stelle.

## Nicht-Ziele

- Mehrere Root-Konten oder Rollen dazwischen.
- Zwei-Faktor-Anmeldung für Root (später möglich).
- Root als Nutzer in den Apps.
- Root-Zugriff auf private Sync-Daten der Nutzer.

## Anti-Ziele

- Jemand ohne Zugriff auf den Container (Log/`docker exec`) kann Root werden.
- Root kann sich irgendwo mit Profilen oder Sync verbinden.
- Ein Nutzerkonto behält über einen vergessenen Pfad Verwaltungsrechte.
- Root-Passwort oder Einrichtungscode erscheinen in Backups (Code), in der Vorlage oder außerhalb des einen vorgesehenen Log-Eintrags.

## Ansätze

- **A – Root als Tivio-eigenes Konto (gewählt):** sauber getrennt, Apps kennen Root nicht; Tivio verwaltet Passwort-Hash, Sitzung und Reset selbst.
- **B – Root als GoTrue-Konto mit Sperren:** Apps könnten sich anmelden (und ggf. selbst Profile anlegen); viele Sperrstellen nötig. Verworfen.
- **Erste Einrichtung:** Einrichtungscode (gewählt) gegenüber „wer zuerst kommt“ (unsicher bei öffentlicher Adresse) und Zugangsdaten in der Vorlage (Passwort in der Container-Konfiguration). 

## Dem Umsetzer überlassen

- Datenbank-Schema für Root (eigene Tabelle in `tivio_private`), Passwort-Hash-Verfahren (Argon2id o. ä.), Länge/Regeln des Passworts, Format und Lebensdauer des Einrichtungscodes (z. B. bis zur Einrichtung gültig, bei jedem Start neu).
- Wie die Anmeldeseite zwischen Root-Benutzername und E-Mail unterscheidet.
- Wie die bestehenden Admin-Funktionen von „Konto mit Admin-Kennzeichen“ auf „Root-Sitzung“ umgestellt werden (`Actor`/`authz`).
- Wie Root-Aktionen im Protokoll erscheinen.

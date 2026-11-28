# Konten, Quellen und Verteilung – Entwurf

Stand: 2026-11-28. Baut auf `2026-11-27-haushaltsquellen-design.md` (Tivio-Dienst) und `2026-11-28-tivio-rebrand-design.md` (Umbenennung, klarer Schnitt) auf und ersetzt deren Angebotsmodell.

## Warum

Tivio wird als Open-Source-Projekt angeboten. Jeder soll es selbst betreiben können: für die eigene Familie, einen Freundeskreis oder als privater Anbieter für andere. „Haushalt“ ist dafür zu eng, im Wortlaut wie im Modell. Der Betreiber (Super-Admin) soll alle Konten zentral verwalten und als Einziger entscheiden, welche Quellen bei wem ankommen. Konten sollen sich gegenseitig nie sehen.

## Bild des Nutzers (seine Worte, zusammengefasst)

- Es gibt einen Super-Admin, den Verwalter des selbst gehosteten Servers.
- Er lädt Leute ein. Sie registrieren sich mit E-Mail und legen in ihrem Konto bis zu 6 Profile an.
- Konto und Profile verwaltet der Kontoinhaber selbst, „in gewissem Maße“. Der Super-Admin kann alles zentral verwalten, manches nur er.
- Ein Konto kann Quellen anbieten, aber nicht anderen Konten, sondern dem Super-Admin. Der entscheidet die „übergeordnete Quellenzuordnung“.
- Gruppen über den Konten braucht es nicht. Eigene Verwalter für Gruppen gibt es nicht, alles verwaltet der Selbsthoster.
- Zugänge pro Konto ordnet der Super-Admin zu (Weg 2, kein gemeinsamer Gruppen-Zugang).
- Zugänge liefert, wer einreicht, als Vorrat (Variante a, kein Admin-Schlüssel des Freundes).
- Profile werden gezielt angehakt, nichts ist vorausgewählt. Der Grund ist der Kinderschutz: Inhalte eines anderen Servers dürfen nicht automatisch in Kinderprofilen landen.

## Ziele

1. **Einheitliches Quellenmodell (Ansatz B):** Quelle → Zugänge → Vergabe → Profile. Eigene Nutzung und verteilte Nutzung laufen über denselben Weg.
2. **Einreichen statt Anbieten:** Ein Konto reicht eine Quelle samt Zugangsvorrat beim Super-Admin ein. Er nimmt sie an oder lehnt sie ab und verteilt die Zugänge an Konten.
3. **Volle zentrale Verwaltung:** Der Super-Admin kann bei jedem Konto Profile, Quellen, Zugänge, Vergaben und Profilzuweisungen verwalten. Die Sync-Daten der Nuvio-Apps (Fortschritt, Bibliothek, Einstellungen) bleiben privat, siehe Nicht-Ziele.
4. **Kein Konto sieht ein anderes:** Keine Kontenliste, keine Namen fremder Konten, keine Information darüber, wer eine eingereichte Quelle bekommen hat.
5. **Neuer Wortlaut:** „Haushalt“ verschwindet überall (Oberfläche DE/EN, Add-on-Texte, README, Website, Screenshots-Seed). Tivio beschreibt sich allgemein, z. B. EN „Self-hosted backend for the Nuvio apps – for your family, your friends, or anyone you share your media with.“ Begriffe: Betreiber/Super-Admin (EN „admin“), Konto (account), Profil (profile), Quelle (source), Zugang (access), Einreichen (submit), Vergabe (grant).

## Nicht-Ziele

- **Gruppen** über Konten und Verwalter pro Gruppe.
- **Automatisches Anlegen von Jellyfin-Benutzern** über den Admin-Schlüssel des Einreichers (Weg 3, vielleicht später).
- **Fremde Sync-Daten:** Einsicht oder Bearbeitung durch den Super-Admin bleibt ausgeschlossen (Ruling R28 der Vorgänger-Spec: nur als angemeldeter Nutzer über dieselben RPCs).
- **Einzel-Container und Verschlankung:** eigener nächster Schritt danach.
- **Änderungen an der tvOS-App.**

## Anti-Ziele

- **Profilzuweisung ohne ausdrückliche Wahl:** Eine Quelle landet in einem Profil, ohne dass der Kontoinhaber oder der Super-Admin dieses Profil ausdrücklich gewählt hat.
- **Sichtbare Fremdkonten:** Ein Konto erfährt Existenz, Name oder E-Mail eines anderen Kontos.
- **Zugänge über Kontogrenzen:** Ein Profil erhält einen Zugang, der nicht seinem Konto vergeben wurde. Ein Zugang eines eingereichten Servers verlässt Tivio, außer als Stream-URL an genau die zugewiesenen Profile.
- **Admin-Schlüssel des Einreichers:** Er ist für die Verteilung nötig. Variante a verlangt ihn ausdrücklich nicht.

## Ansätze

- **A – Anbauen:** Bestehendes Modell (eigene Quellen mit Zugang pro Profil) plus zweiter Pfad für eingereichte Quellen. Kleinster Umbau, aber zwei Wege mit doppelter Logik in Oberfläche, Add-on und Rechten.
- **B – Ein gemeinsames Modell (gewählt):** Jede Quelle hat einen Zugangsvorrat, Zugänge werden an Konten vergeben, Profile werden gezielt angehakt. Eigene Nutzung ist der Sonderfall „Inhaber vergibt an sich selbst“. Mehr Umbau jetzt, danach ein einziger Pfad für Sicherheit und Add-on.
- **C – Gruppen mit Gruppenfreigabe:** vom Nutzer verworfen, nicht nötig.

## Modell

1. **Quelle**
   - Gehört einem Konto (Inhaber). Typ Jellyfin, Plex oder Xtream.
   - Name, öffentliche Adresse, optional interne Adresse. Interne/LAN-Adressen sind wie bisher nur bei Quellen von Admins erlaubt, sofern nicht `TIVIO_ALLOW_PRIVATE_SOURCES` per Override gesetzt ist.
   - Optional bleibt der Admin-Schlüssel, nur zum Auflisten der Jellyfin-Benutzer bei eigenen Quellen.
   - Status: **privat** (nur Inhaber), **eingereicht** (wartet auf den Super-Admin), **angenommen** (Super-Admin darf verteilen), **abgelehnt**. Quellen eines Super-Admins sind automatisch „angenommen“.
2. **Zugang**
   - Ein Eintrag im Vorrat einer Quelle mit Bezeichnung (z. B. „gast2“).
   - Inhalt verschlüsselt (AES-GCM wie heute):
     - **Jellyfin:** Token, gewonnen aus Benutzername und Passwort beim Anlegen. Das Passwort wird nicht gespeichert.
     - **Plex:** Token, mit derselben Owner-Token-Warnung wie heute.
     - **Xtream:** Benutzername und Passwort.
   - Zugänge legt der Inhaber an. Der Super-Admin darf es bei jeder Quelle auch.
3. **Vergabe**
   - Ein Zugang gehört höchstens einem Konto.
   - Bei privaten Quellen vergibt der Inhaber an sich selbst.
   - Bei angenommenen Quellen vergibt der Super-Admin an beliebige Konten, auch an den Inhaber.
   - Ein Konto kann mehrere Zugänge derselben Quelle haben, z. B. „Niklas“ und „Claudia“ für zwei Profile.
4. **Profilzuweisung**
   - Pro Profil und Quelle höchstens ein Zugang, und zwar einer, der diesem Konto vergeben ist.
   - Anhaken dürfen der Kontoinhaber (eigenes Konto) und der Super-Admin (jedes Konto). Vorausgewählt ist nichts.
   - Das Add-on des Profils liefert Streams nur über diese Zuweisungen.
5. **Entzug**
   - Super-Admin nimmt eine Vergabe zurück: Die Zuweisungen dieses Zugangs in den Profilen des Kontos verschwinden.
   - Inhaber zieht eine Einreichung zurück oder löscht die Quelle: Alles daran hängt weg, auch bei anderen Konten.
   - Ein Zugang wird gelöscht: Seine Vergaben und Zuweisungen verschwinden.
   - Alle Änderungen landen im Protokoll und wirken sofort auf das verwaltete Add-on (wie heute: Add-on-Zeile wird mit den Zuweisungen synchron gehalten).
6. **Sichtbarkeit für ein Konto**
   - Sichtbar sind die eigenen Quellen (mit Status), die eigenen Zugänge und deren Vergabe-Status („an dich vergeben“ / „vom Admin verteilt“, ohne Empfänger) sowie Quellen, die ihm vergeben wurden. Bei diesen sieht es Name und Typ, nicht Adresse, Inhaber oder Zugangsdaten. Das entspricht dem heutigen Empfänger-Blick bei Angeboten.
   - Der Inhaber einer eingereichten Quelle sieht nur, wie viele Zugänge vergeben sind, nicht an wen.

## Auswirkungen auf Bestehendes

- **Wegfall:** Angebote von Konto zu Konto (`source_offers`, Seite „Angebote“, Navigations-Badge, Kontenliste beim Anbieten, maskierte E-Mails R35) entfallen. An ihre Stelle treten „Einreichen“ beim Konto und eine Seite „Einreichungen“ beim Super-Admin.
- **Umbau:**
  - `profile_sources.credential_enc` (Zugang pro Profil) geht in das neue Zugangsmodell über.
  - Die Admin-Seiten (Konten, Alle Quellen, Protokoll) werden um die zentrale Verwaltung je Konto erweitert: Quellen, Zugänge, Vergaben, Profilzuweisungen. Damit ist Ruling R48 der Vorgänger-Spec erledigt.
- **Daten auf dem eigenen Server** (1 Konto, 1 Jellyfin-Quelle, noch ohne Zuweisungen) werden per neuer Migration übernommen. Vorhandene Profil-Zugänge werden zu Zugängen mit Vergabe an das eigene Konto. Kein erneutes Aufsetzen.
- **Doku:**
  - README (EN/DE), Website-Seiten (Quellen, Angebote → Einreichen und Verteilen, Verwaltung, What is Tivio, Startseite) und Screenshots (Seed und Aufnahme neu) werden angepasst.
  - Der Wortlaut wird über alle Texte vereinheitlicht.

## Vom Nutzer entschieden

- Kein Gruppenmodell.
- Der Super-Admin verwaltet alles zentral.
- Einreichen statt Anbieten.
- Zugänge pro Konto (Weg 2).
- Zugangsvorrat vom Einreicher (Variante a).
- Profile gezielt anhaken, nichts vorausgewählt.
- Ansatz B.

## Meine Festlegungen (korrigierbar)

- **Begriffe** wie unter Ziel 5; „Super-Admin“ in der deutschen Oberfläche.
- **Eigene Quellen** bleiben ohne Zustimmung des Super-Admins für die eigenen Profile nutzbar (Status „privat“), wie heute.
- **Ablehnen:** Der Einreicher sieht „abgelehnt“ und kann die Quelle privat weiter nutzen oder löschen.
- **Super-Admin-Quellen** brauchen kein Einreichen.
- **Profile bearbeiten:** Ein Kontoinhaber darf seine Profile weiter selbst anlegen, umbenennen und löschen. Der Super-Admin darf das bei jedem Konto.
- **Datenübernahme** per neuer Migration statt Neuaufsetzen, weil auf dem Server bereits ein Konto mit Quelle existiert.

## Dem Umsetzer überlassen

- Tabellen- und Spaltennamen, Aufteilung der Seiten und Formulare im bestehenden Designsystem.
- Wie die Vergabe-Oberfläche des Super-Admins gestaltet ist (Liste der Zugänge mit Konto-Auswahl), solange die Anti-Ziele gelten und nichts vorausgewählt ist.
- Ob Zugänge beim Anlegen sofort geprüft werden (Jellyfin-Token holen, Xtream-Login testen). Empfohlen: ja, mit verständlicher Fehlermeldung.

## Klärungen nach der Builder-Prüfung

**Aus dem Gespräch bereits beantwortet:**
- **Ein Zugang für mehrere Profile desselben Kontos ist erlaubt.** Der Super-Admin vergibt „gast2“ an ein Konto, und dort werden die Profile angehakt, die ihn nutzen. Pro Profil und Quelle gilt weiter höchstens ein Zugang. Wer getrennte Jellyfin-Benutzer pro Profil will, vergibt mehrere Zugänge an dasselbe Konto.

**Meine Festlegungen (korrigierbar):**
1. **Statusübergänge:**
   - privat → eingereicht (Inhaber)
   - eingereicht → angenommen oder abgelehnt (Super-Admin)
   - eingereicht oder angenommen → privat (Inhaber zieht zurück)
   - angenommen → abgelehnt (Super-Admin entzieht)
   - abgelehnt → eingereicht (Inhaber reicht erneut ein)

   Die eigenen Vergaben und Profilzuweisungen des Inhabers bleiben in **jedem** Status unberührt. Er kann seine Quelle immer selbst nutzen. Beim Wechsel nach „privat“ oder „abgelehnt“ fallen alle Vergaben an **andere** Konten samt deren Profilzuweisungen weg.
2. **Übernahme der Altdaten:**
   - Eine neue Migration `00000000000014_…` baut das Modell um und löscht `source_offers` und `profile_sources.credential_enc` im selben Schritt. Das folgt dem klaren Schnitt; auf dem Server liegen nur 1 Konto und 1 Jellyfin-Quelle ohne Profile und Zuweisungen.
   - Allgemeine Regel:
     - Jede vorhandene Profil-Zuweisung mit eigenem Zugang wird zu einem Zugang mit Vergabe an den Inhaber.
     - Bei Xtream wird der quellenweite Login (`secret_enc`) zum ersten Zugang „Standard“ mit Vergabe an den Inhaber.
     - Bei Jellyfin bleibt `secret_enc` der optionale Admin-Schlüssel der Quelle und ist kein Zugang.
     - Zuweisungen ohne Zugang entfallen.
   - Vorher wird ein Backup gezogen.
3. **Sicherheit:**
   - Für Quellen von Nicht-Admins gelten unverändert: nur öffentliche Adressen und SSRF-Schutz, auch nach Annahme.
   - Der Super-Admin kann Name und Adressen jeder Quelle ändern.
   - Zugangsdaten sieht niemand im Klartext; sie sind nur überschreibbar, wie heute.
   - Zugänge anlegen darf der Super-Admin bei eigenen und angenommenen Quellen.
   - An fremde Konten vergeben geht nur bei angenommenen Quellen.
4. **Sichtbarkeit:**
   - Der Inhaber sieht pro Zugang: frei, an dich vergeben oder verteilt, ohne Empfänger.
   - Empfänger sehen weggefallene Quellen einfach nicht mehr; es gibt keinen Hinweis, nur einen Protokolleintrag.
   - Der Super-Admin bekommt in der Navigation eine Zahl offener Einreichungen. Der Inhaber sieht den Status auf seiner Quellenseite, ohne gesonderte Benachrichtigung.
5. **Zugänge:**
   - Die Bezeichnung ist pro Quelle eindeutig.
   - Der Inhaber darf seine Zugänge jederzeit löschen, auch vergebene; es ist sein Server. Vergaben und Zuweisungen daran fallen weg.
   - Der Super-Admin darf Zugänge an eingereichten Quellen nicht löschen, nur Vergaben zurücknehmen.
6. **Add-on:** Die Synchronisation der verwalteten Add-on-Zeile läuft bei jeder Vergabe, Rücknahme und Zuweisung, auch wenn der Super-Admin für ein fremdes Konto handelt. `managed_by` und die Logik aus Migration 13 bleiben.

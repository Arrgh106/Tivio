# Konten, Quellen und Verteilung – Implementierungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Das Quellenmodell wird auf Quelle → Zugänge → Vergabe → Profile umgestellt, mit Einreichen beim Super-Admin statt Angeboten zwischen Konten, voller zentraler Verwaltung und allgemeinem Wortlaut ohne „Haushalt“.

**Architecture:** Migration 14 ersetzt `source_offers` und `profile_sources.credential_enc` durch Quellen-Status, Zugangsvorrat mit höchstens einem Konto je Zugang, und Profilzuweisungen, die auf einen Zugang zeigen. `db.rs` bekommt dafür Funktionen mit `&Actor`-Rechteprüfung. Add-on, Seiten des Kontoinhabers und Admin-Seiten nutzen nur noch diesen Weg.

**Tech Stack:** Rust (axum 0.8, sqlx 0.8, askama 0.14, htmx), Postgres 17 (Supabase), Tailwind v4 (committetes `app.css`), Astro Starlight für die Doku.

**Spec:** `docs/superpowers/specs/2026-11-28-quellen-verteilung-design.md`. Die Abschnitte „Modell“ und „Klärungen nach der Builder-Prüfung“ sind bindend.

## Global Constraints

- **Statusübergänge** (Spec, Klärung 1):
  - privat → eingereicht (Inhaber)
  - eingereicht → angenommen | abgelehnt (Super-Admin)
  - eingereicht | angenommen → privat (Inhaber)
  - angenommen → abgelehnt (Super-Admin)
  - abgelehnt → eingereicht (Inhaber)
  - Quellen eines Super-Admins sind immer „angenommen“.
  - Vergaben und Zuweisungen des Inhabers an sich selbst bleiben in jedem Status. Beim Wechsel nach privat oder abgelehnt fallen alle Vergaben an andere Konten samt Zuweisungen weg.
- **Zugang:**
  - Bezeichnung eindeutig pro Quelle.
  - Gehört höchstens einem Konto.
  - Darf mehrere Profile desselben Kontos versorgen. Pro (Profil, Quelle) höchstens ein Zugang, und nur einer, der diesem Konto vergeben ist.
  - Inhalt verschlüsselt wie bisher (AES-256-GCM mit AAD): Jellyfin-Token (Passwort nie gespeichert), Plex-Token (Owner-Warnung wie heute), Xtream Benutzer und Passwort.
- **Rechte:**
  - Vergaben an fremde Konten nur bei angenommenen Quellen und nur durch den Super-Admin.
  - Der Inhaber vergibt nur an sich selbst.
  - Der Super-Admin legt Zugänge bei eigenen und angenommenen Quellen an.
  - Zugänge löschen darf nur der Inhaber (bei eingereichten Quellen nicht der Super-Admin).
  - Der Super-Admin ändert Name und Adressen jeder Quelle.
  - Zugangsdaten werden nie im Klartext angezeigt, sie sind nur überschreibbar.
  - Jede Rechteprüfung steckt in der `db.rs`-Funktion selbst (Ruling R16 der Vorgänger-Spec), nicht nur im Handler.
- **Sichtbarkeit:**
  - Kein Konto sieht Existenz, Name oder E-Mail eines anderen Kontos.
  - Der Inhaber sieht pro Zugang „frei“, „an dich vergeben“ oder „verteilt“, ohne Empfänger.
  - Empfänger sehen Name und Typ einer vergebenen Quelle, nie Adresse, Inhaber oder Zugang.
  - Weggefallenes verschwindet still, mit Protokolleintrag.
- **Profile:** Profilzuweisung nur ausdrücklich, nie vorausgewählt. Das gilt für den Kontoinhaber (eigene Profile) und den Super-Admin (jedes Konto).
- **Netzwerk:** SSRF und Adressregeln wie heute. Interne/LAN-Adressen nur bei Admin-Quellen; nicht-Admin-Quellen auch nach Annahme nur über den abgesicherten Client.
- **Add-on:** Die verwaltete Add-on-Zeile wird bei jeder Vergabe, Rücknahme, Statusänderung und Zuweisung in derselben Transaktion synchronisiert (Ruling R18), auch wenn der Super-Admin für fremde Konten handelt. `managed_by` und Migration 13 bleiben.
- **Sync-Daten:** Nuvio-Sync-Daten bleiben nur über RPCs als angemeldeter Nutzer erreichbar (R28). Der Super-Admin sieht keine fremden Sync-Daten.
- **Wortlaut:** Kein „Haushalt“/„household“ mehr (außer in `docs/superpowers/**`). Begriffe: Konto, Profil, Quelle, Zugang, Einreichen, Vergabe, Super-Admin (EN: account, profile, source, access, submit, grant, admin).
- **Tests:**
  - `cd services/tivio && TEST_DATABASE_URL=postgres://tivio_app:test@127.0.0.1:55432/postgres cargo test` muss am Ende jeder Task grün sein.
  - Außerdem `cargo clippy --all-targets -- -D warnings` und `cargo fmt --check`.
  - Neue Migrationen brauchen eine frische Test-DB: `scripts/test-db.sh down && up`.
- **Commits:**
  - `git -c user.name=Arrgh106 -c user.email=eckhardt.n@mailbox.org commit`, mit diesen Trailern:
    ```
    Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
    Claude-Session: https://claude.ai/code/session_012APdKeEKzRnFSa4Dvk85jC
    ```
  - LF-Zeilenenden. Kein Push, außer durch den Controller in Task 7.

## Review Focus

1. **Wiedereinreichen und Rücknahme:** Ein Inhaber zieht eine angenommene Quelle zurück und reicht sie erneut ein. Danach dürfen keine alten Vergaben an andere Konten wieder aufleben.
2. **Doppelter Zugang:** Der Super-Admin vergibt einen Zugang an Konto B, der schon an Konto C vergeben ist. Das muss abgelehnt werden, nicht stillschweigend umgehängt.
3. **Fremder Zugang:** Ein Profil von Konto B wird über eine manipulierte Formularanfrage (IDOR) mit einem Zugang verbunden, der Konto C gehört. Die DB-Funktion muss das ablehnen.
4. **Löschen eines vergebenen Zugangs:** Der Inhaber löscht ihn. Die Profilzuweisungen bei Konto B verschwinden, und B's verwaltete Add-on-Zeile wird aktualisiert (entfernt, wenn keine Zuweisung mehr bleibt).
5. **Fremde Konten bleiben unsichtbar:** Für einen Nicht-Admin erscheint auf keiner Seite ein fremdes Konto, auch nicht in Fehlermeldungen. Das ist per Test auf den gerenderten Seiten zu prüfen.

---

### Task 1: Migration 14 und Datenmodell in `db.rs`

**Files:**
- Create: `database/migrations/00000000000014_source_access.sql`
- Modify: `services/tivio/src/db.rs`; `tests/assert-tivio-schema.sh` (wenn er Tabellen und Spalten prüft); `services/tivio/scripts/test-db.sh` (nur wenn er Migrationen explizit auflistet)
- Test: `services/tivio/tests/sources_db.rs` (umschreiben)

**Interfaces – Produces** (Namen verbindlich, Signaturen sinngemäß; jede nimmt `&Actor` und prüft selbst):
- Typ `SourceStatus { Private, Submitted, Accepted, Rejected }`. Die Statusfunktionen `submit_source`, `withdraw_source`, `accept_source`, `reject_source`, alle mit `(db, actor, source_id)`.
- Zugänge: `create_access(db, actor, source_id, label, AccessCredential)`, `update_access_credential`, `delete_access`, `list_accesses(db, actor, source_id) -> Vec<AccessView>`. `AccessView` hat das Feld `state: AccessState { Free, Mine, GrantedToYou, Distributed }`, aus Sicht des Betrachters.
- Vergabe: `grant_access(db, actor, access_id, to_user)`, `revoke_grant(db, actor, access_id)`.
- Profile: `assign_profile(db, actor, profile: ProfileRef, access_id)` ersetzt `assign`. `unassign_profile(db, actor, profile, source_id)` ersetzt `unassign`.
- Lesen: `assignments_for_profile` bleibt der einzige Weg zu Klartext-Zugängen (für das Add-on, R17).
- Lesen: `sources_for_account(db, actor, user)` (eigene + vergebene Quellen). `submitted_sources(db, actor)` (nur Admin).
- Entfernt: alles zu Angeboten (`offer_*`, `decide_offer*`, `revoke_offer*`, `sent_offers`, `received_offers`, `offer_targets`, `open_offer_count`, `OfferState`, `mask_email` und `account_label`, soweit nur dafür genutzt).

**Steps:**
- [ ] **Step 1:** Schema-Tests in `tests/sources_db.rs` schreiben, mindestens:
  - die erlaubten Übergänge und Ablehnung aller anderen;
  - Admin-Quelle startet „angenommen“;
  - Vergabe an fremdes Konto nur bei angenommener Quelle und nur durch Admin;
  - Doppelvergabe wird abgelehnt (Review Focus 2);
  - Zuweisung mit fremdem Zugang wird abgelehnt (Focus 3);
  - Rücknahme und Wiedereinreichen ohne alte Vergaben (Focus 1);
  - Inhaber-Eigenvergaben überleben „abgelehnt“ und „privat“;
  - Löschen eines vergebenen Zugangs entfernt Zuweisungen und aktualisiert die Add-on-Zeile (Focus 4, über die bestehende `addon_rows`-Prüfung);
  - eindeutige Bezeichnung pro Quelle;
  - Admin darf Zugang an eingereichter Quelle nicht löschen.
- [ ] **Step 2:** Tests laufen lassen → FAIL.
- [ ] **Step 3:** Migration 14 schreiben:
  - `source_status`-Enum und Spalte, Zugangstabelle, Zuweisungen auf `access_id`.
  - Integrität der Regel „Zugang gehört dem Konto der Zuweisung“ per Constraint oder Trigger.
  - Datenübernahme laut Spec-Klärung 2. Drop von `source_offers`, `offer_state` und `profile_sources.credential_enc`.
  - RLS und Grants wie bei den bestehenden Tivio-Tabellen (`tivio_app` BYPASSRLS, Schema `tivio`).
  - Eintrag in `tivio_migrations`.
- [ ] **Step 4:** Die `db.rs`-Funktionen umsetzen und `sync_profile_addon` in jeder Schreibtransaktion aufrufen.
- [ ] **Step 5:** Frische Test-DB, `cargo test` (nur sources_db und addon_rows müssen hier grün sein; andere Dateien, die alte Funktionen nutzen, dürfen vorübergehend nicht kompilieren – das ist mit `#[cfg]`/Stub zu vermeiden). Alternativ alle Aufrufer minimal auf die neuen Funktionen umstellen, sodass `cargo test` komplett grün ist. Bevorzugt: komplett grün.
- [ ] **Step 6:** Commit.

### Task 2: Add-on auf das neue Modell

**Files:** `services/tivio/src/addon.rs` (und `providers/*`, falls Credential-Typen sich ändern). Test: `services/tivio/tests/addon.rs`.

- [ ] **Step 1: Tests.**
  - Streams kommen nur über Zuweisungen mit Zugang.
  - Eine eingereichte, noch nicht angenommene Quelle liefert dem Inhaber weiter Streams, anderen Konten nicht.
  - Nach `reject_source` liefern Profile anderer Konten keine Streams mehr.
  - Zwei Profile mit demselben Zugang funktionieren beide.
- [ ] **Step 2:** Umsetzen und dabei `Credential::SourceWide` entfernen. Die Xtream-Logins sind jetzt Zugänge.
- [ ] **Step 3:** `cargo test` komplett grün. Commit.

### Task 3: Seiten des Kontoinhabers

**Files:**
- `services/tivio/src/web/sources.rs` und die Templates `sources.html`, `source_new.html`, `source_edit.html`;
- `web/offers.rs` und `templates/offers.html` entfernen, ebenso die Routen und die Navigation „Angebote“ samt Badge in `layout.rs`;
- `web/profiles.rs` und `overview`, falls sie Angebote zeigen.

Test: `tests/web_sources.rs`, `tests/web_offers.rs` (löschen oder in `web_sources.rs` überführen).

**Steps:**
- [ ] **Step 1: Tests.** Die Quellenseite zeigt:
  - eigene Quellen mit Status;
  - pro Zugang den Zustand (frei / an dich vergeben / verteilt), ohne Empfänger;
  - vergebene Quellen mit Name und Typ, ohne Adresse und Inhaber.

  Die Formulare:
  - Zugang anlegen: Jellyfin mit Benutzer und Passwort → Token holen; bei Fehler eine verständliche Meldung ohne Geheimnis.
  - Zugang löschen, an mich vergeben, einreichen und zurückziehen.
  - Profile anhaken, nichts vorausgewählt.

  Danach zwei Abschnitte:
  - Review Focus 5: Gerenderte Seiten enthalten keine fremde E-Mail und keinen fremden Kontonamen.
  - Jeder POST behält CSRF- und Origin-Prüfung wie bisher.
- [ ] **Step 2:** Umsetzen.
  - Gestaltung im bestehenden Designsystem: Pill, Seitenleiste, Karten; neue Tailwind-Klassen → `app.css` neu bauen.
  - Screenshots hell und dunkel bei 1440 und 390 lokal prüfen (Vorschau mit `scripts/screenshots/`-Mocks).
- [ ] **Step 3:** `cargo test` grün, Commit.

### Task 4: Super-Admin – Einreichungen und zentrale Verwaltung

**Files:** `services/tivio/src/web/admin.rs` und die Templates `admin_*.html`; neue Seite „Einreichungen“; `layout.rs` (Zahl offener Einreichungen, nur für Admins); `nav_count.rs`, falls passend. Test: `tests/web_admin.rs`.

**Steps:**
- [ ] **Step 1: Tests.**
  - **Einreichungen:** Die Seite listet eingereichte Quellen mit Inhaber, Typ und Zahl der Zugänge, mit „Annehmen“ und „Ablehnen“. Die Zahl in der Navigation stimmt.
  - **Pro Konto:**
    - „Profile verwalten“ gibt es schon. Neu kommt „Quellen dieses Kontos“: Quellen anlegen, ändern und löschen wie der Inhaber, Zugänge anlegen.
    - **Vergabe:** Liste der Zugänge angenommener Quellen mit Auswahl des Zielkontos; Zurücknehmen.
    - **Profilzuweisung** für jedes Konto, nichts vorausgewählt.
  - **„Alle Quellen“** zeigt Status und Zahl der Vergaben.
  - **Verbote:** Ein Nicht-Admin bekommt auf allen Admin-Routen 403 oder 404. Der Admin kann Zugänge eingereichter Quellen nicht löschen.
  - **Protokoll:** Jede Aktion steht darin.
- [ ] **Step 2:** Umsetzen, mit Gestaltung und Screenshots wie in Task 3.
- [ ] **Step 3:** `cargo test` grün, Commit.

### Task 5: Wortlaut im Dienst

**Files:** `services/tivio/src/i18n/de.rs`, `en.rs`, `addon.rs` (Manifest-Beschreibung), `gotrue.rs` (Texte), Templates mit festen Texten.

- [ ] **Step 1:** Mit `git grep -n -i "haushalt\|household" services/` alle Stellen finden und mit den Begriffen aus den Global Constraints ersetzen. Die Texte für neue Begriffe aus Task 3 und 4 auf Einheitlichkeit prüfen (DE und EN).
- [ ] **Step 2:** Tests, die Texte prüfen, sinnvoll anpassen, ohne sie abzuschwächen. `cargo test` grün, Commit.

### Task 6: README, Doku-Website und Screenshots

**Files:**
- `README.md`, `README.de.md`;
- `docs-site/src/content/docs/**` (EN und DE): what-is-tivio, index, guides/sources, guides/offers (→ guides/sharing oder submit-and-grant; Sidebar und Querverweise anpassen), guides/administration, guides/accounts-and-profiles;
- `scripts/screenshots/seed-demo.sql` und `capture.mjs`;
- `.github/assets/screenshots/*`.

- [ ] **Step 1:** Die Texte auf das neue Modell und den neuen Wortlaut umschreiben. Einzeiler wie in der Spec, Ziel 5.
- [ ] **Step 2:** Den Seed an Migration 14 anpassen: Quellen mit Zugängen, eine eingereichte Quelle von „Ben“ (eigenes Konto), Vergaben an Konten. Dann die Screenshots neu aufnehmen: Übersicht, Quellen, Quelle mit Zugängen, Einreichungen, Admin.
- [ ] **Step 3:** `cd docs-site && npm run build` (Links-Validator) grün. Prüfen, dass `git grep -n -i "haushalt\|household" -- ':!docs/superpowers'` leer ist. Commit.

### Task 7: Ausrollen (Controller)

- [ ] **Step 1:** Push auf einen CI-Branch, Validate grün, dann `main`. Publish-Image und Docs grün.
- [ ] **Step 2:** Auf dem Server, unmittelbar vorher angekündigt: `./tivio backup`, `git pull`, `docker build -t tivio:local services/tivio`, `./tivio up`. Migration 14 übernimmt Konto und Jellyfin-Quelle.
- [ ] **Step 3:** Prüfen:
  - Anmeldung;
  - die Quelle ist „angenommen“ (Admin-Quelle);
  - Zugang anlegen mit dem Jellyfin-Benutzer des Nutzers;
  - an sich selbst vergeben, Profil anhaken;
  - in der App erscheint ein Stream.

  Den App-Teil macht der Nutzer.

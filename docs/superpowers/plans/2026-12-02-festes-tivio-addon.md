# Festes Tivio-Addon – Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Die verwaltete Tivio-Addon-Zeile steht serverseitig immer an erster Stelle und ist immer eingeschaltet. Die Addon-Seite im Backend zeigt sie fest oben, ohne Bearbeiten, Löschen oder Verschieben.

**Architecture:** Eine neue Migration 21 legt die SQL-Funktion `tivio.order_profile_addons(uuid, integer)` an. Sie setzt die verwaltete Zeile eines Profils auf `enabled = true, sort_order = 0` und nummeriert die übrigen ab 1. `public.sync_push_addons` normalisiert die eingehende Liste genauso, *bevor* der Hash für die Doppel-Erkennung gebildet wird. Bestehende Daten werden einmal geordnet. `addon_rows.rs` ruft die Funktion nach jedem Anlegen der Zeile auf. Die Addon-Seite (`sync_list.rs`) zeigt die Zeile als feste Karte über der Liste und pusht sie immer zuerst.

**Tech Stack:** PostgreSQL 17 (plpgsql), Rust (axum, sqlx, askama), wiremock-Tests, Shell-Schema-Assertions.

**Spec:** `docs/superpowers/specs/2026-12-02-services-und-festes-addon-design.md`, Teil A

## Global Constraints

- Die URL der verwalteten Zeile enthält den Profilschlüssel. Sie wird **nie** in HTML, Formulare oder Logs geschrieben.
- `sort_order` der verwalteten Zeile ist immer `0`, die übrigen Zeilen des Profils stehen ab `1`. **Keine negativen Werte.**
- `enabled` der verwalteten Zeile ist immer `true`.
- Was eine App für die verwaltete Zeile schickt (`enabled`, `sort_order`, `name`), wird ignoriert.
- Die Doppel-Erkennung (Hash-Vergleich) arbeitet auf der normalisierten Liste. Ein wiederholter identischer App-Push schreibt keine Audit-Zeile.
- Zähler („N Add-ons installiert“), Menü-Badge, Übersichtskachel und „Alle löschen“ zählen die verwaltete Zeile weiterhin **nicht** mit.
- Texte der festen Karte:
  - de: Markierung „Standard“, Erklärung „Liefert die Streams aus deinen Quellen. Kann nicht entfernt oder verschoben werden.“
  - en: „Default“, „Delivers the streams from your sources. Cannot be removed or moved.“
- Migrationen sind additiv und idempotent (`CREATE OR REPLACE`, `ON CONFLICT DO NOTHING` beim Eintrag in `tivio_migrations.schema_migrations`), wie in `00000000000020_home_network.sql`.
- Commit-Nachrichten auf Deutsch im Stil `fix(tivio): …` bzw. `feat(tivio): …`.

## Review Focus

1. **App schickt die Tivio-Zeile an Position 1 und ausgeschaltet, zweimal hintereinander.** Gespeichert sind Tivio `0/true` und die anderen ab 1. Der zweite Push schreibt keine Audit-Zeile. → Test in Task 1.
2. **App-Push ohne die Tivio-Zeile**, etwa weil die App sie lokal entfernt hat. Die Zeile bleibt `0/true`, die übrigen stehen ab 1, es gibt keine Lücke und keine doppelte 0. → Test in Task 1.
3. **Profil mit doppelten oder lückenhaften `sort_order`-Werten in der Bestandsdatenbank** (z. B. Nuvio-Katalog 0, Tivio 1, OpenSubtitles 2, wie beim Betreiber). Nach der Migration gilt Tivio 0, Katalog 1, OpenSubtitles 2. → Test in Task 1.
4. **Profil, das die Addons von Profil 1 nutzt** (nur lesbar). Die feste Karte von Profil 1 erscheint oben, ohne Knöpfe und ohne URL. → Test in Task 3.
5. **Profil ohne eigene Addons, nur mit der Tivio-Zeile.** Die feste Karte erscheint, darunter der Leer-Zustand „Noch keine Add-ons installiert.“ Der Zähler zeigt „0 Add-ons installiert“, „Alle löschen“ fehlt. → Test in Task 3.

---

### Task 1: Migration 21 – Reihenfolge und Ein-Zustand serverseitig erzwingen

**Files:**
- Create: `database/migrations/00000000000021_fixed_tivio_addon.sql`
- Modify: `tests/assert-tivio-schema.sh` (Abschnitt 7 anpassen, neuen Abschnitt anhängen)

**Interfaces:**
- Produces: `tivio.order_profile_addons(p_user_id uuid, p_profile_id integer) RETURNS void`, `SECURITY DEFINER`, `search_path` wie die übrigen Tivio-Funktionen. Sie tut nichts, wenn das Profil keine Zeile mit `managed_by IS NOT NULL` hat. Sonst setzt sie die verwaltete Zeile auf `enabled = true, sort_order = 0` und nummeriert alle anderen Zeilen des Profils nach `(sort_order, created_at, id)` lückenlos ab `1`. Sie ändert nur Zeilen, deren Werte sich wirklich ändern. `EXECUTE` nur für die Rolle des Tivio-Dienstes, wie bei den übrigen `tivio.*`-Funktionen; nicht für `anon`/`authenticated`.
- Produces: eine neue Fassung von `public.sync_push_addons(jsonb, integer)` mit unveränderter Signatur und unveränderten Rechten.

- [ ] **Step 1: Write the failing assertions** in `tests/assert-tivio-schema.sh`.
  - Abschnitt 7, zweiter Push (`enabled:false, sort_order:9` für die verwaltete URL): Erwartet wird jetzt `enabled = true AND sort_order = 0 AND name = 'Managed'`.
  - Neuer Abschnitt 8 „Tivio-Addon fest an erster Stelle (Migration 21)“, als Konto `…c2`, in einer Transaktion mit `ROLLBACK`:
    - Bestand: verwaltet `https://m/manifest.json` (`sort_order 1`), `https://cat/manifest.json` (`0`), `https://subs/manifest.json` (`2`).
    - `SELECT tivio.order_profile_addons(user, 2)` als Admin, dann prüfen: m `0/true`, cat `1`, subs `2`.
    - Als `authenticated` pushen: `[{cat,0},{m,enabled:false,sort_order:1},{subs,2}]`. Erwartet: m `0/true`, cat `1`, subs `2`.
    - Denselben Push wiederholen. Die Zahl der Zeilen in `public.sync_push_audit_logs` für dieses Konto steigt beim zweiten Mal **nicht**.
    - Push ohne m: `[{subs,0},{cat,0}]`. Erwartet: m `0/true`, subs `1`, cat `2`. Bei gleichem `sort_order` gilt die Reihenfolge im Array.
  - Am Ende `ok "Tivio-Addon fest an erster Stelle"`.

- [ ] **Step 2: Run to verify it fails**

  Run (Git Bash, Docker läuft): `cd services/tivio && bash scripts/test-db.sh up && cd ../.. && bash tests/assert-tivio-schema.sh`
  Expected: FAIL in Abschnitt 7, weil `enabled`/`sort_order` noch der App folgen.

- [ ] **Step 3: Write the migration** `00000000000021_fixed_tivio_addon.sql` (`BEGIN; … COMMIT;`, Kopfkommentar auf Englisch wie Migration 20).
  - `tivio.order_profile_addons` wie unter Interfaces.
  - `public.sync_push_addons`: Kopie aus Migration 13 mit diesen Änderungen.
    - Beim Aufbereiten der eingehenden Liste wird jede Zeile, deren `md5(url)` zu einer verwalteten Zeile dieses Profils gehört, auf `enabled = true, sort_order = 0` gesetzt.
    - Alle anderen Zeilen bekommen `row_number() OVER (ORDER BY sort_order, ordinality)`, also `1..n`, sofern das Profil eine verwaltete Zeile hat. Ohne verwaltete Zeile bleibt alles wie bisher.
    - Hash, Upsert und Delete arbeiten mit diesen Werten.
    - Nach dem Delete wird `tivio.order_profile_addons(v_user_id, p_profile_id)` aufgerufen. Das deckt den Push ohne die verwaltete URL ab.
  - Bestandsdaten: `SELECT tivio.order_profile_addons(user_id, profile_id) FROM (SELECT DISTINCT user_id, profile_id FROM public.addons WHERE managed_by IS NOT NULL) s;`
  - Eintrag `'00000000000021'` in `tivio_migrations.schema_migrations`.

- [ ] **Step 4: Run to verify it passes**

  Run: `cd services/tivio && bash scripts/test-db.sh down; bash scripts/test-db.sh up && cd ../.. && bash tests/assert-tivio-schema.sh`
  Expected: alle `ok`-Zeilen, darunter „Tivio-Addon fest an erster Stelle“.

- [ ] **Step 5: Commit**

  ```bash
  git add database/migrations/00000000000021_fixed_tivio_addon.sql tests/assert-tivio-schema.sh
  git commit -m "feat(db): Tivio-Addon steht immer an erster Stelle und bleibt eingeschaltet"
  ```

### Task 2: `addon_rows.rs` ordnet nach dem Anlegen

**Files:**
- Modify: `services/tivio/src/addon_rows.rs` (`sync_profile_addon_in`, `write_row`)
- Test: `services/tivio/tests/addon_rows.rs`

**Interfaces:**
- Consumes: `tivio.order_profile_addons(uuid, integer)` aus Task 1.
- Produces: unverändert `sync_profile_addon_in(conn, public_url, p) -> Result<Option<String>, Error>`.

- [ ] **Step 1: Write the failing test** `managed_row_goes_first_and_others_shift`.
  - Profil 2 hat zwei unverwaltete Zeilen, `A` mit `sort_order 0` und `B` mit `1`.
  - Dann wird eine Quelle zugewiesen (`assign`).
  - Erwartet nach `all_rows`, sortiert nach `sort_order`: `[("Tivio", 0, Some("tivio")), ("A", 1, None), ("B", 2, None)]`, Tivio mit `enabled = true`.
  - Den bestehenden Test, der den Kopiervorgang von Profil 1 prüft (Zeilen 288–310), auf `X` → `1`, `Y` → `2` anpassen.

- [ ] **Step 2: Run to verify it fails**

  Run: `cd services/tivio && TEST_DATABASE_URL=$(bash scripts/test-db.sh url) cargo test --test addon_rows`
  Expected: FAIL, weil `A` noch `0` hat.

- [ ] **Step 3: Implement.** Am Ende von `sync_profile_addon_in`, nach `write_row` und auch im Zweig „Zeile und Schlüssel vorhanden“, `SELECT tivio.order_profile_addons($1, $2)` in derselben Verbindung bzw. Transaktion ausführen. `write_row` legt neue Zeilen weiter mit `sort_order 0` an, die Funktion ordnet danach.

- [ ] **Step 4: Run to verify it passes**

  Run: `cd services/tivio && TEST_DATABASE_URL=$(bash scripts/test-db.sh url) cargo test --test addon_rows --test addon`
  Expected: PASS.

- [ ] **Step 5: Commit** — `fix(tivio): neue Tivio-Addon-Zeile steht vor den übrigen Add-ons`

### Task 3: Addon-Seite zeigt die feste Tivio-Karte

**Files:**
- Modify: `services/tivio/src/web/sync_list.rs` (Modul-Doku, `Ctx::load`/`page`, `push`, `ListTemplate`)
- Modify: `services/tivio/templates/sync_list.html`
- Modify: `services/tivio/src/i18n/mod.rs`, `de.rs`, `en.rs`
- Modify (nur bei Bedarf): `services/tivio/tailwind.css`, danach `assets/app.css` neu bauen (der Build in `build.rs` erledigt das; die erzeugte Datei wird mit eingecheckt)
- Test: `services/tivio/tests/web_addons.rs`

**Interfaces:**
- Produces: i18n-Felder `addons_fixed_badge: &'static str` („Standard“/„Default“) und `addons_fixed_text: &'static str` (Texte siehe Global Constraints).
- Produces: im Template ein Feld `fixed: Option<FixedView>` mit `FixedView { name: String, enabled: bool }`. Ohne `url` und ohne `id`.

- [ ] **Step 1: Write the failing tests** in `tests/web_addons.rs`.
  - `addon_list_renders_and_hides_managed_row` wird umbenannt in `addon_list_shows_tivio_fixed_on_top`. Erwartet wird:
    - `html.contains("Standard")` und der Erklärungstext;
    - `html.find("data-fixed-addon")` liegt vor `html.find("Cinemeta")`;
    - weiterhin „2 Add-ons installiert“;
    - **kein** `tivio.example`, **kein** `GEHEIMERSCHLUESSEL123`, **kein** `22222222-2222-2222-2222-222222222222`.
    - Die übrigen Assertions des Tests bleiben.
  - `delete_keeps_others_and_managed_row_is_protected`: unverändert. Der erwartete Push ist schon Tivio `true/0`, subs `1`.
  - `move_up_and_down_swap_neighbours`:
    - Erwarteter Push: `[Tivio true 0, subs false 1, cinemeta true 2]`.
    - Statt „not contains 2222…“ gilt jetzt: Die ID erscheint nicht, weil die feste Karte keine ID trägt.
  - `edit_changes_name_and_enabled`: erwarteter Push `[Tivio true 0, cinemeta "Filme" false 1, subs null false 2]`.
  - `add_pushes_extended_list_with_user_token` (Zeile ~309): Die Tivio-Zeile steht im erwarteten Push zuerst mit `0`, die übrigen folgen ab `1` in ihrer bisherigen Reihenfolge.
  - Neuer Test `managed_row_switched_off_is_pushed_on`. Zeilen: Tivio mit `enabled false, sort_order 1`, Cinemeta `0`. Nach „Runter“ auf Cinemeta (keine Wirkung, letzter Eintrag) und „Bearbeiten“ von Cinemeta (Name „C“) enthält der Push Tivio `true/0`, Cinemeta `"C"/1`.
  - `only_managed_row_shows_the_empty_state`:
    - Erwartet zusätzlich `data-fixed-addon` und „Noch keine Add-ons installiert.“ (`empty-state`).
    - Weiter gilt „0 Add-ons installiert“, kein `data-entry=`, kein „alle-loeschen“.
  - `profile_using_primary_addons_is_read_only`:
    - Erwartet zusätzlich `data-fixed-addon` und den Erklärungstext;
    - kein `GEHEIMERSCHLUESSEL123`, kein `22222222-…`.

- [ ] **Step 2: Run to verify they fail**

  Run: `cd services/tivio && TEST_DATABASE_URL=$(bash scripts/test-db.sh url) cargo test --test web_addons`
  Expected: FAIL (kein `data-fixed-addon`, alte Push-Reihenfolge).

- [ ] **Step 3: Implement.**
  - `Ctx::load`: Nach dem Lesen werden verwaltete Zeilen stabil an den Anfang sortiert.
  - `push`: Vor dem Senden werden verwaltete Zeilen nach vorn gestellt und auf `enabled = true` gesetzt, danach wird wie bisher `0..n` nummeriert.
  - `page`: Für `kind.table == "addons"` wird die erste verwaltete Zeile zu `fixed` (nur Name, Leer → „Tivio“). Plugins haben keine.
  - Template: Vor der Liste bzw. vor dem Leer-Zustand steht bei `fixed` eine Karte
    `<div class="sync-row sync-row-fixed" data-fixed-addon>`. Sie enthält:
    - Status-Punkt, Name, ein Badge mit Schloss-Symbol (inline-SVG, `aria-hidden`) und dem Text `addons_fixed_badge`;
    - darunter `addons_fixed_text` als `text-xs text-quiet`;
    - keine Knöpfe, keine Formulare, keine Popover.
    Gilt ebenso bei `read_only`.
  - Modul-Doku oben in `sync_list.rs`: „page does not list it at all“ ersetzen durch die neue Regel (fest oben, ohne URL, ohne Aktionen, nicht gezählt).
  - `addons_delete_all_text` bleibt.

- [ ] **Step 4: Run to verify they pass**

  Run: `cd services/tivio && cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && TEST_DATABASE_URL=$(bash scripts/test-db.sh url) cargo test --locked`
  Expected: alles grün.

- [ ] **Step 5: Lokale Vorschau.** Die Seite wird mit Beispieldaten gerendert (Muster: `scripts/screenshots/` bzw. wie bei den Listen-Vorschauen), Desktop- und Handybreite. Screenshots nach `.superpowers/sdd/2026-12-02-festes-tivio-addon/shots/`.

- [ ] **Step 6: Commit** — `feat(tivio): Tivio-Addon fest oben auf der Add-on-Seite`

### Auslieferung (Controller, nicht Teil eines Tasks)

- Branch `ci/festes-tivio-addon` pushen, grüne Validate abwarten.
- Dem Betreiber die Vorschau zeigen. Fast-Forward nach `main` **nur nach seiner Freigabe**.
- Beim Unraid-Update vorher ankündigen, dass **tivio neu startet**. Migration 21 läuft beim Start.

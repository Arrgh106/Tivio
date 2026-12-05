# „Wer zuletzt ändert, gewinnt“ – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Root-Speichern überschreibt in allen Profilen; danach gilt, was zuletzt geändert wurde (App oder Backend); Tivio dreht App-Änderungen nie im Hintergrund zurück. Einstellungsseiten übernehmen bei Konflikt automatisch nur die geänderten Werte.

**Architecture:** Jede Root-Speicherung erzeugt eine neue *Rollout-Version* je verwalteter Einstellung/Schlüssel. Der Abgleicher liefert jede Version genau einmal an jeden Gerätestand bzw. jedes Profil aus (bei Konflikt in der nächsten Runde erneut, bis ausgeliefert) und schreibt danach nichts mehr. Neue Gerätestände/Profile bekommen den aktuellen Stand. Die Weg-B-Logik (folgt/eigene Anpassung, Kulanz, Hash-Ledger als Entscheidungsgrundlage) entfällt.

**Tech Stack:** Rust (axum, askama, sqlx), Postgres.

**Spec:** `docs/superpowers/specs/2026-12-05-letzter-gewinnt-design.md`

## Global Constraints

- Root speichert → festgelegte Werte/Schlüssel gehen an **alle** Profile aller Konten, auch abweichende.
- Danach schreibt Tivio einen Wert **nicht erneut**, auch wenn die App ihn ändert (kein Zurückdrehen im Hintergrund). Ausnahme: eine *neuere* Root-Änderung desselben Werts.
- Eine Root-Änderung, die wegen Konflikt (`40001`) nicht geschrieben wurde, wird in späteren Runden nachgeholt, bis sie ausgeliefert ist – aber nur, solange keine neuere Root-Änderung desselben Werts existiert.
- „App“ (nicht festgelegt) = nie schreiben; Wechsel auf „App“ schreibt nichts zurück.
- Neue Gerätestände (erstmals gesehen) und neue Profile bekommen den aktuellen Stand aller festgelegten Werte/Schlüssel.
- Schlüssel: Root entfernt Schlüssel → in allen Profilen entfernen, deren Schlüssel noch dem zuletzt von Root verteilten entspricht (Hash); andere bleiben.
- „Abweichungen“: aktueller Profilwert ≠ Standard (reine Ansicht); „Auf Standard zurücksetzen“ = neue Root-Änderung für die gewählten Profile (einzeln/alle), überschreibt.
- Einstellungsseiten (TV/Mobil/Tracking) und Root-Seite: bei Konflikt nur die im Formular geänderten Werte auf den frischen Stand anwenden und speichern, ohne Fehlermeldung; erneuter Konflikt → nochmals versuchen (begrenzt, z. B. 3×), dann wie heute melden.
- Bestehende Migrationen 0–28 nicht ändern; neue ab 29. Schlüssel nie im Klartext. Texte de + en. Image generisch.
- Commits deutsch mit Trailern (`Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, `Claude-Session: https://claude.ai/code/session_012APdKeEKzRnFSa4Dvk85jC`).
- Gate (Speicher knapp): `CARGO_BUILD_JOBS=2 cargo fmt --check`, `clippy --all-targets -- -D warnings`, betroffene Test-Binaries mit `--test-threads=2`; volle Suite in CI.

## Review Focus

1. App ändert einen verteilten Wert → nächste Runden schreiben nichts (kein Zurückdrehen). Test in Task 2.
2. Root ändert, Konflikt beim Schreiben → nächste Runde liefert nach; danach App-Änderung bleibt. Test in Task 2.
3. Root ändert A→B, Gerät war offline/konfliktbehaftet und bekam A nie → es bekommt nur B, nie A. Test in Task 2.
4. Neues Profil/Gerät nach Root-Speicherung → bekommt aktuellen Stand genau einmal. Test in Task 2.
5. Einstellungsseite: App ändert Wert X, Nutzer ändert im offenen Formular Wert Y und speichert → Y gespeichert, X bleibt, keine Fehlermeldung. Test in Task 4.

---

### Task 1: Migration 29 – Rollout-Versionen

**Files:** Create `database/migrations/00000000000029_last_writer_wins.sql`; Modify `tests/assert-tivio-schema.sh`; ggf. `tests/assert-…-migration.sh`; `services/tivio/src/integrations/store.rs`.

**Produces:**
- `tivio.integration_standards` / `integration_standard_keys` bekommen `version bigint NOT NULL` (pro Änderung hochgezählt, z. B. aus einer Sequenz `tivio.integration_version_seq`) – Speichern eines geänderten Werts/Schlüssels setzt eine neue Version; unveränderte Werte behalten ihre Version. Entfernte Schlüssel: Tombstone-Zeile (`sealed NULL`, `removed boolean`) mit eigener Version und dem Hash des zuletzt verteilten Schlüssels.
- `tivio.integration_delivered(user_id, profile_id, platform text CHECK ('tv','mobile','keys'), setting_id text, version bigint, PRIMARY KEY(user_id, profile_id, platform, setting_id))` – zuletzt ausgelieferte Version; FK auf auth.users ON DELETE CASCADE; `delete_profile_scoped_data` (Stand 26/27) räumt mit auf (CREATE OR REPLACE, sonst gleich).
- SECURITY-DEFINER-Funktionen für `tivio_app` zum Lesen/Upsert von `integration_delivered`; bestehende `integration_blobs/_write_blob/_mark_seen/_put_key/_delete_key/_key_hashes/_profiles` bleiben.
- **Datenübernahme:** Für bestehende Ledger-Einträge gilt die aktuelle Standard-Version als ausgeliefert, wenn der Gerätestand-Wert dem Standard entspricht oder der Wert im Ledger steht (so wird nach dem Update nichts überschrieben, was schon verteilt war). `integration_ledger` bleibt erhalten (nicht löschen, für Rückweg), wird aber nicht mehr zur Entscheidung genutzt.
- Store-API: `Standards` bekommt je Wert/Schlüssel die Version; `save_values_in`/`save_key_in` vergeben neue Versionen nur bei echter Änderung; neue `reset_versions_for(profiles, settings?)` für „Auf Standard zurücksetzen“ (siehe Task 3) – Signatur nach Bedarf, im Bericht dokumentieren.

- [ ] Tests zuerst (Schema-Abschnitt, Migrationstest mit Bestandsdaten, Store-Tests für Versionen), FAIL → implementieren → grün + Gate. Commit `feat(integrationen): Rollout-Versionen (Migration 29)`.

### Task 2: Abgleicher „zuletzt gewinnt“

**Files:** Modify `services/tivio/src/integrations/{decide,reconcile}.rs`, Tests `services/tivio/tests/integrations.rs`.

- Je Gerätestand und festgelegtem Wert: ist `delivered.version < standard.version` (oder nichts geliefert und Stand neu) → Wert schreiben (über `to_platform`, Pfadschreiben wie bisher), bei Erfolg `delivered = standard.version`; bei `40001` nichts merken (nächste Runde). Ist `delivered.version >= standard.version` → nichts tun, egal welcher Wert im Stand steht.
- Gerätestand erstmals gesehen → alle festgelegten Werte schreiben, Versionen merken, `mark_seen`.
- Schlüssel analog je Profil (`platform='keys'`): neue Version → Schlüssel setzen (auch wenn das Profil einen eigenen hat); Tombstone → nur löschen, wenn Hash des Profilschlüssels = Hash des zuletzt verteilten; dann Version merken. Profil ohne Schlüssel und noch nie beliefert → aktuellen Schlüssel setzen. Unlesbarer Standardschlüssel → überspringen, nicht als geliefert merken.
- Weg-B-Teile entfernen (stance/Kulanz/Ledger-Entscheidung); Runden-Lock, Fehler-Isolation je Profil, Logging nur Zahlen bleiben.
- `deviations`: aktueller Profilwert (Gerätestand bzw. Schlüssel-Hash) ≠ festgelegter Standard, ohne Ledger.
- [ ] Tests (Review Focus 1–4 + Schlüssel-Tombstone + unlesbar + zweite Runde schreibt nichts), FAIL → implementieren → grün + Gate. Bestehende Weg-B-Tests ersetzen/anpassen, im Bericht auflisten. Commit `feat(integrationen): Abgleich „wer zuletzt ändert, gewinnt“`.

### Task 3: Root-Seite anpassen

**Files:** `services/tivio/src/web/admin_integrations.rs`, `templates/admin_integrations.html`, i18n, Tests `tests/web_admin_integrations.rs`, Doku.

- Texte: Seiteneinleitung und Hinweise erklären „Speichern überschreibt in allen Profilen; danach gilt, was zuletzt geändert wurde (App oder hier)“; „Abweichungen“ = „gerade anders eingestellt“, Zurücksetzen = neue Root-Änderung für diese Profile.
- Zurücksetzen (einzeln/alle) erzeugt eine Auslieferung an die gewählten Profile auch ohne Änderung des Standards (z. B. `delivered` für diese Profile/Werte auf `version-1` setzen bzw. löschen, sodass der Abgleicher neu liefert) und startet `run_once`.
- Konflikt auf der Root-Seite: wie Task 4 (nur geänderte Werte anwenden).
- [ ] Tests anpassen/ergänzen, Gate. Commit `feat(integrationen): Root-Seite für „zuletzt gewinnt“`.

### Task 4: Einstellungsseiten – Konflikt automatisch auflösen

**Files:** `services/tivio/src/web/settings.rs` (+ `tracking.rs`, `admin_integrations.rs` falls gemeinsam), i18n, Tests `tests/web_settings.rs`, `tests/web_tracking.rs`.

- Bei `40001` (Stand geändert, z. B. durch App): frischen Stand laden, nur die im Formular geänderten Werte (bestehende `reapplied`/`o:<path>`-Logik) anwenden und direkt speichern; bis zu 3 Versuche; Ergebnis „Gespeichert“ ohne Konfliktmeldung, optional Hinweis „Zwischenzeitliche Änderungen aus der App wurden beibehalten.“; erst nach 3 Fehlversuchen die heutige Meldung. Der heutige Schritt „Meine Änderungen auf den neuen Stand anwenden“ entfällt bzw. bleibt nur als Rückfall.
- [ ] Tests (Review Focus 5, wiederholter Konflikt), Gate. Commit `feat(einstellungen): Konflikt mit App automatisch auflösen`.

### Task 5: Doku und App-Prompt

**Files:** `docs-site/src/content/docs/{,de/}guides/administration.md`, Konto-Handbuch (Einstellungen), README falls betroffen; App-Prompt als Datei im Scratchpad (nicht im Repo): `C:/Users/Eckhardt/AppData/Local/Temp/claude/e74b770f5fbab91f/5d12ca13-f706-4340-ba5e-4d187397733f/scratchpad/prompt-app-sync.md` – Apps sollen beim Start/Vordergrund Einstellungen und Schlüssel vom Server holen und übernehmen, wenn der Server-Stand neuer ist (`updated_at`), lokale Änderungen sofort hochladen; Felder/RPCs benennen (`sync_pull_profile_settings_blob`/`…push…`, `sync_pull_provider_credentials`).
- [ ] `npm run build`. Commit `docs: „wer zuletzt ändert, gewinnt“`.

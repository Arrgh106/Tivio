# Tivio: Konten-Verwaltung und gemeinsame Medienquellen — Design

Stand: 2026-11-27 · Status: Entwurf zur Freigabe

## 1. Absicht

Tivio ist ein Fork des Nuvio-Self-Host-Backends (Supabase-Stack). Nuvio kennt
heute nur einzelne Konten mit bis zu 6 Profilen und ist auf Add-ons, Debrid,
Torrent und Usenet ausgelegt. Tivio soll daraus ein Backend für **Betreiber
eigener Medienserver mit mehreren Nutzergruppen** machen:

- Ein **Super-Admin** verwaltet alle Konten der Instanz und deren Profile.
- Medienquellen (Jellyfin, Plex, IPTV) werden **zentral auf einer Webseite**
  gepflegt und Profilen zugewiesen. In der App wird nichts eingetragen.
- Kontoinhaber können **eigene Quellen beitragen** und sie **anderen Konten
  anbieten** (Beispiel: ein Freund bietet seinen Plex der Familie an).
- Beim Abspielen erscheinen in der Stream-Auswahl der Nuvio-Apps nur diese
  Quellen („Jellyfin · 4K HDR“, „Plex von Thomas · 1080p“, „IPTV-VOD“),
  keine Torrents oder Debrid-Dienste.

Warum: Der Betreiber (Familie plus einige Freunde) will seine Dienste an einer
Stelle verteilen, ohne jedes Gerät einzeln einzurichten, und ohne Debrid- und
Torrent-Funktionen — auch, weil eine solche App auf Apple-Geräten tragbar sein
soll. Das Projekt bleibt Open Source, damit andere Selbsthoster es nutzen.

## 2. Ziele

1. Rolle **Super-Admin**: Konten anlegen (per Einladungslink), sperren,
   löschen; Profile aller Konten sehen und bearbeiten; alle Quellen sehen.
2. Rolle **Kontoinhaber**: eigene Profile verwalten, eigene Quellen anlegen,
   eigene und angenommene Quellen den eigenen Profilen zuweisen, eigene
   Quellen anderen Konten anbieten.
3. Quellentypen in Version 1: **Jellyfin**, **Plex**, **IPTV Xtream**
   (VOD für Filme/Serien; Live-TV siehe Phase 2), **IPTV M3U** (nur Live, Phase 2).
4. **Zuordnung pro Profil**: Bei Jellyfin und Plex bekommt jedes Profil einen
   eigenen, eingeschränkten Zugang (eigener Jellyfin-Benutzer bzw. eigener
   Plex-Freigabe-Token), damit jedes Profil nur seine Bibliotheken sieht.
5. **Stream-Auslieferung über ein Add-on** nach dem Stremio-Add-on-Protokoll,
   das alle Nuvio-Apps bereits sprechen (auch die offiziellen Android-, Web-
   und TV-Apps, nicht nur die eigene tvOS-App).
6. Weboberfläche in der **Gestaltung des Nuvio-Account-Dashboards**.
7. Die gesamte Eigenentwicklung ist **ein Rust-Dienst**, der später zusammen
   mit dem Rest in einen einzelnen Container (Unraid Community Apps) passt.

## 3. Nicht-Ziele (Version 1)

- **SMB/NFS** — später.
- **Streams durch den Server leiten** (Proxy). Streams gehen direkt vom
  Medienserver zum Gerät.
- Debrid, Torrent, Usenet in irgendeiner Form.
- Eigene Katalog-/Stöber-Ansichten im Add-on (nur `stream`-Ressource).
  Kataloge liefert weiterhin TMDB über die App.
- Transkodierung, E-Mail-Versand, Föderation zwischen Tivio-Instanzen.
- Entfernen von Debrid/Torrent/Usenet aus der tvOS-App (eigenes Projekt im
  App-Repo `NuvioTVOSxIPTV`).
- Nachbau von Supabase-Diensten in Rust.
- Die vorhandene Nuvio-Synchronisation von Medienservern
  (`public.media_servers`, `sync_push/pull_media_servers`) wird nicht
  verändert, nicht befüllt und nicht gesperrt. Zentrale Quellen erreichen die
  Apps in Version 1 ausschließlich über das Add-on. Ob die tvOS-App später
  zusätzlich Bibliotheken zum Stöbern aus dem Backend bekommt, wird in Phase 4
  entschieden. (Entscheidung Claude.)

## 4. Anti-Ziele (wäre ein Fehlschlag, selbst wenn es technisch läuft)

- Zugangsdaten einer Quelle werden für ein anderes Konto sichtbar (in der
  Oberfläche, in API-Antworten oder in Logs). Andere sehen nur Name, Typ und
  Eigentümer.
- Ein Profil erhält einen Schlüssel, der mehr sehen darf als ihm zugewiesen ist
  (z. B. den Konto-Token des Plex-Eigentümers).
- Die App löscht beim Synchronisieren das vom Server verwaltete Add-on
  (siehe 7.4).
- Offizielle Nuvio-Apps funktionieren mit dem Backend nicht mehr.
- Änderungen an bestehenden Nuvio-Funktionen machen das Übernehmen künftiger
  Upstream-Migrationen unnötig schwer.
- Die öffentlich erreichbare Verwaltung wird zum Einfallstor
  (kein Login-Rate-Limit, Sitzungen ohne Ablauf, CSRF-Lücken).

## 5. Rahmenbedingungen

- Bestehender Stack bleibt: Postgres 17 (supabase/postgres), GoTrue, PostgREST,
  Storage, Kong, Caddy-Gateway. Login und Konten bleiben in GoTrue
  (`auth.users`), Profile in `public.profiles` (profile_index 1–6).
- Öffentliche Registrierung ist abgeschaltet (`DISABLE_SIGNUP=true`,
  anonyme Konten aus). Konten entstehen nur durch den Super-Admin.
- Kein funktionierender Mailversand (`SMTP_HOST=supabase-mail` ist ein
  Platzhalter). Einladungen und Passwort-Resets müssen ohne E-Mail gehen.
- Nuvio-Account-Dashboard ist nur als fertiges Image verfügbar (Quellcode
  privat) und wird nicht verändert. Es wird durch Tivio ersetzt und aus dem
  Stack entfernt (siehe 7.9).
- Lizenz: Backend Apache 2.0 (NOTICE beibehalten). Name und Logo „Nuvio“
  werden in der neuen Oberfläche nicht verwendet; eigener Schriftzug „Tivio“.
- Referenzinstallation: Unraid, `/mnt/cache/appdata/tivio`, öffentlich unter
  `https://uni-tivio.duckdns.org` hinter Nginx Proxy Manager → Caddy-Gateway.

## 6. Wege (Approaches)

**A — Ein Rust-Dienst (gewählt).** axum-Server liefert Weboberfläche
(serverseitig gerendert, Tailwind, htmx), Add-on-Endpunkte und später die
EPG-Aufbereitung. Daten in der vorhandenen Postgres. Vorteile: ein Binary,
wenig RAM, direkte Grundlage für den späteren Einzel-Container. Nachteil:
aufwendige Übergangsanimationen des Originals werden nicht nachgebaut.

**B — Next.js-Verwaltung + Rust-Add-on.** Gleiche Technik wie das Nuvio-
Dashboard, Optik am leichtesten 1:1. Nachteile: zwei Dienste, ~100 MB mehr
RAM, Node im späteren Einzel-Container.

**Verworfen — alles in SQL-Funktionen und Deno-Edge-Functions.** Edge Runtime
soll mittelfristig wegfallen; Abfragen an Plex/Jellyfin gehören nicht in die DB.

**Entscheidung:** A. Vom Nutzer an Claude delegiert, Begründung: passt zum
Einzel-Container-Ziel und Rust bringt hier echten Nutzen (parallele Abfragen
mehrerer Server pro Klick, später große EPG-Dateien).

**Stream-Weg:** direkt (vom Nutzer entschieden). Das Gerät bekommt die Stream-
Adresse samt eingeschränktem Schlüssel des Profils. Kein Durchleiten durch den
Server.

## 7. Entwurf

### 7.1 Komponenten

```text
Nuvio-Apps (tvOS-Eigenbau, offizielle Android/Web/TV)
   │  Login, Sync (unverändert)          │ Add-on-Anfragen /stream/...
   ▼                                     ▼
Caddy-Gateway ──► Kong ──► GoTrue / PostgREST / Storage / Edge Functions
   │
   ├─► /account/...        Nuvio-Account-Dashboard (unverändert)
   ├─► /manage/...         tivio-Dienst: Weboberfläche   ┐
   └─► /addon/...          tivio-Dienst: Add-on          ┘ neuer Container „tivio“
                                   │
                                   ▼
                     Postgres: Schema `tivio` + kleiner Eingriff in `public.addons`
                                   │ ausgehend
                                   ▼
                     Jellyfin / Plex / Xtream-Server, TMDB-API
```

- Neuer Compose-Dienst `tivio` (eigenes Image, Rust, axum). Das Caddy-Gateway
  leitet `/manage*` und `/addon*` an ihn; alles andere bleibt wie bisher.
- Der Dienst verbindet sich mit Postgres über eine **eigene Rolle** `tivio_app`
  mit Rechten nur auf Schema `tivio`, Lesezugriff auf `auth.users` und
  `public.profiles`, und eng umrissenem Schreibzugriff (Profile, verwaltete
  Add-on-Zeilen). Kein `supabase_admin`.
- Schema `tivio` wird **nicht** über PostgREST veröffentlicht (nicht in
  `PGRST_DB_SCHEMAS`). Die Apps greifen nie direkt darauf zu.
- Für Konto-Operationen (anlegen, sperren, Einladungs-/Reset-Link) nutzt der
  Dienst die GoTrue-Admin-API mit dem Service-Role-Schlüssel aus der `.env`.

### 7.2 Rollen und Rechte

| Aktion | Super-Admin | Kontoinhaber | Profil (in der App) |
|---|---|---|---|
| Konten anlegen/sperren/löschen, Einladungs- und Reset-Links erzeugen | ✅ | – | – |
| Profile eines Kontos anlegen/umbenennen/löschen, PIN zurücksetzen | alle Konten | eigenes | – |
| Quelle anlegen/bearbeiten/löschen | für jedes Konto | eigene | – |
| Zugangsdaten einer Quelle sehen/ändern | ✅ | nur eigene Quellen | – |
| Quelle anderen Konten anbieten / Angebot zurückziehen | ✅ | nur eigene Quellen | – |
| Angebot annehmen/ablehnen | im Namen jedes Kontos | an sich selbst gerichtete | – |
| Quelle eigenen Profilen zuweisen | ✅ | eigene + angenommene | – |
| Pro-Profil-Zugang (Jellyfin-Benutzer, Plex-Token) für eigene Profile festlegen | ✅ | nur bei eigenen Quellen | – |
| Zugang eines Angebots festlegen (gilt für alle Profile des Empfängers) | ✅ | nur bei eigenen Quellen | – |
| Streams abrufen | – | – | über Add-on, nur zugewiesene Quellen |

- Super-Admins stehen in `tivio.instance_admins`. Der erste wird beim
  Einrichten per Kommando gesetzt (z. B. `tivio admin grant <email>` im
  Container oder Umgebungsvariable `TIVIO_BOOTSTRAP_ADMIN_EMAIL`, die beim Start
  einmalig wirkt).
- Kontoinhaber = der GoTrue-Benutzer des Kontos (ein Login pro Konto, wie in
  Nuvio). Alle Profile eines Kontos teilen diesen Login.
- **Zugang bei Angeboten (vom Nutzer entschieden, Variante a):** Der
  Eigentümer hängt an jedes Angebot **einen** eingeschränkten Zugang für das
  empfangende Konto (z. B. Plex-Freund „Familie N.“ mit ausgewählten
  Bibliotheken, bzw. ein eigener Jellyfin-Benutzer für dieses Konto). Der
  Empfänger entscheidet nur, welche seiner Profile die Quelle bekommen; alle
  diese Profile nutzen denselben Angebots-Zugang. Der Eigentümer sieht die
  Profile des Empfängers nicht. Ohne hinterlegten Zugang kann ein Angebot nicht
  verschickt werden, damit eine angenommene Quelle sofort nutzbar ist.
- Ein angenommenes Angebot macht den Empfänger **nicht** zum Miteigentümer:
  Er sieht auf der Webseite weder Zugangsdaten noch Server-Adresse, kann die
  Quelle nicht weiterreichen und nur seinen eigenen Profilen zuweisen.
  **Grenze des direkten Abspielens:** Die Geräte seiner Profile erhalten in den
  Stream-URLs zwangsläufig die öffentliche Server-Adresse und den
  Angebots-Zugang. Das ist akzeptiert; verhindert wird, dass ein Gerät je einen
  anderen Zugang als den seines Profils bzw. Angebots bekommt.
- Zieht der Eigentümer ein Angebot zurück oder löscht die Quelle, verschwindet
  sie sofort aus allen Profilen des Empfängers.

### 7.3 Datenmodell (Schema `tivio`)

Begriffsvorschlag, Spalten sind Richtwerte:

- `instance_admins(user_id PK → auth.users, granted_at, granted_by)`
- `accounts_meta(user_id PK, display_name, disabled_at, created_by, note)` —
  Anzeigename des Kontos (z. B. „Familie N.“, „Thomas“), Sperrstatus.
- `sources(id, owner_user_id, type ∈ {jellyfin, plex, xtream, m3u}, name,
  internal_url, public_url, config jsonb, secret_enc bytea, created_at,
  updated_at)`
  - `internal_url`: Adresse für die Abfragen des Tivio-Servers (z. B.
    `http://192.168.3.28:8096`), optional. `public_url`: Adresse, die in
    Stream-URLs an Geräte geht (z. B. `https://uni-jelly.duckdns.org`).
    Fehlt `internal_url`, wird `public_url` für beides genutzt.
    (Entscheidung Claude.)
  - `secret_enc`: quellenweite Geheimnisse (Xtream-Benutzer/Passwort, ggf.
    Admin-Zugang zum Auflisten von Jellyfin-Benutzern), **verschlüsselt** mit
    einem Instanzschlüssel aus der Umgebung (`TIVIO_SECRET_KEY`, AES-256-GCM
    o. Ä.). Nie im Klartext in der DB, nie in Logs.
- `source_offers(source_id, to_user_id, state ∈ {offered, accepted, declined},
  credential_enc bytea NOT NULL, offered_at, decided_at)` — PK
  `(source_id, to_user_id)`. `credential_enc` ist der Angebots-Zugang
  (Variante a) für alle Profile des Empfängers.
- `profile_sources(source_id, user_id, profile_index, enabled, sort_order,
  credential_enc bytea, label_override)` — Zuweisung einer Quelle an ein
  Profil. `credential_enc` hält bei **eigenen** Quellen den
  **profilbezogenen** Zugang (Jellyfin-Benutzer-Token bzw.
  Plex-Freigabe-Token); bei angenommenen Angeboten bleibt es leer und es gilt
  der Angebots-Zugang. Für Xtream optional (sonst gilt der quellenweite
  Zugang).
- `profile_addon_keys(user_id, profile_index, key_hash, created_at,
  rotated_at)` — Geheimnis in der Add-on-URL des Profils; gespeichert wird nur
  ein Hash.
- `audit_log(id, at, actor_user_id, action, target, details jsonb)` — wer hat
  welche Quelle/Zuweisung/welches Konto geändert (ohne Geheimnisse).

Regeln:
- Eine Zuweisung an ein fremdes Konto ist nur erlaubt, wenn ein Angebot im
  Zustand `accepted` existiert.
- Wird ein Profil in Nuvio gelöscht, werden seine Zuweisungen und sein
  Add-on-Schlüssel mitgelöscht (Anbindung an das vorhandene
  `delete_profile_scoped_data`).

### 7.4 Das verwaltete Add-on in der Profil-Add-on-Liste

- Jedes Profil, dem mindestens eine Quelle zugewiesen ist, bekommt in
  `public.addons` eine Zeile mit der URL
  `https://<domain>/addon/<profil-schlüssel>/manifest.json`.
- **Problem:** `public.sync_push_addons` ersetzt die komplette Liste eines
  Profils durch das, was die App schickt; Zeilen, die die App nicht kennt,
  werden gelöscht.
- **Lösung:** neue Spalte `public.addons.managed_by text NULL`. Eine Migration
  passt `sync_push_addons` so an, dass Zeilen mit `managed_by IS NOT NULL`
  weder gelöscht noch in URL/Name überschrieben werden; die App darf nur
  `enabled` und `sort_order` ändern. Der Eingriff wird klein und kommentiert
  gehalten, damit künftige Upstream-Versionen der Funktion leicht nachgezogen
  werden können.
- Hat ein Profil keine Quelle mehr, entfernt der Dienst die Zeile.
- **`profiles.uses_primary_addons`:** Ein Profil mit gesetztem Schalter nutzt
  in den Apps die Add-on-Liste von Profil 1 — es würde also Schlüssel und
  Quellen von Profil 1 verwenden. Bekommt ein solches Profil (2–6) seine erste
  Quelle, kopiert der Dienst die nicht verwalteten Add-ons von Profil 1 in das
  Profil, setzt den Schalter auf `false` und fügt die verwaltete Zeile hinzu.
  Die Weboberfläche weist darauf hin. (Entscheidung Claude.)

### 7.5 Add-on-Endpunkte (Stremio-Protokoll)

- `GET /addon/<key>/manifest.json` — Name „Tivio“, `resources: ["stream"]`,
  `types: ["movie","series"]`, `idPrefixes: ["tt","tmdb:"]` (welche IDs die
  Nuvio-Apps tatsächlich schicken, prüft der Builder an den App-Quellen).
- `GET /addon/<key>/stream/movie/<id>.json` und
  `.../stream/series/<id>:<staffel>:<folge>.json`.
- Ablauf einer Anfrage:
  1. Schlüssel → Konto + Profil; unbekannt oder Konto gesperrt → leere Liste.
  2. Zugewiesene, aktive Quellen des Profils laden.
  3. ID-Zuordnung IMDb ↔ TMDB bei Bedarf über die TMDB-API (Instanzschlüssel
     `TMDB_API_KEY`), mit Cache.
  4. **Alle Quellen parallel** abfragen, mit hartem Zeitlimit pro Quelle
     (Richtwert 3 s); langsame oder ausgefallene Quellen fallen still aus der
     Liste, ohne die anderen zu blockieren.
  5. Stream-Einträge zurückgeben, Bezeichnung nach Muster
     `„<Quellenname> · <Auflösung> <HDR/DV> · <Sprache(n)>“`, sortiert nach
     Profil-Reihenfolge der Quellen, dann Qualität.
- Abfrage pro Quellentyp:
  - **Jellyfin:** Suche nach Element mit passender TMDB-/IMDb-Provider-ID
    (bei Serien: Serie → Staffel → Folge), mit dem **Token des
    Profil-Jellyfin-Benutzers**, damit nur dessen Bibliotheken gefunden werden.
    Stream-URL für Direct Play (`static=true`) mit diesem Token.
  - **Plex:** Suche über GUID (`imdb://`, `tmdb://`) mit dem
    **Freigabe-Token des Profils**; Direct-Play-URL des Parts mit diesem Token.
  - **Xtream (VOD/Serien):** Kataloge (`get_vod_streams`, `get_series`,
    `get_series_info`) werden periodisch in einen Index (TMDB-ID → Stream-ID)
    im Speicher oder in `tivio` geladen; Stream-URL nach Xtream-Schema.
    Titel ohne TMDB-/IMDb-Kennung beim Anbieter werden in Version 1
    **ausgelassen** (keine Zuordnung über Name/Jahr — lieber fehlt ein Film,
    als dass der falsche läuft). (Entscheidung Claude.)
- Stream-URLs werden immer mit `public_url` gebaut, Abfragen laufen über
  `internal_url`.
- Antworten enthalten Schlüssel ausschließlich in den Stream-URLs des
  anfragenden Profils. Logs schwärzen Query-Parameter wie `api_key`,
  `X-Plex-Token`, Passwörter.

### 7.6 Zugänge pro Profil

- **Jellyfin:** Der Eigentümer hinterlegt für die Quelle einen Admin-API-
  Schlüssel (nur zum Auflisten der Jellyfin-Benutzer). Pro Profil wählt er
  einen Jellyfin-Benutzer aus der Liste; der Dienst erzeugt dafür einen
  Benutzer-Token (Weg ist Sache des Builders, z. B. Anmeldung mit einmalig
  eingegebenem Passwort; gespeichert wird nur der Token). Der Admin-Schlüssel
  verlässt den Server nie.
- **Plex:** Pro Profil wird ein Token eines eingeschränkten Plex-Benutzers
  hinterlegt (Plex-Home-Mitglied oder Freund mit freigegebenen Bibliotheken).
  Die Oberfläche warnt deutlich, wenn ein Token des Server-Eigentümers
  verwendet würde. Komfortfunktionen (Plex-Anmeldung per PIN-Flow,
  automatisches Ermitteln der Freigabe-Token) sind wünschenswert, aber nicht
  Pflicht für Version 1.
- **Xtream:** Zugang standardmäßig quellenweit; optional pro Profil
  überschreibbar (manche Anbieter geben mehrere Zugänge).

### 7.7 Weboberfläche

Gestaltung wie das Nuvio-Account-Dashboard: heller, ruhiger Hintergrund,
große fette Überschriften, schwarze Pillen-Buttons, hellgraue Eingabefelder
mit runden Ecken, schwebende dunkle Navigationspille oben mittig, Hell/Dunkel-
Umschalter. Eigener „Tivio“-Schriftzug statt Nuvio-Logo. Oberfläche auf
Deutsch, mit Übersetzbarkeit (Englisch für das Open-Source-Publikum).

Seiten (unter `/manage`):
- **Anmelden** — E-Mail + Passwort gegen GoTrue; kein „Konto erstellen“.
- **Übersicht** — eigene Profile mit ihren Quellen auf einen Blick; offene
  Angebote an mich.
- **Profile** — anlegen, umbenennen, Avatar, PIN zurücksetzen, löschen.
- **Quellen** — eigene Quellen anlegen/bearbeiten (Verbindungstest-Knopf),
  Zuweisung an Profile, Pro-Profil-Zugänge, „Anbieten an …“.
- **Angebote** — an mich gerichtete Angebote annehmen/ablehnen, angenommene
  Quellen meinen Profilen zuweisen.
- **Super-Admin** (nur für Admins sichtbar) — Kontenliste mit Anlegen
  (erzeugt Einladungslink zum Kopieren), Sperren, Löschen, Reset-Link;
  Wechsel in die Ansicht eines Kontos; alle Quellen und Angebote; Audit-Log.

Sitzungen: Login über GoTrue, Sitzung als HttpOnly-/Secure-/SameSite-Cookie,
CSRF-Schutz für alle verändernden Formulare, Rate-Limit für Login-Versuche,
Sitzungsablauf entsprechend GoTrue-Refresh.

### 7.8 Betrieb

- Neuer Compose-Dienst `tivio` in `compose.yml`, Image aus GitHub Actions
  (ghcr.io), Healthcheck-Endpunkt, Aufnahme in `./nuvio doctor`.
- Neue Variablen in `.env.example` + Erzeugung in `scripts/generate-secrets.sh`:
  `TIVIO_SECRET_KEY`, `TIVIO_DB_PASSWORD`, `TIVIO_BOOTSTRAP_ADMIN_EMAIL`,
  `TMDB_API_KEY`.
- Migrationen im bestehenden Ordner `database/migrations/` mit fortlaufender
  Nummer; `./nuvio migrate` spielt sie ein. Backup (`./nuvio backup`) muss das
  Schema `tivio` mit sichern.
- Ziel-RAM des Dienstes: im Leerlauf < 50 MB.

### 7.9 Ein einziges Dashboard (Nachtrag 2026-11-27, vom Nutzer entschieden)

Tivio ersetzt das Nuvio-Account-Dashboard vollständig: Es gibt nur noch eine
Weboberfläche, im selben Gestaltungskonzept. „Erstmal alles von Nuvio
einplanen, rausschmeißen kann man immer noch.“ Übernommen werden alle Bereiche
des Nuvio-Dashboards (Stand Image `nuviowebsite` 1.5.12):

| Bereich | Funktionen |
|---|---|
| Übersicht | Konto, aktives Profil, letzte Synchronisation, Zähler (Plugins, Add-ons, Fortschritt, Bibliothek, Sammlungen, Gesehen), Profilkarten — plus Tivio-Quellen und offene Angebote |
| Profile | wie 7.7 (Task 11) |
| Plugins | Liste pro Profil, hinzufügen, bearbeiten, löschen, alle löschen, neu laden |
| Add-ons | Liste pro Profil (Name, Manifest-URL), hinzufügen, bearbeiten, löschen, alle löschen, Reihenfolge hoch/runter; das verwaltete Tivio-Add-on ist sichtbar, aber nicht änderbar |
| Fortschritt | Einträge pro Profil, „Abgeschlossene ausblenden“, hinzufügen, löschen, alle löschen |
| Bibliothek | Einträge pro Profil, hinzufügen, löschen, alle löschen |
| Sammlungen | Liste, anlegen/bearbeiten (Ordner, Quellen: Add-on-Kataloge, TMDB, Trakt-Listen), löschen, alle löschen, Export/Import (JSON) |
| Gesehen | Verlauf pro Profil (seitenweise), hinzufügen, löschen, alle löschen |
| TV-Einstellungen | Einstellungen des Android-TV-Clients pro Profil, gruppiert (Darstellung, Erlebnis, Layout, Wiedergabe, Integrationen, Erweitert), Suche, Neu laden / Verwerfen / Speichern |
| Mobile-Einstellungen | ebenso für iOS/Android (Layout, Wiedergabe, Streams, Inhalte, Integrationen, Trakt, Benachrichtigungen) |
| Geräte | angemeldete Geräte/Browser, einzeln abmelden, alle anderen abmelden |
| Erweitert | Konto endgültig löschen (Gefahrenzone) |
| Konto | Passwort ändern (neu, im Nuvio-Dashboard nicht vorhanden) |

Umsetzungsgrundsatz: Alles, was Nuvio-Synchronisationsdaten betrifft, ruft
**dieselben Supabase-Schnittstellen auf wie das Nuvio-Dashboard** (RPCs wie
`sync_pull_*`/`sync_push_*`, `list_my_sessions`, `revoke_my_session`,
Edge-Function `delete-account` …) — über Kong mit dem Access-Token des
angemeldeten Nutzers und dem Anon-Schlüssel. Dadurch gelten exakt dieselben
Rechte (RLS), dieselben Sync-Ereignisse und dieselbe Validierung wie bisher;
Tivio greift für diese Daten nicht direkt mit `tivio_app` auf die Tabellen zu.
Der Super-Admin sieht und ändert Nuvio-Synchronisationsdaten fremder Konten
nicht (nur Konten, Profile und Quellen).

Das Nuvio-Dashboard (`account-dashboard`) wird aus dem Stack entfernt; die
Domain-Wurzel führt nach `/manage`. Passwort-Reset-Links von GoTrue landen auf
Tivios „Passwort festlegen“-Seite.

## 8. Phasen

1. **Diese Spezifikation:** Rollen, Konten-Verwaltung, Quellen (Jellyfin,
   Plex, Xtream-VOD), Angebote, Zuweisungen, verwaltetes Add-on, Weboberfläche.
2. **Live-TV:** IPTV-Zuweisungen (Xtream-Live, M3U, EPG) werden über einen
   Abruf-Endpunkt an die tvOS-App geliefert; der Dienst lädt und filtert EPG
   zentral und liefert kompaktes JSON pro Profil. Erfordert App-Änderungen.
3. **Einzel-Container:** Kong, Edge Runtime, Supavisor, imgproxy ersetzen bzw.
   weglassen; Postgres + GoTrue + PostgREST + Storage + tivio unter
   s6-overlay; Unraid-Template und Community-Apps-Einreichung.
4. **tvOS-App:** Debrid/Torrent/Usenet/AIO entfernen, Quellen nur noch über das
   Backend (eigenes Projekt im App-Repo).

## 9. Dem Builder überlassen

- Rust-Crates (z. B. axum, sqlx, askama/maud, reqwest, tokio), Projektstruktur,
  Ort des Rust-Codes im Repo (Vorschlag: `services/tivio/`).
- Genaue Verschlüsselungs- und Schlüsselableitungsdetails.
- Konkreter Jellyfin-/Plex-API-Weg für die Suche nach Provider-IDs und das
  Erzeugen der Profil-Token.
- Index-Strategie für Xtream (Speicher vs. Tabelle, Auffrischintervall).
- Wie die htmx-Interaktionen im Einzelnen aussehen.
- Prüfung der Schriftlizenz: Das Dashboard nutzt „JetBrains Sans“. Ist deren
  Weitergabe in einem Open-Source-Projekt nicht erlaubt, eine frei lizenzierte,
  ähnliche Schrift wählen.

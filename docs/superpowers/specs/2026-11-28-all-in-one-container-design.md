# All-in-One-Container und Unraid Community Apps – Entwurf

Stand: 2026-11-28.

## Warum

Tivio soll als Open-Source-Projekt von anderen einfach selbst betrieben werden können, besonders über die Unraid Community Apps. Die brauchen genau einen Container mit einer Vorlage (XML). Heute besteht Tivio aus rund 10 Containern über Docker Compose.

Vorgabe des Nutzers: „am besten so einen All-in-One-Container … ohne Qualitätsverlust“. Wenn möglich auch für ARM und Raspberry Pi.

## Ziele

1. **Ein Image** `ghcr.io/arrgh106/tivio-aio` (Multi-Arch: `linux/amd64`, `linux/arm64`).
   - Ein Prozess-Wächter (s6-overlay) startet und überwacht die Dienste, beendet sie sauber und gibt den Health-Status nach außen.
2. **Ohne Qualitätsverlust:**
   - Alles, was die Nuvio-Apps ansprechen, läuft als unveränderte Original-Software in den Versionen, die der Compose-Stack pinnt:
     - Postgres (supabase/postgres) mit allen Migrationen;
     - GoTrue (Auth);
     - PostgREST;
     - Storage API;
     - Edge Runtime mit denselben Edge Functions;
     - Tivio.
   - Nach außen verhält sich der Server identisch. Das gilt für dieselben Pfade, Antworten, Header und Fehlercodes, auch bei fehlendem oder falschem `apikey`. Belegt wird das durch die bestehenden Smoke- und Sicherheitstests, die gegen den AIO-Container genauso laufen wie gegen Compose.
3. **Stufe B (Verschlankung ohne Funktionsverlust):**
   - Kong entfällt. Caddy übernimmt Routing und die `apikey`-Prüfung mit identischem Verhalten, auch `/.well-known/nuvio`.
   - Ebenfalls entfallen Supavisor, imgproxy, Studio und Realtime. Realtime und Studio sind heute schon nur optional.
4. **Eine Datenablage `/config`:** Postgres-Daten, Storage-Dateien, erzeugte Schlüssel und Secrets (`.env`-Äquivalent), Caddy-Zertifikate und Backups.
   - Beim Erststart erzeugt der Container alle Schlüssel selbst (wie `./tivio setup`). Danach behält er sie.
   - Die Rechte sind über `PUID`/`PGID` einstellbar, wie in Unraid üblich.
5. **Zwei Betriebsarten wie heute:**
   - hinter einem Reverse Proxy (NPM, SWAG, Traefik), ein HTTP-Port;
   - eingebautes HTTPS über Caddy mit Ports 80/443 und Domain.
6. **Bedienung:** Ein Werkzeug im Container (`docker exec tivio-aio tivio …`) bietet `doctor`, `backup`, `restore` und `credentials`, analog zum heutigen Launcher. Migrationen laufen beim Start automatisch. Backup und Restore sind kompatibel mit dem Compose-Format, damit man umziehen kann.
7. **Unraid-Vorlage** `unraid/tivio-aio.xml` im Repo:
   - Icon, Beschreibung, WebUI-Link `/manage`, Port, `/config`, Variablen;
   - Variablen: Domain/öffentliche URL, Proxy-Modus, Admin-E-Mail, TMDB-Key optional, Zeitzone, `PUID`/`PGID`.
   
   Einreichen bei den Community Apps macht der Nutzer selbst. Die Doku beschreibt den Weg.
8. **CI** baut und testet das AIO-Image für beide Architekturen (arm64 per QEMU oder nativem Runner) und veröffentlicht es auf GHCR.
   - Die Smoke-Tests laufen mindestens auf amd64 gegen den AIO-Container.
   - Ein Bot (Renovate oder Dependabot) meldet neue Versionen der Bestandteile.
9. **Compose bleibt** für Entwicklung und CI. Beide Varianten nutzen dieselben gepinnten Versionen, Migrationen, Edge Functions und dasselbe Tivio-Image.
10. **Eigener Server:** Der Umzug läuft von Compose auf AIO über Backup → neuer Container → Restore, mit Ankündigung. NPM zeigt danach auf den AIO-Container.

## Nicht-Ziele

- Nachbau von GoTrue, PostgREST, Storage oder Edge Functions in Rust (Stufe C).
- 32-Bit-ARM (armv7). Dafür gibt es kein supabase/postgres.
- Docker-Socket-Zugriff aus dem Container (Master-Container-Ansatz).
- Automatisches Einreichen bei den Community Apps.

## Anti-Ziele

- Irgendeine von den Apps beobachtbare Abweichung zum Compose-Stack: andere Statuscodes, fehlende `apikey`-Prüfung, andere Discovery-Antwort.
- Datenverlust oder unsauberes Herunterfahren von Postgres beim Stoppen des Containers.
- Secrets in Logs, im Image oder in der Vorlage. Schlüssel werden nur in `/config` erzeugt.
- Ein Image, das als root mehr darf als nötig: Dienste laufen unter eigenen Benutzern, soweit die Basis-Images das erlauben.

## Ansätze

- **1 – All-in-One mit s6 (gewählt).** Original-Programme aus den offiziellen Images per Multi-Stage-Build in ein gemeinsames Image, überwacht von s6. Kombiniert mit Stufe B.
- **2 – Master-Container mit Docker-Socket.** Software 1:1, aber Unraid zeigt trotzdem viele Container, und der Socket-Zugriff entspricht root auf dem Host. Verworfen.
- **3 – Compose plus Docker-Ordner.** Kein Weg in die Community Apps. Verworfen.

## Vom Nutzer entschieden

- All-in-One-Container.
- Ohne Qualitätsverlust.
- Zusätzlich ARM, soweit möglich (arm64 ja, armv7 nicht möglich).
- Stufe B wurde empfohlen und nicht widersprochen.

## Meine Festlegungen (korrigierbar)

- **Image-Basis:** supabase/postgres (Alpine, Postgres aus Nix, enthält die nötigen Postgres-Erweiterungen; die letzte Stufe des AIO-Images ist genau dieses Image). Die anderen Programme kommen aus ihren offiziellen Images. Node für Storage kommt aus dem offiziellen Node-Image mit gleicher Hauptversion wie im Storage-Image.
- **Ports:** standardmäßig ein HTTP-Port (Vorschlag 8080 → im Container 80). Im HTTPS-Modus 80 und 443.
- **Image-Name:** `ghcr.io/arrgh106/tivio-aio`. Das bisherige `ghcr.io/arrgh106/tivio` bleibt das reine Tivio-Dienst-Image für Compose. Beide werden öffentlich gemacht; das schaltet der Nutzer in GitHub frei oder ich per `gh`, nach Rückfrage.

## Dem Umsetzer überlassen

- Die genaue s6-Dienststruktur, Abhängigkeiten und Startreihenfolge: db → Migrationen → auth/rest/storage/functions → tivio → caddy.
- Die Health-Check-Logik.
- Wie Caddy die `apikey`-Prüfung identisch zu Kong abbildet. Die Wahrheit ist das heutige Kong-Verhalten laut `volumes/api/kong.yml`, belegt durch Tests.
- Die Struktur unter `/config`.

## Klärungen nach der Builder-Prüfung (meine Festlegungen, korrigierbar)

1. **Schlüssel beim Umzug.**
   - Beim Erststart übernimmt der Container vorhandene Secrets, wenn eine `/config/import.env` existiert oder die Werte als Umgebungsvariablen gesetzt sind:
     - `JWT_SECRET`, `ANON_KEY`, `SERVICE_ROLE_KEY`, `TIVIO_SECRET_KEY`, `POSTGRES_PASSWORD`;
     - sowie alle weiteren aus der Compose-`.env`.
   - Nur fehlende Schlüssel werden neu erzeugt.
   - `restore` prüft, ob die Backup-Schlüssel zu den aktuellen passen (Fingerprint im Manifest). Wenn nicht, bricht es mit klarer Meldung ab.
   - Der Umzug des eigenen Servers übernimmt die `.env`-Secrets. Angemeldete Geräte bleiben angemeldet, gespeicherte Zugänge bleiben lesbar.
2. **Kong-Verhalten.**
   - Nachgebildet wird alles, was der heutige Compose-Stack nach außen zeigt:
     - offene und `apikey`-geschützte Routen mit ACL;
     - die Authorization-Umschreibung;
     - das Entfernen leerer Authorization-Header für Storage;
     - CORS;
     - Statuscodes und Fehlerkörper von 401 und 403.
   - Unterstützt wird der Schlüsseltyp, den unser Setup erzeugt (HS256 anon/service). Opake `sb_…`-Schlüssel und `JWT_KEYS`/JWKS sind in v1 nicht dabei; die Doku sagt das.
   - Kong-eigene Header (`Via`, `X-Kong-*`) gehören nicht zum Verhalten und werden nicht nachgebaut.
   - Die Kong-Routen `/pg`, `/api/mcp` und Dashboard (Studio) entfallen, wie Studio.
3. **Interne Aufrufe.** Tivio und die Edge Functions rufen einen internen Caddy-Listener nur auf Loopback auf, mit denselben Regeln wie heute `kong:8000`. Kein Umweg über die öffentliche URL, wegen der bekannten NAT-Loopback-Falle.
4. **Launcher-Funktionen im AIO:**
   - `doctor`, `backup`, `restore`, `credentials`, `import-account` (Übernahme aus der offiziellen Nuvio-Cloud);
   - Avatar-Seeding und Katalog-URL;
   - Domainwechsel: Die Variable ist bei jedem Start maßgeblich, auch für Issuer und Discovery. Die Doku warnt, dass sich Geräte danach neu anmelden müssen.
   - Studio und Realtime entfallen. Smoke-Tests, die nur diese prüfen, laufen gegen AIO nicht; alle anderen laufen.
5. **imgproxy bleibt drin.** Wir können nicht ausschließen, dass Apps `/storage/v1/render/image/…` nutzen, und „ohne Qualitätsverlust“ hat Vorrang. Die Bildtransformation bleibt also eingeschaltet.
   - `/realtime/v1/*` antwortet wie heute bei abgeschaltetem Realtime.
   - Stufe B heißt damit: Kong, Supavisor, Studio und Realtime entfallen.
6. **Rechte unter `/config`.**
   - Postgres läuft unter seinem eigenen Benutzer. Das Datenverzeichnis gehört ihm, mit Modus 0700; der pgsodium-Schlüssel liegt persistent in `/config`.
   - `PUID`/`PGID` gelten für Backups, Exporte und lesbare Konfigurationsdateien.
   - Doku und Vorlage empfehlen einen Pfad auf Cache oder Disk (`/mnt/cache/appdata/…`), nicht `/mnt/user` (FUSE).
7. **Unraid-Vorlage:** standardmäßig Proxy-Modus, ein Port. Der HTTPS-Modus mit 80/443 (eigene IP oder Host-Netz) steht nur in der Doku.
8. **Weitere Einstellungen.** Jede Umgebungsvariable der Compose-`.env` (z. B. SMTP, `DISABLE_SIGNUP`, Ratenlimits, MFA) kann als Container-Variable oder in `/config/overrides.env` gesetzt werden. Die Vorlage zeigt die wichtigsten; die Doku listet alle.
9. **Tests.**
   - Die Smoke-Tests dürfen parametrisiert werden (Exec-Wrapper, Schlüssel aus `/config`).
   - Ihre Erwartungen und Prüfungen bleiben unverändert: Dieselben Asserts müssen gegen Compose und AIO grün sein.

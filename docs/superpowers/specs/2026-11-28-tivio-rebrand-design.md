# Tivio-Umbenennung, README und Doku-Website – Entwurf

Stand: 2026-11-28. Vorgänger: `2026-11-27-haushaltsquellen-design.md` (Tivio-Dienst, in `main` seit 23b5380).

## Warum

Der Fork heißt Tivio und ist inzwischen ein eigenes Produkt: ein Haushalts-Backend für die Nuvio-Apps mit eigener Verwaltungsoberfläche und ohne Debrid, Torrent oder Usenet. Repo, Befehle und Doku sprechen aber noch von „Nuvio self-host“. Der Nutzer will das Repo vollständig auf Tivio umstellen, mit einer modernen Darstellung (README und Doku-Website). Ziel ist auch, es später in den Unraid Community Apps anzubieten.

## Ziele

1. **Darstellung**
   - README auf Englisch mit deutscher Fassung (`README.de.md`). Es enthält:
     - Logo mit hellem und dunklem Motiv (`<picture>`), Badges, einen Einzeiler und Screenshots (Desktop und Handy, hell und dunkel);
     - Funktionen, Schnellstart, Architekturdiagramm (Mermaid), Links zur Doku;
     - Herkunft und Lizenz.
   - Die GitHub-Beschreibung, die Themen und die Homepage (Pages-URL) werden gesetzt.
2. **Doku-Website**
   - Astro **Starlight**, zweisprachig: Englisch als Standard unter `/`, Deutsch unter `/de/`.
   - Mit Suche (Pagefind, eingebaut), hellem und dunklem Modus und Tivio-Farben und -Logo.
   - Sie wird per GitHub Action bei jedem Push auf `main` gebaut, der `docs-site/**` oder `docs/**` ändert, und auf GitHub Pages veröffentlicht: `https://arrgh106.github.io/Tivio/`.
   - Die Inhalte entstehen aus den bestehenden `docs/*.md`, neu gegliedert:
     - Einstieg: Was ist Tivio?, Schnellstart.
     - Installation: Docker Compose, externer Proxy (NPM), Unraid.
     - Bedienung: Konten und Profile, Quellen (Jellyfin, Plex, Xtream), Angebote, Verwaltung, Apps verbinden.
     - Betrieb: Backup und Wiederherstellung, Update, Fehlersuche.
     - Referenz: Einstellungen (`.env`), Architektur, Sicherheit.
     - Upgrade von Nuvio self-host.
   - `docs/` behält die Entwicklerdoku (`superpowers/`, Architektur). Die Nutzerdoku lebt danach in `docs-site/`. Die alten Dateien werden entfernt oder auf die Website verwiesen, damit es keine doppelte Doku gibt.
3. **Technik**
   - **Befehl:** `./nuvio` wird zu `./tivio`. `./nuvio` bleibt als dünne Weiterleitung mit Hinweis (Abwärtskompatibilität, eine Version lang).
   - **Compose:** Projektname `tivio`. Container heißen `tivio-<dienst>-1`. Der Gateway-Alias ist `tivio-gateway`; `nuvio-gateway` bleibt als zweiter Alias.
   - **Einstellungen:** Alle `NUVIO_*`-Variablen in `.env`, Compose und Skripten heißen jetzt `TIVIO_*`. Liest der Befehl eine alte `NUVIO_*`-Variable, übernimmt er sie. `./tivio up`/`setup` schreibt die `.env` einmalig um (mit Sicherungskopie) und meldet das.
   - **Volumes:** Benannte Volumes (`storage-data`, `db-config`, `deno-cache`) bekommen ihren Namen über `TIVIO_VOLUME_PREFIX`. Standard für Neuinstallationen ist `tivio`. Die Migration einer bestehenden Installation setzt `TIVIO_VOLUME_PREFIX=nuvio`, damit die vorhandenen Daten weiterbenutzt werden. Nichts wird kopiert. Die Datenbank liegt ohnehin als Bind-Mount in `volumes/db/data` und ist nicht betroffen.
   - **Proxy-Netz:** Der Standard für Neuinstallationen ist `tivio-proxy`. Die Migration übernimmt den bisherigen Netznamen in `TIVIO_PROXY_NETWORK`, damit NPM ohne Zutun weiter verbunden bleibt.
   - **Backups:** Sie heißen `tivio-<zeit>-<id>`. `restore` akzeptiert auch alte `nuvio-*`-Sicherungen.
   - **CI, Tests, Smoke-Skripte** werden auf die neuen Namen umgestellt.

## Nicht-Ziele

- **Datenbank:** keine Umbenennung der Supabase-Funktionen, Tabellen oder Migrationsdateien im Schema `public`. Das ist die API der Nuvio-Apps, sie muss genau so bleiben. Auch Kommentare in alten Migrationen bleiben unverändert.
- **Edge Functions:** Die Pfade und Namen, die die Apps aufrufen, bleiben.
- **Einzel-Container und Community-Apps-Vorlage:** nicht Teil dieses Schritts. Die Doku bekommt nur eine Seite „Unraid“ für den heutigen Weg.
- **tvOS-App:** wird nicht verändert.

## Anti-Ziele (wäre ein Fehlschlag, auch wenn es technisch läuft)

- Die bestehende Installation verliert Daten (Storage, DB-Konfiguration, Sicherungen) oder kommt nach dem Umzug nicht mehr hoch.
- Die Nuvio-Apps finden den Server nicht mehr, oder Sync bricht.
- Es entsteht der Eindruck, Tivio sei ein offizielles Nuvio-Produkt, oder die Herkunft und Lizenz werden verschleiert. Apache-2.0-`NOTICE` und Herkunftsangabe bleiben. Nuvio wird nur beschreibend genannt („works with the Nuvio apps“, „based on Nuvio self-host“). Es wird kein Nuvio-Logo verwendet.
- Echte Haushaltsdaten (E-Mails, Namen, Adressen) erscheinen in Screenshots.

## Ansätze

- **A – Alles in einem Schritt, mit Kompatibilitätsschicht** (gewählt): Die neuen Namen werden überall eingeführt. Alte Befehle, Variablen, Volumes und Netze werden erkannt und übernommen. Die bestehende Installation zieht in einem geplanten Wartungsfenster um.
- **B – Nur Oberfläche umbenennen, Technik intern lassen.** Das wäre am billigsten. Der Nutzer hat ausdrücklich „alles inkl. Technik“ gewählt.
- **C – Harte Umbenennung ohne Übernahme.** Einfacher Code, aber jede bestehende Installation (auch die eigene) müsste von Hand umgezogen werden. Das verstößt gegen das Anti-Ziel Datenverlust.

## Entscheidungen des Nutzers

- Vollständige Umbenennung inklusive Technik.
- README modern, zusätzlich eine Doku-Website.
- Sprache: Englisch und Deutsch, Englisch als Standard.

## Meine Festlegungen (korrigierbar)

- Doku-Werkzeug: Astro Starlight. Es ist modern, bringt Zweisprachigkeit und Suche mit, und Node wird nur in CI gebraucht.
- Screenshots kommen aus der lokalen Vorschau mit Beispieldaten (Haushalt „Familie Beispiel“, Profile „Anna“, „Ben“, „Kinder“; Quellen „Jellyfin“, „Plex“). Sie zeigen Desktop und Handy, hell und dunkel, und liegen unter `docs-site/src/assets/screenshots/`.
- Logo: Der vorhandene Tivio-Schriftzug (`assets/tivio-wordmark.svg`) wird für hell und dunkel eingefärbt. Dazu kommt ein kleines Icon (der Punkt auf dem „i“) als Favicon.
- Repo-Name `Arrgh106/Tivio` bleibt. GitHub Pages wird über die Action aktiviert.
- Der Umzug des Servers ist eine eigene letzte Aufgabe mit angekündigtem Wartungsfenster:
  - Backup, Umzug mit `TIVIO_VOLUME_PREFIX=nuvio` und dem bisherigen Netz `nuvio-proxy`.
  - NPM-Ziel auf `tivio-gateway`.
  - `/boot/config/custom/tivio-backup.sh` und `npm-bridge-connect.sh` werden angepasst (`./tivio`, Container-Namen).
  - Prüfung: Login, Sync, Stream.

## Dem Umsetzer überlassen

- Genaue Gliederung und Formulierung der Doku-Seiten (Inhalt fachlich aus den bestehenden `docs/`).
- Wie die Übernahme alter Variablen im Shell-Skript gelöst ist (eine Funktion, getestet über `tests/`).
- Die Badges (Lizenz, CI-Status, Image, Docs).

## Änderung 2026-11-28: klarer Schnitt (Nutzerentscheidung)

> „Diese alten Nuvio-Sachen können ruhig weg. Wir machen jetzt einfach einen klaren Cut und starten damit komplett neu. Da muss jetzt also auch nicht irgendwie Rücksicht drauf genommen werden.“

Damit entfällt die Kompatibilitätsschicht aus „Ziele 3“ und den Anti-Zielen zur Übernahme:
- **Entfällt im Code:** die Weiterleitung `./nuvio`, die automatische Übernahme von `NUVIO_*` aus `.env`, `TIVIO_VOLUME_PREFIX`, der Alias `nuvio-gateway`, das Wegräumen alter `nuvio`-Container und der Hinweis, dass Restore `nuvio-*`-Backups akzeptiert.
- **Feste Namen:** Volumes heißen fest `tivio_*`, das Netz `tivio-proxy`, der Alias nur `tivio-gateway`.
- **Doku und Tests:** Die Doku-Seiten „Upgrade from Nuvio self-host“ und alle Upgrade-Abschnitte im README fallen weg. Die Tests zur Übernahme (`unit-env-migration.sh`, `smoke-tivio-upgrade.sh`, Restore eines `nuvio-*`-Backups) werden entfernt.
- **Unverändert bleibt** alles, was die Nuvio-Apps ansprechen: Datenbankfunktionen und -schemata, Edge-Function-Pfade, `/.well-known/nuvio`, `"service":"nuvio"`, App-Werte wie `NUVIO_SYNC`. Sonst finden die Apps den Server nicht mehr. Das Anti-Ziel bleibt: Die Apps müssen weiter funktionieren.
- **Herkunftsangabe und Nicht-Verbunden-Hinweis** (NOTICE, README) bleiben, weil die Apache-Lizenz sie verlangt.
- **Eigene Installation:** Der Umzug ist jetzt eine einmalige Handarbeit in Task 9. Die Daten der Volumes werden von `nuvio_*` nach `tivio_*` kopiert, das Netz `tivio-proxy` angelegt, NPM umgehängt (Ziel `tivio-gateway`) und die `.env` umgeschrieben. Die DB liegt als Bind-Mount vor und bleibt, wo sie ist.

## Änderung 2026-11-28 (2): so viel Tivio wie möglich (Nutzerentscheidung)

> „nuvio als bucket-name kann doch auch, hier ist ja erst kaum was passiert, kann man ja neu machen. so viel auf tivio umstellen wie geht“; auf Nachfrage auch die internen Datenbank-Schemata („Ja, wirklich alles“), mit frischer Datenbank auf dem eigenen Server.

**Umbenannt wird alles, was die Nuvio-Apps nicht selbst ansprechen:**
- Storage `GLOBAL_S3_BUCKET` und `STORAGE_TENANT_ID`;
- die Caddy-Antwort auf `/health`;
- der Kong-Dienstname `nuvio-discovery`;
- die Schemata `nuvio_private` und `nuvio_migrations` sowie interne Funktionen und Einstellungen mit `nuvio`-Namen. Die Grund-Migration wird dafür umgeschrieben.
- Anzeigetexte.

**Bleibt, weil die Apps es abfragen:**
- `/.well-known/nuvio` mit `"service":"nuvio"`;
- alle Funktionen in `public`, die über PostgREST/RPC erreichbar sind, mit ihren Namen;
- die Pfade und Namen der Edge Functions;
- App-Werte wie `NUVIO_SYNC` und die Client-Namen „Nuvio TV“ usw.;
- die Standard-Katalog-URL von nuvio.tv (ein echter Fremddienst).

**Der eigene Server** startet mit frischer Datenbank. Das alte DB-Verzeichnis bleibt als Rückfall liegen. Konto, Profile und Quellen werden neu angelegt, die Apps melden sich neu an.

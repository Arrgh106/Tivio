---
title: Einstellungen
description: Die TIVIO_*-Einstellungen in der .env und die übrigen Einstellungen, die für Tivio wichtig sind.
---

Alle Einstellungen stehen in der `.env` im Checkout. `./tivio setup` legt sie
aus `.env.example` an und erzeugt die Geheimnisse. Nach einer Änderung startest
du `./tivio up`. Committe die `.env` nie.

Im [All-in-One-Container](/Tivio/de/install/all-in-one/) sind dieselben
Einstellungen Container-Variablen (zum Beispiel `TIVIO_DOMAIN`,
`TIVIO_PROXY_MODE`, `TIVIO_PUBLIC_URL`, `TIVIO_BOOTSTRAP_ADMIN_EMAIL`,
`TMDB_API_KEY`, `TZ` als Zeitzone) oder Zeilen in `/config/overrides.env`. Die
reinen Compose-Einträge unten (`COMPOSE_FILE`, Ports, `TIVIO_PROXY_NETWORK`,
`*_IMAGE`) gelten dort nicht. Im Proxy-Modus ist `TIVIO_PROXY_HOPS` `2`, im
HTTPS-Modus `1`, automatisch gesetzt.

## Installation

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `TIVIO_PROXY_MODE` | `local` | `local`, `bundled` oder `external`. Wird von `setup` und `set-domain` geschrieben. |
| `TIVIO_DOMAIN` | `localhost` | Öffentlicher Hostname. Wird von `setup --domain` und `set-domain` geschrieben. |
| `TIVIO_PROXY_PORT` | `8080` | Modus mit externem Proxy: Loopback-Port des HTTP-Gateways (`--proxy-port`). |
| `TIVIO_PROXY_NETWORK` | `tivio-proxy` | Modus mit externem Proxy: Docker-Netz, das mit einem Proxy in Docker geteilt wird. Nur Buchstaben, Ziffern, `_`, `.` und `-`. |
| `TIVIO_PROXY_HOPS` | `1` | Reverse Proxys vor Tivio, siehe [unten](#tivio_proxy_hops). |
| `TIVIO_PORT` | `3000` | Nur im lokalen Modus: Loopback-Port der Weboberfläche. |
| `TIVIO_IMAGE` | aus `versions.env` (`tivio:local`) | Image des Tivio-Dienstes, ein lokaler Build von `services/tivio` (Tivio wird nur als All-in-One-Image veröffentlicht). Alle Image-Versionen stehen in `versions.env`; eine `*_IMAGE`-Zeile in der `.env` überschreibt eine davon. |
| `COMPOSE_FILE` | `compose.yml:compose.local.yml` | Compose-Dateien des Installationsmodus. Wird von `setup` und `set-domain` geschrieben. |

## Tivio-Dienst

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `TIVIO_SECRET_KEY` | erzeugt | 64 Hex-Zeichen, AES-256-GCM-Schlüssel für gespeicherte Zugangsdaten der Quellen und das Sitzungs-Cookie. **Niemals ändern.** Mit einem anderen Schlüssel lassen sich die verschlüsselten Daten in der Datenbank und in Sicherungen nicht mehr lesen. |
| `TIVIO_DB_PASSWORD` | erzeugt | Passwort der Datenbankrolle `tivio_app`. Wird von `./tivio configure` (und `./tivio up`) gesetzt. |
| `TIVIO_BOOTSTRAP_ADMIN_EMAIL` | leer | Vorhandenes Konto, das beim Start Super-Admin wird. Es muss bestätigt und darf nicht gesperrt sein. Leere die Variable, sobald es einen Admin gibt. |
| `TIVIO_TIMEZONE` | `Europe/Berlin` | IANA-Zone, in der die Weboberfläche alle Zeiten anzeigt und annimmt. Gespeichert und übertragen wird UTC. Ein unbekannter Name verhindert den Start. |
| `TMDB_API_KEY` | leer | API-Schlüssel für TMDB v3. Rechnet die IMDb-IDs, die die Apps schicken, bei der Titelsuche in TMDB-IDs um. Optional. |

`./tivio up` erzeugt `TIVIO_SECRET_KEY` und `TIVIO_DB_PASSWORD`, wenn sie
fehlen, und ändert vorhandene Werte nie.

`TIVIO_ALLOW_PRIVATE_SOURCES=true` (Standard `false`) erlaubt den Quellen
jedes Kontos, private Adressen zu erreichen. Jedes Konto könnte deinen Server
dann Anfragen in dein lokales Netz schicken lassen. Es ist keine
`.env`-Einstellung: `compose.yml` reicht sie absichtlich nicht an den
Container weiter, eine Zeile in der `.env` wirkt nicht. Setzen lässt sie sich
nur mit einer Compose-Override-Datei. Siehe
[Private Adressen allen Konten erlauben](/Tivio/de/guides/sources/#private-adressen-allen-konten-erlauben).
Quellen von Admins dürfen LAN-Adressen auch ohne sie nutzen.

### `TIVIO_PROXY_HOPS`

Tivio begrenzt fehlgeschlagene Anmeldungen und Einladungsversuche pro
Client-IP. Hinter Reverse Proxys liest es die Client-IP aus
`X-Forwarded-For`, an das jeder Proxy die Adresse anhängt, von der er die
Anfrage bekommen hat. Der Wert gibt an, wie viele Proxys vor Tivio sitzen,
Caddy mitgezählt:

- mitgeliefertes Caddy: `1` (geschrieben von `./tivio setup --domain …`)
- externer Proxy vor Caddy (Nginx Proxy Manager, Traefik, Nginx …): `2`
  (geschrieben von `--proxy external`)
- lokaler Modus: immer `0`, es gibt keinen Proxy (`compose.local.yml`)

Hängen weitere Proxys in der Kette, zum Beispiel ein CDN, zähl pro Proxy eins
dazu, starte `./tivio up` und stell sicher, dass jeder davon an
`X-Forwarded-For` anhängt. Ist der Wert zu klein, teilen sich alle Clients die
Adresse eines Proxys, und die Fehlversuche eines Clients sperren alle aus. Ist
er zu groß, können Clients ihre Adresse fälschen. `./tivio set-domain`
schreibt den Wert für den gewählten Modus neu.

## Übernahme aus der Nuvio Cloud

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `TIVIO_CLOUD_URL` | `https://api.nuvio.tv` | Offizielle Nuvio Cloud, die Quelle von `./tivio import-account`. |
| `TIVIO_CLOUD_PUBLISHABLE_KEY` | öffentlicher Schlüssel | Der Publishable Key der Cloud. Öffentliche Client-Konfiguration, kein Geheimnis. |
| `IMPORT_ACCOUNT_AFTER_UP` | `false` | Den Import nach dem nächsten `./tivio up` ausführen (`setup --import-account`). |

## Registrierung und Anmeldung

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `DISABLE_SIGNUP` | `true` | Schaltet die öffentliche Registrierung von GoTrue aus. Auf einer öffentlichen Domain Pflicht. Blockiert auch anonyme Anmeldungen. |
| `ENABLE_ANONYMOUS_USERS` | `false` | Anonyme Anmeldungen, die die QR-Anmeldung der TV-App braucht. Siehe [Apps verbinden](/Tivio/de/guides/connect-apps/#mit-e-mail-und-passwort-anmelden). |
| `ENABLE_EMAIL_SIGNUP` | `true` | Auf `true` lassen: Es schaltet auch die Anmeldung mit E-Mail und Passwort ein. |
| `ENABLE_EMAIL_AUTOCONFIRM` | `true` | Bestätigt neue E-Mail-Adressen automatisch, solange kein SMTP eingerichtet ist. |
| `PASSWORD_MIN_LENGTH` | `10` | Mindestlänge für Passwörter bei GoTrue. In Tivio gesetzte Passwörter brauchen immer 10 Zeichen. |
| `JWT_KEYS` | leer | Leer lassen. Tivio prüft Tokens nur mit `JWT_SECRET` (HS256) und startet sonst nicht. |
| `SMTP_*` | Platzhalter | Mailserver für die eigenen Mails von GoTrue. Setz ihn und `ENABLE_EMAIL_AUTOCONFIRM=false`, um Bestätigungs- und Wiederherstellungsmails zu verschicken. |

## Weitere Einstellungen

| Variable | Bedeutung |
| --- | --- |
| `DEFAULT_CATALOG_URL` | Standardkatalog der Installation (`setup --catalog-url`). |
| `SUPABASE_PUBLIC_URL`, `API_EXTERNAL_URL`, `SITE_URL` | Öffentliche URLs, geschrieben von `setup` und `set-domain`. |
| `POSTGRES_PASSWORD`, `JWT_SECRET`, `ANON_KEY`, `SERVICE_ROLE_KEY`, … | Von `setup` erzeugt. `ANON_KEY` ist der Publishable Key für die Apps. Alle anderen bleiben auf dem Server. |

Die übrigen Einstellungen in `.env.example` konfigurieren die Supabase-Dienste
und müssen selten geändert werden.

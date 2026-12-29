---
title: Einstellungen
description: Jede Einstellung des Tivio-Containers, ihr Standardwert und wo du sie setzt.
---

## Woher die Einstellungen kommen

Der Container liest seine Einstellungen aus vier Quellen. Spätere gewinnen:

1. die Standardwerte des Images (`aio/defaults.env` im Repository, die Werte
   in den Tabellen unten) und die Werte, die aus Proxy-Modus und öffentlicher
   Adresse folgen;
2. `/config/imported.env`: die Einstellungen einer `import.env`, die beim
   ersten Start übernommen wurden (siehe
   [Auf einen anderen Host umziehen](/Tivio/de/operations/backup-restore/#auf-einen-anderen-host-umziehen));
3. `/config/overrides.env`: eine Zeile `KEY=value` je Eintrag, von dir
   geschrieben;
4. Container-Variablen mit demselben Namen (die Unraid-Vorlage, `-e`, das
   `environment` einer `compose.yml`).

Nur die Namen auf dieser Seite zählen. Jeder andere Name in `overrides.env`
oder `import.env` wird mit einer Warnung im Log übersprungen, und andere
Container-Variablen erreichen die Dienste nicht. Starte den Container nach
einer Änderung neu (bei Container-Variablen: erstelle ihn neu, das macht
Unraid bei **Apply**).

Geheimnisse sind keine Einstellungen: Der Container erzeugt sie beim ersten
Start und bewahrt sie in `/config/secrets.env` auf (siehe
[Geheimnisse](#geheimnisse)).

## Container

Diese liest der Container selbst, nur als Container-Variablen.

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `PUID` | `99` | Benutzer-ID, der `/config` und seine Dateien gehören (Unraid: `nobody`). |
| `PGID` | `100` | Gruppen-ID von `/config` (Unraid: `users`). |
| `TZ` | leer | Zeitzone; dient als `TIVIO_TIMEZONE`, wenn das nicht gesetzt ist. |

## Öffentliche Adresse und Proxy

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `TIVIO_DOMAIN` | keiner | Öffentlicher Hostname, zum Beispiel `tivio.example.com`, ohne `https://`. Setze ihn oder `TIVIO_PUBLIC_URL`. |
| `TIVIO_PUBLIC_URL` | keiner | `scheme://host[:port]` ohne Pfad, wenn die öffentliche URL nicht `https://TIVIO_DOMAIN` ist, zum Beispiel `http://192.168.1.10:8080` ohne Domain. |
| `TIVIO_PROXY_MODE` | `external` | `external`: hinter einem Reverse Proxy auf Container-Port `80`. `bundled`: HTTPS über das mitgelieferte Caddy auf `80`/`443` mit einem Zertifikat für `TIVIO_DOMAIN`, siehe [HTTPS-Modus](/Tivio/de/install/all-in-one/#https-modus). |
| `TIVIO_PROXY_HOPS` | `2` (external), `1` (bundled) | Reverse Proxys vor Tivio, siehe [unten](#tivio_proxy_hops). |

Domain oder URL werden bei jedem Start ausgewertet. Eine Änderung ändert den
Aussteller aller Tokens, danach müssen sich alle Geräte neu anmelden.

Aus der öffentlichen URL leitet der Container bei jedem Start
`SUPABASE_PUBLIC_URL`, `API_EXTERNAL_URL`, `SITE_URL`,
`ADDITIONAL_REDIRECT_URLS`, `MAILER_EXTERNAL_HOSTS`, `WEBAUTHN_RP_ID` und
`WEBAUTHN_RP_ORIGINS` ab. Auch das sind Einstellungen, ein Wert in
`overrides.env` oder eine Container-Variable würde also gewinnen, aber es gibt
keinen Grund, sie zu setzen.

### `TIVIO_PROXY_HOPS`

Tivio begrenzt fehlgeschlagene Anmeldungen und Einladungsversuche je
Client-IP. Hinter Reverse Proxys liest es die Client-IP aus `X-Forwarded-For`,
an das jeder Proxy die Adresse anhängt, von der er die Anfrage bekommen hat.
Der Wert sagt, wie viele Proxys vor Tivio stehen, das eigene Caddy des
Containers eingeschlossen:

- `TIVIO_PROXY_MODE=external` (Nginx Proxy Manager, Traefik, Nginx … vor
  Caddy): `2`
- `TIVIO_PROXY_MODE=bundled` (Caddy allein): `1`
- kein Reverse Proxy vor dem Port des Containers (`TIVIO_PUBLIC_URL` zeigt
  direkt auf den Container): setze `1`

Sind weitere Proxys hintereinander geschaltet, zum Beispiel ein CDN, zähl für
jeden einen dazu und sorge dafür, dass jeder an `X-Forwarded-For` anhängt. Ein
zu kleiner Wert lässt alle Clients die Adresse eines Proxys teilen, dann
sperren die Fehlversuche eines Clients alle aus. Ein zu großer Wert lässt
Clients ihre Adresse fälschen. Dasselbe passiert, wenn Clients den Port des
Containers am Proxy vorbei erreichen; halte ihn deshalb für sie geschlossen,
siehe
[Hinter einem vorhandenen Reverse Proxy](/Tivio/de/install/external-proxy/#client-adressen).

## Tivio

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `TIVIO_TIMEZONE` | `Europe/Berlin` (oder `TZ`) | IANA-Zone, in der die Weboberfläche alle Zeiten zeigt und annimmt. Gespeichert und übertragen wird UTC. Ein unbekannter Name verhindert den Start. |
| `TMDB_API_KEY` | leer | TMDB-API-Schlüssel (v3). Ordnet die IMDb-IDs der Apps beim Suchen von Titeln TMDB-IDs zu. Optional; letzter Rückfall, wenn weder das Profil noch Root (**Verwaltung → Integrationen**) noch Profil 1 einen TMDB-Schlüssel hat. |
| `RUST_LOG` | leer: `info` | Log-Filter, nur zur Fehlersuche, zum Beispiel `tivio=debug`. Debug-Logs sind sehr ausführlich, entferne die Variable danach wieder. Die Logs von Tivio enthalten nie Schlüssel oder Tokens. Erlaubt sind nur Buchstaben, Ziffern und `_ = , : . -`; jeder andere Wert wird mit einer Warnung im Container-Log ignoriert. |
| `TIVIO_GEO_DB` | `/usr/share/tivio/dbip-country-lite.mmdb` | Offline-Länder-Datenbank (DB-IP Lite Country, mmdb) für die Geosperre der [Mediathek](/Tivio/de/guides/sources/#mediathek). Das Image bringt sie mit; setze die Variable nur, um eine andere Datei zu verwenden. Ohne lesbare Datei bleibt das Land eines Geräts unbekannt und die Mediathek bietet ihre Streams mit Hinweis an. |
| `TIVIO_MEDIATHEK_LIST_URL` | `https://liste.mediathekview.de/Filmliste-akt.xz` | Woher Tivio die Filmliste der Mediathek abruft. Für Tests; unverändert lassen. |
| `TIVIO_TERMS_URL` | leer: `https://arrgh106.github.io/Tivio/de/terms/` | Wohin `<öffentliche Adresse>/terms` weiterleitet (die Apps verlinken es bei der Registrierung). Eine `http(s)`-Adresse; alles andere verhindert den Start. Ohne Einstellung die [Projektseite](/Tivio/de/terms/), die erklärt, dass der Server nicht zum Tivio-Projekt gehört und du als Betreiber verantwortlich bist; als Betreiber solltest du eigene Bedingungen veröffentlichen. Unter Unraid: **Terms page (optional)**. |
| `TIVIO_PRIVACY_URL` | leer: `https://arrgh106.github.io/Tivio/de/privacy/` | Wohin `<öffentliche Adresse>/privacy` weiterleitet (die Apps verlinken es unter Einstellungen → Über). Wie `TIVIO_TERMS_URL`; ohne Einstellung die [Projektseite](/Tivio/de/privacy/) mit demselben Hinweis. Unter Unraid: **Privacy page (optional)**. |

Das Root-Konto braucht keine Einstellung: Es wird in der Weboberfläche mit dem
Einrichtungscode aus dem Container-Log eingerichtet, siehe
[Erste Einrichtung](/Tivio/de/guides/administration/#erste-einrichtung). Das
frühere `TIVIO_BOOTSTRAP_ADMIN_EMAIL` gibt es nicht mehr und wird ignoriert;
entferne es aus den Container-Einstellungen.

Die Kachelbilder, die Tivio für Sammlungsordner aus einem Logo erzeugt
(siehe [Sammlungen](/Tivio/de/guides/administration/#sammlungen)), liegen in
`/config/tivio/tiles`. Das setzt der Container selbst
(`TIVIO_TILE_CACHE_DIR`, keine Einstellung dieser Seite); der Ordner ist ein
Zwischenspeicher: Löschen schadet nicht, Tivio zeichnet die Bilder neu, wenn
die Apps sie abrufen.

Nur Root-Quellen dürfen private Adressen (LAN) erreichen. Der Container hat
keine Einstellung, die das für alle Konten aufhebt, siehe
[Welche Adressen Tivio erreichen darf](/Tivio/de/guides/sources/#welche-adressen-tivio-erreichen-darf).

## Heimnetz-Wiedergabe

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `TIVIO_HOME_NETWORKS` | leer | Weitere Netze, die als Heimnetz gelten, in CIDR-Schreibweise und durch Kommas getrennt, zum Beispiel `2001:db8:1234::/48` (ein IPv6-Präfix) oder `2001:db8:1234::/48, 203.0.113.0/29`. Optional. Unter Unraid: das Feld **Home networks (optional)** unter **Weitere Einstellungen anzeigen**. |

Private Adressen und die eigene öffentliche IP (die DNS-Antwort für den Host
von `TIVIO_PUBLIC_URL`) gelten immer als Heimnetz; `TIVIO_HOME_NETWORKS`
ergänzt sie und schränkt sie nie ein. Ein Eintrag, der kein Netz in
CIDR-Schreibweise ist, verhindert den Start. Siehe
[Heimnetz-Wiedergabe](/Tivio/de/guides/home-network/#wie-tivio-das-heimnetz-erkennt).

## Übernahme aus der Nuvio Cloud

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `TIVIO_CLOUD_URL` | `https://api.nuvio.tv` | Offizielle Nuvio Cloud, die Quelle von `tivio import-account`. |
| `TIVIO_CLOUD_PUBLISHABLE_KEY` | öffentlicher Schlüssel der Cloud | Der Publishable Key der Cloud. Öffentliche Client-Konfiguration, kein Geheimnis. |

## Registrierung und Anmeldung

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `DISABLE_SIGNUP` | `true` | Schaltet die öffentliche Registrierung von GoTrue ab. Auf einer öffentlichen Domain Pflicht. Sperrt auch anonyme Anmeldungen. |
| `ENABLE_ANONYMOUS_USERS` | `false` | Anonyme Anmeldungen, nötig für die QR-Anmeldung der TV-App. Siehe [Apps verbinden](/Tivio/de/guides/connect-apps/#mit-e-mail-und-passwort-anmelden). |
| `ENABLE_EMAIL_SIGNUP` | `true` | Lass es auf `true`: Es schaltet auch die Anmeldung mit E-Mail und Passwort ein. |
| `ENABLE_EMAIL_AUTOCONFIRM` | `true` | Bestätigt neue E-Mail-Adressen automatisch, bis SMTP eingerichtet ist. |
| `ENABLE_PHONE_SIGNUP` | `false` | Registrierung mit Telefonnummer. |
| `ENABLE_PHONE_AUTOCONFIRM` | `false` | Bestätigt Telefonnummern automatisch. |
| `PASSWORD_MIN_LENGTH` | `10` | Mindestlänge von Passwörtern bei GoTrue. In Tivio gesetzte Passwörter brauchen immer 10. |
| `JWT_EXPIRY` | `7200` | Gültigkeit eines Access-Tokens in Sekunden. |
| `AUTH_REFRESH_TOKEN_ROTATION_ENABLED` | `true` | Ein Refresh-Token wird bei jeder Verwendung ersetzt. |
| `AUTH_REFRESH_TOKEN_REUSE_INTERVAL` | `120` | Sekunden, in denen ein ersetzter Refresh-Token noch gilt. |
| `RATE_LIMIT_TOKEN_REFRESH` | `150` | Grenze von GoTrue für Token-Erneuerungen. |
| `RATE_LIMIT_ANONYMOUS_USERS` | `600` | Grenze von GoTrue für anonyme Anmeldungen. |
| `RATE_LIMIT_VERIFY` | `3000` | Grenze von GoTrue für Bestätigungen. |
| `RATE_LIMIT_HEADER` | `X-Forwarded-For` | Header, aus dem GoTrue die Client-Adresse für seine Grenzen nimmt. |
| `MFA_TOTP_ENROLL_ENABLED` | `true` | Konten dürfen eine Authenticator-App hinzufügen. |
| `MFA_TOTP_VERIFY_ENABLED` | `true` | Anmeldung mit einer Authenticator-App. |
| `MFA_MAX_ENROLLED_FACTORS` | `10` | Höchstzahl der Faktoren je Konto. |
| `PASSKEY_ENABLED` | `false` | Passkeys (WebAuthn). |
| `WEBAUTHN_RP_DISPLAY_NAME` | `Tivio` | Name, der bei Passkeys angezeigt wird. |
| `MAILER_SECURE_EMAIL_CHANGE_ENABLED` | `true` | Eine E-Mail-Änderung muss an der alten und der neuen Adresse bestätigt werden. |
| `MAILER_URLPATHS_CONFIRMATION`, `MAILER_URLPATHS_INVITE`, `MAILER_URLPATHS_RECOVERY`, `MAILER_URLPATHS_EMAIL_CHANGE` | `/auth/v1/verify` | Pfade der Links in den Mails von GoTrue. |

## E-Mail

GoTrue verschickt seine eigenen Mails (Bestätigung, Passwort-Wiederherstellung,
E-Mail-Änderung) über SMTP. Die Standardwerte sind Platzhalter, die nichts
verschicken. Um Mails zu verschicken, setze diese Werte und
`ENABLE_EMAIL_AUTOCONFIRM=false`.

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `SMTP_HOST` | `supabase-mail` | Mailserver. |
| `SMTP_PORT` | `2500` | Sein Port. |
| `SMTP_USER` | `fake_mail_user` | Benutzername. |
| `SMTP_PASS` | `fake_mail_password` | Passwort. Leg es in `overrides.env` oder eine maskierte Container-Variable. |
| `SMTP_ADMIN_EMAIL` | `admin@example.com` | Absenderadresse. |
| `SMTP_SENDER_NAME` | `Tivio` | Absendername. |

## Datenbank, Storage und API

Lass diese, wie sie sind, wenn du nicht weißt, warum du sie ändern solltest.

| Variable | Standard | Bedeutung |
| --- | --- | --- |
| `POSTGRES_DB` | `postgres` | Name der Datenbank. Sie lauscht nur im Container. |
| `GLOBAL_S3_BUCKET` | `tivio` | Storage-Bucket der Dateien. |
| `STORAGE_TENANT_ID` | `tivio` | Storage-Tenant. |
| `REGION` | `local` | Storage-Region. |
| `FUNCTIONS_VERIFY_JWT` | `false` | Die Edge Functions prüfen Tokens selbst. |
| `PGRST_DB_SCHEMAS` | `public,storage,graphql_public` | Schemas, die PostgREST veröffentlicht. |
| `PGRST_DB_MAX_ROWS` | `1000` | Höchstzahl der Zeilen je PostgREST-Antwort. |
| `PGRST_DB_EXTRA_SEARCH_PATH` | `public` | Zusätzlicher Suchpfad von PostgREST. |
| `IMGPROXY_AUTO_WEBP` | `true` | imgproxy antwortet mit WebP, wo der Client es annimmt. |

## Nicht unterstützt: leer lassen

Asymmetrische und opake API-Schlüssel werden nicht unterstützt, nur die
HS256-Schlüssel `ANON_KEY` und `SERVICE_ROLE_KEY`. Das API-Gateway startet
nicht, wenn `SUPABASE_PUBLISHABLE_KEY` oder `SUPABASE_SECRET_KEY` gesetzt ist,
und Tivio startet nicht, wenn `JWT_KEYS` gesetzt ist. Lass alle diese leer:
`SUPABASE_PUBLISHABLE_KEY`, `SUPABASE_SECRET_KEY`, `JWT_KEYS`, `JWT_JWKS`,
`ANON_KEY_ASYMMETRIC`, `SERVICE_ROLE_KEY_ASYMMETRIC`.

## Geheimnisse

Der Container bewahrt sie in `/config/secrets.env` auf (Besitzer `PUID`,
Rechte `0600`). Beim ersten Start übernimmt er sie aus Container-Variablen
oder aus `/config/import.env` und erzeugt die fehlenden. Danach gilt die
Datei: Eine Container-Variable mit einem anderen Wert verhindert den Start.

| Geheimnis | Bedeutung |
| --- | --- |
| `TIVIO_SECRET_KEY` | 64 Hex-Zeichen, AES-256-GCM-Schlüssel für die gespeicherten Zugangsdaten der Quellen und das Sitzungs-Cookie. **Ändere ihn nie.** Mit einem anderen Schlüssel lassen sich die verschlüsselten Daten in der Datenbank und in Sicherungen nicht mehr lesen. |
| `TIVIO_DB_PASSWORD` | Passwort der Datenbankrolle `tivio_app`. |
| `JWT_SECRET` | Signiert alle Tokens. |
| `ANON_KEY` | Der Publishable Key für die Apps (`tivio credentials`). Öffentliche Client-Konfiguration. |
| `SERVICE_ROLE_KEY` | Verwaltungsschlüssel. Bleibt auf dem Server. |
| `POSTGRES_PASSWORD` | Passwort der Datenbank-Administratoren (`supabase_admin`, `postgres`). Nur der Datenbankdienst bekommt es. |
| `AUTH_DB_PASSWORD`, `REST_DB_PASSWORD`, `STORAGE_DB_PASSWORD` | Passwörter der Datenbankrollen von Auth (`supabase_auth_admin`), REST-API (`authenticator`) und Storage (`supabase_storage_admin`). Jeder Start setzt sie in der Datenbank. |
| `S3_PROTOCOL_ACCESS_KEY_ID`, `S3_PROTOCOL_ACCESS_KEY_SECRET` | Schlüssel des S3-Protokolls von Storage. |

Sichere `secrets.env` getrennt von den Sicherungen, siehe
[Sichern und wiederherstellen](/Tivio/de/operations/backup-restore/#secretsenv-getrennt-sicher-aufbewahren).

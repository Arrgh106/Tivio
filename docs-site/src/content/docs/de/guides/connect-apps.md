---
title: Apps verbinden
description: Die Nuvio-Apps auf deinen Tivio-Server einstellen und mit E-Mail und Passwort anmelden.
---

Die Nuvio-Apps sprechen mit dem Backend deines Tivio-Servers. Sie brauchen
zwei Werte, die `./tivio credentials` ausgibt:

```text
Backend URL:       https://tivio.example.com
Publishable key:   <generated public key>
```

Der Publishable Key ist öffentliche Client-Konfiguration. Den
Service-Role-Key, die Datenbank-Passwörter und die Studio-Zugangsdaten
behältst du auf dem Server.

## Einen selbst gehosteten Server nutzen

Wähl in der App **Use a self-hosted server** und gib die Backend-URL genau so
ein, wie sie ausgegeben wurde. Unterstützte Apps holen sich den Publishable
Key und die verfügbaren Funktionen dann selbst vom Discovery-Endpunkt:

```text
https://tivio.example.com/.well-known/nuvio
```

```json
{
  "version": 1,
  "service": "nuvio",
  "self_hosted": true,
  "backend_url": "https://tivio.example.com",
  "publishable_key": "<PUBLIC_CLIENT_KEY>",
  "capabilities": {
    "email_password_auth": true,
    "tv_login": true
  }
}
```

Der Endpunkt braucht keine Anmeldung und gibt keine Geheimnisse heraus.

Nimm für Handys und Fernseher die öffentliche HTTPS-Adresse. Die Adressen des
lokalen Modus (`localhost`) funktionieren nur auf dem Server selbst oder über
einen SSH-Tunnel.

## Mit E-Mail und Passwort anmelden

Melde dich mit der E-Mail-Adresse und dem Passwort deines Tivio-Kontos an. Am
Fernseher nimmst du dafür den Reiter **E-Mail** der Anmeldeseite.

:::caution[QR-Anmeldung braucht anonyme Anmeldungen]
Die QR-Anmeldung der TV-App beginnt mit einer anonymen Sitzung. Mit
`ENABLE_ANONYMOUS_USERS=false`, dem Standard, scheitert sie mit
„Anonymous sign-ins are disabled“. Nimm stattdessen den Reiter E-Mail.

Auf einem Server, der aus dem Internet erreichbar ist, ist es nicht zu
empfehlen, anonyme Anmeldungen einzuschalten: GoTrue lehnt sie ab, solange
`DISABLE_SIGNUP=true` ist. Du bräuchtest also `DISABLE_SIGNUP=false` und
`ENABLE_ANONYMOUS_USERS=true`. Damit wäre die öffentliche Registrierung wieder
offen, und jeder könnte leere anonyme Konten anlegen.
:::

## Nach der Anmeldung

Jedes Profil mit mindestens einer zugewiesenen Quelle hat das verwaltete
Tivio-Add-on. Öffnest du einen Film oder eine Episode, erscheinen seine
Streams als „Tivio“ mit dem Namen der Quelle, zum Beispiel
`Jellyfin · 1080p · DE`.

Zeigt ein Profil keine Tivio-Streams:

- Prüf, ob dem Profil eine Quelle zugewiesen ist und sein Zugang hinterlegt
  ist („Zugewiesen · eigener Zugang“ oder „Zugewiesen · Zugang der Quelle“).
- Prüf, ob das Profil in der App eigene Add-ons nutzt und nicht die von
  Profil 1. Sonst zeigt die Übersicht in der Weboberfläche eine Warnung.
- Neue Titel erscheinen bei Jellyfin und Plex nach spätestens 15 Minuten.
  Siehe [Wann neue Titel erscheinen](/Tivio/de/guides/sources/#wann-neue-titel-erscheinen).

## Die Apps selbst bauen

Baust du eine Nuvio-App aus dem Quellcode, kannst du den Server fest
einbauen, statt ihn in der App einzugeben. Der Build enthält dann beide
Werte. Änderst du einen davon, musst du neu bauen und neu installieren.

| App-Quellcode | Konfiguration |
| --- | --- |
| `NuvioMedia/NuvioTV` | `local.properties` im Hauptordner (und `local.dev.properties` für Debug-Builds) |
| `NuvioMedia/NuvioMobile` | `local.properties` im Hauptordner oder Umgebungsvariablen des Builds |
| `NuvioMedia/NuvioDesktop` | `local.properties` im Hauptordner oder Umgebungsvariablen des Builds |
| `NuvioMedia/NuvioWeb` | `local.properties` im Hauptordner, für Web-, Tizen- und webOS-Builds |

Das sind Einstellungen der Apps, deshalb behalten sie die `NUVIO_`-Namen. Für
Android TV:

```properties
SELF_HOSTED=true
NUVIO_SUPABASE_URL=<BACKEND_URL>
NUVIO_SUPABASE_ANON_KEY=<PUBLISHABLE_KEY>
NUVIO_SUPABASE_FALLBACK_URL=
AVATAR_PUBLIC_BASE_URL=<BACKEND_URL>/storage/v1/object/public/avatars
```

Mobile und Desktop nutzen die ersten drei `NUVIO_SUPABASE_*`-Zeilen. Die
Web-App nutzt `SUPABASE_URL`, `SUPABASE_ANON_KEY`,
`TV_LOGIN_REDIRECT_BASE_URL` und optional `AVATAR_PUBLIC_BASE_URL`. Die
Build-Befehle stehen in der Dokumentation der jeweiligen App.

## Den Server prüfen

```sh
./tivio doctor
```

prüft Tivio, Discovery, Auth, REST, Storage und die Edge Functions, bevor du
eine App testest.

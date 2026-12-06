---
title: Apps verbinden
description: Die Tivio-Apps auf deinen Tivio-Server einstellen und mit E-Mail und Passwort anmelden.
---

Die Tivio-Apps sprechen mit dem Backend deines Tivio-Servers. Sie brauchen
zwei Werte, die `docker exec tivio tivio credentials` ausgibt:

```text
Backend URL:       https://tivio.example.com
Publishable key:   <generated public key>
```

Der Publishable Key ist öffentliche Client-Konfiguration. Den
Service-Role-Key und die Datenbank-Passwörter behältst du auf dem Server.

## Einen selbst gehosteten Server nutzen

Wähl in der App **Use a self-hosted server** und gib die Backend-URL genau so
ein, wie sie ausgegeben wurde. Unterstützte Apps holen sich den Publishable
Key und die verfügbaren Funktionen dann selbst vom Discovery-Endpunkt:

```text
https://tivio.example.com/.well-known/tivio
```

```json
{
  "version": 1,
  "service": "tivio",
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

Nimm für Handys und Fernseher die öffentliche HTTPS-Adresse. Eine
`localhost`-Adresse funktioniert nur auf dem Server selbst oder über einen
SSH-Tunnel.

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

- Prüf auf der Seite der Quelle, ob das Profil angehakt ist und einen Zugang
  nutzt („Nutzt: …“). Automatisch wird nichts zugewiesen.
- Neue Titel erscheinen bei Jellyfin und Plex nach spätestens 15 Minuten.
  Siehe [Wann neue Titel erscheinen](/Tivio/de/guides/sources/#wann-neue-titel-erscheinen).

## Nur Tivio-Apps

Der Server antwortet nur den Tivio-Apps (TV, Mobile, Web, Desktop): Die
Verbindungseinstellungen gibt es nur unter `/.well-known/tivio`, und Geräte
melden sich nur mit den Namen `Tivio TV`, `Tivio Mobile`, `Tivio Web` und
`Tivio Desktop` an. Die Nuvio-Apps finden den Server nicht und können keine
Sitzung anlegen; eine Übergangszeit gibt es nicht.

Kommst du von Nuvio, übernimmst du dein Konto aus der offiziellen Nuvio Cloud
mit `docker exec -it tivio tivio import-account`. Eine Kontosicherung, die
eine Nuvio-App exportiert hat (Format `nuvio_account_backup`), spielt Tivio
ebenso ein wie seine eigene (`tivio_account_backup`).

## Den Server prüfen

```sh
docker exec tivio tivio doctor --public
```

prüft Tivio, Discovery, Auth, REST, Storage und die Edge Functions, bevor du
eine App testest.

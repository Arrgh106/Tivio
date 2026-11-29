<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/tivio-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/tivio-logo-light.svg">
    <img alt="Tivio" src=".github/assets/tivio-logo-light.svg" width="260">
  </picture>
</p>

<p align="center">
  <strong>Selbst gehostetes Backend für die Nuvio-Apps – für deine Familie, deine Freunde oder alle, mit denen du deine Medien teilst.</strong>
</p>

<p align="center">
  <a href="https://github.com/Arrgh106/Tivio/actions/workflows/validate.yml"><img alt="CI" src="https://github.com/Arrgh106/Tivio/actions/workflows/validate.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="Lizenz: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue"></a>
  <a href="https://github.com/Arrgh106/Tivio/pkgs/container/tivio"><img alt="Image: ghcr.io/arrgh106/tivio" src="https://img.shields.io/badge/image-ghcr.io%2Farrgh106%2Ftivio-2496ED?logo=docker&amp;logoColor=white"></a>
  <a href="https://arrgh106.github.io/Tivio/de/"><img alt="Doku" src="https://img.shields.io/badge/docs-arrgh106.github.io%2FTivio-0A7EA4"></a>
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>Deutsch</strong>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/screenshots/overview-desktop-dark.png">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/screenshots/overview-desktop-light.png">
    <img alt="Tivio-Übersicht am Desktop" src=".github/assets/screenshots/overview-desktop-light.png" width="640">
  </picture>
  &nbsp;
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/screenshots/overview-mobile-dark.png">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/screenshots/overview-mobile-light.png">
    <img alt="Tivio-Übersicht auf dem Handy" src=".github/assets/screenshots/overview-mobile-light.png" width="180">
  </picture>
</p>

Tivio betreibt das Backend für die Nuvio-Apps auf deinem eigenen Server. Du
lädst die Leute ein, mit denen du teilst. Jede Person bekommt ein Konto mit
Profilen, und jedes Profil sieht genau die Jellyfin-, Plex- und IPTV-Quellen,
die für es ausgewählt sind. Die Apps übernehmen diese Quellen von selbst. Auf
dem Fernseher oder Handy musst du nichts einrichten.

## Funktionen

- **Konten und Profile.** Jedes Konto hat bis zu 6 Profile. Du verwaltest sie
  in der Weboberfläche unter `/manage`.
- **Quellen mit Zugängen.** Du fügst Jellyfin-, Plex- und Xtream-IPTV-Server
  hinzu. Jede Quelle hat einen Vorrat an Zugängen (je ein Jellyfin-Benutzer,
  Plex-Token oder Xtream-Login), und du hakst die Profile an, die sie nutzen.
  Vorausgewählt ist nichts, Kinderprofile bekommen also nur, was du für sie
  auswählst.
- **Einreichen und Vergeben.** Kontoinhaber können eine Quelle beim
  Super-Admin einreichen. Er nimmt sie an oder lehnt sie ab und vergibt
  einzelne Zugänge an andere Konten. Konten sehen sich gegenseitig nie: Der
  Inhaber sieht nur, ob ein Zugang frei, an ihn vergeben oder verteilt ist.
- **Verwaltung.** Der Super-Admin verwaltet alle Konten mit Einladungs- und
  Reset-Links, sperrt Konten, vergibt Admin-Rechte, verwaltet Profile,
  Quellen und Vergaben jedes Kontos und hat ein Protokoll der Änderungen. Die
  privaten Sync-Daten der Apps bleiben ihm verschlossen.
- **Sync-Daten der Apps.** Add-ons, Plugins, Wiedergabefortschritt,
  Bibliothek, Sammlungen, Gesehenes, TV- und Handy-Einstellungen und Geräte
  bleiben auf deinem Server.
- **Ein verwaltetes Add-on pro Profil.** Tivio installiert in jedes Profil ein
  Add-on nach dem Stremio-Protokoll. Es findet Titel über ihre IMDb- oder
  TMDB-ID und liefert direkte Stream-Adressen auf deinen eigenen Servern.
- **Kein Debrid, keine Torrents, kein Usenet.** Streams gehen direkt vom
  Medienserver zur App, nicht über Tivio.

## Schnellstart

Du brauchst einen 64-Bit-Linux-Server mit Docker Compose 2.23 oder neuer, Git,
OpenSSL und curl sowie eine Domain, die auf den Server zeigt.

```sh
git clone https://github.com/Arrgh106/Tivio
cd Tivio
./tivio setup --domain tivio.example.com
./tivio up
./tivio credentials
# danach https://tivio.example.com/manage öffnen
```

Ohne `--domain` läuft Tivio lokal unter `http://localhost:3000`. Belegen
Nginx Proxy Manager, Traefik oder ein anderer HTTPS-Proxy schon die Ports 80
und 443, richtest du Tivio mit
`./tivio setup --domain tivio.example.com --proxy external` ein und lässt den
Proxy auf `http://127.0.0.1:8080` zeigen. `./tivio doctor` prüft die
Installation.

## So funktioniert es

```mermaid
flowchart LR
    apps["Nuvio-Apps"] --> caddy["Caddy (HTTPS)"]
    browser["Browser"] --> caddy
    caddy -->|"API-Routen"| gateway["API gateway (Caddy)"]
    gateway --> gotrue["GoTrue"]
    gateway --> rest["PostgREST"]
    gateway --> fn["Edge Functions"]
    gateway --> storage["Storage"]
    gotrue --> db[("Postgres 17")]
    rest --> db
    storage --> db
    caddy -->|"/manage, /addon"| tivio["Tivio"]
    tivio --> db
    tivio -->|"Sync-Daten"| gateway
    tivio -.->|"Titel suchen"| media["Jellyfin / Plex / IPTV"]
    apps ==>|"Streams direkt"| media
```

Das Backend ist ein Supabase-Stack: GoTrue, PostgREST, Storage, Edge Functions
und Postgres 17 hinter einem API-Gateway (Caddy, Dienst `gateway`) und dem
vorderen Caddy. Daneben läuft Tivio als ein einzelner
Rust-Dienst ([`services/tivio`](services/tivio)); das Image
`ghcr.io/arrgh106/tivio` führt alles in einem Container aus. Er liefert die Weboberfläche und das Add-on aus und
speichert seine eigenen Daten in Postgres. Fragt eine App nach einem Stream,
sucht das Add-on den Titel auf deinen Servern und gibt eine direkte Adresse
zurück. Das Video selbst läuft nie über Tivio.

## Dokumentation

Die vollständige Dokumentation findest du unter
**[arrgh106.github.io/Tivio/de](https://arrgh106.github.io/Tivio/de/)**. Sie
behandelt die Installation (Docker Compose, All-in-One-Container, vorhandener
Reverse Proxy, Unraid), Konten, Quellen, Einreichen und Vergeben, die Verbindung der Apps,
Sicherungen, Updates, Einstellungen und Sicherheit.

Siehe auch [SECURITY.md](SECURITY.md) und [CONTRIBUTING.md](CONTRIBUTING.md)
(beide auf Englisch).

## Herkunft und Lizenz

Tivio basiert auf [NuvioMedia/self-host](https://github.com/NuvioMedia/self-host)
und funktioniert mit den Nuvio-Apps. Es steht unter der Apache License 2.0.
Siehe [LICENSE](LICENSE), und [NOTICE](NOTICE) für das Upstream-Copyright und
die Herkunftsangaben.

Tivio ist ein unabhängiges Projekt und weder mit Nuvio verbunden noch von
Nuvio unterstützt.

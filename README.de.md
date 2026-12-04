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
- **Einreichen und Vergeben.** Kontoinhaber können eine Quelle bei Root
  einreichen. Root nimmt sie an oder lehnt sie ab und vergibt einzelne
  Zugänge an andere Konten. Konten sehen sich gegenseitig nie: Der Inhaber
  sieht nur, ob ein Zugang frei, an ihn vergeben oder verteilt ist.
- **Root verwaltet, Konten schauen.** Ein Root-Konto, beim ersten Aufruf mit
  einem Code aus dem Container-Log eingerichtet, verwaltet den Server: Es
  legt Konten mit Einladungs- und Reset-Links an und sperrt sie, trägt die
  Server deines Heimnetzes als Root-Quellen ein und vergibt ihre Zugänge,
  verwaltet Profile, Quellen und Vergaben jedes Kontos und hat ein Protokoll
  der Änderungen. Root hat keine Profile und kann sich nicht in den Apps
  anmelden; Konten haben keine Verwaltungsrechte. Die privaten Sync-Daten der
  Apps bleiben Root verschlossen.
- **Sync-Daten der Apps.** Add-ons, Wiedergabefortschritt, Bibliothek,
  Sammlungen, Gesehenes, TV- und Handy-Einstellungen und Geräte
  bleiben auf deinem Server.
- **Ein verwaltetes Add-on pro Profil.** Tivio installiert in jedes Profil ein
  Add-on nach dem Stremio-Protokoll. Es findet Titel über ihre IMDb- oder
  TMDB-ID und liefert direkte Stream-Adressen auf deinen eigenen Servern.
- **Heimnetz-Wiedergabe.** Geräte deines eigenen Haushalts spielen
  Root-Quellen zu Hause direkt im Heimnetz ab und unterwegs über die
  öffentliche Adresse, bei jedem Abspielen neu entschieden; siehe
  [Heimnetz-Wiedergabe](https://arrgh106.github.io/Tivio/de/guides/home-network/).
- **Anfragen an Radarr und Sonarr.** Profile, denen Root es erlaubt, können
  einen fehlenden Film oder eine Staffel direkt in den Apps anfragen. Tivio
  legt ihn in Radarr oder Sonarr an, zeigt den Fortschritt, und der Titel
  erscheint als normaler Stream, sobald er fertig ist; siehe
  [Anfragen](https://arrgh106.github.io/Tivio/de/guides/requests/).
- **Kein Debrid, keine Torrents, kein Usenet.** Streams gehen direkt vom
  Medienserver zur App, nicht über Tivio.

## Schnellstart

Tivio ist ein Container. Du brauchst einen 64-Bit-Linux-Host mit Docker
(Unraid geht), einen Reverse Proxy mit HTTPS wie Nginx Proxy Manager und eine
Domain, die auf ihn zeigt. Auf Unraid legst du den Container mit der Vorlage
[`unraid/tivio-aio.xml`](unraid/tivio-aio.xml) an, siehe die
[Unraid-Anleitung](https://arrgh106.github.io/Tivio/de/install/unraid/). Auf
jedem anderen Docker-Host:

```sh
docker run -d --name tivio --restart unless-stopped --stop-timeout 60 \
  -p 8080:80 -v /srv/tivio:/config \
  -e TIVIO_DOMAIN=tivio.example.com -e PUID=1000 -e PGID=1000 \
  ghcr.io/arrgh106/tivio:latest
```

Lass den Proxy auf `http://<Host-IP>:8080` zeigen und halte diesen Port für
alle außer dem Proxy geschlossen. Danach:

```sh
docker exec tivio tivio doctor --public
docker exec tivio tivio setup-code   # der Einrichtungscode, auch in docker logs tivio
docker exec tivio tivio credentials  # Backend-URL und Publishable Key für die Apps
# danach https://tivio.example.com/manage öffnen
```

Der erste Aufruf führt zur Einrichtung: Code eingeben und Benutzername und
Passwort des **Root**-Kontos wählen (nimm ein langes, zufälliges Passwort,
etwa aus einem Passwort-Manager). Ab dann meldet sich Root mit seinem
Benutzernamen an; ein vergessenes Root-Passwort setzt
`docker exec -it tivio tivio root-password` zurück. Als Root legst du die
Konten an und trägst deine Quellen ein, siehe
[Verwaltung](https://arrgh106.github.io/Tivio/de/guides/administration/), dann
[verbindest du die Apps](https://arrgh106.github.io/Tivio/de/guides/connect-apps/).
Auch ein Update einer älteren Installation führt zur Einrichtung, und das
bisherige Admin-Konto wird ein normales Konto. Seine Quellen mit einer
internen Adresse oder einem Hostnamen, der ins Heimnetz auflöst, liefern
direkt nach dem Update keine Streams mehr, bis Root sie als Root-Quellen neu
anlegt; siehe
[Umstieg](https://arrgh106.github.io/Tivio/de/guides/administration/#umstieg-von-einer-älteren-version).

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
vorderen Caddy. Daneben läuft Tivio als ein einzelner Rust-Dienst
([`services/tivio`](services/tivio)). Das Image `ghcr.io/arrgh106/tivio`
führt alles in einem Container aus. Tivio liefert die Weboberfläche und das
Add-on aus und speichert seine eigenen Daten in Postgres. Fragt eine App nach einem Stream,
sucht das Add-on den Titel auf deinen Servern und gibt eine direkte Adresse
zurück. Das Video selbst läuft nie über Tivio.

## Dokumentation

Die vollständige Dokumentation findest du unter
**[arrgh106.github.io/Tivio/de](https://arrgh106.github.io/Tivio/de/)**. Sie
behandelt die Installation (Unraid, jeder Docker-Host, vorhandener Reverse
Proxy), Konten, Quellen, Einreichen und Vergeben, die Verbindung der Apps,
Sicherungen, Updates, Einstellungen und Sicherheit.

Siehe auch [SECURITY.md](SECURITY.md) und [CONTRIBUTING.md](CONTRIBUTING.md)
(beide auf Englisch).

## Namensnennung

Dieses Produkt nutzt die TMDB-API, ist aber nicht von TMDB unterstützt oder
zertifiziert.

Die Integrationen-Seite (Root) und die Tracking-Seite zeigen die Logos von Trakt, MDBList (aus Simple Icons),
Anime Skip und IntroDB, um diese Integrationen zu kennzeichnen; Herkunft und
Bedingungen stehen in [NOTICE](NOTICE).

## Herkunft und Lizenz

Tivio basiert auf [NuvioMedia/self-host](https://github.com/NuvioMedia/self-host)
und funktioniert mit den Nuvio-Apps. Es steht unter der Apache License 2.0.
Siehe [LICENSE](LICENSE), und [NOTICE](NOTICE) für das Upstream-Copyright und
die Herkunftsangaben.

Tivio ist ein unabhängiges Projekt und weder mit Nuvio verbunden noch von
Nuvio unterstützt.

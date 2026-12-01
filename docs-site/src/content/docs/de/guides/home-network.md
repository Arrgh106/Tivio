---
title: Heimnetz-Wiedergabe
description: Geräte deines eigenen Haushalts spielen Root-Quellen zu Hause direkt im Heimnetz ab und unterwegs über die öffentliche Adresse, bei jedem Abspielen neu entschieden.
---

Root-Quellen haben meist eine öffentliche Adresse (zum Beispiel
`https://jellyfin.example.org` hinter deinem Reverse Proxy). Dann streamen
auch die Geräte zu Hause über den Internetanschluss und den Proxy. Mit der
**Heimnetz-Wiedergabe** spielen die Geräte deines eigenen Haushalts zu Hause
direkt vom Medienserver im Heimnetz ab und unterwegs über die öffentliche
Adresse. Tivio entscheidet das bei jedem Abspielen; in der App musst du nichts
umschalten.

## Heimnetz-Konten und öffentliche Konten

Root entscheidet, welche Konten zum Haushalt gehören:

- **Heimnetz-Konto.** Schalte unter **Verwaltung → Konten** beim Konto
  **Heimnetz-Konto (eigener Haushalt)** ein; das Konto trägt dann das
  Kennzeichen **Heimnetz**. Die Einstellung gilt für alle Profile des Kontos.
  Seine Geräte spielen zu Hause über die Heimnetz-Adresse einer Quelle ab,
  sonst über die öffentliche Adresse.
- **Öffentliches Konto** (Standard). Alle anderen Konten, zum Beispiel die
  von Freunden und Verwandten, spielen immer über die öffentliche Adresse ab.
  Das gilt auch, wenn so ein Gerät gerade bei dir zu Hause ist, etwa das
  Handy eines Freundes in deinem WLAN. Öffentliche Konten bekommen die
  Heimnetz-Adresse nie.

Stellst du ein Konto zurück auf öffentlich, gilt das sofort: Seine früheren
Abspiel-Links führen ab dann zur öffentlichen Adresse.

## Einrichten

1. Öffne als Root die Quelle unter **Verwaltung → Alle Quellen** und trage
   **Adresse im Heimnetz (optional)** ein, zum Beispiel
   `http://192.168.1.10:8096`. Sie muss von den Geräten zu Hause erreichbar
   sein. Tivio nutzt sie auch für seine eigenen Abfragen, solange unter
   **Erweitert** keine interne Adresse steht (die braucht es nur, wenn der
   Tivio-Server den Medienserver anders erreicht als die Geräte, zum Beispiel
   über einen Docker-Containernamen). Leer lassen schaltet die
   Heimnetz-Wiedergabe für diese Quelle aus. Nur Root-Quellen haben das Feld.
2. Kennzeichne die Konten deines Haushalts als **Heimnetz-Konto**, siehe
   [oben](#heimnetz-konten-und-öffentliche-konten).
3. Prüfe den Stand auf der Seite der Quelle unter **Status**:
   **Heimnetz-Wiedergabe aktiv** oder **Heimnetz-Wiedergabe aus**.

An Geräte gibt Tivio die Heimnetz-Adresse nur weiter, wenn sie zu einem
Heimnetz-Konto gehören und gerade zu Hause sind.

## Was Tivio macht

Für ein Heimnetz-Konto und eine Quelle mit Heimnetz-Adresse nennt das Add-on
nicht direkt die Stream-Adresse des Medienservers, sondern einen
**Abspiel-Link** auf deinen Tivio-Server. Öffnet die App ihn, prüft Tivio in
diesem Moment, ob das Gerät im Heimnetz ist, und leitet es zur
Heimnetz-Adresse oder zur öffentlichen Adresse der Quelle weiter. Ein
Abspiel-Link gilt 30 Tage. Bei jedem Abspielen prüft Tivio erneut, ob das
Konto noch ein Heimnetz-Konto ist, ob die Quelle noch zugewiesen ist und ob
sie noch eine Heimnetz-Adresse hat. Die Antworten von Tivio werden nie
zwischengespeichert (`Cache-Control: no-store`).

Entschieden wird beim Start der Wiedergabe. Ein laufender Film schaltet nicht
um: Verlässt du während des Schauens das Haus, bleibt der Stream bei der
Adresse, mit der er begonnen hat (und bricht ab, sobald die Heimnetz-Adresse
nicht mehr erreichbar ist). Das nächste Abspielen entscheidet neu.

## Wie Tivio das Heimnetz erkennt

Ein Gerät gilt als im Heimnetz, wenn seine Adresse, so wie Tivio sie sieht,

- eine **private Adresse** ist (IPv4 `10.0.0.0/8`, `172.16.0.0/12`,
  `192.168.0.0/16`, IPv6 `fc00::/7`), das Gerät Tivio also über deinen
  Reverse Proxy mit einem Heimnetz-DNS-Eintrag erreicht (zum Beispiel einer
  Umschreibung in AdGuard Home), siehe
  [unten](#tivio-selbst-und-andere-dienste-heimnetz-dns). Eine Anfrage direkt
  an Tivios Port im LAN, am Proxy vorbei, gilt als unterwegs, wenn
  `TIVIO_PROXY_HOPS` größer als 0 ist;
- eine deiner **eigenen öffentlichen IP-Adressen** ist: Ein Gerät zu Hause,
  das die öffentliche Adresse von Tivio nutzt, geht über deinen Router hinaus
  und kommt mit der öffentlichen IP deines Anschlusses zurück. Diese IP
  ermittelt Tivio selbst, indem es den Hostnamen von `TIVIO_PUBLIC_URL`
  auflöst (beim Start und alle 5 Minuten), ohne externen Dienst; oder
- in einem der Netze aus
  [`TIVIO_HOME_NETWORKS`](/Tivio/de/reference/configuration/#heimnetz-wiedergabe)
  liegt (optional, ergänzt die beiden Regeln oben, ersetzt sie nicht).

Kann Tivio die Adresse des Geräts nicht sicher bestimmen, gilt das Gerät als
unterwegs und bekommt die öffentliche Adresse. Hinter Reverse Proxys liest
Tivio die Adresse aus `X-Forwarded-For`, deshalb muss
[`TIVIO_PROXY_HOPS`](/Tivio/de/reference/configuration/#tivio_proxy_hops)
stimmen; gefälschte Einträge vor den echten werden ignoriert. Ist der Wert
zu niedrig (zum Beispiel bei einer zusätzlichen Proxy-Schicht wie cloudflared
vor Nginx Proxy Manager), liest Tivio die Adresse eines internen Proxys, und
jedes Gerät eines Heimnetz-Kontos gilt als zu Hause: Geräte unterwegs
bekommen dann die Heimnetz-Adresse, und die Wiedergabe scheitert. Gelingt die
Bestimmung wiederholt nicht, schreibt Tivio höchstens einmal pro Stunde eine
Warnung ins Log.

Solange die eigene öffentliche IP nicht bekannt ist (kurz nach dem Start oder
wenn sich der Hostname nicht auflösen lässt), zeigt die Seite der Quelle unter
dem Status **Eigene öffentliche Adresse noch nicht erkannt**. Geräte zu
Hause, die die öffentliche Adresse nutzen, gelten bis dahin als unterwegs.

### Dein öffentlicher Host muss auf deinen eigenen Anschluss zeigen

Die eigene öffentliche IP funktioniert nur, wenn der Hostname von
`TIVIO_PUBLIC_URL` auf die **WAN-Adresse deines eigenen Internetanschlusses**
auflöst, wie bei einem DynDNS-Namen (zum Beispiel DuckDNS) oder einem
A-Eintrag auf deine eigene IP. Zeigt der Name stattdessen auf ein CDN oder
einen Proxy-Dienst (zum Beispiel Cloudflare mit eingeschaltetem Proxy), sieht
Tivio die Adressen des CDN und erkennt Geräte zu Hause auf diesem Weg nicht.
Nutze dann `TIVIO_HOME_NETWORKS` oder einen Heimnetz-DNS-Eintrag für Tivio.

### IPv6, DS-Lite und mehrere Anschlüsse

Ein Gerät, das Tivio zu Hause über **IPv6** erreicht, kommt von seiner
eigenen globalen IPv6-Adresse, nicht von der IPv4-Adresse des Routers. Trage
dein IPv6-Präfix in `TIVIO_HOME_NETWORKS` ein, zum Beispiel
`2001:db8:1234::/48` (das Präfix deines Anbieters; bei wechselnden Präfixen
kann es sich ändern). Dasselbe gilt für DS-Lite-Anschlüsse ohne eigene
öffentliche IPv4-Adresse und für Haushalte mit mehreren Internetanschlüssen:
Trage deren Netze in `TIVIO_HOME_NETWORKS` ein.

Gäste- und IoT-Netze, die den Server erreichen, gelten ebenfalls als
Heimnetz, wenn sie private Adressen nutzen. Eine Heimnetz-Adresse bekommen
aber nur Geräte von Heimnetz-Konten; das Gerät eines Gastes mit öffentlichem
Konto ist davon nicht betroffen.

## Apps müssen `http://` im lokalen Netz erlauben

Medienserver zu Hause laufen oft ohne HTTPS (`http://192.168.1.10:8096`). Die
App muss dann unverschlüsselte Verbindungen im lokalen Netz zulassen. Dazu
kommt: Der Abspiel-Link ist HTTPS und leitet auf die HTTP-Heimnetz-Adresse
weiter (Weiterleitung von HTTPS auf HTTP). Manche Player lehnen solche
Weiterleitungen zwischen Protokollen ab, zum Beispiel Android
Media3/ExoPlayer in der Standardeinstellung. Klappt die Wiedergabe unterwegs,
aber nicht zu Hause, gib dem Medienserver eine HTTPS-Adresse im Heimnetz oder
nutze einen Player, der unverschlüsselte Verbindungen im lokalen Netz und
Weiterleitungen zwischen Protokollen erlaubt.

## Tivio selbst und andere Dienste: Heimnetz-DNS

Die Heimnetz-Wiedergabe ändert nur, woher das **Video** kommt. Die Verbindung
der Apps zu Tivio (Anmeldung, Sync, Add-on) nutzt immer die öffentliche
Adresse.

Soll auch sie im Heimnetz bleiben, richte einen Heimnetz-DNS-Eintrag ein: Ein
DNS-Rewrite auf deinem eigenen DNS-Server (zum Beispiel in AdGuard Home oder
Pi-hole) löst deinen öffentlichen Hostnamen für Geräte zu Hause auf die
private Adresse des Servers auf. Die Geräte erreichen Tivio dann mit einer
privaten Adresse und gelten für die Heimnetz-Wiedergabe als im Heimnetz.
Derselbe Eintrag hilft auch anderen Web-Diensten hinter deinem Reverse Proxy,
zum Beispiel Seerr; sie sind keine Tivio-Quellen, und Tivio tut für sie
nichts.

Nutzt auch der Server selbst diesen DNS-Server, löst Tivio seinen eigenen
Hostnamen auf die private Adresse auf und erfährt deine öffentliche IP nicht
mehr. Das ist in Ordnung, solange alle Geräte zu Hause den DNS-Server nutzen;
sonst nimm den Server vom Rewrite aus.

## Medienserver befreundeter Haushalte

Heimnetz-Adressen gibt es nur für Root-Quellen, die Server deines eigenen
Haushalts. Hat ein befreundeter Haushalt einen eigenen Medienserver in seinem
eigenen Heimnetz, gehört er nicht als Quelle mit Heimnetz-Adresse in Tivio.
Der Freund trägt ihn stattdessen in den Medienserver-Einstellungen der Apps
ein: Das Gerät verbindet sich dann direkt mit ihm, zu Hause in seinem Netz.

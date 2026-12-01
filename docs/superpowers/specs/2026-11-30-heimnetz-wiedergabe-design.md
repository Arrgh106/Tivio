# Heimnetz-Wiedergabe – Entwurf

Stand: 2026-11-30.

## Warum

Der Betreiber hat seine Medienserver (Jellyfin, Plex …) auf demselben Unraid wie Tivio. Wer im Haushalt schaut, soll die Medien **im Heimnetz** abspielen, mit voller Geschwindigkeit, ohne den Umweg über die öffentliche Adresse (Router, Proxy). Ein befreundeter Haushalt, der von außen zugreift, soll dieselben Quellen über die **öffentliche** Adresse nutzen. Unterwegs (LTE, fremdes WLAN) soll ein Gerät aus dem Haushalt automatisch auch den öffentlichen Weg nehmen.

Heute bekommen alle Geräte immer Abspiel-Links mit der öffentlichen Adresse; die interne Adresse nutzt nur der Tivio-Server für seine eigenen Abfragen.

## Neufassung 2026-12-01: Root entscheidet, wer zum Heimnetz gehört

Der Betreiber hat den Entwurf geschärft; dieser Abschnitt geht allen folgenden vor.

- **Konto-Einstellung „Heimnetz“ (Root):** Root markiert ein Konto als **Heimnetz** (der eigene Haushalt) oder lässt es **öffentlich** (Standard, z. B. befreundeter Haushalt). Die Einstellung gilt für alle Profile des Kontos.
- **Quelle mit zwei Adressen:** Root trägt an der Quelle die öffentliche Adresse (Pflicht, z. B. `https://uni-jelly.duckdns.org`) und optional die Heimnetz-Adresse (z. B. `http://192.168.3.28:8096`) ein.
- **Heimnetz-Konto:** zu Hause direkt über die Heimnetz-Adresse; unterwegs automatisch über die öffentliche (Rückfall). Erkannt wird beim Abspielen (siehe Erkennung unten).
- **Öffentliches Konto:** immer nur die öffentliche Adresse, auch wenn das Gerät gerade im Heimnetz des Servers ist. Es bekommt nie einen Abspiel-Link mit Heimnetz-Weiche und nie die Heimnetz-Adresse; seine Stream-Links bleiben wie heute.
- Wird ein Konto von „Heimnetz“ auf „öffentlich“ umgestellt, gelten seine schon ausgegebenen Abspiel-Links ab sofort nur noch öffentlich (Prüfung beim Abspielen).

## Vom Betreiber entschieden

- **Automatisch statt fest eingestellt:** Tivio erkennt bei jeder Abspiel-Anfrage, ob das Gerät im Heimnetz ist, und gibt dann die Heimnetz-Adresse heraus, sonst die öffentliche (Rückfall).
- **Alle Quellenarten** mit Heimnetz-Adresse (Jellyfin, Plex, Xtream).
- **Eigene Medienserver befreundeter Haushalte** (ihr Jellyfin im eigenen Heimnetz) laufen **nicht** über Tivio-Quellen, sondern über die Medienserver-Funktion der Apps (`public.media_servers`, pro Profil synchronisiert; das Gerät verbindet sich direkt). Das funktioniert heute schon (Nuvio-Apps und die eigene tvOS-App); dieser Entwurf ändert daran nichts.
- **Seerr und andere Web-Dienste** sind keine Tivio-Quellen. Für sie ist ein Heimnetz-DNS-Eintrag (z. B. AdGuard-Rewrite) der Weg; die Doku empfiehlt das, Tivio baut dafür nichts.

## Ziele

1. **Heimnetz-Adresse pro Root-Quelle:** neues optionales Feld „Adresse im Heimnetz (für Geräte)“, z. B. `http://192.168.3.28:8096`. Leer = Automatik aus, alle bekommen die öffentliche Adresse (wie heute). Die interne Adresse wird als Vorschlag (Platzhalter) angezeigt, wenn sie eine Heimnetz-IP ist; getrennt von der internen Adresse, weil der Server Jellyfin oft anders erreicht (z. B. Docker-Name) als ein Gerät.
2. **Erkennung „Gerät ist im Heimnetz“** bei jeder Stream-Anfrage (`/addon/{key}/stream/…`), anhand der Client-Adresse (wie für die Anmeldebremse ermittelt, `TIVIO_PROXY_HOPS`):
   - private/lokale Adresse (Gerät spricht Tivio direkt im Heimnetz an oder über einen Heimnetz-DNS), **oder**
   - die eigene öffentliche IP des Servers (Gerät geht zu Hause über die öffentliche Adresse, der Router schickt die Anfrage zurück). Die eigene IP ermittelt Tivio selbst aus dem Host von `TIVIO_PUBLIC_URL` (DNS, regelmäßig aufgefrischt, z. B. DuckDNS), ohne externe Dienste.
   - **Optional** `TIVIO_HOME_NETWORKS` (Liste von Netzen, CIDR) für Sonderfälle (IPv6-Präfix, DS-Lite, mehrere Anschlüsse); ersetzt die Automatik nicht, ergänzt sie.
3. **Abspiel-Links:** im Heimnetz mit der Heimnetz-Adresse der Quelle, sonst mit der öffentlichen. Bei jedem Abspielen neu entschieden.
4. **Kein Zwischenspeichern geteilter Antworten:** Stream-Antworten `Cache-Control: private, no-store`, damit kein Proxy/App eine Heimnetz-Antwort an ein Gerät unterwegs ausliefert.
5. **Sichtbarkeit für Root:** auf der Quellen-Seite ein Hinweis, ob die Automatik aktiv ist; im Doctor/Protokoll keine Adressen von Clients.
6. **Doku EN/DE:** Heimnetz-Wiedergabe erklären, Grenzen nennen, AdGuard/Heimnetz-DNS als Ergänzung für Seerr & Co. und für die Verbindung zu Tivio selbst.

## Nicht-Ziele

- Umschalten **während** einer laufenden Wiedergabe (nur beim nächsten Abspielen).
- Heimnetz-Adressen für Nutzer-Quellen (deren Heimnetz ist nicht das des Servers; dafür gibt es die Medienserver der Apps).
- Tivio selbst (Sync, Anmeldung) über eine Heimnetz-Adresse; das bleibt die öffentliche Adresse bzw. Heimnetz-DNS.
- Seerr oder andere Dienste über Tivio.
- Verwaltung der App-Medienserver im Tivio-Webinterface (möglich als späteres eigenes Thema).

## Anti-Ziele

- Ein Gerät außerhalb des Heimnetzes bekommt eine Heimnetz-Adresse (Adresse leakt nach außen, Wiedergabe scheitert).
- Ein öffentliches Konto bekommt die Heimnetz-Adresse – egal von wo es abspielt.
- Ein Angreifer kann durch gefälschte Header (`X-Forwarded-For`) als „im Heimnetz“ gelten.
- Die Heimnetz-Erkennung stützt sich auf einen externen Dienst („what is my IP“).
- Die Heimnetz-Sperre für Server-Abfragen (`NetPolicy`) wird aufgeweicht: der Server ruft die Heimnetz-Adresse für Geräte nie selbst auf.

## Ansätze

- **A – Heimnetz-DNS (AdGuard-Rewrite), ohne Code:** automatisch, wirkt für alle Apps; braucht eigenen DNS, Verkehr läuft weiter über NPM. → Als Doku-Empfehlung ergänzend, nicht als Lösung für Tivio-Quellen.
- **B fest – „Konto im Heimnetz“:** Root markiert Konten/Profile. Unterwegs scheitert die Wiedergabe. Allein verworfen.
- **B automatisch – Erkennung pro Stream-Anfrage:** automatisch, ohne DNS, für jeden Unraid-Nutzer; Rückfall auf öffentlich.
- **Gewählt (2026-12-01): B fest + B automatisch kombiniert** – Root markiert Heimnetz-Konten; nur für diese entscheidet die Erkennung beim Abspielen zwischen Heimnetz und öffentlich.
- **Rückfall in der App (zwei Links, intern zuerst):** bräuchte App-Logik in jeder App; fremde Nuvio-Apps können das nicht. Verworfen.

## Festlegungen nach der Builder-Prüfung (meine Entscheidungen, korrigierbar)

- **Entscheidung beim Abspielen, nicht beim Auflisten:** Apps können Stream-Listen zwischenspeichern, vorab laden oder als „Weiterschauen“-Link behalten; dann würde ein Heimnetz-Link unterwegs landen. Deshalb gibt Tivio für Quellen mit Heimnetz-Adresse einen **Tivio-Abspiel-Link** heraus (`…/addon/play/<signierter Schlüssel>`). Ruft das Gerät ihn auf, prüft Tivio in diesem Moment die Adresse des abspielenden Geräts und leitet (302) auf die Heimnetz- oder die öffentliche Adresse weiter. Der Schlüssel ist signiert, nennt Quelle, Zugang und Titel; beim Aufruf prüft Tivio, dass die Zuweisung noch besteht. Laufzeit/Format dem Umsetzer.
- **Im Zweifel öffentlich:** Lässt sich die Geräte-Adresse nicht sicher bestimmen (Anfrage kommt vom Proxy ohne passenden `X-Forwarded-For`-Eintrag), gilt das Gerät als „unterwegs“. Kommt das wiederholt vor (falsche Proxy-Einstellung), schreibt Tivio höchstens einmal pro Stunde eine Warnung ins Log.
- **`http://` ist als Heimnetz-Adresse erlaubt** (typisch für Jellyfin/Plex im Heimnetz). Die Apps müssen Klartext im lokalen Netz zulassen; die Doku nennt das.
- Beim Betreiber: Geräte im Home-VLAN (192.168.1.0/24) erreichen Jellyfin direkt unter `http://192.168.3.28:8096` (geprüft).

## Antworten des Betreibers nach der Builder-Prüfung

- **Gäste-/IoT-Netze sind nicht abgeschottet** (erreichen Unraid). Daher als Standard: private Adressen **und** die eigene öffentliche IP gelten als Heimnetz; `TIVIO_HOME_NETWORKS` **ergänzt** das (z. B. IPv6-Präfix), schränkt es nicht ein.
- **Die eigene tvOS-App spielt `http://192.168…` ab** (lokale Netze erlaubt).

## Dem Umsetzer überlassen

- Speicherung der Heimnetz-Adresse (Spalte an `sources`), Prüfung beim Speichern (nur `http(s)`, nur Root-Quellen, private Adresse oder Hostname; der Server ruft sie nicht auf).
- Auffrischung der eigenen öffentlichen IP (Intervall, IPv4/IPv6, Verhalten bei DNS-Fehlern: dann nur private Adressen/`TIVIO_HOME_NETWORKS` als Heimnetz).
- Wie die Provider (Jellyfin, Plex, Xtream) die Basis für Stream-Links bekommen (heute `public`).
- Wortlaut in Oberfläche und Doku.

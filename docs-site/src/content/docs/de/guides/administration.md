---
title: Verwaltung
description: Instanz-Admins verwalten Konten, Einladungs- und Reset-Links, Admin-Rechte, alle Quellen und das Protokoll.
---

Instanz-Admins sehen in der Navigation der Weboberfläche zusätzlich den
Bereich **Verwaltung**. In der englischen Oberfläche heißt er
**Administration**. Auf dem Handy erreichst du ihn über das Menü ☰.

## Rollen

| Rolle | Darf |
| --- | --- |
| Instanz-Admin | Konten anlegen, sperren und löschen, Einladungs- und Reset-Links erstellen, andere Konten zu Admins machen und das wieder entziehen, die Profile jedes Kontos verwalten, alle Quellen auflisten und das Protokoll lesen. Dazu alles, was ein Kontoinhaber mit dem eigenen Konto darf. |
| Kontoinhaber | Die eigenen Profile und Quellen verwalten, eigene Quellen anderen Konten anbieten, Angebote annehmen oder ablehnen, eigene und angenommene Quellen den eigenen Profilen zuweisen. |
| Profil (in der App) | Bekommt über das Add-on nur Streams aus den Quellen, die ihm zugewiesen sind. |

Admins können die Quellen anderer Konten nicht bearbeiten oder zuweisen und
keine Angebote für ein anderes Konto annehmen oder ablehnen. Die Sync-Daten
der Apps (Bibliothek, Fortschritt, Add-ons, Einstellungen) anderer Konten
sehen und ändern sie nicht.

## Konten

**Verwaltung → Konten** listet alle Konten des Servers.

- **Konto anlegen.** E-Mail und Anzeigenamen eingeben. Tivio zeigt einmal
  einen Einladungslink an. Siehe
  [Einladungslinks und Reset-Links](/Tivio/de/guides/accounts-and-profiles/#einladungslinks-und-reset-links).
- **Reset-Link.** Erstellt einen neuen Link für ein vergessenes Passwort.
- **Profile verwalten.** Öffnet die Profile dieses Kontos.
- **Sperren.** Beendet die Anmeldung sofort. Keines seiner Profile bekommt
  dann noch Streams. Alle Daten bleiben erhalten, **Entsperren** gibt den
  Zugang zurück.
- **Löschen.** Löscht das Konto endgültig, mit allen Profilen, Quellen,
  Angeboten und App-Daten.
- **Zum Admin machen** und **Admin-Recht entziehen.** Der letzte Admin kann
  nicht entfernt werden, und das eigene Konto kannst du weder sperren noch
  löschen.

## Alle Quellen

**Verwaltung → Alle Quellen** listet die Quellen aller Konten mit Name, Typ,
Eigentümer und Zahlen. Adressen und Zugangsdaten werden hier nicht angezeigt.

## Protokoll

**Verwaltung → Protokoll** zeigt alle Änderungen, die neuesten zuerst, mit
Zeit, Wer, Aktion, Ziel und Details.

## Änderungen außerhalb von Tivio

- `./tivio import-account` in ein Konto, das schon Tivio-Zuweisungen hat,
  entfernt diese. Der Import löscht die Profile und Add-ons des Kontos und
  legt sie neu an, und mit einem Profil verschwinden auch seine Zuweisungen
  und sein Add-on-Schlüssel. Weise die Quellen danach erneut zu.
- Löschst du ein Konto in einer Nuvio-App, geht das an Tivio vorbei. Dabei
  wird nicht geprüft, ob noch ein Admin übrig bleibt. Hat der letzte Admin
  sein Konto auf diese Weise gelöscht, mach ein anderes Konto mit
  `TIVIO_BOOTSTRAP_ADMIN_EMAIL` zum Admin
  (siehe [Der erste Admin](/Tivio/de/guides/accounts-and-profiles/#der-erste-admin)).

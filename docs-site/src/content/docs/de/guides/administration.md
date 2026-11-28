---
title: Verwaltung
description: Der Super-Admin verwaltet Konten, Einladungs- und Reset-Links, Admin-Rechte, Einreichungen, Quellen und Vergaben jedes Kontos und das Protokoll.
---

Der Betreiber eines Tivio-Servers ist sein **Super-Admin**. Super-Admins sehen
in der Navigation der Weboberfläche zusätzlich den Bereich **Verwaltung**. In der englischen Oberfläche heißt er
**Administration**. Auf dem Handy erreichst du ihn über das Menü ☰.

## Rollen

| Rolle | Darf |
| --- | --- |
| Super-Admin | Konten anlegen, sperren und löschen, Einladungs- und Reset-Links erstellen, andere Konten zu Admins machen und das wieder entziehen. Eingereichte Quellen annehmen oder ablehnen und ihre Zugänge an beliebige Konten vergeben. Profile, Quellen, Vergaben und Profilzuweisungen jedes Kontos verwalten und das Protokoll lesen. Dazu alles, was ein Kontoinhaber mit dem eigenen Konto darf. |
| Kontoinhaber | Die eigenen Profile und Quellen verwalten, Zugänge anlegen, an sich selbst vergeben und den eigenen Profilen zuweisen, eine Quelle beim Super-Admin einreichen oder zurückziehen und ihm vergebene Quellen den eigenen Profilen zuweisen. |
| Profil (in der App) | Bekommt über das Add-on nur Streams aus den Zugängen, die ihm zugewiesen sind. |

Super-Admins können jede Quelle umbenennen und ihre Adressen ändern,
gespeicherte Zugangsdaten aber nie lesen, nur überschreiben. Zugänge einer
eingereichten Quelle löschen kann nur der Inhaber. Die Sync-Daten der Apps
(Bibliothek, Fortschritt, Add-ons, Einstellungen) anderer Konten sehen und
ändern Super-Admins nicht.

Konten sehen sich gegenseitig nie: Außerhalb der Verwaltung gibt es keine
Kontenliste, und ein Inhaber erfährt nie, wer einen Zugang seiner Quelle
hat.

## Konten

**Verwaltung → Konten** listet alle Konten des Servers.

- **Konto anlegen.** E-Mail und Anzeigenamen eingeben. Tivio zeigt einmal
  einen Einladungslink an. Siehe
  [Einladungslinks und Reset-Links](/Tivio/de/guides/accounts-and-profiles/#einladungslinks-und-reset-links).
- **Reset-Link.** Erstellt einen neuen Link für ein vergessenes Passwort.
- **Profile verwalten.** Öffnet die Profile dieses Kontos.
- **Quellen verwalten.** Öffnet die eigenen Quellen des Kontos und die
  Quellen, deren Zugänge ihm vergeben sind. Dort hakst du seine Profile an;
  vorausgewählt ist nichts. **Quelle hinzufügen** legt eine Quelle an, die dem
  Konto gehört und sofort angenommen ist.
- **Sperren.** Beendet die Anmeldung sofort. Keines seiner Profile bekommt
  dann noch Streams. Alle Daten bleiben erhalten, **Entsperren** gibt den
  Zugang zurück.
- **Löschen.** Löscht das Konto endgültig, mit allen Profilen, Quellen,
  Vergaben und App-Daten.
- **Zum Admin machen** und **Admin-Recht entziehen.** Der letzte Admin kann
  nicht entfernt werden, und das eigene Konto kannst du weder sperren noch
  löschen.

## Einreichungen

**Verwaltung → Einreichungen** listet die Quellen, die Konten eingereicht
haben, mit einer Zahl in der Navigation, solange welche offen sind. Dort
nimmst du sie an oder lehnst sie ab. Siehe
[Quellen teilen: Einreichen und Vergeben](/Tivio/de/guides/sharing/#annehmen-und-vergeben-super-admin).

## Alle Quellen

**Verwaltung → Alle Quellen** listet die Quellen aller Konten mit Name, Typ,
Status, Inhaber, Profilen und Vergaben. Adressen und Zugangsdaten werden hier
nicht angezeigt. **Öffnen** führt zur Verwaltungsseite der Quelle. Dort
änderst du Name und Adressen, nimmst sie an oder lehnst sie ab und legst
Zugänge an und vergibst sie.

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

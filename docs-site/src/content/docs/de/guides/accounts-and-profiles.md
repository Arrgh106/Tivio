---
title: Konten und Profile
description: Der erste Admin, Einladungs- und Reset-Links, Passwörter und die bis zu sechs Profile eines Kontos.
---

Ein **Konto** gehört einer Person und meldet sich mit E-Mail und Passwort
an. Der Super-Admin lädt die Leute ein; danach verwaltet jeder Kontoinhaber
sein Konto selbst. Jedes Konto hat bis zu **6 Profile**, dieselben Profile,
die auch die Nuvio-Apps zeigen. Quellen werden pro Profil zugewiesen, und
zwar nur den Profilen, die du anhakst.

Konten sehen sich gegenseitig nie. Die Liste der Konten sieht nur der
Super-Admin.

## Die öffentliche Registrierung bleibt aus

Über die öffentliche Registrierung von GoTrue könnte jeder, der den Server
erreicht, ein Konto anlegen. Tivio hat keine Registrierungsseite, und auf
einem Server mit öffentlicher Domain muss die öffentliche Registrierung aus
sein:

```sh
DISABLE_SIGNUP=true
ENABLE_ANONYMOUS_USERS=false
```

Neue Installationen schreiben beide Werte. Installationen aus der Zeit vor
Tivio behalten ihre `.env`: Setz die Werte selbst und starte `./tivio up`.
`./tivio doctor` warnt bei einer Installation mit Domain, wenn
`DISABLE_SIGNUP` nicht `true` ist. `ENABLE_EMAIL_SIGNUP` bleibt `true`, denn
es schaltet auch die Anmeldung mit E-Mail und Passwort ein.

## Der erste Admin

1. Leg dein eigenes Konto einmal an. Bei ausgeschalteter Registrierung
   übernimmst du es entweder mit `./tivio import-account` (das legt das lokale
   Konto über die Admin-API an), oder du setzt `DISABLE_SIGNUP=false`, startest
   `./tivio up`, registrierst dich in einer Nuvio-App bei diesem Server,
   setzt danach wieder `DISABLE_SIGNUP=true` und startest `./tivio up`.
2. Setz `TIVIO_BOOTSTRAP_ADMIN_EMAIL=<diese Adresse>` in der `.env` und starte
   `./tivio up`. Bei jedem Start macht Tivio dieses Konto zum Super-Admin,
   wenn genau ein bestätigtes, nicht gesperrtes Konto diese Adresse hat. Klappt
   das nicht, steht der Grund im Log.
3. Sobald du Admin bist, kannst du die Variable wieder leeren. Alle weiteren
   Admins und Konten verwaltest du in der Weboberfläche.

## Einladungslinks und Reset-Links

Neue Konten legt ein Admin unter **Verwaltung → Konten** an (siehe
[Verwaltung](/Tivio/de/guides/administration/)). Das Konto bekommt ein
zufälliges Passwort, das niemand kennt, und Tivio zeigt einen
**Einladungslink** an. Damit legt die Person ihr eigenes Passwort fest. Bei
einem vergessenen Passwort gibt es auf dieselbe Weise einen **Reset-Link**.

Tivio verschickt keine E-Mails. Der Link wird nur einmal angezeigt, also
kopiere ihn und gib ihn selbst weiter.

- Ein Link funktioniert einmal. Beim ersten Öffnen wandert das Token aus der
  Adresse in ein kurzlebiges Cookie (15 Minuten).
- Ein Link gilt so lange wie GoTrues `MAILER_OTP_EXP`, standardmäßig 86400
  Sekunden (24 Stunden) ab seiner Erstellung. Ein abgelaufener Link zeigt
  „Dieser Link ist ungültig oder abgelaufen“. Erstell dann einen neuen.
- Reverse Proxys schreiben die erste Anfrage samt Token unter Umständen in
  ihre Zugriffslogs. Halte solche Logs privat oder gib Links erst kurz vor der
  Benutzung heraus.

## Passwörter

In Tivio gesetzte Passwörter brauchen mindestens 10 Zeichen. Neue
Installationen setzen außerdem `PASSWORD_MIN_LENGTH=10` für GoTrue, damit die
Apps dasselbe verlangen. Bestehende Installationen behalten ihren Wert.

Eine Passwortänderung auf der Seite **Konto** meldet alle anderen Geräte und
Browser dieses Kontos ab.

## Profile

Die Seite **Profile** listet bis zu 6 Profile. Profil 1 ist das Hauptprofil
und kann nicht gelöscht werden. Jedes Profil hat einen Namen, eine
Avatarfarbe, eine optionale PIN-Sperre und eigene Quellen, Add-ons und
App-Daten.

Als Avatar bietet der Katalog einige neutrale Bilder an. Ein Profil kann auch
seine Initialen zeigen oder ein Bild von einer eigenen https://-Adresse.

Löschst du ein Profil, verschwinden seine Quellen-Zuweisungen, sein
Add-on-Schlüssel und alle seine App-Daten.

:::caution[Eigene Add-ons pro Profil]
Die Apps können die Profile 2 bis 6 die Add-ons von Profil 1 mitbenutzen
lassen. Ein solches Profil sieht sein eigenes Tivio-Add-on nicht, die Streams
seiner Quellen erscheinen also nicht. Weist du eine Quelle zu, schaltet Tivio
das Profil auf eine eigene Add-on-Liste um. Stellt die App das später wieder
zurück, zeigen die Übersicht und die Profilseite eine Warnung. Schalte dann in
der App eigene Add-ons für dieses Profil ein.
:::

## Sync-Daten der Apps

Unter **Sync-Daten** zeigt die Weboberfläche, was die Apps pro Profil
speichern: Plugins, Add-ons, Fortschritt, Bibliothek, Sammlungen und
Gesehenes. Unter **System** findest du die TV- und Mobile-Einstellungen,
unter **Konto** die Geräte. Diese Einträge kannst du ansehen und bearbeiten.

Das von Tivio verwaltete Add-on steht nicht in der Add-on-Liste. Tivio legt
es selbst an, aktualisiert und entfernt es.

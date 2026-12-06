---
title: Konten und Profile
description: Root und Konten, Einladungs- und Reset-Links, Passwörter und die bis zu sechs Profile eines Kontos.
---

Ein **Konto** gehört einer Person und meldet sich mit E-Mail und Passwort
an. Root, das Verwaltungskonto, lädt die Leute ein; danach verwaltet jeder
Kontoinhaber sein Konto selbst. Jedes Konto hat bis zu **6 Profile**, dieselben Profile,
die auch die Nuvio-Apps zeigen. Quellen werden pro Profil zugewiesen, und
zwar nur den Profilen, die du anhakst.

Konten sehen sich gegenseitig nie. Die Liste der Konten sieht nur Root.

## Die öffentliche Registrierung bleibt aus

Über die öffentliche Registrierung von GoTrue könnte jeder, der den Server
erreicht, ein Konto anlegen. Tivio hat keine Registrierungsseite, und auf
einem Server mit öffentlicher Domain muss die öffentliche Registrierung aus
sein:

```sh
DISABLE_SIGNUP=true
ENABLE_ANONYMOUS_USERS=false
```

Beides sind die Standardwerte des Containers. `tivio doctor` warnt bei einer
Installation mit Domain, wenn
`DISABLE_SIGNUP` nicht `true` ist. `ENABLE_EMAIL_SIGNUP` bleibt `true`, denn
es schaltet auch die Anmeldung mit E-Mail und Passwort ein.

## Root und dein eigenes Konto

Verwaltet wird der Server von **Root**, einem eigenen Konto ohne Profile,
das du beim ersten Aufruf der Weboberfläche einrichtest (siehe
[Erste Einrichtung](/Tivio/de/guides/administration/#erste-einrichtung)).
Root legt alle Konten an. Willst du selbst schauen, legst du dir als Root ein
normales Konto an oder übernimmst dein Nuvio-Cloud-Konto mit
`docker exec -it tivio tivio import-account`.

Konten haben keine Verwaltungsrechte, auch deines nicht. Nimm für Root ein
anderes Passwort als für dein Konto.

## Einladungslinks und Reset-Links

Neue Konten legt Root unter **Verwaltung → Konten** an (siehe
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

Passwort und Anmelde-E-Mail ändert jede Person selbst unter **Konto →
Erweitert**; beides verlangt das aktuelle Passwort. Eine Passwortänderung
meldet alle anderen Geräte und Browser dieses Kontos ab. Eine neue
Anmelde-E-Mail („E-Mail ändern“) gilt sofort, auch für die Anmeldung in den
Apps; angemeldete Geräte bleiben angemeldet. Weil Tivio keine E-Mails
verschickt, gibt es keine Bestätigungsmail an die neue Adresse; das aktuelle
Passwort ist die einzige Absicherung.

## Profile

Die Seite **Profile** listet bis zu 6 Profile. Profil 1 ist das Hauptprofil
und kann nicht gelöscht werden. Jedes Profil hat einen Namen, eine
Avatarfarbe, eine optionale PIN-Sperre und eigene Quellen und App-Daten.

Als Avatar bietet der Katalog einige neutrale Bilder an. Ein Profil kann auch
seine Initialen zeigen oder ein Bild von einer eigenen https://-Adresse.

Löschst du ein Profil, verschwinden seine Quellen-Zuweisungen, sein
Add-on-Schlüssel und alle seine App-Daten.

:::note[Jedes Profil nutzt seine eigenen Add-ons]
Die frühere App-Option, Profile 2 bis 6 die Add-ons von Profil 1 mitbenutzen
zu lassen, gibt es nicht mehr: Der Server hält sie für jedes Profil aus, egal
was eine App sendet. Jedes Profil bekommt immer sein eigenes Tivio-Add-on.
:::

## Sync-Daten der Apps

Unter **Sync-Daten** zeigt die Weboberfläche, was die Apps pro Profil
speichern: Fortschritt, Gesehenes, Bibliothek, Sammlungen und
**Tracking** (die Trakt-Optionen eines Profils, für TV und Handy zugleich;
die Anmeldung bei Trakt erfolgt in der App).
Plugins der Nuvio-Apps synchronisiert Tivio nicht, es speichert sie nicht. Unter **System** findest du die TV- und Mobile-Einstellungen,
unter **Konto** die Geräte. Diese Einträge kannst du ansehen und bearbeiten.

Add-ons werden nicht angezeigt: Tivio legt sein verwaltetes Add-on selbst
an, aktualisiert und entfernt es (siehe
[So erscheinen Streams in den Apps](/Tivio/de/guides/sources/#so-erscheinen-streams-in-den-apps)).
Sammlungen, die Root an alle Profile verteilt, sind als **Vom Server
verwaltet** markiert; sie lassen sich hier ansehen, aber nicht ändern.

### Integrationen

Den Menüpunkt **Services** gibt es nicht mehr (ein altes Lesezeichen auf
`/manage/services` führt zu **Tracking**). Die Integrationen für TMDB,
MDBList, Anime Skip und IntroDB kommen vom Server: Root legt sie einmal für
alle Profile fest, siehe
[Integrationen](/Tivio/de/guides/administration/#integrationen). Die Werte
eines einzelnen Profils änderst du in der App oder hier; es gilt, was zuletzt
geändert wurde. Speichert Root die Integrationen neu, überschreibt das die
geänderten Werte und Schlüssel in allen Profilen; unveränderte Standards
verteilt Root über **Abweichungen** → **Auf Standard zurücksetzen** erneut.

### Einstellungsseiten

Wenn die App gespeichert hat, während die Seite offen war, wendet Tivio nur
deine geänderten Werte auf den neuen Stand an und speichert sie. Die Meldung
lautet „Zwischenzeitliche Änderungen aus der App wurden beibehalten.“ Nach
drei vergeblichen Versuchen meldet die Seite den Konflikt wie bisher.

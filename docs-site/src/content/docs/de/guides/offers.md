---
title: Angebote
description: Eine Quelle mit einem anderen Konto teilen, jedes Angebot mit eigenem, eingeschränktem Zugang.
---

Mit einem **Angebot** teilst du eine deiner Quellen mit einem anderen Konto
auf demselben Server, zum Beispiel mit dem Haushalt der Großeltern.

## Eine Quelle anbieten

1. Öffne die Quelle unter **Quellen** und geh zu **Angebote an andere
   Konten**.
2. Klick auf **Anbieten**, wähl das Konto und gib den Zugang dafür ein:
   - **Jellyfin:** am besten ein eigener Jellyfin-Benutzer für dieses Konto,
     mit nur den freigegebenen Bibliotheken.
   - **Plex:** der Token eines eingeschränkten Plex-Benutzers für dieses
     Konto, zum Beispiel eines Freundes mit ausgewählten Bibliotheken.
   - **Xtream:** optional ein eigener Zugang. Leer lassen, um den Zugang der
     Quelle zu verwenden.

Das Angebot trägt **einen** eingeschränkten Zugang. Alle Profile des
Empfänger-Kontos nutzen ihn.

Das Angebot zeigt dann „Angeboten · wartet auf Antwort“, später „Angenommen“
oder „Abgelehnt“. Du kannst den **Zugang ändern**, es **Erneut anbieten**
oder **Zurückziehen**.

## Ein Angebot annehmen

Das Empfänger-Konto sieht das Angebot unter **Angebote**, nur mit Name, Typ
und Eigentümer.

1. Klick auf **Annehmen** und wähl die Profile, die die Quelle bekommen.
2. Die Quelle erscheint unter **Quellen → Angenommene Angebote**. Dort kannst
   du die zugewiesenen Profile später ändern.

**Ablehnen** oder **Nicht mehr nutzen** entfernt die Quelle aus allen deinen
Profilen. Der Eigentümer kann sie erneut anbieten.

## Was das Empfänger-Konto darf und was nicht

- Es entscheidet, welche seiner Profile die Quelle bekommen.
- Es sieht in der Weboberfläche nie die Serveradresse oder die Zugangsdaten.
- Es kann die Quelle nicht an ein drittes Konto weitergeben.

Ziehst du das Angebot zurück oder löschst die Quelle, verschwindet sie sofort
aus allen Profilen des Empfänger-Kontos.

:::caution[Datenschutzgrenze der direkten Wiedergabe]
Streams laufen **direkt** von deinem Medienserver zum Gerät. Tivio leitet sie
nicht durch. Die Geräte eines Profils bekommen deshalb in den Stream-Adressen
die öffentliche Adresse deines Servers und den eingeschränkten Token des
Profils oder Angebots, und wer Zugriff auf so ein Gerät hat, kann sie
auslesen. Tivio sorgt dafür, dass ein Gerät immer nur den Zugang seines
eigenen Profils oder Angebots bekommt, nie deine Admin-Zugangsdaten oder den
Zugang eines anderen Profils. Biete Quellen nur Konten an, denen du diesen
eingeschränkten Zugang anvertraust.
:::

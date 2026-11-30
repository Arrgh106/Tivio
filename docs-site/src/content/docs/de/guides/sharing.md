---
title: "Quellen teilen: Einreichen und Vergeben"
description: Eine Quelle samt Zugangsvorrat bei Root einreichen, das sie annimmt und einzelne Zugänge an andere Konten vergibt.
---

Konten auf einem Tivio-Server teilen Quellen nie direkt miteinander.
Stattdessen **reicht** ein Kontoinhaber eine Quelle bei Root **ein**. Root
**nimmt** sie **an** oder **lehnt** sie **ab** und **vergibt**
einzelne Zugänge an andere Konten. Deren Inhaber hakt dann die Profile an, die
sie nutzen.

Dasselbe Modell gilt für die Server von Root:
[Root-Quellen](/Tivio/de/guides/administration/#root-quellen) sind von Anfang
an angenommen, und Root vergibt ihre Zugänge an beliebige Konten.

## Eine Quelle einreichen

1. Lege die Quelle und ihre Zugänge an, wie unter
   [Quellen](/Tivio/de/guides/sources/#zugänge) beschrieben. Lege für jedes
   Konto oder jede Person, die die Quelle bekommen soll, einen Zugang an, zum
   Beispiel „gast1“ und „gast2“. Diese Zugänge sind der **Vorrat**, den Root
   verteilt.
2. Klicke auf der Seite der Quelle unter **Status** auf **Einreichen**. Der
   Status wechselt zu **Eingereicht**.

Solange sie wartet, und auch in jedem späteren Status, gelten deine eigenen
Vergaben und Zuweisungen weiter.

- **Zurückziehen** macht die Quelle wieder privat. Vergaben an andere Konten
  fallen sofort weg, samt ihrer Zuweisungen.
- Nach einer **Ablehnung** nutzt du die Quelle weiter selbst und kannst sie
  **erneut einreichen**.
- Änderst du Adresse oder Admin-API-Schlüssel einer angenommenen Quelle, geht
  sie zurück auf **Eingereicht**, und Vergaben an andere Konten fallen weg.
  Root muss sie erneut annehmen.

Wer deine Zugänge bekommt, erfährst du nicht. Auf der Seite der Quelle zeigt
ein Zugang nur **Frei**, **An dich vergeben** oder **Verteilt**.

## Annehmen und vergeben (Root)

Root sieht **Verwaltung → Einreichungen**, mit einer Zahl in der
Navigation, solange Einreichungen offen sind. Jeder Eintrag zeigt Name, Typ,
Inhaber, Adresse und Zahl der Zugänge der Quelle.

1. **Öffne** die Quelle, um sie anzusehen, oder **teste die Verbindung**.
2. **Nimm** sie **an** oder **lehne** sie **ab**. Wird eine angenommene Quelle
   später abgelehnt, fallen alle Vergaben an andere Konten weg.
3. Wähle auf der Seite der Quelle unter **Zugänge** für einen freien Zugang
   ein Konto und klicke auf **Vergeben**. Jeder Zugang gehört höchstens einem
   Konto; für einen zweiten Login vergibst du einen zweiten Zugang.
4. Öffne für dieses Konto **Verwaltung → Konten → Quellen verwalten** und hake
   seine Profile an. **Vorausgewählt ist nichts.** Alternativ macht das der
   Kontoinhaber selbst unter **Quellen → Dir vergebene Quellen**.

**Zurücknehmen** löst eine Vergabe; Profile des Kontos, die den Zugang nutzen,
verlieren die Quelle. Root kann bei eigenen und angenommenen Quellen Zugänge
anlegen, Name und Adressen jeder Quelle ändern, gespeicherte
Zugangsdaten aber nie lesen, nur überschreiben. Zugänge einer eingereichten
Quelle löschen kann nur der Inhaber.

Gesperrte Konten können keine Zugänge erhalten.

## Was der Empfänger sieht

- Unter **Quellen → Dir vergebene Quellen**: Name und Typ der Quelle und die
  dem Konto vergebenen Zugänge. Nie Adresse, Inhaber oder Zugangsdaten.
- Er entscheidet, welche seiner Profile die Quelle nutzen, und kann sie nicht
  weitergeben.
- Fällt eine Vergabe weg (zurückgenommen, zurückgezogen, abgelehnt,
  gelöscht), verschwindet die Quelle sofort und ohne Hinweis aus seinen
  Profilen. Im Protokoll steht ein Eintrag.

## Eine Quelle für ein Konto anlegen (Root)

Unter **Verwaltung → Konten → Quellen verwalten → Quelle hinzufügen** legt
Root eine Quelle an, die einem Konto gehört. Sie ist sofort angenommen, Root
kann also gleich Zugänge anlegen und vergeben. Das Konto kann sie jederzeit
zurückziehen. Es ist die Quelle des Kontos, und für sie gelten die
Netzwerkregeln für Konten: nur öffentliche Adressen. Ein Server in deinem
Heimnetz wird stattdessen eine
[Root-Quelle](/Tivio/de/guides/administration/#root-quellen).

:::caution[Datenschutzgrenze der direkten Wiedergabe]
Streams laufen **direkt** vom Medienserver zum Gerät. Tivio leitet sie nicht
durch. Die Geräte eines Profils bekommen deshalb in den Stream-Adressen die
öffentliche Adresse des Servers und den Token oder Login des Zugangs, und wer
Zugriff auf so ein Gerät hat, kann sie auslesen. Tivio sorgt dafür, dass ein
Gerät immer nur den Zugang bekommt, der seinem eigenen Profil zugewiesen ist,
nie den Admin-Schlüssel des Inhabers oder den Zugang eines anderen Kontos.
Reiche nur Quellen ein, deren Zugänge du herausgeben willst, und nutze dafür
eingeschränkte Benutzer.
:::

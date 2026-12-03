# TeamCraft UI – Deutsch
# Der Kalender: Ansichten, Editor, Kalenderliste, Aufgaben, Erinnerungen und Einstellungen.

## Place
rail-calendar = Kalender
rail-calendar-tip = Deine Termine, Besprechungen und Aufgaben und die Teamkalender deiner Bereiche
calendar-title = Kalender
calendar-default-name = Kalender
calendar-team-label = { $name } ({ $space })
calendar-workspace-label = { $name } (ganzes Team)
calendar-list-whole-team = Ganzes Team
calendar-new-whole-team-calendar = Neuer Kalender fürs ganze Team
calendar-creator-only = Nur Ersteller und Admins bearbeiten Termine
calendar-loading = Wird geladen …
calendar-loading-older = Ältere Einträge werden geladen …

## Header
calendar-today = Heute
calendar-today-tip = Zu heute (T)
calendar-previous = Zurück
calendar-next = Weiter
calendar-pick-date = Datum wählen
calendar-go-to = Gehe zu
calendar-range = { $from } – { $to } { $year }
calendar-view-tip = Kalenderansicht ändern
calendar-view-day = Tag
calendar-view-work-week = Arbeitswoche
calendar-view-week = Woche
calendar-view-month = Monat
calendar-view-agenda = Agenda
calendar-tasks = Aufgaben
calendar-join-link = Mit Link oder Code teilnehmen
calendar-join-label = Besprechungslink oder Code
calendar-join-invalid = Das ist kein Besprechungslink und kein Code. Füge den ganzen Link ein.
calendar-new-meeting = Neue Besprechung
calendar-new-event = Neuer Termin
calendar-new-task = Neue Aufgabe
calendar-new-more = Weitere Möglichkeiten
calendar-open = Öffnen

## Views
calendar-grid-label = Tage und Uhrzeiten
calendar-all-day = Ganztägig
calendar-day-events = { $count ->
    [0] { $day }, keine Termine
    [one] { $day }, ein Termin
   *[other] { $day }, { $count } Termine
}
calendar-more = { $count ->
    [one] +1 weiterer
   *[other] +{ $count } weitere
}
calendar-agenda-empty = In diesen Tagen ist nichts geplant.
calendar-no-title = (Ohne Titel)
calendar-when = { $day }, { $start } bis { $end }
calendar-when-all-day = { $day }, ganztägig
calendar-task-open = offen
calendar-task-done = erledigt
calendar-task-check = Erledigt: { $title }

## Marks
calendar-mark-pending = Noch nicht gespeichert
calendar-mark-failed = Konnte nicht gespeichert werden
calendar-mark-needs-confirmation = Wartet auf deine Bestätigung
calendar-mark-unsigned = Außerhalb von TeamCraft geschrieben: nicht von einem Mitglied signiert
calendar-mark-unverifiable = Von jemandem geschrieben, den dieses Gerät nicht mehr prüfen kann
calendar-mark-suspicious = Mit einem ersetzten Schlüssel signiert: bei der Person nachfragen
calendar-mark-cancelled = Abgesagt

## Conflicts
calendar-conflict = Während du „{ $title }“ bearbeitet hast, hat es jemand anderes geändert: { $fields } von dir wurde nicht übernommen.
calendar-conflict-dismiss = Verstanden
calendar-field-title = Titel
calendar-field-time = Zeit
calendar-field-location = Ort
calendar-field-description = Beschreibung
calendar-field-repeat = Wiederholung
calendar-field-other = weitere Änderungen
calendar-field-calendar = Kalender
calendar-field-invitees = Eingeladene

## Tasks
calendar-tasks-empty = Keine Aufgaben. Füge eine mit dem Plus hinzu.
calendar-tasks-overdue = Überfällig
calendar-tasks-today = Heute
calendar-tasks-upcoming = Demnächst
calendar-tasks-no-date = Ohne Datum
calendar-tasks-done = Erledigt

## Quick create and editor
calendar-title-placeholder = Titel hinzufügen
calendar-make-meeting = Als Besprechung
calendar-more-options = Weitere Optionen
calendar-save = Speichern
calendar-edit = Eintrag bearbeiten
calendar-zone = Zeitzone
calendar-start = Beginn
calendar-start-time = Beginn (Uhrzeit)
calendar-end = Ende
calendar-end-time = Ende (Uhrzeit)
calendar-due = Fällig
calendar-due-time = Fällig um
calendar-priority = Priorität
calendar-priority-none = Keine
calendar-priority-high = Hoch
calendar-priority-medium = Mittel
calendar-priority-low = Niedrig
calendar-assignees = Zugewiesen an
calendar-online-meeting = Onlinebesprechung
calendar-location-placeholder = Ort hinzufügen
calendar-description-placeholder = Beschreibung hinzufügen
calendar-length-minutes = { $count } Min.
calendar-length-hours = { $count } Std.
calendar-length-hours-minutes = { $hours } Std. { $minutes } Min.
calendar-length-days = { $count ->
    [one] 1 Tag
   *[other] { $count } Tage
}
calendar-repeat = Wiederholen
calendar-repeat-never = Keine Wiederholung
calendar-repeat-working-days = Jeden Arbeitstag
calendar-repeat-daily = Täglich
calendar-repeat-weekly = Wöchentlich
calendar-repeat-monthly = Monatlich
calendar-repeat-yearly = Jährlich
calendar-repeat-custom = Benutzerdefiniert …
calendar-repeat-kept = Wiederholt sich nach einer Regel aus einer anderen App. Sie bleibt, solange du nichts anderes wählst.
calendar-repeat-every = Alle
calendar-repeat-unit = Zeitraum
calendar-unit-days = { $count ->
    [one] Tag
   *[other] Tage
}
calendar-unit-weeks = { $count ->
    [one] Woche
   *[other] Wochen
}
calendar-unit-months = { $count ->
    [one] Monat
   *[other] Monate
}
calendar-unit-years = { $count ->
    [one] Jahr
   *[other] Jahre
}
calendar-repeat-days = An diesen Tagen
calendar-repeat-ends = Endet
calendar-repeat-end-never = Nie
calendar-repeat-end-after = Nach
calendar-repeat-end-count = Anzahl
calendar-repeat-times = { $count ->
    [one] Mal
   *[other] Malen
}
calendar-repeat-end-on = Am
calendar-repeat-end-day = Letzter Tag
calendar-color = Farbe
calendar-color-calendar = Farbe des Kalenders
calendar-color-default = Eigene Farbe des Kalenders
calendar-color-for-everyone = Für alle, die diesen Kalender sehen
calendar-show-as = Anzeigen als
calendar-show-busy = Beschäftigt
calendar-show-tentative = Mit Vorbehalt
calendar-show-free = Frei
calendar-show-out-of-office = Abwesend
calendar-reminders = Erinnerungen
calendar-reminders-own = Deine eigenen Erinnerungen: Die anderen, die diesen Kalender sehen, behalten ihre.
calendar-reminder-at-start = Zu Beginn
calendar-reminder-minutes = { $count } Min. vorher
calendar-reminder-hours = { $count ->
    [one] 1 Stunde vorher
   *[other] { $count } Stunden vorher
}
calendar-reminder-days = { $count ->
    [one] 1 Tag vorher
   *[other] { $count } Tage vorher
}
calendar-reminder-days-before-at = { $count ->
    [one] Am Vortag um { $time }
   *[other] { $count } Tage vorher um { $time }
}
calendar-scope-save = Dieser Termin wiederholt sich. Nur diesen ändern oder alle?
calendar-scope-this = Diesen Termin
calendar-scope-all = Alle Termine
calendar-delete = Löschen
calendar-delete-confirm = Diesen Eintrag löschen? Er verschwindet für alle, die diesen Kalender sehen.
calendar-delete-series = Dieser Eintrag wiederholt sich. Nur diesen löschen oder alle? Sie verschwinden für alle, die diesen Kalender sehen.
calendar-discard-question = Änderungen verwerfen?
calendar-keep-editing = Weiter bearbeiten
calendar-discard = Verwerfen
calendar-retry = Erneut versuchen
calendar-write-failed = Diese Änderung konnte nicht gespeichert werden. Versuche es erneut oder verwirf sie.
calendar-read-only = Du kannst diesen Eintrag sehen, aber nicht ändern.

## Editor errors
calendar-error-title = Gib einen Titel ein.
calendar-error-title-long = Kürze den Titel auf { $max } Zeichen.
calendar-error-calendar = Wähle einen Kalender, in den du eintragen darfst.
calendar-error-start = Gib Datum und Uhrzeit des Beginns ein.
calendar-error-end = Gib Datum und Uhrzeit des Endes ein.
calendar-error-end-before-start = Das Ende liegt vor dem Beginn.
calendar-error-due = Gib ein Fälligkeitsdatum ein oder lass das Feld leer.
calendar-error-zone = Wähle eine Zeitzone aus der Liste.
calendar-error-repeat = Diese Wiederholung kann nicht gelesen werden. Wähle eine andere.
calendar-error-interval = Gib eine Zahl von 1 bis 999 ein.
calendar-error-count = Gib eine Anzahl von 1 bis 1000 ein.
calendar-error-until = Gib den letzten Tag ein.
calendar-error-no-work-days = Lege zuerst in den Einstellungen deine Arbeitstage fest.
calendar-error-meeting-repeat = Besprechungen wiederholen sich täglich, wöchentlich oder monatlich. Wähle eines davon.

## Calendar list
calendar-list = Kalender
calendar-list-personal = Meine Kalender
calendar-list-options = Kalenderoptionen
calendar-new-calendar = Neuer Kalender
calendar-new-team-calendar = Neuer Teamkalender
calendar-name = Name
calendar-create = Erstellen
calendar-rename = Umbenennen
calendar-archive = Archivieren
calendar-restore = Wiederherstellen
calendar-delete-calendar = Kalender löschen
calendar-delete-calendar-question = Diesen Kalender mit allen Einträgen löschen? Alle, die ihn sehen, verlieren sie.
calendar-error-name = Gib einen Namen mit höchstens 200 Zeichen ein.
calendar-protection-encrypted = Ende-zu-Ende-verschlüsselt
calendar-protection-readable = Für den Server lesbar (CalDAV)
calendar-make-readable = Für CalDAV lesbar machen …
calendar-make-encrypted = Wieder verschlüsseln …
calendar-readable-question = Diesen Kalender für den Server lesbar machen, für CalDAV-Apps?
calendar-readable-consequences = Der Server kann ihn dann lesen und ändern, und sein ganzer Verlauf wird lesbar hochgeladen, nicht nur neue Einträge. Einträge, die CalDAV-Apps schreiben, sind nicht von einem Mitglied signiert; sie werden markiert.
calendar-readable-confirm = Lesbar machen
calendar-readable-restored = Dieser Kalender ist für den Server lesbar (CalDAV). Dieses Gerät wurde aus einer Sicherung wiederhergestellt und kann allein nicht bestätigen, dass das noch deine aktuelle Wahl ist.
calendar-readable-keep = Lesbar lassen
calendar-protection-notice-readable = { $name } hat diesen Kalender für CalDAV für den Server lesbar gemacht.
calendar-protection-notice-encrypted = { $name } hat diesen Kalender wieder Ende-zu-Ende-verschlüsselt.
calendar-protection-notice-readable-own = Auf einem anderen deiner Geräte für CalDAV für den Server lesbar gemacht.
calendar-protection-notice-encrypted-own = Auf einem anderen deiner Geräte wieder Ende-zu-Ende-verschlüsselt.
calendar-someone = Jemand
calendar-encrypt-question = Diesen Kalender wieder Ende-zu-Ende verschlüsseln?
calendar-encrypt-consequences = Die lesbare Kopie auf dem Server wird gelöscht. Kopien, die CalDAV-Apps schon abgerufen haben, bleiben bei ihnen.
calendar-encrypt-confirm = Verschlüsseln
calendar-status-pending = Änderungen werden gespeichert …
calendar-status-archived = Archiviert: nur lesen
calendar-status-waiting = Wartet auf Zugang: Das Gerät eines anderen Mitglieds lässt dieses Gerät herein.
calendar-status-updating = Wird aktualisiert …
calendar-status-failed = Kann gerade nicht aktualisiert werden. Es wird erneut versucht.
calendar-writes-failed = { $count ->
    [one] Eine Änderung konnte nicht gespeichert werden.
   *[other] { $count } Änderungen konnten nicht gespeichert werden.
}

## Change notices
calendar-notify-changes = Über neue und geänderte Termine informieren
calendar-change-created = { $name } hat es zu { $calendar } hinzugefügt
calendar-change-changed = { $name } hat es in { $calendar } geändert
calendar-change-deleted = { $name } hat es aus { $calendar } gelöscht
calendar-change-private = Ein Teamkalender hat sich geändert

## Reminders
calendar-reminder-private = Kalendererinnerung
calendar-reminder-in = In { $count } Min. · { $span }
calendar-reminder-now = Jetzt · { $span }
calendar-reminder-due = Fällig { $time }
calendar-reminder-overdue = Überfällig seit { $time }
calendar-reminder-done = Erledigt
calendar-reminder-snooze = Später erinnern
calendar-reminder-dismiss = Schließen
calendar-reminder-open-chat = Chat öffnen

## Settings
settings-calendar = Kalender
settings-calendar-hint = Auf deine Geräte synchronisiert, Ende-zu-Ende-verschlüsselt.
settings-calendar-work-days = Arbeitstage
settings-calendar-work-days-hint = Die Arbeitswoche und „Jeden Arbeitstag“ verwenden sie.
settings-calendar-hours = Arbeitszeit
settings-calendar-hours-hint = Wird in Tages- und Wochenansicht zuerst gezeigt; der Rest ist schattiert.
settings-calendar-hours-start = Beginn der Arbeitszeit
settings-calendar-hours-end = Ende der Arbeitszeit
settings-calendar-first-day = Erster Tag der Woche
settings-calendar-first-day-locale = Aus der Sprache
settings-calendar-monday = Montag
settings-calendar-sunday = Sonntag
settings-calendar-saturday = Samstag
settings-calendar-length = Dauer neuer Termine
settings-calendar-reminder = Erinnerung für neue Termine
settings-calendar-reminder-none = Keine Erinnerung
settings-calendar-second-zone = Zweite Zeitzone
settings-calendar-second-zone-hint = Eine zweite Stundenspalte in Tages- und Wochenansicht, z. B. America/New_York. Leer: keine.
settings-calendar-zone-unknown = Diese Zeitzone ist unbekannt. Verwende einen Namen wie Europe/Berlin.

## Besprechungen im Kalender (docs/calendar.md §6)
calendar-scope-following = Diesen und alle folgenden Termine
calendar-everyone-in = Alle in { $space }
calendar-field-externals = Per E-Mail einladen
calendar-externals-placeholder = name@example.com, eine pro Zeile
calendar-meeting-not-e2ee = Die Angaben zur Besprechung (Titel, Zeit, Eingeladene) sind nicht Ende-zu-Ende-verschlüsselt: Der Server verschickt die Einladungen und Erinnerungen. Chat und Anruf der Besprechung sind verschlüsselt.
calendar-mark-not-e2ee = Besprechung, nicht Ende-zu-Ende-verschlüsselt
calendar-mark-unanswered = Einladung, noch nicht beantwortet
calendar-invitation-organizer = Organisiert von { $name }
calendar-invitation-answer = Deine Antwort
calendar-answer-accept = Zusagen
calendar-answer-maybe = Vielleicht
calendar-answer-decline = Absagen

## Kalender-Apps (docs/calendar.md §7.2) und private Belegtzeiten (§6.3)
calendar-keep-private = Privat halten
calendar-keep-private-hint = Kolleginnen und Kollegen sehen nicht, wann du laut diesem Kalender belegt bist.
calendar-use-in-app = In einer anderen App nutzen …
calendar-connect-entry = Kalender-App verbinden …
calendar-connect-title = Kalender-App verbinden
calendar-connect-one-title = In einer anderen App nutzen
calendar-connect-made-title = Dein neues App-Passwort
calendar-connect-intro = Kalender-Apps wie Thunderbird, Apple Kalender, DAVx5 oder Outlook mit einem CalDAV-Add-in können deine Kalender zeigen und ändern. Deine Anmeldung können sie nicht nutzen, darum bekommt jede App ein eigenes Passwort.
calendar-connect-unavailable = Kalender-Apps lassen sich hier nicht verbinden.
calendar-connect-forbidden = Deine Organisation erlaubt keine Kalender-Apps.
calendar-connect-name = Gerätename
calendar-connect-name-example = Thunderbird auf meinem Laptop
calendar-connect-name-hint = Damit du deine App-Passwörter auseinanderhältst und das richtige widerrufst.
calendar-connect-kind = Was erstellen
calendar-connect-kind-password = Ein App-Passwort
calendar-connect-kind-link = Einen Abo-Link nur zum Lesen
calendar-connect-link-warning = Wer den Link hat, kann diesen Kalender lesen. Widerrufe ihn unter Einstellungen > Geräte, falls er in falsche Hände gerät.
calendar-connect-access = Zugriff
calendar-connect-read-write = Lesen und ändern
calendar-connect-read-only = Nur lesen
calendar-connect-calendars = Kalender
calendar-connect-none-included = Keiner dieser Kalender lässt sich in Kalender-Apps nutzen.
calendar-connect-encrypted = Nicht dabei, weil Ende-zu-Ende-verschlüsselt: Nur wem der Kalender gehört, kann ihn lesbar machen.
calendar-connect-not-allowed = Nicht dabei, weil deine Organisation Kalender-Apps dafür nicht erlaubt.
calendar-connect-make = App-Passwort erstellen
calendar-connect-make-link = Abo-Link erstellen
calendar-connect-error-name = Gib das Gerät oder die App an, für die das Passwort ist.
calendar-connect-error-name-long = Höchstens 100 Zeichen.
calendar-connect-error-calendars = Keiner dieser Kalender lässt sich in Kalender-Apps nutzen.
calendar-connect-once = Kopiere das Passwort für „{ $name }“ jetzt: Es wird nur dieses eine Mal angezeigt. Geht es verloren, erstelle ein neues.
calendar-connect-link-once = Kopiere den Link für „{ $name }“ jetzt: Er wird nur dieses eine Mal angezeigt.
calendar-connect-server = Serveradresse
calendar-connect-username = Benutzername
calendar-connect-password = Passwort
calendar-connect-link = Abo-Link
calendar-connect-qr-hint = Auf dem Handy mit DAVx5 scannen: Server und Benutzername werden ausgefüllt. Dann das Passwort einfügen.
calendar-connect-calendar-urls = Adressen einzelner Kalender
calendar-connect-calendar-url = Kalenderadresse
calendar-connect-hints = In deiner App
calendar-connect-hint-thunderbird = Thunderbird: Neuer Kalender > Im Netzwerk, Benutzername und Serveradresse eingeben.
calendar-connect-hint-apple = Apple Kalender: Einstellungen > Accounts > Account hinzufügen > Anderer CalDAV-Account, „Manuell“ wählen.
calendar-connect-hint-davx5 = DAVx5: den Code scannen oder mit URL und Benutzername anmelden.
calendar-connect-hint-outlook = Outlook: ein CalDAV-Add-in installieren, dann die Serveradresse eintragen.
calendar-connect-switched = Jetzt Ende-zu-Ende-verschlüsselt; wird beim Fortfahren für Kalender-Apps vom Server lesbar:
calendar-connect-notice-title = Für den Server lesbar
calendar-connect-notice = Damit Kalender-Apps „{ $name }“ nutzen können, muss der Server ihn lesen können. Er ist ab jetzt für den Server lesbar.
calendar-connect-notice-team = Der Server kann dann diesen ganzen Kalender lesen und ändern, auch die Einträge der anderen Mitglieder.
calendar-connect-notice-more = Mehr
calendar-connect-notice-confirm = Lesbar machen und fortfahren
calendar-connect-back = Zurück
calendar-connect-switching = Die Kalender werden lesbar gemacht …
calendar-connect-making = Das App-Passwort wird erstellt …
calendar-connect-done = Fertig

## Zeit finden (docs/calendar.md §6.3)
calendar-find-time = Zeit finden
calendar-find-time-loading = Belegtzeiten werden abgefragt …
calendar-find-time-failed = Die Belegtzeiten ließen sich nicht laden. Das Raster zeigt keine.
calendar-find-time-you = Du
calendar-find-time-row = { $count ->
    [0] { $name }: den ganzen Tag frei
    [one] { $name }: einmal belegt
   *[other] { $name }: { $count }-mal belegt
}
calendar-find-time-truncated = Spätere Belegtzeiten fehlen vielleicht.
calendar-find-time-free = Alle haben Zeit um:
calendar-find-time-none-free = An diesem Tag lassen die geteilten Zeiten keine gemeinsame Lücke.
calendar-find-time-busy = Belegt
calendar-find-time-tentative = Vorläufig
calendar-find-time-away = Abwesend
calendar-find-time-working = Deine Arbeitszeit

## Colleagues' calendars (docs/calendar.md §6.3)

calendar-colleagues = Kolleginnen und Kollegen
calendar-colleagues-open = Kalender einer Kollegin oder eines Kollegen öffnen…
calendar-colleagues-dialog = Kalender öffnen
calendar-colleagues-chosen = Zu öffnende Kalender
calendar-colleagues-already = Bereits geöffnet
calendar-colleagues-hint = Du siehst, wann jemand belegt ist, nie, was die Person tut. Privat gehaltene Kalender sind nicht dabei.
calendar-colleagues-confirm = Öffnen
calendar-colleagues-limit = { $count ->
    [one] Du kannst einen Kalender öffnen. Entferne zuerst einen.
   *[other] Du kannst bis zu { $count } Kalender öffnen. Entferne zuerst einen.
}
calendar-colleagues-off = Belegte Zeiten sind auf diesem Server ausgeschaltet. Kalender von Kolleginnen und Kollegen zeigen nur ihre Besprechungen.
calendar-colleagues-failed = Die belegten Zeiten der Kolleginnen und Kollegen konnten nicht geladen werden.
calendar-colleagues-truncated = Spätere belegte Zeiten von { $name } fehlen eventuell.
calendar-colleague-remove = Kalender von { $name } entfernen
calendar-colleague-busy = belegt
calendar-colleague-tentative = mit Vorbehalt
calendar-colleague-away = abwesend
calendar-colleague-block = { $name }: { $kind }, { $start } bis { $end }
calendar-colleague-day = { $count ->
    [0] { $name }: frei
    [one] { $name }: einmal belegt
   *[other] { $name }: { $count }-mal belegt
}

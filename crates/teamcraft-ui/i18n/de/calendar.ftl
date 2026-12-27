# TeamCraft UI – Deutsch
# Der Kalender: Ansichten, Editor, Kalenderliste, Aufgaben, Erinnerungen und Einstellungen.

## Place
calendar-default-name = Kalender
calendar-team-label = { $name } ({ $space })
calendar-workspace-label = { $name } (ganzes Team)
calendar-list-whole-team = Ganzes Team
calendar-new-whole-team-calendar = Neuer Kalender
calendar-creator-only = Nur Ersteller und Admins können Einträge bearbeiten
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
calendar-week-short = KW { $week }
calendar-week-full = Kalenderwoche { $week }
calendar-day-events = { $count ->
    [0] { $day }, keine Termine
    [one] { $day }, ein Termin
   *[other] { $day }, { $count } Termine
}
calendar-more = { $count ->
    [one] +1 weiterer
   *[other] +{ $count } weitere
}
calendar-agenda-empty = Keine Termine in diesem Zeitraum.
calendar-no-title = (Ohne Titel)
calendar-when = { $day }, { $start } bis { $end }
calendar-when-all-day = { $day }, ganztägig
calendar-when-days = { $first } bis { $last }, ganztägig
calendar-task-open = offen
calendar-task-done = erledigt
calendar-task-check = Erledigt: { $title }

## Marks
calendar-mark-pending = Noch nicht gespeichert
calendar-mark-failed = Konnte nicht gespeichert werden
calendar-mark-needs-confirmation = Bestätigung erforderlich
calendar-mark-unsigned = Extern erstellt, nicht signiert
calendar-mark-unverifiable = Signatur nicht prüfbar
calendar-mark-suspicious = Signiert mit ersetztem Schlüssel – bitte beim Absender nachfragen
calendar-mark-cancelled = Abgesagt

## Conflicts
calendar-conflict = „{ $title }“ wurde gleichzeitig von jemand anderem geändert. Nicht übernommen: { $fields }.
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
calendar-tasks-empty = Keine Aufgaben
calendar-tasks-overdue = Überfällig
calendar-tasks-today = Heute
calendar-tasks-upcoming = Demnächst
calendar-tasks-no-date = Ohne Datum
calendar-tasks-done = Erledigt

## Quick create and editor
calendar-title-placeholder = Titel hinzufügen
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
calendar-repeat-kept = Wiederholungsregel aus einer anderen App. Sie bleibt unverändert, solange keine andere gewählt wird.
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
    [one] Termin
   *[other] Terminen
}
calendar-repeat-end-on = Am
calendar-repeat-end-day = Letzter Tag
calendar-color = Farbe
calendar-color-calendar = Farbe des Kalenders
calendar-color-default = Standard
calendar-color-for-everyone = Für alle Mitglieder des Kalenders
calendar-show-as = Anzeigen als
calendar-show-busy = Beschäftigt
calendar-show-tentative = Mit Vorbehalt
calendar-show-free = Frei
calendar-show-out-of-office = Abwesend
calendar-reminders = Erinnerungen
calendar-reminders-own = Nur für dich. Andere Mitglieder haben eigene Erinnerungen.
calendar-reminder-row = Erinnerung { $number }
calendar-reminder-kind-label = Erinnerung { $number }, Art
calendar-reminder-amount-label = Erinnerung { $number }, Anzahl
calendar-reminder-unit-label = Erinnerung { $number }, Einheit
calendar-reminder-day-label = Erinnerung { $number }, Tag
calendar-reminder-days-label = Erinnerung { $number }, Tage vorher
calendar-reminder-time-label = Erinnerung { $number }, Uhrzeit
calendar-reminder-remove = Erinnerung { $number } entfernen
calendar-reminder-kind-app = App-Mitteilung
calendar-reminder-kind-email = E-Mail
calendar-reminder-unit-minutes = { $count ->
    [one] Minute
   *[other] Minuten
}
calendar-reminder-unit-hours = { $count ->
    [one] Stunde
   *[other] Stunden
}
calendar-reminder-unit-days = { $count ->
    [one] Tag
   *[other] Tage
}
calendar-reminder-unit-weeks = { $count ->
    [one] Woche
   *[other] Wochen
}
calendar-reminder-before = vorher
calendar-reminder-on-the-day = Am selben Tag
calendar-reminder-days-before-choice = Tage vorher
calendar-reminder-days-unit = { $count ->
    [one] Tag vorher
   *[other] Tage vorher
}
calendar-reminder-at = um
calendar-reminder-add = Erinnerung hinzufügen
calendar-reminder-max = { $count ->
    [one] Höchstens 1 Erinnerung.
   *[other] Höchstens { $count } Erinnerungen.
}
calendar-reminder-too-many = { $count ->
    [one] Höchstens 1 Erinnerung erlaubt.
   *[other] Höchstens { $count } Erinnerungen erlaubt.
}
calendar-reminder-unknown = Erinnerung aus einer anderen App (hier nicht änderbar)
calendar-reminder-error-range = Gib eine Zahl von { $min } bis { $max } ein.
calendar-reminder-error-time = Gib eine Uhrzeit ein.
calendar-reminder-error-duplicate = Diese Erinnerung gibt es schon.
calendar-reminder-error-unknown = Diese Erinnerung kann nicht gespeichert werden. Bitte entfernen.
calendar-reminder-email-policy-off = E-Mail-Erinnerungen sind deaktiviert. Wähle App-Mitteilung oder entferne die Erinnerung.
calendar-reminder-email-no-mail-server = Auf diesem Server ist kein E-Mail-Versand eingerichtet. Wähle App-Mitteilung oder entferne die Erinnerung.
calendar-reminder-email-no-address = Für dein Konto ist keine E-Mail-Adresse hinterlegt. Wähle App-Mitteilung oder entferne die Erinnerung.
calendar-reminder-email-unavailable = E-Mail-Erinnerungen sind derzeit nicht verfügbar. Wähle App-Mitteilung oder entferne die Erinnerung.
calendar-reminder-email-note = Für E-Mail-Erinnerungen erhält der Server Titel, Zeit und Ort dieses Termins.
calendar-scope-save = Dieser Termin wiederholt sich. Nur diesen ändern oder alle?
calendar-scope-this = Diesen Termin
calendar-scope-all = Alle Termine
calendar-delete = Löschen
calendar-delete-confirm = Diesen Eintrag löschen? Er wird für alle Mitglieder des Kalenders gelöscht.
calendar-delete-series = Dieser Eintrag wiederholt sich. Nur diesen oder alle löschen? Gelöscht wird für alle Mitglieder des Kalenders.
calendar-discard-question = Änderungen verwerfen?
calendar-keep-editing = Weiter bearbeiten
calendar-discard = Verwerfen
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
calendar-error-repeat = Ungültige Wiederholungsregel. Wähle eine andere.
calendar-error-interval = Gib eine Zahl von 1 bis 999 ein.
calendar-error-count = Gib eine Anzahl von 1 bis 1000 ein.
calendar-error-until = Gib den letzten Tag ein.
calendar-error-no-work-days = Lege zuerst in den Einstellungen deine Arbeitstage fest.
calendar-error-meeting-repeat = Besprechungen können nur täglich, wöchentlich oder monatlich wiederholt werden.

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
calendar-delete-calendar-question = Kalender mit allen Einträgen löschen? Die Einträge werden für alle Mitglieder gelöscht.
calendar-error-name = Gib einen Namen mit höchstens 200 Zeichen ein.
calendar-protection-encrypted = Ende-zu-Ende-verschlüsselt
calendar-protection-readable = In anderen Apps nutzbar
calendar-make-encrypted = Freigabe für andere Apps beenden …
calendar-readable-consequences = Für die Nutzung in anderen Apps wird der Kalender für den Server lesbar und änderbar, auch alle bisherigen Einträge. Von anderen Apps erstellte Einträge werden markiert.
calendar-readable-restored = Dieser Kalender ist für andere Apps freigegeben. Da dieses Gerät aus einer Sicherung wiederhergestellt wurde, bitte die Freigabe bestätigen.
calendar-readable-keep = Freigabe behalten
calendar-protection-notice-readable = Von { $name } für andere Apps freigegeben.
calendar-protection-notice-encrypted = Freigabe für andere Apps von { $name } beendet.
calendar-protection-notice-readable-own = Auf einem anderen Gerät für andere Apps freigegeben.
calendar-protection-notice-encrypted-own = Freigabe für andere Apps auf einem anderen Gerät beendet.
calendar-someone = Jemand
calendar-encrypt-question = Freigabe für andere Apps beenden?
calendar-encrypt-consequences = Verbundene Apps erhalten keine Änderungen mehr, und der Server kann den Kalender nicht mehr lesen. Bereits geladene Daten bleiben in den Apps.
calendar-encrypt-confirm = Freigabe beenden
calendar-status-pending = Änderungen werden gespeichert …
calendar-status-archived = Archiviert (schreibgeschützt)
calendar-status-waiting = Wartet auf Freischaltung durch ein anderes Mitglied
calendar-status-updating = Wird aktualisiert …
calendar-status-failed = Aktualisierung fehlgeschlagen. Neuer Versuch folgt.
calendar-writes-failed = { $count ->
    [one] Eine Änderung konnte nicht gespeichert werden.
   *[other] { $count } Änderungen konnten nicht gespeichert werden.
}

## Change notices
calendar-notify-changes = Über neue und geänderte Termine informieren
calendar-change-created = { $name } hat einen Termin in { $calendar } erstellt
calendar-change-changed = { $name } hat einen Termin in { $calendar } geändert
calendar-change-deleted = { $name } hat einen Termin in { $calendar } gelöscht
calendar-change-private = Änderung in einem Teamkalender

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

## Besprechungen im Kalender (docs/calendar.md §6)
calendar-scope-following = Diesen und alle folgenden Termine
calendar-field-externals = Per E-Mail einladen
calendar-externals-placeholder = name@example.com, eine pro Zeile
calendar-meeting-not-e2ee = Titel, Zeit und Teilnehmende von Besprechungen sind nicht Ende-zu-Ende-verschlüsselt, da der Server Einladungen und Erinnerungen versendet. Chat und Anruf sind verschlüsselt.
calendar-mark-not-e2ee = Besprechung, nicht Ende-zu-Ende-verschlüsselt
calendar-mark-unanswered = Einladung, noch nicht beantwortet
calendar-invitation-organizer = Organisiert von { $name }
calendar-invitation-answer = Deine Antwort
calendar-answer-accept = Zusagen
calendar-answer-maybe = Vielleicht
calendar-answer-decline = Absagen

## Kalender-Apps (docs/calendar.md §7.2) und private Belegtzeiten (§6.3)
calendar-keep-private = Belegte Zeiten nicht zeigen
calendar-keep-private-hint = Belegte Zeiten aus diesem Kalender werden anderen nicht angezeigt (Zeit finden, Status).
calendar-use-in-app = In einer anderen App nutzen …
calendar-connect-title = Kalender-App verbinden
calendar-connect-one-title = In einer anderen App nutzen
calendar-connect-made-title = Dein neues App-Passwort
calendar-connect-intro = Kalender-Apps wie Thunderbird, Apple Kalender, DAVx5 oder Outlook können freigegebene Kalender anzeigen und bearbeiten. Jede App erhält ein eigenes App-Passwort.
calendar-connect-unavailable = Kalender-Apps lassen sich hier nicht verbinden.
calendar-connect-forbidden = Deine Organisation erlaubt keine Kalender-Apps.
calendar-connect-name = Gerätename
calendar-connect-name-example = Thunderbird auf meinem Laptop
calendar-connect-name-hint = Zur Unterscheidung deiner App-Passwörter.
calendar-connect-kind = Art
calendar-connect-kind-password = Ein App-Passwort
calendar-connect-kind-link = Einen Abo-Link nur zum Lesen
calendar-connect-link-warning = Wer den Link hat, kann diesen Kalender lesen. Widerrufe ihn unter Einstellungen > Geräte, falls er in falsche Hände gerät.
calendar-connect-access = Zugriff
calendar-connect-read-write = Lesen und ändern
calendar-connect-read-only = Nur lesen
calendar-connect-calendars = Kalender
calendar-connect-reach-all = Alle freigegebenen Kalender
calendar-connect-reach-all-hint = Kalender, die du später freigibst, erscheinen auch in der App, ohne neues Passwort.
calendar-connect-reach-only = Nur diese Kalender
calendar-connect-none-shared = Noch kein Kalender für andere Apps freigegeben. Freigeben über „In einer anderen App nutzen …“ im Kalendermenü.
calendar-connect-add-hint = Weitere Kalender über „In einer anderen App nutzen …“ im Kalendermenü freigeben.
calendar-connect-make = App-Passwort erstellen
calendar-connect-make-link = Abo-Link erstellen
calendar-connect-error-name = Gib einen Gerätenamen ein.
calendar-connect-error-name-long = Höchstens 100 Zeichen.
calendar-connect-error-calendars = Wähle mindestens einen Kalender.
calendar-connect-once = Passwort für „{ $name }“ jetzt kopieren – es wird nur einmal angezeigt.
calendar-connect-link-once = Link für „{ $name }“ jetzt kopieren – er wird nur einmal angezeigt.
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
calendar-connect-notice = Für die Nutzung in anderen Apps wird „{ $name }“ für den Server lesbar und änderbar.
calendar-connect-notice-team = Das betrifft den ganzen Kalender, auch die Einträge anderer Mitglieder.
calendar-connect-notice-more = Mehr
calendar-connect-notice-confirm = Freigeben
calendar-connect-switching = Freigabe läuft …
calendar-connect-done = Fertig
calendar-connect-shared = „{ $name }“ erscheint beim nächsten Abgleich in deinen verbundenen Apps.
calendar-connect-another = Weitere App verbinden …
calendar-share-not-yours = Nur wer diesen Kalender verwaltet, kann ihn für andere Apps freigeben.
calendar-share-not-allowed = Deine Organisation erlaubt Kalender-Apps für diesen Kalender nicht.

## Zeit finden (docs/calendar.md §6.3)
calendar-find-time = Zeit finden
calendar-find-time-loading = Belegte Zeiten werden geladen …
calendar-find-time-failed = Belegte Zeiten konnten nicht geladen werden.
calendar-find-time-you = Du
calendar-find-time-row = { $count ->
    [0] { $name }: den ganzen Tag frei
    [one] { $name }: einmal belegt
   *[other] { $name }: { $count }-mal belegt
}
calendar-find-time-truncated = Möglicherweise unvollständig.
calendar-find-time-free = Alle haben Zeit um:
calendar-find-time-none-free = Kein gemeinsamer freier Zeitraum an diesem Tag.
calendar-find-time-busy = Belegt
calendar-find-time-tentative = Mit Vorbehalt
calendar-find-time-away = Abwesend
calendar-find-time-working = Deine Arbeitszeit

## Colleagues' calendars (docs/calendar.md §6.3)

calendar-colleagues = Kolleginnen und Kollegen
calendar-colleagues-open = Kalender einer Person öffnen …
calendar-colleagues-dialog = Kalender öffnen
calendar-colleagues-chosen = Zu öffnende Kalender
calendar-colleagues-already = Bereits geöffnet
calendar-colleagues-hint = Angezeigt werden nur belegte Zeiten, keine Details. Private Kalender sind ausgenommen.
calendar-colleagues-confirm = Öffnen
calendar-colleagues-limit = { $count ->
    [one] Höchstens ein Kalender. Entferne zuerst einen.
   *[other] Höchstens { $count } Kalender. Entferne zuerst einen.
}
calendar-colleagues-off = Belegte Zeiten sind auf diesem Server deaktiviert. Es werden nur Besprechungen angezeigt.
calendar-colleagues-failed = Belegte Zeiten konnten nicht geladen werden.
calendar-colleagues-truncated = Belegte Zeiten von { $name } möglicherweise unvollständig.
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

## The details card beside an entry
calendar-peek-recurring = Wiederholt sich
calendar-peek-task-done = Erledigt
calendar-peek-task-open = Offen
calendar-peek-answer-none = Nicht beantwortet
calendar-peek-answer-accepted = Zugesagt
calendar-peek-answer-tentative = Mit Vorbehalt zugesagt
calendar-peek-answer-declined = Abgesagt
calendar-colleagues-empty = Kalender von Kolleginnen und Kollegen öffnen, um belegte Zeiten zu sehen.
calendar-whole-team-empty = Kalender für alle, z. B. Urlaub.

## The small month in the calendar list
calendar-mini-previous = Vorheriger Monat
calendar-mini-next = Nächster Monat
calendar-week-column = Kalenderwoche

## The quick form
calendar-quick-kind = Art
calendar-kind-event = Termin
calendar-kind-meeting = Besprechung
calendar-kind-task = Aufgabe
calendar-quick-title-placeholder = Titel hinzufügen
calendar-quick-due-at = Fällig { $when }
calendar-quick-meeting-hint = Mit Videoanruf und Chat. Teilnehmende im nächsten Schritt einladen.
calendar-quick-continue = Weiter

## Freigabe für Personen (docs/calendar.md §5.4)
calendar-list-shared = Für mich freigegeben
calendar-shared-label = { $name } ({ $owner })
calendar-shared-with = { $count ->
    [one] Für 1 Person freigegeben
   *[other] Für { $count } Personen freigegeben
}
calendar-shared-with-team = Für alle im Team freigegeben
calendar-shared-empty = Noch keine freigegebenen Kalender.
calendar-people-open = Freigeben …
calendar-people-title = „{ $name }“ freigeben
calendar-people-chosen = Freigeben für
calendar-people-already = Hat Zugriff
calendar-people-level = Berechtigung
calendar-people-level-of = Berechtigung von { $name }
calendar-people-level-read = Alle Details
calendar-people-level-edit = Bearbeiten
calendar-people-share = Freigeben
calendar-people-hint = Alle mit Zugriff sehen sämtliche Einträge, auch vergangene. Einmal freigegeben, lässt sich der Kalender nicht mehr in anderen Apps nutzen.
calendar-people-team = Alle im Team
calendar-people-level-none = Kein Zugriff
calendar-people-team-hint = Teammitglieder können diesen Kalender selbst hinzufügen. Gäste nicht.
calendar-people-team-waiting = Noch nicht verfügbar. TeamCraft versucht es weiter.
calendar-people-team-end-question = { $count ->
    [one] 1 Person, die diesen Kalender hinzugefügt hat, verliert den Zugriff.
   *[other] { $count } Personen, die diesen Kalender hinzugefügt haben, verlieren den Zugriff.
}
calendar-people-team-end = Zugriff entfernen
calendar-people-through-team = Über „Alle im Team“ hinzugefügt
calendar-people-access = Personen mit Zugriff
calendar-people-remove = Zugriff von { $name } entfernen
calendar-people-no-device = Erhält Zugriff nach der nächsten Anmeldung.
calendar-people-granting = Noch nicht freigegeben. Öffne TeamCraft auf einem deiner anderen Geräte.
calendar-people-withdrawing = Der Zugriff wird entfernt, sobald der Server erreichbar ist.
calendar-people-sealing = Bestehende Einträge werden freigegeben …
calendar-people-entries-wait = Einige bestehende Einträge sind noch nicht freigegeben. TeamCraft versucht es weiter.
calendar-people-in-apps = Dieser Kalender ist für andere Apps freigegeben. Beende das zuerst, um ihn für Personen freizugeben.
calendar-people-gone = Dieser Kalender existiert nicht mehr.
calendar-connect-shared-with-people = Kalender, die für Personen freigegeben sind oder waren, lassen sich nicht in anderen Apps nutzen.
calendar-offers-title = Freigegebenen Kalender hinzufügen
calendar-offers-hint = Kalender, die deine Kollegen für alle im Team freigeben.
calendar-offers-loading = Wird geladen …
calendar-offers-failed = Die Kalender konnten nicht geladen werden.
calendar-offers-empty = Keine Kalender zum Hinzufügen.
calendar-offers-more = Mehr anzeigen
calendar-offers-add = Hinzufügen
calendar-offers-add-of = Kalender von { $name } hinzufügen
calendar-offers-cancel-of = Anfrage an { $name } abbrechen
calendar-offers-requested = Angefragt. Erscheint, sobald der Besitzer online ist.
calendar-offers-added = Hinzugefügt
calendar-leave = Kalender entfernen
calendar-leave-question = Diesen Kalender entfernen?
calendar-leave-consequences = Du verlierst den Zugriff, bis er wieder für dich freigegeben wird.
calendar-status-waiting-owner = Wartet auf Freischaltung durch ein Gerät der Person, der er gehört
calendar-status-waiting-own-device = Wartet auf eines deiner anderen Geräte

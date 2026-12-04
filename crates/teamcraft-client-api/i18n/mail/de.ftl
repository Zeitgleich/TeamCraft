# TeamCraft-Mails – Deutsch
# Was Besprechungseinladungen und E-Mail-Erinnerungen sagen, die des Servers und der Apps
# (teamcraft_client_api::calendar::mail_texts).

## Datum und Uhrzeit
mail-date = { $weekday }, { $day }. { $month } { $year }
mail-date-time = { $date }, { $time }
mail-when-same-day = { $date }, { $from }–{ $until }
mail-when-days = { $from } – { $until }
mail-when-zone = { $when } ({ $zone })
mail-when-all-day = { $date }, ganztägig
mail-when-all-days = { $from } – { $until }, ganztägig
weekday-monday = Montag
weekday-tuesday = Dienstag
weekday-wednesday = Mittwoch
weekday-thursday = Donnerstag
weekday-friday = Freitag
weekday-saturday = Samstag
weekday-sunday = Sonntag
month-january = Januar
month-february = Februar
month-march = März
month-april = April
month-may = Mai
month-june = Juni
month-july = Juli
month-august = August
month-september = September
month-october = Oktober
month-november = November
month-december = Dezember

## Besprechungseinladungen
invitation-subject = Einladung: { $title }
invitation-subject-updated = Aktualisierte Einladung: { $title }
invitation-subject-cancelled = Abgesagt: { $title }
invitation-status-updated = Diese Besprechung wurde geändert.
invitation-status-cancelled = Diese Besprechung wurde abgesagt.
invitation-organizer = Organisator
invitation-location = { $brand }-Besprechung
invitation-join = Jetzt teilnehmen
invitation-help = Hilfe
invitation-options = Besprechungsoptionen
invitation-meeting-code = Besprechungscode

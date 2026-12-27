# TeamCraft UI – Deutsch
# Messages, threads and the composer.

## Kompaktes Layout (Telefone): untere Navigation, zurück, Menüs; Anrufe im Browser
composer-camera = Foto oder Video aufnehmen
composer-photos = Fotos und Videos

## Kanal
messages-label = Nachrichten
jump-to-latest = Zur neuesten springen

## Eingabefeld
composer-placeholder = Nachricht an { $name }
composer-placeholder-untitled = Nachricht schreiben
composer-placeholder-reply = Antworten …
composer-readonly = In diesem Kanal kannst du nichts schreiben.
composer-archived = Dieser Kanal ist archiviert. Du kannst ihn lesen, aber niemand kann hier schreiben.
composer-label = Nachricht
composer-attachments = Anhänge
composer-remove-attachment = Anhang entfernen
composer-link-preview-loading = Vorschau wird geladen …
composer-link-preview-remove = Linkvorschau entfernen
composer-draft-file-failed = Nicht hochgeladen
composer-draft-file-expired = Abgelaufen
composer-draft-files-expired = Eine Datei in diesem Entwurf wurde zu lange aufbewahrt und ist weg. Entferne sie oder hänge sie neu an.
composer-attach = Dateien anhängen
composer-emoji = Emoji hinzufügen
composer-send = Nachricht senden
composer-hint-enter = Enter zum Senden, { $newline } für eine neue Zeile
composer-hint-ctrl-enter = { $send } zum Senden, Enter für eine neue Zeile

## Nachrichten
message-edited = (bearbeitet)
message-actions = Nachrichtenaktionen
action-react = Reaktion hinzufügen
action-reply = Im Thread antworten
reaction-label = Reaktion { $emoji }, { $count ->
    [one] 1 Person
   *[other] { $count } Personen
  }
reaction-label-names = { $emoji } von { $names }
reaction-you = dir
reaction-names-two = { $first } und { $second }
reaction-names-three = { $first }, { $second } und { $third }
reaction-names-more = { $names } und { $count ->
    [one] 1 weiteren
   *[other] { $count } weiteren
  }
reaction-show-everyone = Alle anzeigen
reaction-others-unnamed = { $count ->
    [one] Und 1 weitere Person
   *[other] Und { $count } weitere Personen
  }
reaction-close = Schließen

## Threads
thread-replies = { $count ->
    [one] { $count } Antwort
   *[other] { $count } Antworten
  }
thread-new = { $count ->
    [one] { $count } neu
   *[other] { $count } neu
  }
thread-panel-label = Thread
thread-title = Thread
thread-follow = Folgen
thread-following = Folge ich
thread-messages-label = Nachrichten im Thread
thread-last-reply = letzte Antwort { $time }
date-jump-label = Zu einem Tag springen
date-jump-open = { $date }, zu einem Tag springen
date-jump-today = Heute
date-jump-yesterday = Gestern
date-jump-last-week = Vor einer Woche
date-jump-pick = Tag wählen
thread-replies-divider = Antworten

## Einrichtung der Schlüssel
message-seen-by = Gesehen von { $names }
typing-one = { $name } schreibt
typing-two = { $first } und { $second } schreiben
typing-several = Mehrere Personen schreiben
# In der Chatliste und unter dem Namen einer Direktnachricht, solange die andere Person schreibt.
typing-direct = schreibt

# ---- Meetings ----
composer-confirm-channel = Diese Nachricht benachrichtigt alle in dieser Unterhaltung ({ $count } Personen). Trotzdem senden?
composer-confirm-group = Diese Nachricht benachrichtigt { $count } Personen in den erwähnten Gruppen. Trotzdem senden?
composer-confirm-group-capped = Diese Nachricht benachrichtigt nur die ersten { $cap } von { $count } Personen in den erwähnten Gruppen. Trotzdem senden?
composer-group-outside = { $count ->
    [one] 1 Mitglied der erwähnten Gruppen ist nicht in dieser Unterhaltung und wird nicht benachrichtigt.
   *[other] { $count } Mitglieder der erwähnten Gruppen sind nicht in dieser Unterhaltung und werden nicht benachrichtigt.
}
composer-confirm-send = Trotzdem senden
jump-to-date = Zu einem Datum springen

# Message actions
message-more = Weitere Aktionen
message-deleted = Diese Nachricht wurde gelöscht
message-placeholder-waiting = Warte auf diese Nachricht
message-placeholder-not-available = Auf diesem Gerät nicht verfügbar
message-placeholder-failed = Diese Nachricht konnte nicht entschlüsselt werden
message-placeholder-empty = Nachricht ohne Inhalt
action-quote = Zitat-Antwort
action-forward = Weiterleiten
action-pin = An Unterhaltung anheften
action-unpin = Lösen
action-save = Für später speichern
action-unsave = Aus Gespeichertem entfernen
link-menu-label = Link
link-menu-open = Im Browser öffnen
action-copy-link = Link kopieren
action-mark-unread = Als ungelesen markieren
action-edit = Bearbeiten
action-delete = Löschen
code-copy = Code kopieren
quote-unavailable = Originalnachricht nicht verfügbar
quote-jump = Zur Originalnachricht springen
quote-replying-to = Antwort an { $name }
quote-cancel = Antwort abbrechen
forwarded-from = Weitergeleitet von { $name } { $conversation }
priority-important = Wichtig
priority-urgent = Dringend
ack-confirm = Als gelesen bestätigen
ack-done = Bestätigt
forward-title = Nachricht weiterleiten
forward-filter = Unterhaltung suchen
forward-comment = Kommentar hinzufügen (optional)
forward-send = Weiterleiten
pins-title = Angeheftete Nachrichten
pins-empty = Hefte eine Nachricht über ihr Menü an, damit sie hier für alle bleibt.
pins-empty-title = Keine angehefteten Nachrichten

# Files and link previews
link-open-new = Link in neuem Tab öffnen
composer-file-too-large = { $name } überschreitet das Upload-Limit von { $limit }.
composer-file-unreadable = { $name } konnte nicht gelesen werden.
composer-file-unstaged = { $name } konnte nicht zum Senden vorbereitet werden.
permalink-label = Nachricht in { $name }
permalink-unavailable = Link zu einer Unterhaltung, in der du nicht Mitglied bist
permalink-hidden = Nachrichtenlink
message-table-label = Tabelle

# Composer: mentions, slash commands, formatting
mention-channel = Alle in dieser Unterhaltung benachrichtigen
mention-admins = Admins und Eigentümer
composer-suggestions = Vorschläge
composer-suggestion-count = { $count ->
    [one] 1 Vorschlag
   *[other] { $count } Vorschläge
  }
composer-format = Formatierung
composer-format-toggle = Formatierung zeigen
format-bold = Fett
format-italic = Kursiv
format-strike = Durchgestrichen
format-code = Code
format-code-block = Codeblock
format-table = Tabelle
format-underline = Unterstrichen
format-style = Textstil
format-paragraph = Normaler Text
format-heading-1 = Überschrift 1
format-heading-2 = Überschrift 2
format-heading-3 = Überschrift 3
format-link = Link
format-numbered-list = Nummerierte Liste
format-bulleted-list = Aufzählung
format-quote = Zitat
composer-link-text = Text
composer-link-url = Linkadresse
composer-link-invalid = Gib eine Adresse ein, die mit http:// oder https:// beginnt.
composer-attach-file = Datei hochladen
composer-attach-media = Foto oder Video
composer-attach-camera = Foto aufnehmen
composer-mention = Jemanden erwähnen
composer-commands = Befehle
composer-send-options = Sendeoptionen
composer-priority = Priorität
priority-normal = Normal
composer-silent = Ohne Benachrichtigung senden
composer-silent-detail = Kommt leise an, ohne Ton und Push.
composer-ack = Lesebestätigung anfordern
composer-ack-detail = Alle können bestätigen, dass sie es gelesen haben.
composer-flag-silent = Lautlos
composer-flag-ack = Lesebestätigung
slash-missing-argument = Aufruf: { $usage }
slash-bad-reminder = Sag wann: „in 10m“, „in 2h“, „in 1d“ oder „at 14:30“, dann der Text.
slash-help-title = Befehle (mit // sendest du eine Nachricht, die mit einem Schrägstrich beginnt):
slash-not-found = Nichts gefunden für „{ $name }“.
slash-leave-last-member = Du bist als Einzige:r in diesem Kanal: Beim Verlassen wird er gelöscht. Bestätige das im Menü des Kanals.
slash-status-set = Status gesetzt.
slash-status-cleared = Status gelöscht.
slash-status-presets-only = Dein Arbeitsbereich erlaubt nur seine vorgegebenen Status. Wähle einen im Kontomenü.
slash-status-disabled = Status sind in diesem Arbeitsbereich ausgeschaltet.
slash-kicked = { $name } wurde aus dieser Unterhaltung entfernt.
slash-invited = { $name } wurde zu dieser Unterhaltung hinzugefügt.
slash-msg-send-there = Unterhaltung geöffnet. Schreibe deine Nachricht dort.
slash-groupmsg-unsupported = Gruppenunterhaltungen sind noch nicht verfügbar.
slash-muted = Unterhaltung stummgeschaltet.
slash-unmuted = Stummschaltung aufgehoben.
slash-channel-only = Dieser Befehl funktioniert nur in Kanälen.
slash-not-allowed = Dazu fehlt dir hier die Berechtigung.
slash-meet-starting = Meeting wird gestartet …
slash-meet-unavailable = Meetings brauchen eine angemeldete Sitzung.

# Erinnerungen (docs/reminders.md)
action-remind = Erinnern
reminder-set = Erinnerung gesetzt für { $time }.
reminder-set-button = Erinnerung setzen
reminder-in-20-minutes = In 20 Minuten
reminder-in-1-hour = In 1 Stunde
reminder-in-3-hours = In 3 Stunden
reminder-tomorrow = Morgen früh
reminder-monday = Montag früh
reminder-custom = Datum und Uhrzeit
reminder-text = Text
reminder-save = Speichern
reminder-change = Ändern
reminder-delete = Löschen
reminder-open = Nachricht öffnen
reminder-show = Anzeigen
reminder-snooze = 15 Min. später
reminder-dismiss = Erledigt
reminder-is-due = Fällig
reminder-title = Erinnerung
reminder-title-in = Erinnerung: { $conversation }
reminder-due = Erinnerung: { $text }
reminder-attachment = Anhang
reminder-message-deleted = Nachricht gelöscht
reminder-message-no-access = Kein Zugriff auf diese Unterhaltung
reminder-message-not-loaded = Nachricht nicht auf diesem Gerät
reminders-empty-title = Keine Erinnerungen
reminders-empty = Nutze „Erinnern“ im Menü einer Nachricht oder /remind.
reminders-due-count = { $count ->
    [one] 1 Erinnerung fällig
   *[other] { $count } Erinnerungen fällig
}

# Bookmarks
action-bookmark-file = Datei zu Lesezeichen hinzufügen
history-title = Bearbeitungsverlauf
history-current = Aktuelle Version
history-replaced = Ersetzt { $time }

## Daily-use improvements (docs/ux-backlog.md)
new-messages = Neue Nachrichten
message-arrived = { $author }: { $text }
jump-to-latest-new = { $count ->
    [one] 1 neue Nachricht
   *[other] { $count } neue Nachrichten
  }
jump-to-reaction = { $count ->
    [one] 1 neue Reaktion auf deine Nachrichten, dorthin springen
   *[other] { $count } neue Reaktionen auf deine Nachrichten, zur ersten springen
  }
action-react-with = Mit { $emoji } reagieren
emoji-picker-title = Emoji
emoji-search = Emoji suchen
emoji-frequent = Häufig verwendet
emoji-workspace = Workspace
emoji-categories = Emoji-Kategorien
emoji-group-smileys = Smileys & Gefühle
emoji-group-people = Menschen & Körper
emoji-group-nature = Tiere & Natur
emoji-group-food = Essen & Trinken
emoji-group-travel = Reisen & Orte
emoji-group-activities = Aktivitäten
emoji-group-objects = Gegenstände
emoji-group-symbols = Symbole
emoji-group-flags = Flaggen
emoji-skin-tone = Hautfarbe
emoji-tone-default = Standard-Hautfarbe
emoji-tone-light = Helle Hautfarbe
emoji-tone-medium-light = Mittelhelle Hautfarbe
emoji-tone-medium = Mittlere Hautfarbe
emoji-tone-medium-dark = Mitteldunkle Hautfarbe
emoji-tone-dark = Dunkle Hautfarbe
emoji-none = Kein Emoji gefunden
emoji-mode-emoji = Emoji
emoji-mode-stickers = Sticker
sticker-packs = Sticker-Pakete
sticker-none = Noch keine Sticker-Pakete
sticker-pack-empty = Dieses Paket hat noch keine Sticker.
# Der Text eines gesendeten Stickers: was ältere Apps, Mitteilungen und Geräte ohne das Bild zeigen.
sticker-fallback = [Sticker: { $alt }]
message-show-more = Mehr anzeigen
message-show-less = Weniger anzeigen
message-sending = Wird gesendet …
message-status-sent = Gesendet
message-status-delivered = Zugestellt
message-status-read = Gelesen
message-not-sent = Noch nicht gesendet, wird automatisch wiederholt
message-waiting-rate-limited = Wartet auf den Server (zu viele Anfragen), wird automatisch gesendet
message-waiting-server-unavailable = Wartet auf den Server (nicht verfügbar), wird automatisch gesendet
message-waiting-unreachable = Wartet auf den Server (nicht erreichbar), wird automatisch gesendet
message-waiting-sign-in = Wartet: Zum Senden erneut anmelden
message-send-failed = Nicht gesendet
message-send-retry = Erneut senden
message-send-discard = Löschen
message-deleted-toast = Nachricht gelöscht
composer-also-send = Auch in { $name } senden
pins-jump = Zur Nachricht springen

## Failed actions (an error toast) and the panic overlay
action-running = Läuft…

## Message toolbar and action sheet (#320)
action-with-shortcut = { $action } ({ $shortcut })
action-copy-text = Text kopieren
action-copied = Kopiert
action-copy-failed = Konnte nicht in die Zwischenablage kopieren
action-copy-link-unready = Der Link ist noch nicht bereit. Versuch es gleich noch einmal.
message-action-sheet = Aktionen für diese Nachricht

## Previews of linked messages (#319)
linked-message-from = In { $conversation }
linked-message-from-thread = Aus einem Thread in { $conversation }
linked-message-open = Zur Nachricht
linked-message-deleted = Diese Nachricht wurde gelöscht
linked-message-not-loaded = Nachricht nicht geladen
linked-message-unavailable = Nachricht aus einem Gespräch, das du nicht sehen kannst

## Settings: sections, search and rows (#327)
# Dateien-Ansicht und Einrichtungs-Checkliste (Issue #301)
composer-placeholder-notes = Notiere etwas für dich
messages-loading = Nachrichten werden geladen …
older-history-loading = Ältere Nachrichten werden geladen …
older-history-failed = Ältere Nachrichten konnten nicht geladen werden.
older-history-retry = Erneut versuchen
history-gap-loading = Nachrichten werden geladen …
history-gap-failed = Nachrichten konnten nicht geladen werden.

# Später senden (docs/scheduled-messages.md)
schedule-heading = Später senden
schedule-online-hint = Geht pünktlich raus, auch wenn deine Geräte aus sind, außer die Gruppe ändert sich und alle deine Geräte bleiben aus.
schedule-write-first = Schreib zuerst etwas.
schedule-no-files = Nachrichten mit Dateien können noch nicht warten: Sende sie jetzt.
schedule-no-command = Befehle laufen sofort und lassen sich nicht planen.
schedule-in-one-hour = In 1 Stunde
schedule-tomorrow = Morgen früh
schedule-monday = Montag früh
schedule-custom = Zeit wählen
schedule-custom-label = Senden um
schedule-confirm = Planen
schedule-done = Geplant für { $time }.
schedule-refused-off = Dein Workspace erlaubt keine geplanten Nachrichten.
schedule-refused-empty = Schreib zuerst etwas.
schedule-refused-past = Wähle eine Zeit in der Zukunft.
schedule-refused-far = { $count ->
    [one] Wähle eine Zeit höchstens 1 Tag im Voraus.
   *[other] Wähle eine Zeit höchstens { $count } Tage im Voraus.
}
schedule-refused-many = Du hast schon { $max } geplante Nachrichten. Sende oder verwirf zuerst eine.
scheduled-title = Geplante Nachrichten
scheduled-count = { $count ->
    [one] 1 Nachricht wartet
   *[other] { $count } Nachrichten warten
}
scheduled-note = Der Server hebt sie verschlüsselt auf und sendet sie pünktlich, auch wenn deine Geräte aus sind. Nur wenn sich die Gruppe ändert (jemand kommt dazu oder geht) und alle deine Geräte aus bleiben, wartet eine Nachricht, bis eines zurück ist.
scheduled-empty-title = Nichts geplant
scheduled-empty = Nutze „Später senden“ im Sendemenü neben dem Senden-Knopf.
scheduled-unknown-conversation = Unbekannte Unterhaltung
scheduled-status-waiting = Geht pünktlich raus.
scheduled-status-needs-sealing = Die Gruppe hat sich geändert. Eines deiner Geräte erneuert die Verschlüsselung von selbst; schafft es das rechtzeitig, geht sie pünktlich raus.
scheduled-status-stale = Verspätet: Die Gruppe hat sich geändert, und keines deiner Geräte war an. Sie geht raus, sobald eines an ist.
scheduled-status-policy-off = Dein Workspace hat geplante Nachrichten abgeschaltet. Sie bleibt hier, bis du sie sendest oder verwirfst.
scheduled-status-not-a-member = Du bist nicht mehr in dieser Unterhaltung, deshalb geht sie nicht raus.
scheduled-status-no-permission = Du darfst hier nicht mehr schreiben, deshalb ging sie nicht raus.
scheduled-status-conversation-gone = Diese Unterhaltung wurde gelöscht, deshalb geht sie nicht raus.
scheduled-status-thread-gone = Der Thread, auf den sie antwortet, gibt es nicht mehr, deshalb ging sie nicht raus.
scheduled-status-unreadable = Dieses Gerät kann sie noch nicht lesen. Sie geht trotzdem raus.
scheduled-status-unknown = Deine App kann nicht sagen, was mit dieser Nachricht passiert. Aktualisiere sie.
scheduled-status-removed = Der Server hat sie nach dieser langen Zeit entfernt, deshalb geht sie nicht raus. Der Text ist jetzt nur noch auf deinen Geräten: Kopiere ihn, falls du ihn noch brauchst.
scheduled-removal-date = Der Server entfernt sie am { $date }. Kopiere den Text vorher, falls du ihn brauchst.
scheduled-dismiss = Aus der Liste entfernen
scheduled-dismiss-question = Von diesem Gerät entfernen? Der Text ist dann hier weg.
scheduled-dismiss-confirm = Entfernen
scheduled-send-now = Jetzt senden
scheduled-edit = Bearbeiten
scheduled-edit-text = Nachricht
scheduled-save = Speichern
scheduled-cancel = Nachricht verwerfen
scheduled-cancel-question = Diese Nachricht verwerfen? Niemand wird sie sehen.
scheduled-cancel-confirm = Verwerfen
scheduled-keep = Behalten
schedule-refused-limit = Du hast so viele geplante Nachrichten, wie dein Workspace erlaubt. Sende oder verwirf zuerst eine.

## Umfragen (Issue #205)
composer-poll = Umfrage
poll-title = Umfrage
poll-fallback-note = Aktualisiere TeamCraft, um in dieser Umfrage abzustimmen.
poll-new-title = Neue Umfrage
poll-question = Frage
poll-options = Antworten
poll-option = Antwort { $number }
poll-add-option = Antwort hinzufügen
poll-remove-option = Antwort { $number } entfernen
poll-multiple = Mehrere Antworten erlauben
poll-hide-voters = Verbergen, wer abgestimmt hat
poll-hide-voters-hint = Die Umfrage zeigt nur die Zahlen. Anonym ist sie nicht: Die App jedes Mitglieds erhält jede Stimme mit ihrem Absender.
poll-voters = Wer die Stimmen sieht
poll-voters-shown = Zeigen, wer abgestimmt hat
poll-voters-shown-hint = Alle sehen, wer welche Option gewählt hat.
poll-anonymous = Anonym
poll-anonymous-hint = Niemand in der Unterhaltung, auch du nicht, sieht, wer wofür gestimmt hat. Der Server weiß, wer abgestimmt hat, aber nicht wofür. Die Ergebnisse erscheinen, wenn die Umfrage endet.
poll-error-closed = Diese Umfrage ist beendet. Deine Stimme zählt nicht.
poll-error-box-missing = Diese Umfrage nimmt noch keine Stimmen an. Versuch es gleich noch einmal.
poll-send = Umfrage senden
poll-error-question = Gib eine Frage ein.
poll-error-question-long = Eine Frage darf höchstens { $max } Zeichen haben.
poll-error-options = Eine Umfrage braucht mindestens { $min } Antworten.
poll-error-options-many = Eine Umfrage darf höchstens { $max } Antworten haben.
poll-error-option-long = Eine Antwort darf höchstens { $max } Zeichen haben.
poll-error-option-duplicate = Diese Antwort gibt es schon.
poll-single-choice = Eine Antwort
poll-multiple-choice = Mehrere Antworten
poll-hidden-voters = Namen verborgen
poll-closed = Beendet
poll-votes = { $count ->
    [one] { $count } Stimme
   *[other] { $count } Stimmen
  }
poll-option-count = { $count } · { $percent } %
poll-option-label = { $option }: { $count ->
    [one] { $count } Stimme
   *[other] { $count } Stimmen
  }, { $percent } Prozent
poll-voters-more = { $count ->
    [one] und { $count } weitere Person
   *[other] und { $count } weitere
  }
poll-close = Umfrage beenden
poll-close-confirm = Für alle beenden? Spätere Stimmen zählen nicht.
poll-unknown-choice = Zum Abstimmen braucht diese Umfrage eine neuere Version von TeamCraft.
poll-results = Ergebnisse zeigen
poll-results-always = Immer
poll-results-after-vote = Nach der Abstimmung
poll-results-after-close = Nach dem Ende
poll-results-hidden-vote = Die Ergebnisse erscheinen, sobald du abgestimmt hast.
poll-results-hidden-close = Die Ergebnisse erscheinen, wenn die Umfrage endet.
poll-closes = Endet
poll-closes-never = Wenn ich sie beende
poll-closes-hour = In 1 Stunde
poll-closes-day = In 1 Tag
poll-closes-week = In 1 Woche
poll-closes-at = Zu einer festen Zeit
poll-closes-at-label = Ende
poll-closes-on = Endet { $time }
poll-error-closing-passed = Wähle eine Zeit in der Zukunft.
poll-error-closing-far = Wähle eine Zeit innerhalb von { $max } Tagen.

# Mehrere Nachrichten auswählen (Issue #2070)
action-select = Auswählen
selection-toolbar = Ausgewählte Nachrichten
selection-count = { $count ->
    [one] { $count } ausgewählt
   *[other] { $count } ausgewählt
  }
selection-row-selected = ausgewählt
selection-copy = Kopieren
selection-delete-refused = Nur eigene Nachrichten können gelöscht werden.
selection-delete-confirm = { $count ->
    [one] { $count } Nachricht für alle löschen?
   *[other] { $count } Nachrichten für alle löschen?
  }
selection-deleted-toast = { $count ->
    [one] { $count } Nachricht gelöscht
   *[other] { $count } Nachrichten gelöscht
  }
forward-many-title = { $count ->
    [one] { $count } Nachricht weiterleiten
   *[other] { $count } Nachrichten weiterleiten
  }

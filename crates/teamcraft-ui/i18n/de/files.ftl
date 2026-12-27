# TeamCraft UI – Deutsch
# Files, pictures and videos, previews, the lightbox and share links.

## Threads
files-count = { $count ->
    [one] { $count } Datei
   *[other] { $count } Dateien
  }
files-download-all = Alle herunterladen
files-saving = { $count ->
    [one] { $count } Datei wird gespeichert …
   *[other] { $count } Dateien werden gespeichert …
  }
files-save-failed = Die Dateien konnten nicht gespeichert werden.

## Einrichtung der Schlüssel
# ---- Meetings ----
share-page-loading = Link wird geprüft…
share-page-title = Dir wurde eine Datei geteilt
share-page-size = Größe: { $size }
share-page-password = Passwort
share-page-wrong-password = Das Passwort stimmt nicht.
share-page-download = Herunterladen
share-page-working = Wird entschlüsselt…
share-page-note = Die Datei wird in deinem Browser entschlüsselt. Der Schlüssel bleibt in diesem Link und wird nie an den Server gesendet.
share-page-done-title = Deine Datei ist bereit
share-page-save = Datei speichern
share-page-failed-title = Dieser Link funktioniert nicht
share-page-bad-link = Der Link ist unvollständig oder beschädigt. Bitte den Absender, ihn erneut zu teilen, und den ganzen Link zu kopieren.
share-page-unavailable = Der Link ist abgelaufen, aufgebraucht oder widerrufen. Bitte den Absender um einen neuen.
share-page-too-large = Diese Datei ist zu groß, um sie im Browser zu öffnen. Bitte den Absender, sie anders zu teilen.
share-page-network = Der Server war nicht erreichbar. Verbindung prüfen und die Seite neu laden.
share-page-damaged = Die Datei konnte nicht entschlüsselt werden. Der Link gehört vielleicht zu einer anderen Datei, oder der Download war beschädigt. Bitte erneut versuchen.
share-page-retry = Erneut versuchen

# Message actions
attachment-menu-label = Datei
attachment-menu-open = Öffnen
attachment-menu-save = Speichern unter…
attachment-menu-copy-image = Bild kopieren
file-save-failed = Die Datei konnte nicht gespeichert werden.

# Files and link previews
files-empty = Dateien und Bilder, die hier geteilt werden, erscheinen in diesem Tab.
files-empty-title = Noch keine Dateien
shared-kind-label = Was geteilt wurde
shared-kind-files = Dateien
shared-kind-links = Links
links-empty-title = Noch keine Links
links-empty = Links, die in dieser Unterhaltung geteilt werden, erscheinen hier.
links-more = Mehr anzeigen
files-more = Mehr anzeigen
links-show-message = Nachricht zeigen
file-download = Herunterladen
file-progress = Übertragungsfortschritt
file-saved = Auf diesem Gerät gespeichert
file-download-network = Herunterladen fehlgeschlagen. Prüfe deine Verbindung und versuche es erneut.
file-download-storage-unavailable = Der Dateispeicher ist gerade nicht erreichbar. Versuche es gleich noch einmal.
file-download-missing = Diese Datei ist nicht mehr auf dem Server.
file-download-intercepted = Das Netzwerk hat den Download blockiert: Eine Anmeldeseite hat geantwortet oder ein Zertifikat ist nicht vertrauenswürdig.
file-download-corrupted = Die Datei kam beschädigt an und wurde nicht gespeichert.
file-save-unwritable = Die Datei konnte dort nicht geschrieben werden. Wähle einen anderen Ordner oder prüfe, ob TeamCraft dort schreiben darf.
file-drag-failed = Die Datei konnte nicht gezogen werden. Speichere sie stattdessen.
file-drag-ready = „{ $name }“ ist bereit. Ziehe die Datei noch einmal.
file-too-large = Datei ist zu groß
file-too-large-limit = Datei ist zu groß. Das Limit ist { $limit }.
file-retry = Erneut versuchen
file-upload-stalled = Hochladen fehlgeschlagen. Es wird alle paar Minuten erneut versucht, und die Nachricht wartet, bis die Datei gesendet ist.
file-cancel-upload = Hochladen abbrechen
file-progress-percent = { $percent } %
file-progress-bytes = { $done } / { $total }
file-upload-retrying = Wird erneut versucht …
file-upload-processing = Wird vorbereitet…
file-upload-failed = Hochladen fehlgeschlagen
file-upload-storage-unavailable = Der Dateispeicher ist gerade nicht erreichbar. Die Datei wird automatisch gesendet, sobald er wieder da ist.
file-upload-unreadable = Die Datei ließ sich nicht mehr lesen. Hänge sie erneut an.
file-preview = Vorschau anzeigen
preview-unavailable = Die Datei konnte nicht geladen werden. Prüfe deine Verbindung und versuche es erneut.
preview-show-source = Quelltext anzeigen
preview-show-formatted = Formatiert anzeigen
preview-html-note = Wird ohne Skripte und ohne Inhalte aus dem Web angezeigt.
preview-links = { $count ->
    [one] { $count } Link in dieser Datei
   *[other] { $count } Links in dieser Datei
  }
preview-pdf-unreadable = Dieses PDF konnte nicht geöffnet werden. Lade es herunter, um es anderswo anzusehen.
preview-pdf-not-drawn = Dieses PDF kann hier nicht angezeigt werden. Lade es herunter, um es mit einer anderen App zu öffnen.
preview-pdf-timed-out = Dieses PDF braucht zu lange zum Öffnen. Lade es herunter, um es mit einer anderen App zu öffnen.
preview-zoom-in = Vergrößern
preview-zoom-out = Verkleinern
preview-page = Seite
preview-find = Im Dokument suchen
preview-find-none = Keine Treffer
preview-too-large-title = Zu groß für eine Vorschau
preview-too-large = Diese Datei ist { $size } groß, mehr als die { $limit }, bis zu denen sich eine Vorschau öffnet. Lade sie herunter, um sie zu öffnen, oder erhöhe die Grenze in den Einstellungen unter Allgemein.
preview-download-to-open = Zum Öffnen herunterladen
text-preview-preparing = Vorschau wird vorbereitet…
text-preview-binary = Diese Datei sieht nicht nach Text aus und kann deshalb nicht angezeigt werden. Lade sie herunter, um sie mit einer anderen App zu öffnen.
text-preview-tools = Textwerkzeuge
text-preview-content = Inhalt von { $name }
text-preview-empty = Diese Datei ist leer.
text-preview-find = In Datei suchen
text-preview-find-count = { $current } von { $total }
text-preview-find-none = Keine Treffer
text-preview-find-previous = Vorheriger Treffer
text-preview-find-next = Nächster Treffer
text-preview-go-to-line = Gehe zu Zeile
text-preview-line = Zeile
text-preview-level = Angezeigte Stufen
text-preview-level-all = Alle Stufen
text-preview-level-info = Info und höher
text-preview-level-warn = Warnungen und Fehler
text-preview-level-error = Nur Fehler
text-preview-wrap = Zeilen umbrechen
text-preview-colors = Farben
text-preview-format-json = JSON formatieren
text-preview-copy = Auswahl kopieren oder alle angezeigten Zeilen
text-preview-filtered = { $shown } von { $total } Zeilen angezeigt.
text-preview-long-lines = Sehr lange Zeilen werden in Teilen angezeigt.
text-preview-json-invalid = Kein gültiges JSON (Zeile { $line }, Spalte { $column }), daher unverändert angezeigt.
text-preview-json-too-deep = Zu tief verschachtelt zum Formatieren, daher unverändert angezeigt.
text-preview-json-too-large = Zu groß zum Formatieren, daher unverändert angezeigt.
text-preview-truncated = Nur die ersten { $count } Zeilen werden angezeigt. Lade die Datei herunter, um alles zu sehen.
text-preview-encoding-repaired = Einige Bytes sind kein gültiges UTF-8 und werden als Ersatzzeichen angezeigt.
text-preview-encoding-utf16 = Als UTF-16 gelesen.
text-preview-encoding-latin1 = Kein UTF-8, daher als Latin-1 (Windows-1252) gelesen.
table-preview-view = Ansicht
table-preview-table = Tabelle
table-preview-text = Text
table-preview-parsing = Tabelle wird gelesen…
table-preview-content = Tabelle von { $name }
table-preview-delimiter = Trennzeichen
table-preview-delimiter-auto = Automatisch ({ $detected })
table-preview-delimiter-auto-none = Automatisch
table-preview-delimiter-comma = Komma
table-preview-delimiter-semicolon = Semikolon
table-preview-delimiter-tab = Tabulator
table-preview-delimiter-pipe = Senkrechter Strich
table-preview-delimiter-colon = Doppelpunkt
table-preview-delimiter-custom = Andere…
table-preview-delimiter-custom-label = Zeichen zwischen den Feldern
table-preview-delimiter-custom-invalid = Bis zu 8 Zeichen, ohne Anführungszeichen und Zeilenumbrüche.
table-preview-header = Erste Zeile ist Kopfzeile
table-preview-wrap = Zellen umbrechen
table-preview-go-to-row = Gehe zu Zeile
table-preview-row = Zeile
table-preview-row-number = Zeilennummer
table-preview-copy-cell = Zelle kopieren
table-preview-copy-row = Zeile kopieren
table-preview-copy-all = Auswahl oder ganze Datei kopieren
table-preview-truncated = Nur die ersten { $count } Zeilen werden angezeigt. Lade die Datei herunter, um alles zu sehen.
table-preview-columns-dropped = Nur die ersten { $count } Spalten werden angezeigt.
table-preview-refused-not-delimited = Kein Trennzeichen teilt alle Zeilen in gleich viele Spalten, daher wird die Datei als Text angezeigt.
table-preview-refused-quote = Ein Feld in Anführungszeichen ab Zeile { $line } wird nie geschlossen, daher wird die Datei als Text angezeigt.
table-preview-refused-ragged = { $count ->
    [one] { $count } von { $rows } Zeilen hat eine andere Spaltenzahl, daher wird die Datei als Text angezeigt.
   *[other] { $count } von { $rows } Zeilen haben eine andere Spaltenzahl, daher wird die Datei als Text angezeigt.
  }
file-share = Freigabelink…

# Workspace management
image-pick-type = Bilder müssen PNG-, JPEG- oder WebP-Dateien sein.
image-pick-size = Das Bild ist zu groß (höchstens 20 MB).
image-pick-unreadable = Das Bild konnte nicht gelesen werden.
crop-title-avatar = Profilbild zuschneiden
crop-title-space = Space-Bild zuschneiden
crop-title-channel = Kanalbild zuschneiden
crop-title-integration = Bild der Integration zuschneiden
crop-stage = Bildausschnitt
crop-help = Ziehen zum Verschieben, scrollen oder mit zwei Fingern zoomen. Tastatur: Pfeiltasten verschieben, + und − zoomen, R dreht.
crop-preparing = Bild wird vorbereitet …
crop-zoom = Zoom
crop-zoom-value = { $percent } %
crop-zoom-in = Vergrößern
crop-zoom-out = Verkleinern
crop-rotate = Um 90° drehen
crop-reset = Zurücksetzen
crop-preview = Vorschau
crop-preview-profile = Profil
crop-preview-messages = Nachrichten
crop-preview-lists = Listen
crop-preview-settings = Einstellungen
crop-preview-header = Kanalkopf
crop-preview-rail = Space-Leiste
crop-preview-sidebar = Seitenleiste
crop-apply = Übernehmen
crop-retry = Erneut versuchen
crop-uploading = Wird gespeichert …

## Daily-use improvements (docs/ux-backlog.md)
drop-files-here = Zum Anhängen hier ablegen
drop-files-unreadable = Die abgelegten Dateien konnten nicht gelesen werden. Hänge sie stattdessen mit der Plus-Schaltfläche an.
drop-files-left-out = { $count ->
    [one] { $count } Datei wurde ausgelassen: Eine Ablage nimmt bis zu 100 Dateien. Lege sie einzeln ab.
   *[other] { $count } Dateien wurden ausgelassen: Eine Ablage nimmt bis zu 100 Dateien. Lege sie getrennt ab.
  }
paste-picture-failed = Das Bild aus der Zwischenablage konnte nicht eingefügt werden.
paste-files-unreadable = { $count ->
    [one] Eine kopierte Datei konnte nicht gelesen werden. Füge sie stattdessen mit der Plus-Schaltfläche an.
   *[other] { $count } kopierte Dateien konnten nicht gelesen werden. Füge sie stattdessen mit der Plus-Schaltfläche an.
}
paste-text-failed = Die Zwischenablage konnte nicht gelesen werden

## Window controls of the desktop app's own title bar
# Bildbetrachter
lightbox-toolbar = Dateiaktionen
lightbox-position = { $index } von { $count }
lightbox-previous = Vorheriges Bild
lightbox-next = Nächstes Bild
lightbox-zoom-in = Vergrößern
lightbox-zoom-out = Verkleinern
lightbox-zoom-reset = Zoom { $zoom }, an Fenster anpassen
lightbox-show-all = Alle Bilder und Videos der Unterhaltung
lightbox-save = Herunterladen
lightbox-saving = Wird gespeichert …
lightbox-forward = Nachricht weiterleiten
image-reply = Auf dieses Bild antworten
video-reply = Auf dieses Video antworten
image-forward = Dieses Bild weiterleiten
video-forward = Dieses Video weiterleiten
lightbox-loading = Datei in voller Größe wird geladen …
lightbox-failed = Diese Datei kann nicht angezeigt werden.
lightbox-gone = Diese Datei ist nicht mehr verfügbar.
lightbox-too-large = Diese Datei ist zu groß, um sie hier anzuzeigen. Lade sie stattdessen herunter.
lightbox-shortcut = { $action } ({ $key })
lightbox-close-tip = Schließen (Esc)
lightbox-view-tools = Ansicht
lightbox-rotate = Drehen
lightbox-zoom = Zoom
lightbox-fit = An Fenster anpassen
lightbox-play = Abspielen
lightbox-pause = Anhalten
lightbox-thread-show = Thread einblenden
lightbox-thread-hide = Thread ausblenden
lightbox-more = Weitere Aktionen
lightbox-view-thread = Thread anzeigen
lightbox-jump = Zur Nachricht springen
lightbox-saved-added = Zu „Gespeichert“ hinzugefügt
lightbox-saved-removed = Aus „Gespeichert“ entfernt
lightbox-copy-link = Link zur Nachricht kopieren
lightbox-link-copied = Link kopiert
lightbox-link-unavailable = Der Link ist noch nicht bereit. Versuche es gleich noch einmal.
lightbox-share-copied = Freigabelink kopiert
share-title = Freigabelink
share-active = Aktive Links
share-new = Neuer Link
share-expiry = Link gilt
share-expiry-hour = 1 Stunde
share-expiry-day = 1 Tag
share-expiry-week = 7 Tage
share-expiry-month = 30 Tage
share-limit = Download-Limit
share-limit-none = Kein Limit
share-password = Passwort (optional)
share-password-hint = Mindestens { $count } Zeichen; länger ist besser, mehrere zufällige Wörter eignen sich gut. Wer den Link hat, kann Passwörter offline durchprobieren, ein kurzes schützt kaum. Das Passwort wird nicht an den Server gesendet; gib es auf einem anderen Weg weiter als den Link.
share-create = Link erstellen
share-created = Freigabelink erstellt
share-copy = Kopieren
share-revoke = Widerrufen
share-revoked = Freigabelink widerrufen
share-expires = Läuft ab { $when }
share-downloads = { $used } Downloads
share-downloads-limited = { $used } von { $max } Downloads
share-has-password = Passwort
lightbox-copy-image = Bild kopieren
lightbox-image-copied = Bild kopiert
lightbox-copy-failed = Das Bild konnte nicht kopiert werden.
lightbox-details = Dateidetails
lightbox-details-close = Dateidetails schließen
lightbox-details-name = Name
lightbox-details-type = Typ
lightbox-details-size = Größe
lightbox-details-dimensions = Abmessungen
lightbox-details-dimensions-value = { $width } × { $height } px
lightbox-details-sender = Gesendet von
lightbox-details-sent = Gesendet
lightbox-thumbnails = Dateien in dieser Ansicht
lightbox-thumbnail = { $name } anzeigen
media-open = { $name } öffnen
media-open-animated-playing = { $name } öffnen, animiertes Bild, wird abgespielt
media-open-animated-paused = { $name } öffnen, animiertes Bild, angehalten
media-animation-play = Animation abspielen
media-live-badge = Live
media-live-play = Live Photo abspielen
media-live-toggle = Bewegung abspielen
media-animation-pause = Animation anhalten
video-play = { $name } abspielen
video-expand = Größer anzeigen
video-play-button = Abspielen
video-pause = Pause
video-seek = Wiedergabeposition
video-position = { $current } von { $total }
video-mute = Ton aus
video-unmute = Ton an
video-volume = Lautstärke
video-fullscreen = Vollbild
video-exit-fullscreen = Vollbild beenden
video-speed = Wiedergabegeschwindigkeit: { $speed }
video-repeat = Wiederholen
# Ein Video, das der Player der App nicht abspielen kann (#804); $packages sind Linux-Paketnamen
video-unplayable = Dieses Video kann hier nicht abgespielt werden.
video-unplayable-install = Auf diesem System fehlt ein Video-Decoder. Installiere { $packages } und starte TeamCraft neu.
video-unplayable-codecs = Auf diesem System fehlt ein Video-Decoder. Installiere die GStreamer-Plugins deiner Distribution für H.264 und HEVC und starte TeamCraft neu.
video-open-externally = Im Videoplayer öffnen
# Audiodateien, die im Gespräch abgespielt werden (#802)
audio-play = { $name } abspielen
audio-pause = { $name } pausieren
audio-loading = { $name } wird geladen
audio-too-large = Zu groß zum Abspielen hier
audio-unplayable = Dieses Audioformat kann hier nicht abgespielt werden.
audio-unavailable = Die Audiodatei konnte nicht geladen werden.

## Settings: sections, search and rows (#327)
# Dateien-Ansicht und Einrichtungs-Checkliste (Issue #301)
files-title = Dateien
files-filter = Dateien filtern
files-filter-all = Alle
files-filter-media = Bilder und Videos
files-filter-documents = Dokumente
files-all-empty = Dateien und Bilder aus allen deinen Unterhaltungen erscheinen hier.
files-space-empty = Dateien und Bilder aus den Kanälen dieses Space erscheinen hier.
files-filter-starred = Markiert
files-scope = Wo
files-scope-everywhere = Überall
files-sort = Sortieren
files-sort-newest = Neueste zuerst
files-sort-oldest = Älteste zuerst
files-sort-name = Name
files-sort-largest = Größte zuerst
files-sort-loaded = Sortiert unter den neuesten Dateien. Weiter unten lädt mehr.
files-star = Markieren
files-unstar = Markierung entfernen
files-star-limit = Du kannst bis zu { $max } Dateien markieren. Entferne eine Markierung, um eine weitere hinzuzufügen.
files-starred-empty-title = Keine markierten Dateien
files-starred-empty = Markiere eine Datei, um sie hier schnell wiederzufinden. Deine Markierungen gelten auch auf deinen anderen Geräten.

# Download-Liste der Desktop-App (obere Leiste)
downloads-title = Downloads
downloads-label-active = { $count ->
    [one] Downloads, { $count } läuft
   *[other] Downloads, { $count } laufen
}
downloads-recent = Letzte Downloads
downloads-close = Schließen
downloads-pause = Pausieren
downloads-resume = Fortsetzen
downloads-cancel = Abbrechen
downloads-retry = Erneut versuchen
downloads-reveal = Im Ordner zeigen
downloads-open = Öffnen
downloads-forget = Aus der Liste entfernen
downloads-speed = { $speed }/s
downloads-left-seconds = { $count ->
    [one] noch { $count } Sekunde
   *[other] noch { $count } Sekunden
}
downloads-left-minutes = { $count ->
    [one] noch { $count } Minute
   *[other] noch { $count } Minuten
}
downloads-left-hours = { $count ->
    [one] noch { $count } Stunde
   *[other] noch { $count } Stunden
}
downloads-paused = Pausiert
downloads-retrying = Verbindung unterbrochen, neuer Versuch…
downloads-done = Fertig
downloads-opens-when-done = Öffnet sich danach
downloads-open-when-done = Danach öffnen
downloads-keep-closed = Danach nicht öffnen
downloads-cancelled = Abgebrochen
downloads-unknown = In dieser Version nicht verfügbar
downloads-failed-network = Fehlgeschlagen: Netzwerkfehler
downloads-failed-storage = Fehlgeschlagen: Dateispeicher nicht erreichbar
downloads-failed-missing = Fehlgeschlagen: nicht mehr auf dem Server
downloads-failed-corrupted = Fehlgeschlagen: Datei beschädigt angekommen
downloads-failed-disk = Fehlgeschlagen: konnte nicht geschrieben werden
downloads-failed-too-large = Fehlgeschlagen: Datei zu groß

share-into-title = Teilen in …
share-into-filter = Unterhaltung suchen
share-into-recent = Zuletzt
share-into-others = Alle Unterhaltungen
share-into-no-match = Keine passende Unterhaltung.
share-into-empty = Unterhaltungen, in denen du schreiben kannst, erscheinen hier nach dem Abgleich.
share-into-from-outside = Das kommt aus einer anderen App oder von einer Website. Prüfe es, bevor du es sendest.
share-into-left-out = { $count ->
    [one] { $count } Datei wurde ausgelassen: Sie ist nicht mehr da oder es waren zu viele.
   *[other] { $count } Dateien wurden ausgelassen: Sie sind nicht mehr da oder es waren zu viele.
  }
share-into-waiting-choose = Etwas, das du geteilt hast, wartet auf eine Unterhaltung.
share-into-waiting-signed-out = Was du geteilt hast, bleibt auf diesem Gerät. Melde dich an oder entsperre die App, um eine Unterhaltung zu wählen.
share-into-choose = Auswählen
share-into-discard = Verwerfen
share-into-failed = Was du geteilt hast, konnte nicht empfangen werden. Teile es noch einmal.
share-into-read-failed = Was du geteilt hast, konnte nicht gelesen werden. Teile es noch einmal.
share-into-other-account = Etwas, das vor dieser Anmeldung geteilt wurde, ist entfernt: Es war für die Person aufbewahrt, die zuvor angemeldet war.

## Editing a picture before it is sent (#1354)
picture-edit-title = Bild bearbeiten
picture-edit = { $name } bearbeiten
picture-rotate = Nach links drehen
picture-reset = Zurücksetzen
picture-edit-done = Fertig
picture-edit-failed = Dieses Bild lässt sich nicht bearbeiten. Es wird unverändert gesendet.
picture-crop-area = Zuschnitt: Ecke oder Rahmen ziehen oder Pfeiltasten nutzen (mit Umschalt Größe ändern)

## Voice messages (#204)
voice-message = Sprachnachricht, { $length }
voice-message-label = Sprachnachricht
voice-play = Sprachnachricht abspielen, { $length }
voice-pause = Sprachnachricht pausieren
voice-loading = Sprachnachricht wird geladen
voice-speed = Wiedergabegeschwindigkeit { $speed }
voice-unplayed = Noch nicht abgespielt
voice-take-play = Aufnahme abspielen
voice-take-pause = Aufnahme pausieren
voice-take-unplayable = Die Aufnahme lässt sich hier nicht abspielen. Du kannst sie trotzdem senden.
voice-record = Sprachnachricht aufnehmen
voice-busy-elsewhere = In einer anderen Unterhaltung wartet eine Sprachnachricht. Sende oder verwirf sie zuerst.
voice-in-call = Während eines Anrufs lässt sich keine Sprachnachricht aufnehmen.
voice-in-call-playback = Sprachnachrichten spielen nach dem Anruf.
voice-explain = Für eine Sprachnachricht braucht TeamCraft dein Mikrofon. Es hört nur während der Aufnahme zu, und die Nachricht ist wie jede Datei Ende-zu-Ende-verschlüsselt.
voice-explain-continue = Weiter
voice-starting = Mikrofon wird geöffnet …
voice-recording = Aufnahme läuft
voice-review = Aufnahme beendet. Hör sie an, sende oder verwirf sie.
voice-discard = Aufnahme verwerfen
voice-stop = Aufnahme beenden
voice-send = Sprachnachricht senden
voice-hold-hint = Loslassen zum Senden · nach links ziehen zum Verwerfen · nach oben ziehen zum Weiteraufnehmen
voice-stopped-limit = Bei der längsten erlaubten Länge beendet.
voice-stopped-call = Für einen Anruf beendet.
voice-stopped-background = Beendet, als die App in den Hintergrund ging.
voice-stopped-microphone = Beendet, weil das Mikrofon nicht mehr funktionierte.
voice-stopped-left = Beendet, als du die Unterhaltung verlassen hast.
voice-refused-browser = TeamCraft kann das Mikrofon nicht nutzen. Erlaube es in den Website-Einstellungen deines Browsers (das Symbol neben der Adresse) und versuche es noch einmal.
voice-refused-desktop = TeamCraft kann das Mikrofon nicht nutzen. Prüfe, ob eines angeschlossen ist und TeamCraft es in den Datenschutzeinstellungen deines Systems nutzen darf, und versuche es noch einmal.
voice-busy = In einem anderen Fenster wird gerade eine Sprachnachricht aufgenommen.
voice-failed = Die Aufnahme konnte nicht starten. Versuche es noch einmal.
voice-try-again = Noch einmal versuchen
voice-send-failed = Die Sprachnachricht konnte nicht zum Senden übergeben werden. Sie ist noch da; versuche es noch einmal.

# Searching a file list (#2513)
files-search-label = Dateien durchsuchen
files-search-placeholder = Name, Datum, Absender oder Art
files-search-clear = Suche löschen
files-search-count = { $count ->
    [one] { $count } Datei gefunden
   *[other] { $count } Dateien gefunden
  }
files-search-count-more = { $count ->
    [one] Mehr als { $count } Datei gefunden
   *[other] Mehr als { $count } Dateien gefunden
  }
files-search-empty-title = Keine Dateien zu „{ $text }“
files-search-empty = Prüfe die Schreibweise oder suche nach Datum („november“, „30.11.“), Absender oder Art („pdf“, „bild“).
# Words the search understands, in lower case, separated by spaces. A typed word may be the start of one.
files-search-today = heute
files-search-yesterday = gestern
# The twelve months from January, separated by semicolons; each with its short forms.
files-search-months = januar jan jänner; februar feb; märz mär maerz; april apr; mai; juni jun; juli jul; august aug; september sep sept; oktober okt; november nov; dezember dez
files-search-kind-image = bild foto image
files-search-kind-video = video film
files-search-kind-audio = audio ton sprachnachricht
files-search-kind-document = dokument

# TeamCraft UI – Deutsch
# Calls: the call screen and pre-join, incoming calls, huddles, screen sharing and effects.

## Kompaktes Layout (Telefone): untere Navigation, zurück, Menüs; Anrufe im Browser
calls-browser-title = Anrufe sind hier nicht verfügbar
calls-browser-body = Rufe aus der Desktop- oder Mobil-App von TeamCraft an. Deine Unterhaltungen sind dort auch.
calls-browser-download = App herunterladen
calls-unsupported-title = Dieser Browser kann keine Anrufe führen
calls-unsupported-body = Anrufe brauchen ein aktuelles Chrome, Edge, Firefox oder Safari. Aktualisiere deinen Browser, wechsle zu einem davon oder rufe aus der TeamCraft-App an.
calls-other-tab-title = Anrufe laufen in deinem anderen Tab
calls-other-tab-body = TeamCraft ist in einem anderen Tab dieses Browsers geöffnet, und Anrufe laufen dort. Führe Anrufe dort oder schließe ihn und lade diesen Tab neu.

## Anrufe und Huddles
call-start-audio = Audioanruf starten
call-start-video = Videoanruf starten
huddle-start = Huddle starten
huddle-join = Huddle beitreten
huddle-leave = Huddle verlassen
huddle-in-progress = Huddle läuft
huddle-on-other-device = Du bist in diesem Call auf einem anderen Gerät
huddle-join-here = Auch hier beitreten
huddle-move-here = Call hierher holen
huddle-leave-everywhere = Auf allen Geräten verlassen
huddle-bar-label = Huddle
call-bar-in-progress = Anruf läuft
call-bar-join = Anruf beitreten
call-bar-leave = Anruf verlassen
call-bar-label = Anruf
call-title-direct = Anruf mit { $name }
call-title-group = Anruf in { $name }
call-title-huddle = Huddle in { $name }
call-title-unnamed = Anruf
call-title-huddle-unnamed = Huddle
call-open = Anruf öffnen
call-in-progress = Im Anruf
call-pill-label = Laufender Anruf
call-controls-label = Anrufsteuerung
call-leave = Verlassen
call-leave-options = Weitere Optionen zum Verlassen
call-end-for-everyone = Für alle beenden…
call-end-title = Meeting für alle beenden?
call-end-do = Für alle beenden
call-minimize = Anruf verkleinern
call-add-people = Personen hinzufügen
call-add-chosen = Hinzuzufügende Personen
call-already-in = Schon im Anruf
call-add-hint = Der Anruf zieht mit allen Teilnehmenden in einen neuen Meetingraum um. Die Direktnachrichten bleiben, wie sie sind; die hinzugefügten Personen sehen sie nicht.
call-add = Zum Anruf hinzufügen
call-meeting-title = Anruf
call-already-invited = Schon eingeladen
call-invite = Einladen
call-invite-hint = Die gewählten Personen werden zum Meeting eingeladen, bekommen seinen Chat und können diesem Anruf unter „Meetings“ beitreten.
call-invited = { $names } eingeladen. Unter „Meetings“ können sie beitreten.
call-share-link-hint = Nur die Organisatorin oder der Organisator kann Personen zu diesem Meeting einladen. Teile stattdessen den Link des Meetings: Wer ihn öffnet, bittet um Einlass und kommt herein, sobald die Organisatorin oder der Organisator zustimmt.
call-move-offer = { $name } hat den Anruf in einen Meetingraum verschoben und { $added } hinzugefügt.
call-move-offer-notetaker = { $name } hat den Notetaker hinzugefügt. Der Anruf geht in einem Meetingraum weiter, wo das Gesprochene für ein Transkript an OpenRouter gesendet wird. Du wechselst mit allen anderen dorthin.
call-move-join = Meetingraum beitreten
ws-call-moved = { $by } hat den Anruf in „{ $room }“ verschoben
ws-call-moved-unnamed = { $by } hat den Anruf in einen Meetingraum verschoben
ws-call-moved-open = Raum öffnen
call-effects = Hintergrundeffekte
effects-system-hint = macOS kann eigene Videoeffekte darüberlegen (Porträt, Hintergrund, Studiolicht). Ist einer davon an, wähle hier „Keiner“, damit sie sich nicht addieren.
effects-system-open = Videoeffekte von macOS öffnen
call-layout-gallery = Galerieansicht
call-layout-speaker = Ansicht „Aktiver Sprecher“
call-hand-raise = Hand heben
call-hand-lower = Hand senken
# The call's reactions button and its picker (#2324). The reactions are emoji; these are their names.
call-reactions = Reaktionen
call-reaction-thumbs-up = Daumen hoch
call-reaction-applause = Applaus
call-reaction-laugh = Lachen
call-reaction-heart = Herz
call-reaction-celebrate = Feiern
call-reaction-surprise = Überrascht
call-reaction-other = Reaktion
# Said by screen readers: who reacted with what, as listed in call-announce-reacted.
call-reaction-by = { $name } ({ $reaction })
call-participants = { $count ->
    [one] { $count } Person
   *[other] { $count } Personen
  }
call-elapsed = Gesprächsdauer { $time }
call-encrypted = Ende-zu-Ende-verschlüsselt
call-encrypted-detail = Nur Personen in diesem Anruf können ihn sehen und hören. Vergleiche den Code zur Kontrolle.
call-verification-code = Code { $code }
call-more-controls = Weitere Steuerungen
call-more-controls-unread = { $count ->
    [one] Weitere Steuerungen, { $count } ungelesene Nachricht im Chat
   *[other] Weitere Steuerungen, { $count } ungelesene Nachrichten im Chat
  }
control-mic-mute = Mikrofon stummschalten
control-mic-unmute = Mikrofon einschalten
control-camera-off = Kamera ausschalten
control-camera-on = Kamera einschalten
control-camera-flip = Kamera wechseln
control-camera-choose = Kamera wählen
call-camera-fallback = { $failed } ließ sich nicht öffnen, daher wird { $used } verwendet.
control-audio-choose = Mikrofon und Lautsprecher wählen
call-audio-system-default = Systemstandard ({ $device })
call-audio-communications = Kommunikationsgerät ({ $device })
call-audio-offer = { $device } ist verbunden.
call-audio-use = Verwenden
call-audio-gone = { $gone } wurde getrennt, daher wird { $used } verwendet.
call-audio-gone-none = { $gone } wurde getrennt.
call-audio-returned = { $device } wird wieder verwendet
call-audio-undo = Rückgängig
call-audio-not-connected = { $device } ist nicht verbunden. { $used } wird verwendet.
call-audio-not-responding = { $device } reagiert nicht, daher wird { $used } verwendet.
call-audio-chosen-microphone = Das gewählte Mikrofon
call-audio-chosen-speaker = Der gewählte Lautsprecher
call-audio-default-moved = Jetzt wird { $device } verwendet (Systemstandard)
call-microphone-default-moved = Mikrofon: jetzt { $device } (Systemstandard)
call-speakers-default-moved = Lautsprecher: jetzt { $device } (Systemstandard)
call-audio-communications-moved = Jetzt wird { $device } verwendet (Kommunikationsgerät)
call-microphone-communications-moved = Mikrofon: jetzt { $device } (Kommunikationsgerät)
call-speakers-communications-moved = Lautsprecher: jetzt { $device } (Kommunikationsgerät)
share-start = Bildschirm teilen
share-stop = Teilen beenden
share-options = Bildschirm teilen
share-sound = Ton teilen
share-sound-hint = Was dein Computer abspielt, etwa ein Video. Der Ton dieses Anrufs bleibt außen vor.
share-motion = Flüssige Bewegung bevorzugen
share-motion-hint = Für Video, Spiele und Scrollen: 60 Bilder pro Sekunde bei bis zu 1080p. Aus: schärfster Text, bis zu 1440p bei 30 Bildern pro Sekunde.
share-uhd = In 4K teilen
share-uhd-hint = Bis zu 4K bei 30 Bildern pro Sekunde (1440p bei flüssiger Bewegung), für große Bildschirme. Braucht eine schnelle Verbindung: bis zu 16 Mbit/s statt 8.
share-choose = Auswählen, was geteilt wird
share-sound-on = Mit Ton
share-sound-unavailable = Ton kann auf diesem System nicht geteilt werden
share-banner-self = Du teilst deinen Bildschirm
share-banner-remote = { $name } teilt den Bildschirm
share-screen-label = Bildschirm von { $name }
share-waiting = Warten auf den Bildschirm von { $name }
share-taken-over = { $name } teilt jetzt den Bildschirm, darum wurde dein Teilen beendet.
share-taken-over-unnamed = Jemand anderes teilt jetzt den Bildschirm, darum wurde dein Teilen beendet.
share-preview-label = Vorschau deines geteilten Bildschirms
share-preview-caption = Das sehen die anderen
share-preview-hidden = Vorschau ausgeblendet
share-preview-hide = Vorschau ausblenden
share-preview-show = Vorschau einblenden
share-preview-unavailable = Die anderen sehen deinen Bildschirm. Hier gibt es keine Vorschau.
share-preview-starting = Warten auf das erste Bild
share-preview-no-picture = Kein Bild von der Aufnahme
tile-you = Du
tile-muted = stummgeschaltet
tile-hand = Hand gehoben
tile-speaking = spricht
tile-reconnecting = Verbindung wird wiederhergestellt
tile-unverified = Nicht verifiziert, erhält kein Bild und keinen Ton
tile-notetaker = Notetaker – transkribiert
tile-host = Gastgeber
tile-co-host = Co-Gastgeber
video-undecodable = Videoformat nicht unterstützt
video-paused-by-publisher = Video pausiert (schwache Verbindung)
video-held-for-voice = Video pausiert (schwache Verbindung)
video-stalled = Video eingefroren

## Videoqualität (#967): wie scharf das Video einer anderen Person ankommt, wie im Menü eines Videoplayers
video-quality = Videoqualität
video-quality-for = Videoqualität: { $name }
video-quality-auto = Automatisch
video-quality-auto-now = Automatisch ({ $lines }p)
video-quality-lines = { $lines }p
video-quality-hint = Automatisch wählt das schärfste Bild, das die Verbindung und die Kachel zulassen. Eine feste Wahl bleibt unter dem, was gesendet wird und was die Verbindung trägt.

## Statistiken für Nerds (#938): technische Angaben über jedem Video des Anrufs
stats-title = Statistiken für Nerds
stats-copy = Statistiken kopieren
stats-copied = Statistiken kopiert
stats-sent-camera = Deine Kamera, gesendet
stats-sent-screen = Dein Bildschirm, gesendet
stats-received = Empfangenes Video (Stream { $stream })
stats-resolution = Auflösung
stats-frame-rate = Bildrate
stats-bitrate = Bitrate
stats-codec = Codec
stats-encoder = Encoder
stats-layers = Simulcast-Ebenen
stats-layer = Simulcast-Ebene
stats-loss = Paketverlust
stats-network = Netzwerk
stats-frames = Bilder
stats-probe = Gemessen beim Start
stats-connection = Deine Verbindung
stats-uplink-estimate = Uplink-Schätzung
stats-probe-uplink = Uplink-Messung
stats-probe-downlink = Downlink-Messung
stats-encoder-hardware = { $name } (Hardware)
stats-encoder-software = { $name } (Software)
stats-encoder-browser = { $name } (wählt der Browser)
stats-value-sent-resolution = { $sent } (Aufnahme { $capture })
stats-value-sent-frame-rate = { $fps } fps (Aufnahme { $capture })
stats-value-received-frame-rate = { $fps } fps (angezeigt { $drawn })
stats-value-sent-bitrate = { $rate } (Schätzung { $estimate })
stats-value-sent-layers = { $active } (Ziel { $target })
stats-value-received-layer = { $layer } von { $offered } (angefragt ≤ { $max })
stats-value-uplink-loss = { $loss } (Uplink)
stats-value-network = RTT { $rtt } · Jitter { $jitter }
stats-media-path = Medienweg
stats-value-path-direct = Direkt · RTT { $rtt }
stats-value-path-relay = Über den Server
stats-value-frames = verworfen { $dropped } · schwarz { $black }
stats-limits = Gedrosselt
stats-value-limits-none = nichts
stats-value-limits-load = Encoder überlastet ({ $reason }): { $fps } von { $planned } fps, obere Ebenen aus { $off }
stats-value-limits-layer = Ebene { $layer } über ihrer Bitrate: { $rate } bei { $fps } fps
stats-overload-skipped = Bilder übersprungen
stats-overload-queued = Bilder in der Warteschlange
stats-overload-slow = langsame Kodierung
stats-value-probe = { $capacity } · { $loss } verloren
stats-decoding = Dekodierung
stats-value-decoding = Warteschlange { $queue }
stats-value-decoding-limited = Warteschlange { $queue } · von diesem Gerät begrenzt ({ $reason }): Ebene ≤ { $layer }
stats-decode-queued = Bilder in der Warteschlange
stats-decode-late = Bilder verspätet
stats-share-policy = Freigabe-Regel
stats-value-share = oben { $codec } { $size } mit { $fps } von { $planned } fps · mittlere Ebene { $middle } · Encoder AV1 { $av1 }, VP9 { $vp9 }
stats-value-share-uplink = Uplink: { $steps } von { $sizes } Größen kleiner
stats-share-base-only = nur 480p-Basis
stats-value-share-step = Encoder überlastet ({ $reason }): Stufe { $level } von { $levels }
stats-share-middle-on = an
stats-share-middle-off = aus
stats-encoder-kind-hardware = Hardware
stats-encoder-kind-software = Software
stats-encoder-kind-none = keiner
stats-waiting = Warte auf die ersten Werte…
# Der Chat neben dem Video (#936)
call-chat = Chat
call-chat-label = Chat des Anrufs
call-chat-show = Chat anzeigen
call-chat-hide = Chat ausblenden
call-chat-show-unread = { $count ->
    [one] Chat anzeigen, { $count } ungelesene Nachricht
   *[other] Chat anzeigen, { $count } ungelesene Nachrichten
  }
call-chat-toast-open = Neue Nachricht von { $name }. Chat anzeigen
call-chat-toast-files = Hat Dateien gesendet

## Vorschau vor dem Beitritt
prejoin-direct-hint = Prüfe deine Geräte, bevor der Anruf startet.
prejoin-nobody = Noch niemand ist beigetreten.
prejoin-people-in-call = { $count ->
    [one] { $count } Person ist im Anruf.
   *[other] { $count } Personen sind im Anruf.
  }
prejoin-camera = Kamera
prejoin-microphone = Mikrofon
prejoin-speaker = Lautsprecher
prejoin-mic-level = Mikrofonpegel
prejoin-test-speaker = Lautsprecher testen
prejoin-testing-speaker = Spielt …
prejoin-effects = Hintergrund
prejoin-effects-hint = Effekte werden auf deinem Gerät angewendet, bevor dein Video gesendet wird.
prejoin-mirror = Mein Video spiegeln
prejoin-join = Jetzt beitreten
prejoin-camera-off = Kamera aus
prejoin-camera-at-join = Deine Kamera startet beim Beitreten
prejoin-camera-starting = Kamera startet …
prejoin-camera-failed = Kamera nicht verfügbar
prejoin-camera-in-use = Kamera von anderer App belegt
prejoin-camera-missing = Keine Kamera gefunden
prejoin-camera-denied = Kamerazugriff verweigert
prejoin-camera-unsupported = Kameraformat nicht unterstützt
prejoin-camera-no-picture = Kamera liefert kein Bild
prejoin-no-camera = Keine Kamera gefunden
prejoin-no-microphone = Kein Mikrofon gefunden
prejoin-camera-blocked = Kamera blockiert
prejoin-microphone-blocked = Mikrofon blockiert
prejoin-no-camera-hint = Schließe eine Kamera an, um sie einzuschalten.
prejoin-no-microphone-hint = Schließe ein Mikrofon an, um es einzuschalten.
prejoin-camera-blocked-hint = Erlaube die Kamera für diese Seite im Browser (Symbol in der Adressleiste).
prejoin-microphone-blocked-hint = Erlaube das Mikrofon für diese Seite im Browser (Symbol in der Adressleiste).
prejoin-choose = Wähle deine Video- und Audio-Optionen
prejoin-video-options = Video-Optionen
prejoin-video-settings = Video-Einstellungen
prejoin-audio = Audio
prejoin-audio-device = Geräte-Audio
prejoin-audio-none = Kein Audio verwenden
prejoin-audio-none-hint = Du hörst die anderen nicht, und sie hören dich nicht. Im Anruf kannst du Audio einschalten.
prejoin-mic-on = Mikrofon an
prejoin-access-title = Kamera und Mikrofon verwenden?
prejoin-access-intro = Sieh und hör dich, bevor du beitrittst. Dein Browser fragt, ob diese Seite sie verwenden darf; du kannst beides jederzeit ausschalten.
prejoin-access-allow = Einschalten
prejoin-access-skip = Ohne fortfahren
prejoin-blocked-title = Kamera oder Mikrofon blockiert.
prejoin-blocked = Erlaube sie für diese Seite im Browser (Symbol in der Adressleiste) und versuche es dann erneut.
prejoin-retry = Erneut versuchen
effect-none = Keiner
effect-blur-light = Leicht unscharf
effect-blur-strong = Stark unscharf
effect-group-photos = Fotos
# \u00AD is a soft hyphen: where a long name may break in its tile.
effect-meeting-room = Bespre{"\u00AD"}chungs{"\u00AD"}raum
effect-open-plan-office = Großraum{"\u00AD"}büro
effect-home-office = Homeoffice
effect-minimal-office = Schlichtes Büro
effect-living-room = Wohn{"\u00AD"}zimmer
effect-bright-room = Helles Zimmer
effect-library-shelves = Biblio{"\u00AD"}theks{"\u00AD"}regale
effect-loft = Loft
effect-sofa-beige = Beiges Sofa
effect-white-panels = Weiße Paneele
effect-lounge = Lounge
effect-grey-lounge = Graue Lounge
effect-orange-wall = Orange Wand
effect-library-aisle = Biblio{"\u00AD"}theks{"\u00AD"}gang
effect-empty-room = Leerer Raum
effect-lake-morning = See am Morgen
effect-group-illustrations = Illustrationen
effect-office = Büro
effect-bookshelf = Bücher{"\u00AD"}regal
effect-sunrise = Sonnen{"\u00AD"}aufgang
effect-forest = Wald
effect-more = Mehr Hintergründe
effect-fewer = Weniger Hintergründe
effect-upload = Bild hochladen
effect-upload-too-large = Dieses Bild ist größer als { $limit }.
effect-upload-unreadable = Das Bild konnte nicht gelesen werden.
effect-delete = Hintergrund { $name } löschen

## Eingehende Anrufe
incoming-title = Eingehender Anruf
incoming-audio = { $name } ruft dich an
incoming-video = { $name } ruft dich per Video an
incoming-decline = Ablehnen
incoming-accept-audio = Mit Audio annehmen
incoming-accept-video = Mit Video annehmen
incoming-shortcuts = Annehmen mit { $accept }, ablehnen mit { $decline }.
incoming-shortcuts-video = Annehmen mit { $accept }, mit Video annehmen mit { $video }, ablehnen mit { $decline }.

## Einstellungen: Darstellung, Seitenleiste, Sprache, Datenschutz, Geräte, Anrufe
calls-devices = Standardgeräte
calls-devices-hint = Werden beim Beitritt zu einem Anruf verwendet. Vor dem Beitritt kannst du sie noch ändern.
calls-audio-system = Ton läuft über { $system }.
calls-system-default = Systemstandard
calls-communications-device = Kommunikationsgerät
calls-device-not-connected = Gewähltes Gerät (nicht verbunden)
calls-named-device-not-connected = { $device } (nicht verbunden)
calls-joining = Beim Beitritt
calls-start-muted = Mit ausgeschaltetem Mikrofon beitreten
calls-start-camera-off = Mit ausgeschalteter Kamera beitreten
calls-audio = Audio
calls-noise = Rauschunterdrückung
calls-echo = Echounterdrückung
calls-ptt = Push-to-Talk
calls-ptt-hint = Taste halten zum Sprechen statt offenem Mikrofon.
calls-direct = In Anrufen direkt verbinden
calls-direct-hint = In einem Anruf zwischen zwei Personen Ton und Bild wenn möglich direkt an die andere Seite senden: weniger Verzögerung. Anrufe bleiben Ende-zu-Ende-verschlüsselt, aber die andere Seite sieht deine IP-Adressen. Aus: Deine Anrufe laufen immer über den Server.
calls-status-sounds = Statustöne im Anruf
calls-status-sounds-hint = Ein leiser Ton wiederholt sich, solange deine Verbindung unterbrochen ist; kurze Töne zeigen, wenn sie wieder steht oder der Anruf beendet ist. Nur du hörst sie.
calls-status-sounds-all = Meine und die Verbindungen anderer
calls-status-sounds-own-only = Nur meine Verbindung
calls-status-sounds-off = Aus
calls-presence-sounds = Töne beim Kommen und Gehen
calls-presence-sounds-hint = Kurze, leise Töne, wenn in Anrufen und Besprechungen jemand dazukommt oder geht. Deine anderen Geräte und Aufzeichnungs- oder Protokoll-Bots machen keine. Nur du hörst sie.
calls-presence-answered = Anruf angenommen
calls-presence-answered-hint = Wenn die angerufene Person abnimmt.
calls-presence-joined = Jemand kommt dazu
calls-presence-left = Jemand geht
calls-presence-lobby = Jemand wartet in der Lobby
calls-presence-lobby-hint = In Besprechungen, die du leitest.
calls-presence-volume = Lautstärke
calls-presence-limit = Töne in großen Anrufen
calls-presence-limit-hint = Größere Anrufe bleiben still.
calls-presence-limit-option = { $count ->
    [one] Bis { $count } Person
   *[other] Bis { $count } Personen
  }
calls-ringback = Freizeichen
calls-ringback-hint = Während es bei der anderen Seite klingelt, hörst du einen leisen Ton über die Lautsprecher des Anrufs. Er endet, sobald jemand abnimmt.
calls-ringback-volume = Lautstärke des Freizeichens
calls-ringback-volume-25 = 25 %
calls-ringback-volume-50 = 50 %
calls-ringback-volume-75 = 75 %
calls-ringback-volume-100 = 100 %
calls-video = Video
calls-camera-quality = Höchste gesendete Kameraqualität
calls-camera-quality-hint = Deine Kamera wird mit bis zu 1080p gesendet, wo sie das kann. Wähle weniger, um Daten zu sparen.
calls-camera-quality-auto = Automatisch (beste)
calls-camera-quality-1080 = 1080p
calls-camera-quality-720 = 720p
calls-camera-quality-360 = 360p
calls-background = Standardhintergrund
calls-background-hint = Wird auf deinem Gerät angewendet, bevor dein Video gesendet wird.

## Einrichtung der Schlüssel
# ---- Meetings ----
call-connecting = Verbindung wird hergestellt …
call-getting-ready = Anruf wird vorbereitet …
call-retry-join = Erneut versuchen
call-reconnecting = Verbindung unterbrochen, wird wiederhergestellt …
call-limited-network = Eingeschränktes Netzwerk, die Gesprächsqualität kann geringer sein
call-device-busy = Dein Computer ist ausgelastet: Videoqualität reduziert
call-video-held-for-voice = Schwache Verbindung: dein Video ist pausiert
call-video-yielded-for-voice = Schwache Verbindung: eingehendes Video pausiert
call-capture-stalled = Die anderen sehen von deinem Bildschirm oder deiner Kamera nur ein Standbild. Beende es und starte es neu.
call-video-stalled = Video von { $name } eingefroren
call-video-stalled-unnamed = Ein Video ist eingefroren
call-microphone-failed = Mikrofon funktioniert nicht. Wird neu verbunden …
call-speakers-failed = Lautsprecher funktionieren nicht. Wird neu verbunden …
call-encryption-failed = Dein Gerät konnte nicht in die Verschlüsselung des Anrufs aufgenommen werden, du hörst also niemanden und wirst nicht gehört. Andere im Anruf können dieses Gerät eventuell nicht überprüfen.
call-encryption-retry = Erneut versuchen
call-encryption-retry-in = { $count ->
    [one] Du kannst es in { $count } Minute erneut versuchen.
   *[other] Du kannst es in { $count } Minuten erneut versuchen.
  }
call-ended = Anruf beendet
call-no-answer = Keine Antwort
call-declined = Abgelehnt
call-busy = Besetzt
control-deafen = Ton aus
control-undeafen = Ton an

## Aktivität, zuletzt online und Anrufliste
calls-title = Anrufe
calls-filter = Anrufe filtern
calls-all = Alle Anrufe
calls-missed = Verpasst
calls-empty = Anrufe, die du führst, annimmst oder verpasst, erscheinen hier.
calls-empty-title = Noch keine Anrufe
calls-space-empty = Anrufe in den Kanälen dieses Space erscheinen hier.
calls-direction-missed = Verpasst
calls-direction-incoming = Eingehend
calls-direction-outgoing = Ausgehend
calls-ongoing = Läuft noch
calls-call-back = Zurückrufen
calls-join = Beitreten

## Key names in keyboard shortcuts (the caps shown on a keyboard)
calls-unavailable = Anrufe sind hier nicht verfügbar. Nutze deinen anderen TeamCraft-Tab oder die TeamCraft-App.

## Failed actions (an error toast) and the panic overlay
error-call-microphone-denied = Der Browser hat das Mikrofon blockiert. Erlaube es für diese Seite (Symbol in der Adressleiste) und tritt dann erneut bei.
error-call-microphone-missing = Es wurde kein Mikrofon gefunden. Schließe eines an und tritt dann erneut bei.
error-call-microphone-in-use = Das Mikrofon lässt sich nicht öffnen. Schließe andere Apps, die es nutzen, und versuche es erneut.
error-call-microphone-unavailable = Das Mikrofon „{ $device }“ lässt sich nicht öffnen. Wähle ein anderes oder prüfe es in den Toneinstellungen des Systems.
error-call-camera-denied = Der Browser hat die Kamera blockiert. Erlaube sie für diese Seite (Symbol in der Adressleiste) und schalte die Kamera dann erneut ein.
error-call-camera-missing = Es wurde keine Kamera gefunden. Schließe eine an und schalte die Kamera dann erneut ein.
error-call-camera-in-use = Eine andere App nutzt die Kamera. Schließe diese App oder wähle eine andere Kamera.
error-call-camera-unsupported = Das Bildformat dieser Kamera wird nicht unterstützt, dein Video bleibt aus. Probiere eine andere Kamera.
error-call-camera-not-connected = Die iPhone-Kamera hat sich nicht verbunden: Sie wurde auf dem iPhone abgelehnt, oder das iPhone ist gesperrt oder zu weit entfernt. Erlaube sie auf dem iPhone oder wähle eine andere Kamera.
error-call-camera-unavailable = Die Kamera lässt sich nicht öffnen. Wähle eine andere Kamera oder versuche es erneut.
error-call-screen-unavailable = Dein Bildschirm kann von hier aus nicht geteilt werden.
error-call-screen-needs-wayland = Bildschirmfreigabe braucht eine Wayland-Sitzung. Dein Desktop läuft mit X11: Melde dich ab, wähle auf dem Anmeldebildschirm die Wayland-Sitzung und melde dich wieder an.
error-call-screen-denied = macOS lässt TeamCraft deinen Bildschirm nicht teilen, auch wenn TeamCraft dort eingeschaltet ist. Wähle in den Systemeinstellungen unter Datenschutz & Sicherheit → Bildschirm- & Systemaudioaufnahme TeamCraft aus und entferne es mit −. Beende TeamCraft dann, öffne es erneut und teile noch einmal; erlaube es, wenn macOS fragt.
call-screen-settings-open = Systemeinstellungen öffnen
error-call-screen-needs-click = Dein Browser hat die Bildschirmauswahl nicht geöffnet. Wähle erneut „Bildschirm teilen“ und dann, was geteilt wird.
error-call-camera-no-picture = Deine Kamera ist an, liefert aber kein Bild, daher bleibt dein Video aus. Prüfe, ob eine andere App sie nutzt, oder wähle eine andere Kamera.
error-call-video-not-decodable-by-all = Manche in diesem Anruf sehen dein Video nicht: Dein Browser kann es nicht in einem Format senden, das ihre App abspielt. Damit alle dich sehen, nimm einen anderen Browser.
error-call-video-encoding-failed = Dein Browser kann dein Video nicht in einem Format senden, das dieser Anruf nutzt, deshalb ist dein Video aus; dein Ton läuft weiter. Aktualisiere den Browser oder nimm einen anderen.
error-call-camera-stopped = Deine Kamera hat aufgehört, daher ist dein Video aus: Sie wurde getrennt, oder das System oder eine andere App hat sie übernommen. Schalte sie wieder ein oder wähle eine andere Kamera.
error-call-screen-no-picture = Deine Bildschirmfreigabe hat begonnen, liefert aber kein Bild und wurde daher beendet. Teile erneut oder wähle einen anderen Bildschirm oder ein anderes Fenster.
error-call-camera-black = Deine Kamera liefert nur Schwarz. Prüfe, ob sie verdeckt oder mit einer Abdeckung verschlossen ist, oder wähle eine andere Kamera.
error-call-screen-black = Deine Bildschirmfreigabe zeigt nur Schwarz. Wenn du die Bildschirmaufnahme gerade erlaubt hast, beende TeamCraft, öffne es erneut und teile noch einmal. Geschützte Videos erscheinen ebenfalls schwarz.
error-call-unsupported = Dieser Browser kann keine Anrufe führen. Nutze ein aktuelles Chrome, Edge, Firefox oder Safari oder die TeamCraft-App.
error-call-device-limit = Dein Konto ist bereits auf so vielen Geräten im Anruf, wie erlaubt sind. Verlasse den Anruf zuerst auf einem davon und tritt dann von diesem Gerät bei.
error-call-server-unreachable = Der Anrufserver ist nicht erreichbar. Das Netzwerk blockiert vielleicht Anrufe (UDP); versuche ein anderes Netzwerk oder frag deinen Admin.
error-call-background-required = Deine Organisation verlangt einen Hintergrund hinter deinem Kamerabild, der hier nicht eingefügt werden kann. Hintergründe brauchen ein aktuelles Chrome, Edge, Firefox oder Safari mit eingeschalteter Grafikbeschleunigung oder die TeamCraft-App.
error-call-effects-unavailable = Der Hintergrundeffekt konnte hier nicht starten, deine Kamera läuft deshalb ohne ihn.
error-call-encryption-pending = Dieses Gerät kann dem Anruf noch nicht beitreten: Es wird gerade in die Verschlüsselung der Unterhaltung aufgenommen. Lass TeamCraft auf einem anderen deiner Geräte geöffnet oder warte, bis ein Mitglied online ist, und tritt dann erneut bei. Bei einem Meeting muss eventuell zuerst der Organisator es einmal öffnen.
error-call-encryption-pending-guest = Die App des Gastgebers hat dieses Gerät noch nicht in die Verschlüsselung des Anrufs aufgenommen. Bitte den Gastgeber, TeamCraft geöffnet zu lassen, und versuche es dann erneut.
error-call-move-refused = Der Anruf wurde nicht verschoben: Der Meetingraum passt nicht zu dem, was in der Unterhaltung angekündigt wurde. Bleib in diesem Anruf oder tritt dem Meetingraum über die Liste bei, wenn du ihm vertraust.
error-call-speakers-unavailable = Die gewählten Lautsprecher lassen sich hier nicht nutzen. Der Testton lief über die Standardausgabe.
error-call-speakers-missing = Es wurden keine Lautsprecher gefunden. Schließe Lautsprecher oder Kopfhörer an und versuche es erneut.
error-call-video-off-after-crashes = Dieses Fenster ist mehrmals hintereinander abgestürzt und zeigt deshalb vorerst kein Anrufvideo. Der Anruf läuft weiter. Beende TeamCraft und öffne es neu, um wieder Video zu sehen.
error-call-sound-blocked = Der Browser hat der Seite keinen Ton erlaubt. Klicke irgendwo auf die Seite und versuche es erneut.
error-call-server-lost = Der Anrufserver ist zurzeit nicht mehr erreichbar, der Anruf wurde deshalb beendet. Versuche es gleich noch einmal.
error-call-connection-lost = Die Verbindung ist abgebrochen und der Anruf konnte nicht fortgesetzt werden. Prüfe deine Verbindung und ruf erneut an.
error-call-encryption-failed = Die Verschlüsselung des Anrufs konnte nicht mit allen Teilnehmenden eingerichtet werden, deshalb hast du den Anruf verlassen. Tritt erneut bei. Passiert das wieder, sag dem Gastgeber Bescheid.

## Settings: sections, search and rows (#327)
calls-noise-hint = Filtert Tippen, Lüfter und andere Hintergrundgeräusche.
calls-echo-hint = Verhindert, dass andere sich über deine Lautsprecher selbst hören.

# Dateien-Ansicht und Einrichtungs-Checkliste (Issue #301)
calls-loading = Anrufe werden geladen

## Notetaker (e2ee.md §8.2)
call-notetaker-add = Notetaker hinzufügen
call-notetaker-refused-guest = Notetaker hinzufügen: Gäste können den Notetaker nicht zu einem Anruf hinzufügen.
call-notetaker-refused-admins = Notetaker hinzufügen: Nur Workspace-Admins können den Notetaker zu einem Anruf hinzufügen.
call-notetaker-remove = Notetaker entfernen
call-notetaker-room-title = Anruf mit Notetaker
call-notetaker-joining = Der Notetaker wird hinzugefügt. Solange er im Anruf ist, wird der Ton für das Transkript an OpenRouter gesendet.
call-notetaker-banner = Der Notetaker erstellt ein Transkript dieses Anrufs. Dazu wird das Gesprochene an OpenRouter ({ $model }) gesendet und ist damit nicht Ende-zu-Ende-verschlüsselt. Zusammenfassung und Transkript erscheinen danach im Chat.
call-notetaker-badge = Notetaker im Anruf – Ton geht an OpenRouter
call-notetaker-badge-detail = Solange der Notetaker im Anruf ist, erreicht ihn alles Gesagte und wird für das Transkript an OpenRouter und den Anbieter des Modells gesendet. Video und geteilte Bildschirme nutzt er nicht.
prejoin-notetaker = Der Notetaker ist in diesem Anruf: Was du sagst, wird für ein Transkript an OpenRouter gesendet.
prejoin-call-moved = Der Anruf ist in „{ $room }“ umgezogen, dort läuft er gerade.
calls-mute-shortcut = Tastenkürzel zum Stummschalten
calls-mute-shortcut-hint = Eine Tastenkombination, die dein Mikrofon im Anruf stumm- und wieder einschaltet, in jeder App.
calls-mute-shortcut-key = Tastenkürzel
calls-mute-shortcut-press = Tasten drücken…
calls-mute-shortcut-taken = Eine andere App nutzt dieses Tastenkürzel schon. Wähle ein anderes.
calls-mute-shortcut-invalid = Dieses Tastenkürzel versteht das System nicht.
calls-mute-shortcut-unavailable = Dieser Desktop erlaubt Apps nicht, im Hintergrund auf Tasten zu lauschen. Das Tastenkürzel ist hier nicht verfügbar.
# Das kleine Anruffenster der Desktop-App (#2077).
calls-small-window = Kleines Anruffenster
calls-small-window-hint = Ein kleines Fenster über allen anderen mit Stummschalten und Auflegen, während du in einem Anruf bist.
calls-small-window-always = Während jedes Anrufs
calls-small-window-when-away = Wenn TeamCraft im Hintergrund ist
calls-small-window-never = Nie
call-mini-back = Zurück zum Anruf
call-mini-reconnecting = Verbindet neu…
call-mini-label = Anrufsteuerung

## A call in the timeline (docs/notifications.md, "Calls in the timeline").
call-tile-call = Anruf
call-tile-huddle = Huddle
call-tile-missed = Verpasster Anruf
call-tile-ongoing = Läuft
call-tile-ended = Beendet
call-tile-join = Beitreten

# Call recording (#216, e2ee.md §8.3)
call-recording-start = Aufnehmen
call-recording-stop = Aufnahme beenden
call-recording-bot-only = Deine Organisation nimmt Anrufe nur mit ihrem Aufnahme-Bot auf.
call-recording-own = Aufnahme { $time }
call-recording-by = Aufnahme durch { $names }
call-recording-own-and-by = Aufnahme durch dich und { $names }
call-recording-detail = Alle im Anruf sehen das, solange der Anruf aufgenommen wird. Eine Aufnahme bleibt auf dem aufnehmenden Gerät, bis sie verschlüsselt in die Unterhaltung des Anrufs gestellt wird.
call-recording-someone = Jemand
call-recording-banner-running = Dieser Anruf wird von { $names } aufgenommen.
call-recording-banner-started = { $names } hat begonnen, diesen Anruf aufzunehmen.
call-recording-banner-choice = Wenn du nicht aufgenommen werden möchtest, verlasse den Anruf.
call-recording-not-allowed = Die Richtlinie deiner Organisation erlaubt diese Aufnahme nicht.
call-recording-continue = Weiter
call-recording-take-title = Anrufaufnahme
call-recording-take-meta = { $time } · { $size }
call-recording-take-meta-video = Video · { $time } · { $size }
call-recording-take-limit = Die Aufnahme hat bei der längsten Dauer gestoppt, die deine Organisation erlaubt.
call-recording-take-hint = Stelle sie in die Unterhaltung, um sie verschlüsselt mit ihr zu teilen. Bis dahin ist sie nur auf diesem Computer.
call-recording-take-memory-limit = Die Aufnahme hat bei der längsten Dauer gestoppt, die dieser Browser halten kann: Er kann Aufnahmen hier nicht auf dem Datenträger speichern und hält sie deshalb im Arbeitsspeicher.
call-recording-take-hint-browser = Stelle sie in die Unterhaltung, um sie verschlüsselt mit ihr zu teilen. Bis dahin ist sie nur in diesem Browser-Tab: Schließen oder Neuladen des Tabs oder Abmelden löscht sie.
call-recording-post = In Unterhaltung stellen
call-recording-posting = Wird gesendet…
call-recording-posted = Aufnahme in die Unterhaltung gestellt
call-recording-delete = Löschen
call-recording-delete-confirm = Diese Aufnahme löschen? Sie kann nicht wiederhergestellt werden.
call-recording-save = Als Datei speichern…
call-recording-saving = Wird gespeichert…
call-recording-save-warning = Die Datei wird unverschlüsselt gespeichert: Wer sie öffnen kann oder den Datenträger oder eine Sicherung davon liest, kann den Anruf anhören. Bewahre sie sicher auf und lösche sie, wenn du sie nicht mehr brauchst.
call-recording-save-confirm = Unverschlüsselt speichern
call-recording-saved = Aufnahme als Datei gespeichert
call-recording-take-unfinished-title = Eine Aufnahme vom { $time } wurde nicht beendet
call-recording-take-left-title = Eine Aufnahme vom { $time } wartet
call-recording-take-unfinished = Die App wurde während der Aufnahme beendet. Die Aufnahme bleibt bis kurz davor erhalten; die letzten Sekunden können fehlen.
tile-recording = nimmt auf
call-recording-left = { $name } (hat den Anruf verlassen, hört eventuell noch zu)
call-recording-unconfirmed = Der Server hat nicht bestätigt, dass die anderen von deiner Aufnahme erfahren. Sie sehen sie eventuell nicht.

# Zustimmung zu einer Aufnahme (#2115)
call-recording-asking-by = { $names } möchte aufnehmen
call-recording-waiting = Zustimmung erbeten: { $answered } von { $total } haben geantwortet
call-recording-waiting-for = Warten auf { $names }
call-recording-start-now = Jetzt starten
call-recording-start-now-hint = Aufnahme ohne diejenigen starten, die noch nicht geantwortet haben. Ihre Stimmen bleiben außen vor, bis sie zustimmen.
call-recording-left-out = Ohne { $names }
call-recording-consent-ask = { $name } möchte diesen Anruf aufnehmen.
call-recording-consent-ask-running = { $name } nimmt diesen Anruf auf.
call-recording-consent-explain = Deine Stimme wird nur aufgenommen, wenn du zustimmst. Du kannst deine Antwort jederzeit ändern.
call-recording-consent-allow = Zustimmen
call-recording-consent-decline = Nicht zustimmen
call-recording-consent-allowed = Deine Stimme ist in der Aufnahme von { $name }.
call-recording-consent-declined = Deine Stimme ist nicht in der Aufnahme von { $name }.
call-recording-consent-withdraw = Mich herausnehmen
call-recording-tile-label = Nicht aufgenommen
tile-not-recorded = nicht aufgenommen

## Ansagen im Anruf (#2281): einmal vom Live-Bereich des Anrufs gesagt
call-announce-joined = { $names } ist dem Anruf beigetreten
call-announce-joined-many = { $count } Personen sind dem Anruf beigetreten
call-announce-left = { $names } hat den Anruf verlassen
call-announce-left-many = { $count } Personen haben den Anruf verlassen
call-announce-waiting = { $names } wartet in der Lobby
call-announce-waiting-many = { $count } Personen warten in der Lobby
call-announce-mic-on = Mikrofon an
call-announce-mic-off = Mikrofon stumm
call-announce-recording-by = { $names } hat die Aufzeichnung gestartet
call-announce-recording-by-many = { $count } Personen haben die Aufzeichnung gestartet
call-announce-recording-own = Du hast die Aufzeichnung gestartet
call-announce-recording-stopped = Aufzeichnung beendet
call-announce-hand-raised = { $count ->
    [one] { $names } hat die Hand gehoben
   *[other] { $names } haben die Hand gehoben
}
call-announce-hand-raised-many = { $count } Personen haben die Hand gehoben
call-announce-reacted = { $count ->
    [one] Reaktion: { $names }
   *[other] Reaktionen: { $names }
}
call-announce-reacted-many = { $count } Reaktionen
# The row of participant tiles; focusable so a keyboard can scroll it (#2287).
call-filmstrip = Teilnehmende

## Live captions (#215): recognized on this device only.
call-captions = Untertitel
call-captions-label = Live-Untertitel
call-captions-only-here = Untertitel · nur auf diesem Gerät
call-captions-language = Sprache der Untertitel
call-captions-language-auto = Sprache erkennen
call-captions-language-en = Englisch
call-captions-language-de = Deutsch
call-captions-language-fr = Französisch
call-captions-language-es = Spanisch
call-captions-language-it = Italienisch
call-captions-language-nl = Niederländisch
call-captions-language-pl = Polnisch
call-captions-language-pt = Portugiesisch
call-captions-someone = Jemand
call-captions-starting = Untertitel starten…
call-captions-listening = Untertitel erscheinen hier, sobald jemand spricht.
call-captions-downloading = Sprachmodell wird geladen… { $percent } %
call-captions-ask-title = Untertitel einschalten?
call-captions-ask-text = Für Untertitel wird einmalig ein Sprachmodell ({ $size }) geladen. Der Ton des Anrufs wird auf diesem Computer in Text umgewandelt: Weder Ton noch Text verlassen ihn, und niemand im Anruf wird benachrichtigt.
call-captions-ask-cancel = Nicht jetzt
call-captions-ask-download = Laden und einschalten
error-call-captions-overloaded = Untertitel ausgeschaltet: Dieser Computer ist zu ausgelastet, um mit dem Gesprochenen Schritt zu halten. Der Anruf läuft weiter.
error-call-caption-model-unavailable = Untertitel konnten nicht starten: Das Sprachmodell konnte nicht geladen werden. Versuche es später noch einmal.
error-call-captions-unsupported = Der Prozessor dieses Computers kann keine Untertitel erzeugen.

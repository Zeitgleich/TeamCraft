# TeamCraft UI – Deutsch
# General words, the app's frame (menus, window, tray, about, updates) and app-wide states.

## Allgemein
skip-to-content = Zum Hauptinhalt springen
cancel = Abbrechen
save = Speichern
close = Schließen

## Kompaktes Layout (Telefone): untere Navigation, zurück, Menüs; Anrufe im Browser
back = Zurück
history-back = Zurück
history-forward = Vor

## Seitenleiste
catching-up = Wird nachgeladen…
catching-up-detail = Nachrichten aus der Zeit, in der du weg warst, werden noch geladen.
first-sync-newest = Lade Nachrichten…
first-sync-older = Lade ältere Nachrichten…
first-sync-count = { $count ->
    [one] { $done } von { $count } Unterhaltung
   *[other] { $done } von { $count } Unterhaltungen
  }
key-catch-up = Schlüssel für ältere Nachrichten werden geholt
key-catch-up-detail = Nachrichten erscheinen, sobald eines deiner anderen Geräte oder ein Mitglied online ist.
key-catch-up-progress = { $count ->
    [one] { $caught_up } von { $count } Unterhaltung vollständig
   *[other] { $caught_up } von { $count } Unterhaltungen vollständig
  }

## Nachrichten
badge-bot = BOT
source-sender = Bot · { $name }
imported-from-synology = Synology Chat
imported-from-other = einem anderen Chat
imported-until = Bis hier aus { $source } importiert
imported-title = Importiert aus { $source }
badge-guest = Gast
badge-organization = Organisation

## Anmeldung
data-failed-title = Deine Daten konnten nicht geladen werden
data-failed-body = Der Server hat geantwortet, aber deine Spaces und Unterhaltungen konnten nicht gelesen werden. Versuche es erneut.
data-retry = Erneut versuchen

## Lists that could not be read
list-failed-title = Diese Liste konnte nicht geladen werden
list-failed-network = Der Server ist nicht erreichbar. Prüfe deine Verbindung und versuche es erneut.
list-failed-server = Der Server kann gerade nicht antworten. Versuche es gleich noch einmal.
list-failed-timed-out = Es kam keine Antwort. Prüfe deine Verbindung und versuche es erneut.
list-failed-other = Beim Lesen ist etwas schiefgegangen. Versuche es erneut.

## Einstellungen: Darstellung, Seitenleiste, Sprache, Datenschutz, Geräte, Anrufe
language-en = English
language-de = Deutsch

## Einrichtung der Schlüssel
# ---- Meetings ----
bundle-rejected = Der Server hat eine Version dieser App angeboten, die nicht mit dem Release-Schlüssel signiert ist. Du nutzt weiter die vorherige Version. Gib keine Geheimnisse ein, bis deine Administration das geprüft hat.
bundle-unsigned = Diese Web-App ist nicht mit einem Release-Schlüssel signiert; nichts prüft, ob der Server den echten Code sendet.
about-title = Über
about-bundle-verified = Web-App Version { $version }, geprüft gegen den Release-Schlüssel { $key }.
about-bundle-unsigned = Web-App: nicht signiert (Entwicklungs-Build). Nichts prüft den Code, den der Server sendet.
about-bundle-unsupported = Web-App: Dieser Browser kann Release-Signaturen nicht prüfen; der Code wird nicht geprüft.
about-bundle-rejected = Web-App: Eine neue Version wurde abgelehnt ({ $reason }); die vorherige geprüfte Version läuft.
about-bundle-desktop = Diese App bezieht ihren Code nicht vom Server.
about-trust-note = Die Web-App vertraut dem, der sie ausliefert: Ein Server, der die App austauscht, kann deine Nachrichten lesen, sobald du sie öffnest. Die Prüfung signierter Releases erkennt geänderte Dateien, nicht aber einen Server, der den Prüfer selbst austauscht. Für den stärksten Schutz nutze die Desktop- oder Mobil-App, die ihren eigenen Code mitbringen.
about-notices = Hinweise zu Drittsoftware

# Message actions
webview-download-saved = { $name } in „Downloads“ gespeichert
webview-download-saved-unnamed = In „Downloads“ gespeichert
webview-download-failed = Der Download wurde nicht abgeschlossen.
badge-pinned = Angeheftet
badge-saved = Gespeichert

# Files and link previews
route-unavailable = Diese Seite ist nicht verfügbar. Vielleicht wurde sie entfernt, oder du hast keinen Zugriff darauf.

# Workspace management
create = Erstellen
confirm = Bestätigen
badge-external = Extern
badge-archived = Archiviert
badge-private = Privat

# Profiles, people and groups (v1 REST UI)
weekday-mon = Mo
weekday-tue = Di
weekday-wed = Mi
weekday-thu = Do
weekday-fri = Fr
weekday-sat = Sa
weekday-sun = So

## Daily-use improvements (docs/ux-backlog.md)
connection-banner-captive-portal = Dieses Netzwerk verlangt zuerst eine Anmeldung (statt des Servers hat eine Anmeldeseite geantwortet). Öffne eine Webseite, um dich anzumelden; Nachrichten warten. Nächster Versuch in { $seconds } s.
connection-banner-untrusted-certificate = Dem Zertifikat des Servers wird nicht vertraut. In einem Netzwerk, das verschlüsselten Verkehr prüft: Nutze ein anderes Netzwerk oder bitte deine IT, das Firmenzertifikat auf diesem Gerät zu installieren. Passiert es überall, ist vielleicht das Zertifikat des Servers fehlerhaft: Sag deiner Administration Bescheid. Nächster Versuch in { $seconds } s.
connection-banner-proof-refused = Der Server lehnt den Nachweis dieses Geräts immer wieder ab. Vielleicht verändert ein Proxy auf dem Weg die Anfragen, oder der Server kennt diese Adresse nicht: Sag deiner Administration Bescheid. Nachrichten warten. Nächster Versuch in { $seconds } s.
connection-note-unreachable = Server gerade nicht erreichbar
connection-note-offline = Du bist offline
connection-hint-connecting = Verbinden…
connection-hint-slow = Langsame Verbindung
connection-banner-retry = Jetzt versuchen
connection-banner-sign-in = Deine Sitzung ist abgelaufen. Nachrichten warten, bis du dich wieder anmeldest.
connection-banner-sign-in-action = Erneut anmelden
connection-banner-device-binding-required = Dieser Server nimmt nur Anmeldungen an, die an dein Gerät gebunden sind, und diese ist es nicht. Melde dich erneut an; hilft das nicht, aktualisiere die App oder sag deiner Administration Bescheid. Nachrichten warten.
connection-banner-device-key-lost = Dieses Gerät hat den Schlüssel verloren, an den deine Anmeldung gebunden ist, zum Beispiel weil seine lokalen Daten gelöscht wurden. Melde dich erneut an; Nachrichten warten.
connection-banner-session-ended = Du wurdest bei der Anmeldung deiner Organisation oder auf einem anderen Gerät abgemeldet. Nachrichten warten, bis du dich wieder anmeldest.
connection-banner-session-timed-out = Deine Sitzung hat das Zeitlimit deiner Organisation erreicht. Nachrichten warten, bis du dich wieder anmeldest.
connection-banner-no-role-left = Dein Konto hat keine TeamCraft-Rolle mehr, deshalb lehnt der Server alles ab. Bitte einen Admin, dir eine zu geben, und melde dich danach erneut an. Nachrichten warten.
storage-quota-exceeded = Dein Browser hat keinen Speicherplatz mehr für TeamCraft. Neue Nachrichten und Schlüssel werden auf diesem Gerät nicht gespeichert und gehen beim Neuladen verloren. Gib Speicherplatz frei und lass diesen Tab offen: TeamCraft speichert sie, sobald es geht.
storage-closed = In einem anderen Tab wurde eine neuere Version von TeamCraft geöffnet. Lade diesen Tab neu, um weiterzuarbeiten; bis dahin werden Änderungen hier nicht gespeichert.
storage-not-saved = TeamCraft kann in diesem Browser keine Daten speichern. Änderungen gehen verloren, wenn du diesen Tab neu lädst.
storage-reload = Neu laden
browser-unsupported = Dieser Browser ist zu alt für TeamCraft oder schränkt ein, was es braucht (zum Beispiel in einem privaten Fenster). Die App kann hier deshalb ins Stocken geraten. Aktualisiere den Browser oder nutze die Desktop-App.
browser-unsupported-dismiss = Verstanden
release-ready = Eine neue Version von TeamCraft ist bereit.
release-too-old = Diese Version von TeamCraft wird vom Server nicht mehr unterstützt (Version { $version } oder neuer wird benötigt).
release-data-too-new = Diese Version von TeamCraft kann Daten einer neueren Version nicht lesen.
release-reload = Jetzt neu laden
release-switch-failed = Die neue Version ist noch nicht gestartet. Versuche es gleich noch einmal.
undo = Rückgängig
undo-shortcut-hint = Rückgängig mit { $shortcut }
tray-show = Fenster anzeigen
tray-quit = Beenden
tray-tooltip-unread = { $name }: { $count } ungelesen
tray-status-available = Verfügbar
tray-status-offline = Als offline anzeigen
tray-pause-notifications = Benachrichtigungen pausieren
tray-resume-notifications = Benachrichtigungen fortsetzen
tray-call-minutes = { $minutes } Min.
tray-call-hours = { $hours } Std. { $minutes } Min.
tray-end-for-everyone = Für alle beenden…
tray-call-accept = Annehmen
tray-check-updates = Nach Updates suchen
menubar-about = Über { $name }
menubar-services = Dienste
menubar-hide = { $name } ausblenden
menubar-hide-others = Andere ausblenden
menubar-show-all = Alle einblenden
menubar-quit = { $name } beenden
menubar-file = Ablage
menubar-close-window = Fenster schließen
menubar-edit = Bearbeiten
menubar-undo = Widerrufen
menubar-redo = Wiederholen
menubar-cut = Ausschneiden
menubar-copy = Kopieren
menubar-paste = Einsetzen
menubar-select-all = Alles auswählen
menubar-view = Darstellung
menubar-fullscreen = Vollbildmodus ein/aus
menubar-window = Fenster
menubar-minimize = Im Dock ablegen
menubar-zoom = Zoomen
menubar-help = Hilfe

## Desktop updates (docs/updates.md)
update-state-idle = TeamCraft ist aktuell.
update-state-unchecked = Noch nicht nach Updates gesucht.
update-state-checking = Suche nach einer neuen Version …
update-state-downloading = TeamCraft { $version } wird geladen …
update-state-downloading-percent = TeamCraft { $version } wird geladen … { $percent } %
update-state-installing = TeamCraft { $version } wird installiert …
update-installing = { $version } wird installiert …
update-downloading = Wird geladen …
update-downloading-percent = Wird geladen … { $percent } %
update-waiting-authorization = Warte auf Bestätigung …
update-waiting-authorization-hint = Bestätige im Passwortdialog des Systems, um TeamCraft { $version } zu installieren.
update-state-failed = Die letzte Suche nach Updates ist fehlgeschlagen: { $message }
update-off-policy = Deine Organisation verwaltet die Updates dieser App.
update-off-machine = Updates sind auf diesem Computer ausgeschaltet.
update-off-preference = TeamCraft sucht nicht nach neuen Versionen.
update-off-not_configured = Dieser Build kann sich nicht selbst aktualisieren. Neue Versionen gibt es auf der Release-Seite.
update-off-unpackaged = Entwicklungs-Build: keine Updates.
update-ready = TeamCraft { $version } ist bereit.
update-ready-banner = TeamCraft { $version } ist bereit – zum Aktualisieren neu starten.
update-ready-installed = TeamCraft { $version } ist installiert – neu starten, um die neue Version zu nutzen.
update-restart-short = Neu starten
update-available = TeamCraft { $version } ist verfügbar.
update-restart = Neu starten und aktualisieren
update-restart-after-call = Nach dem Anruf neu starten
update-download = Herunterladen
update-later = Später
update-whats-new = Was ist neu
update-package-manager = Aktualisiere es mit deiner Paketverwaltung:
update-package-kit = Jetzt aktualisieren
update-flatpak = Aktualisiere es mit Flatpak oder deinem Software-Center:
update-copy-command = Kopieren
update-command-copied = Kopiert
update-download-package = Neues Paket herunterladen
update-download-appimage = Neues AppImage herunterladen
update-add-repository = Paketquelle für automatische Updates einrichten
update-dismiss = Ausblenden
update-too-old = Diese TeamCraft-Version ist für deine Organisation zu alt. Bitte aktualisiere auf { $version } oder neuer.
update-too-old-self = Das Update ist unterwegs; starte neu, sobald TeamCraft es meldet.
update-too-old-elsewhere = Das Update kommt von deiner IT-Abteilung oder aus dem Software-Center.

## Window controls of the desktop app's own title bar
window-controls = Fenster
window-minimize = Minimieren
window-maximize = Maximieren
window-restore = Wiederherstellen
window-close = Schließen

## Failed actions (an error toast) and the panic overlay
error-copy-details = Details kopieren
error-generic = Das hat nicht geklappt. Versuche es erneut; wenn es weiter fehlschlägt, kopiere die Details für deinen Admin.
area-load-failed = Dieser Teil der App konnte nicht geladen werden. Prüfe deine Verbindung und versuche es dann erneut. Klappt es weiterhin nicht, lade die App neu: Vielleicht gibt es eine neue Version.
area-reload = App neu laden
error-network = Der Server ist nicht erreichbar. Prüfe deine Verbindung und versuche es erneut.
error-notification-not-allowed = Benachrichtigungen sind für diese App gesperrt. Erlaube sie in den Einstellungen deines Browsers oder Systems und versuche es erneut.
error-notification-unsupported = Dieser Browser kann keine Benachrichtigungen anzeigen.
error-notification-refused = Das System hat die Benachrichtigung nicht angezeigt. Prüfe die Benachrichtigungseinstellungen, etwa Fokus- oder Nicht-stören-Modi.
error-captive-portal = Dieses Netzwerk verlangt zuerst eine Anmeldung. Öffne eine Webseite, melde dich an und versuche es dann erneut.
error-untrusted-certificate = Dem Zertifikat des Servers wird nicht vertraut. In einem Netzwerk, das verschlüsselten Verkehr prüft: Nutze ein anderes Netzwerk oder bitte deine IT, das Firmenzertifikat auf diesem Gerät zu installieren. Passiert es überall, ist vielleicht das Zertifikat des Servers fehlerhaft: Sag deiner Administration Bescheid.
error-not-space-member = Diese Person ist noch nicht im Space. Lade sie zuerst in den Space ein und füge sie dann dem Channel hinzu.
error-forbidden = Dafür fehlt dir die Berechtigung. Frage einen Admin des Space oder Workspace.
error-signed-out = Deine Anmeldung ist abgelaufen. Melde dich erneut an und versuche es dann noch einmal.
error-account-deactivated = Dein Konto ist deaktiviert. Bitte einen Admin, es wieder zu aktivieren.
error-no-role-left = Dein Konto hat keine TeamCraft-Rolle mehr. Bitte einen Admin, dir eine zu geben, und melde dich danach erneut an.
error-device-binding-required = Dieser Server nimmt nur Anmeldungen an, die an dein Gerät gebunden sind. Melde dich erneut an; hilft das nicht, aktualisiere die App oder sag deiner Administration Bescheid.
error-proof-refused = Der Server hat den Nachweis dieses Geräts abgelehnt. Vielleicht verändert ein Proxy die Anfragen, oder der Server kennt diese Adresse nicht: Sag deiner Administration Bescheid.
error-rate-limited = Zu viele Anfragen auf einmal. Warte einen Moment und versuche es erneut.
error-invite-already-open = Für diese Adresse ist schon eine Einladung offen. Unter Personen, Einladungen kannst du sie erneut senden oder zurückziehen.
error-too-large = Das ist zu groß für den Server. Versuche es mit etwas Kleinerem.
error-attachment-gone = Diese Datei ist nicht mehr verfügbar.
error-server-trouble = Der Server hat gerade ein Problem. Versuche es in ein paar Minuten erneut.
error-conflict = Jemand hat das gleichzeitig geändert. Sieh dir den aktuellen Stand an und versuche es erneut.
error-caldav-not-allowed = Deine Organisation erlaubt Kalender-Apps dafür nicht.
error-email-reminders-off = E-Mail-Erinnerungen sind in diesem Arbeitsbereich ausgeschaltet.
error-email-reminders-no-mail-server = Dieser Server verschickt keine E-Mails, daher gehen keine E-Mail-Erinnerungen raus.
error-email-reminders-no-address = Dein Konto hat keine E-Mail-Adresse für E-Mail-Erinnerungen.
error-email-reminder-limit = Bei dir warten zu viele E-Mail-Erinnerungen. Entferne einige oder nutze App-Mitteilungen.
error-not-found = Das gibt es nicht mehr. Es wurde vielleicht gelöscht oder verschoben.
error-call-not-running = In diesem Meeting läuft kein Anruf mehr.
error-meeting-gone = Dieses Meeting gibt es nicht mehr. Es wurde vielleicht abgesagt oder entfernt.
panic-title = Etwas ist schiefgelaufen
panic-body = Die App ist auf einen Fehler gestoßen und muss neu geladen werden. Was du gerade getippt hast, kann verloren gehen.
panic-reload = Neu laden
panic-details-label = Technische Details für deinen Admin (Version und wo der Fehler auftrat)

## One active tab (#744)
tab-elsewhere-title = TeamCraft ist bereits in einem anderen Tab geöffnet
tab-elsewhere-body = Stattdessen hier verwenden? Der andere Tab wird inaktiv.
tab-moved-title = TeamCraft wurde in einem anderen Tab geöffnet
tab-moved-body = Dieser Tab ist jetzt inaktiv. Verwende TeamCraft hier, um in diesem Tab weiterzumachen.
tab-call-title = Im anderen Tab läuft ein Anruf
tab-call-body = Wenn du TeamCraft hier verwendest, endet der Anruf dort.
tab-timed-out = Der andere Tab hat nicht reagiert. Versuch es noch einmal.
tab-use-here = Hier verwenden
tab-end-call-use-here = Anruf beenden und hier verwenden
tab-cancel = Abbrechen
tab-close = Schließen
tab-close-hint = Du kannst diesen Tab jetzt schließen.

# Errors at a form field (forms.md)
form-error-name = Gib einen Namen ein.
channel-name-error-bidi = Entferne das Zeichen, das die Schreibrichtung ändert.
channel-name-error-control = Entferne den Zeilenumbruch oder das Steuerzeichen.
channel-name-error-invisible = Entferne das unsichtbare Zeichen, zum Beispiel ein Leerzeichen ohne Breite.
channel-name-error-refused = Verwende einen Namen ohne unsichtbare, Steuer- oder richtungsändernde Zeichen.
error-last-channel-admin = Ernenne zuerst in den Kanaleinstellungen jemand anderen zum Kanal-Admin oder lösche den Kanal.
error-cannot-sponsor-guests = Diese Person kann in diesem Space keine Gäste betreuen. Wähle ein aktives Mitglied, das dort Gäste einladen darf.
error-guest-sponsor-changed = Jemand anderes hat die Betreuung dieser Gäste inzwischen geändert. Prüfe die Liste und versuche es erneut.
reminder-error-text = Gib einen Text ein.
reminder-error-text-long = Höchstens 500 Zeichen.
reminder-error-past = Wähle eine Zeit in der Zukunft.
reminder-error-far = Wähle eine Zeit innerhalb des nächsten Jahres.
reminder-error-many = Du hast 100 offene Erinnerungen. Lösche zuerst einige.
reminder-error-message = Die Nachricht ist auf diesem Gerät nicht verfügbar.
error-not-the-shown-key = Der Sicherheitsschlüssel hat sich erneut geändert. Vergleiche den neuen.
error-recovery-key-not-current = Dieser Wiederherstellungsschlüssel passt nicht zum aktuellen Recovery-Kit des Kontos. Nutze ein anderes Gerät oder deine Passphrase.
error-org-recovery-code = Der Code stimmt nicht. Lass ihn dir noch einmal vorlesen. Stimmt er dann immer noch nicht, lehne die Anfrage ab.
error-org-recovery-closed = Diese Anfrage ist nicht mehr offen.
error-org-recovery-no-share = Dieses Gerät hat keinen Schlüsselanteil und kann nicht genehmigen.
error-org-recovery-not-covered = Die Sicherheitsrichtlinie erlaubt für dieses Konto keine Wiederherstellung.
error-org-recovery-too-few-admins = Zu wenige Admins haben ein Gerät, das einen Schlüsselanteil aufnehmen kann.
roster-recovery-renewal = Der Wiederherstellungsschlüssel der Organisation wurde benutzt und muss erneuert werden.
roster-recovery-request = { $name } wartet auf die Kontowiederherstellung.
roster-recovery-open = Sicherheitsrichtlinie öffnen
error-must-update = { $name } muss TeamCraft erst aktualisieren, dann kannst du die Person zu diesem Kanal hinzufügen.
error-not-set-up = { $name } muss sich zuerst bei TeamCraft anmelden.
error-calendar-limit = Das Limit des Servers ist erreicht.
error-role-change-not-confirmed = Die Rolle wurde geändert, aber dieses Gerät konnte sie für die Mitglieder des Kanals nicht bestätigen, ihre Apps zählen sie also noch nicht. Ein Workspace-Admin, der in diesem Kanal ist, kann das.
error-handover-not-confirmed = Das Konto ist gelöscht. Der neue Kanal-Admin in { $channels } konnte für die Mitglieder nicht bestätigt werden, daher zählen ihre Apps die Rolle noch nicht. Ein Workspace-Admin, der im Kanal ist, kann sie bestätigen.
error-channel-roles-disputed = Nicht zugestimmt: Die Apps der Mitglieder zeigen für diesen Kanal unterschiedliche Rollen, und signierte Einträge belegen das. Ein Workspace-Admin kann die Rollen hier prüfen; bis dahin kannst du nur ablehnen.
error-last-member = Sonst ist niemand in diesem Kanal, daher wird er beim Verlassen gelöscht. Wähle zum Bestätigen „Verlassen“ in seinem Menü.
error-import-in-progress = In diesen Kanal läuft gerade ein Import. Lösche ihn, sobald der Import fertig ist.
error-legal-hold = Für dieses Gespräch gilt eine Aufbewahrungsanordnung (Legal Hold). Es kann erst gelöscht werden, wenn ein Inhaber sie aufhebt.
error-space-has-hidden-channels = Dieser Space enthält private Kanäle, in denen du nicht bist. Bitte einen Workspace-Admin, ihn zu löschen.
error-channel-needs-admin = Dieser Kanal hat keinen Admin. Ein Workspace-Admin muss einen bestimmen, bevor er wiederhergestellt werden kann.
error-not-a-channel = Das geht nur bei Kanälen, nicht bei Direktnachrichten.
deletions-suspect = Der Server meldet { $count } deiner Unterhaltungen auf einmal als gelöscht. Die von einem Administrator signierten sind von diesem Gerät entfernt, die übrigen sind ausgeblendet, ihre Nachrichten bleiben vorerst hier. Informiere deine Administration.

app-link-title = Diesen Link öffnen?
app-link-foreign-add = Du hast diesen Server nicht eingegeben: Ein Link hat dich hierher gebracht, und diese App hat noch kein Konto. Mit der Anmeldung bekommt dieser Server Zugriff auf dein Konto. Melde dich also nur an, wenn du ihm vertraust. Sonst öffne den Link im Browser.
app-link-foreign-other = Dieser Link führt zu einem anderen Server, nicht zu dem, an dem diese App angemeldet ist. Die App hat immer nur ein Konto und kann den Link daher nur im Browser öffnen.
app-link-web-only = Dieser Link funktioniert nur im Browser.
app-link-sign-in = Dort anmelden
app-link-open-browser = Im Browser öffnen
open-in-app = In der App öffnen
open-in-app-text = Öffne TeamCraft in der App für eine bessere Integration
tray-custom-status = Eigenen Status festlegen…
tray-new-message = Neue Nachricht…

guest-notice-self = Dein Gastzugang zu { $space } endet am { $date }. Bitte die Person, die dich eingeladen hat, ihn zu verlängern.
guest-notice-others = { $count ->
    [one] Der Zugang eines Gastes endet bald.
   *[other] Der Zugang von { $count } Gästen endet bald.
}
guest-notice-show = Anzeigen
guest-notice-hide = Ausblenden
guest-notice-row = { $name } in { $space }, bis { $date }
guest-notice-extend = { $count ->
    [one] { $count } Tag mehr
   *[other] { $count } Tage mehr
}
guest-notice-extend-until = Bis { $date }
guest-notice-new-sponsor = Du betreust jetzt in { $space }: { $what }.
guest-sponsor-guests = { $count ->
    [one] { $count } Gast
   *[other] { $count } Gäste
}
guest-sponsor-invitations = { $count ->
    [one] { $count } offene Gasteinladung
   *[other] { $count } offene Gasteinladungen
}
guest-sponsor-both = { $guests } und { $invitations }

# Words of the administration side that the rest of the app shows too (a banner, an error toast, a
# disabled entry): not in admin.ftl, whose file only the console loads (#1462).
admin-soon = Noch nicht verfügbar
admin-error-cannot-delete-self = Du kannst dein eigenes Konto nicht löschen.
admin-error-last-admin = Der Workspace braucht erst einen weiteren aktiven Admin, bevor dieses Konto gelöscht werden kann.
admin-error-last-owner = Diese Änderung ließe den Workspace ohne Eigentümer zurück, und niemand könnte ihn mehr verwalten. Füge zuerst den neuen Eigentümer hinzu und entferne dann den bisherigen.
admin-integrations-copy = Kopieren
announcement-dismiss = Ankündigung schließen
roster-signing-contradictory = Was der Identity Provider oder der Server über { $names } sagt, passt nicht zu dem, was die Eigentümer signiert haben. Sieh es dir unter Sicherheit an.
roster-signing-provider-changed = Die Anmeldung dieser App kommt von einem anderen Identity Provider als dem, dem der Workspace vertraut, daher ändern sich Rollen nicht von selbst. Prüfe das unter Sicherheit.
roster-signing-account-mismatch = Die Eigentümer haben für dich ein anderes Konto beim Identity Provider signiert als das, mit dem du dich anmeldest, daher können die Apps deiner Kollegen deinen Schlüssel nicht bestätigen. Bitte einen Eigentümer, das zu korrigieren.
roster-standing-expired-ask = Seit 30 Tagen hat kein Eigentümer die Admin-Liste signiert, daher ruhen die Admin-Rechte in allen Apps. Ein Eigentümer ({ $owners }) muss nur TeamCraft auf einem Gerät mit seinen Schlüsseln öffnen.
roster-standing-expired-ask-unnamed = Seit 30 Tagen hat kein Eigentümer die Admin-Liste signiert, daher ruhen die Admin-Rechte in allen Apps. Ein Eigentümer muss nur TeamCraft auf einem Gerät mit seinen Schlüsseln öffnen.
roster-standing-open = Eigentümer öffnen
roster-standing-waiting = Deine Admin-Rolle gilt noch nicht. Sie gilt, sobald die App eines Eigentümers geöffnet war; du musst nichts tun.
channel-roles-alarm-banner = Dieses Gerät und das eines anderen Mitglieds sehen unterschiedliche Rollen in { $channel }: Der Server zeigt den Leuten vielleicht verschiedene Listen. Sieh dir die Mitglieder des Kanals an.
channel-roles-alarm-banner-unnamed = Dieses Gerät und das eines anderen Mitglieds sehen in einem Kanal unterschiedliche Rollen: Der Server zeigt den Leuten vielleicht verschiedene Listen.

## Resetting a person's encryption (docs/e2ee.md §6.7)
reset-own-code = Deine Verschlüsselung wurde zurückgesetzt. Um zurück in deine Chats zu kommen, ruf einen Administrator an und lies diesen Code vor: { $code }
error-reset-not-allowed = Du kannst die Verschlüsselung dieser Person nicht zurücksetzen. Admins und Eigentümer kann nur ein Eigentümer zurücksetzen, und niemand sich selbst.
error-reset-nothing = Diese Person hat keine Verschlüsselung, die sich zurücksetzen lässt. Sie richtet sie bei der nächsten Anmeldung ein.
error-reset-key-not-trusted = Der Schlüssel dieser Person hat sich geändert, und deine App vertraut dem neuen noch nicht. Öffne die Direktnachricht mit ihr und vergleiche zuerst den Schlüssel.
error-reset-not-open = Das Zurücksetzen ist schon weiter oder wurde abgebrochen. Sieh dir die Seite der Person noch einmal an.
error-reset-code = Der Code stimmt nicht. Lass ihn dir noch einmal vorlesen. Stimmt er dann immer noch nicht, bestätige den Schlüssel nicht.
error-reset-running = Deine IT-Abteilung setzt dein Konto gerade zurück. Versuch es in ein paar Minuten noch einmal.
error-reset-sign-in = Dein Konto wurde zurückgesetzt. Melde dich ab und wieder an, um die App einzurichten.

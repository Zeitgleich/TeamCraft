# TeamCraft UI – Deutsch
# Spaces and channels: settings, members, joining, browsing, integrations and their log.

## Kompaktes Layout (Telefone): untere Navigation, zurück, Menüs; Anrufe im Browser
conversation-more = Mehr
conversation-bell = Benachrichtigungen für diese Unterhaltung
conversation-search = In Unterhaltung suchen ({ $shortcut })
conversation-mute = Unterhaltung stummschalten
conversation-unmute = Stummschaltung aufheben

## Kanal
channel-region-label = Kanal { $name }
channel-empty = Sag Hallo und bring die Unterhaltung in Gang.
channel-empty-title = Noch keine Nachrichten
channel-tabs = Ansichten der Unterhaltung
channel-tab-messages = Nachrichten
channel-tab-files = Dateien & Links
channel-tab-notes = Notizen

## Gemeinsame Notizen eines Kanals (Tab „Notizen“)
canvas-page-label = Gemeinsame Notizen
canvas-mention-picker = Personen zum Erwähnen
canvas-toolbar = Formatierung
canvas-kind-paragraph = Text
canvas-kind-bullet = Aufzählung
canvas-kind-numbered = Nummerierte Liste
canvas-kind-check = Checkliste
canvas-undo = Rückgängig
canvas-redo = Wiederholen
canvas-link-remove = Link entfernen
canvas-check-label = Erledigt
canvas-placeholder = Notizen für diese Unterhaltung. Beginne eine Zeile mit # für eine Überschrift, - für eine Liste, [] für eine Checkliste oder > für ein Zitat.
canvas-encrypted = Alle in dieser Unterhaltung sehen und bearbeiten diese Notizen; sie sind Ende-zu-Ende-verschlüsselt wie ihre Nachrichten.
canvas-read-only = Du kannst sie lesen; ändern können sie nur Mitglieder, die hier schreiben dürfen.
canvas-loading-history = Frühere Änderungen werden geladen …
canvas-history-failed = Einige frühere Änderungen konnten noch nicht geladen werden.
canvas-empty-title = Noch keine Notizen
canvas-empty = Alle, die hier schreiben dürfen, können Notizen für die ganze Unterhaltung anlegen.
canvas-history = Versionsverlauf
canvas-history-close = Zurück zu den Notizen
canvas-history-note = Die Versionen, die dieses Gerät erhalten hat, und wer sie wann erstellt hat. Eine wiederhergestellte Version wird wieder zu den aktuellen Notizen, als neue Änderung für alle.
canvas-history-empty = Dieses Gerät hat noch keine Versionen dieser Notizen.
canvas-history-current = Aktuell
canvas-history-preview = Die Notizen in dieser Version
canvas-history-restore = Diese Version wiederherstellen
canvas-history-someone = Jemand
canvas-kind-file = Datei
canvas-insert-file = Datei aus dieser Unterhaltung einfügen
canvas-move-up = Block nach oben verschieben
canvas-move-down = Block nach unten verschieben
canvas-move-handle = Block verschieben
canvas-move-handle-hint = Ziehen, um den Block zu verschieben, oder die Pfeiltasten nach oben und unten verwenden
canvas-moved = An Position { $position } von { $count } verschoben
canvas-file-missing = Nicht auf diesem Gerät: Die Nachricht mit dieser Datei fehlt oder wurde gelöscht.
canvas-file-picker-note = Die Datei bleibt in der Unterhaltung, Ende-zu-Ende-verschlüsselt wie bisher; die Notizen zeigen sie von dort.
canvas-file-picker-loading = Dateien der Unterhaltung werden geladen …
canvas-file-picker-empty = Hier gibt es noch keine Dateien. Sende eine in der Unterhaltung und füge sie dann hier ein.
canvas-file-picker-more = Mehr anzeigen
canvas-pages = Seiten
canvas-page-first = Notizen
canvas-page-untitled = Ohne Titel
canvas-page-new = Neue Seite
canvas-pages-full = Notizen haben höchstens { $count } Seiten. Lösche eine, um eine neue anzulegen.
canvas-page-rename = Seite umbenennen
canvas-page-delete = Seite löschen
canvas-page-name = Name
canvas-page-name-empty = Gib der Seite einen Namen.
canvas-page-create = Erstellen
canvas-page-delete-title = „{ $title }“ löschen?
canvas-page-delete-body = Die Seite wird für alle in der Unterhaltung gelöscht, mit ihrem Versionsverlauf.
canvas-page-delete-confirm = Seite löschen
canvas-page-needs-update = Um diese Seite zu bearbeiten, braucht dieses Gerät eine neuere Version von TeamCraft.
canvas-open-by = { $count ->
    [one] { $names } hat diese Seite offen
   *[other] { $names } haben diese Seite offen
  }
canvas-editing = { $count ->
    [one] { $names } bearbeitet gerade
   *[other] { $names } bearbeiten gerade
  }
members-button-label = { $count ->
    [one] Mitglieder anzeigen, { $count } Mitglied
   *[other] Mitglieder anzeigen, { $count } Mitglieder
  }
members-title = Mitglieder
members-loading = Mitglieder werden geladen
members-empty-title = Noch keine Mitglieder
members-empty = Personen, die dieser Unterhaltung hinzugefügt werden, erscheinen hier.
members-panel-label = Kanalmitglieder
members-count = { $count ->
    [one] { $count } Mitglied
   *[other] { $count } Mitglieder
  }
bookmarks-label = Lesezeichen des Kanals
bookmarks-add = Lesezeichen hinzufügen
bookmarks-add-soon = Lesezeichen können noch nicht bearbeitet werden

## Nachrichten
system-joined = { $name } ist dem Kanal beigetreten.
system-left = { $name } hat den Kanal verlassen.
system-topic-changed = { $name } hat das Thema auf „{ $topic }“ geändert.
system-renamed = { $name } hat den Kanal in { $channel } umbenannt.
log-level-debug = DEBUG
log-level-info = INFO
log-level-warn = WARN
log-level-error = ERROR
log-copy-line = Zeile kopieren

## Administration
retention-days = Tage
retention-messages = Nachrichten
retention-pinned = Angeheftete Nachrichten behalten
retention-actions = Aktionen

## Geräte-Freigabe, Verknüpfung und Schlüsseländerungen
leave-pending = Du verlässt diese Unterhaltung. Das ist abgeschlossen, sobald das Gerät eines Mitglieds dich aus der verschlüsselten Gruppe entfernt hat.
leave-failed = Das Verlassen dieser Unterhaltung ist fehlgeschlagen: Der Server hat es abgelehnt.
removal-pending = { $name } wird aus dieser Unterhaltung entfernt.
removal-failed = { $name } konnte nicht entfernt werden: Der Server hat es abgelehnt.
removal-retry = Erneut versuchen
removal-unconfirmed = Deine Entfernung von { $name } aus #{ $channel } ist nicht bestätigt: Der Server listet die Person wieder, oder jemand hat sie eventuell wieder hinzugefügt.
removal-unconfirmed-remove = Erneut entfernen
removal-unconfirmed-keep = Behalten

## Einrichtung der Schlüssel
# ---- Meetings ----
external-badge = Externe Personen
external-badge-detail = In dieser Unterhaltung sind Personen von außerhalb deiner Organisation.

# Workspace management
space-new-title = Neuer Space
space-name = Name
space-description = Beschreibung
space-color = Farbe
space-color-reset = Standardfarbe
space-image = Bild
space-image-hint = Wird in der Space-Leiste statt der Initialen angezeigt. PNG, JPEG oder WebP; den quadratischen Ausschnitt wählst du nach der Auswahl.
space-image-upload = Bild hochladen
space-image-change = Bild ändern
space-image-remove = Bild entfernen
space-image-uploading = Bild wird gespeichert …
space-image-size = Das Bild ist zu groß.
space-image-unreadable = Das Bild konnte nicht gelesen werden.
space-image-forbidden = Du darfst das Bild nicht ändern.
space-image-failed = Das Bild konnte nicht gespeichert werden. Bitte versuche es noch einmal.
space-image-offline = Keine Verbindung zum Server. Versuche es noch einmal, sobald du online bist.
space-image-demo = Die Demo speichert keine Bilder; mit einem Server wäre dieses jetzt gespeichert.
channel-image = Bild
channel-image-hint = Wird in den Einstellungen dieses Kanals angezeigt. PNG, JPEG oder WebP; den quadratischen Ausschnitt wählst du nach der Auswahl.
space-open = Alle im Workspace können beitreten
space-settings-title = Space-Einstellungen
space-categories = Kategorien
space-category-new = Neue Kategorie
space-category-rename = Kategoriename
space-category-delete = Kategorie löschen
space-archive-action = Diesen Space archivieren
space-settings-read-only = Nur Space-Admins können das ändern.
space-join-policy = Wer beitreten kann
space-join-open = Offen
space-join-open-hint = Alle in der Organisation können den Space finden und beitreten.
space-join-invite-only = Nur auf Einladung
space-join-invite-only-hint = Nur hinzugefügte oder eingeladene Personen sehen den Space.
space-members-filter = Mitglied suchen
space-members-read-only = Space-Admins fügen Mitglieder hinzu, entfernen sie und ändern Rollen.
space-members-loading = Mitglieder werden geladen…
space-members-hidden = Nur Mitglieder des Space sehen, wer darin ist.
space-invites-pending = Offene Einladungen
space-removals-pending = Entfernung ausstehend
space-removals-pending-hint = Aus dem Bereich entfernt, aber noch in der Verschlüsselung seiner Teamkalender, bis die App einer Arbeitsbereichsinhaberin, eines -inhabers oder einer Administration sie herausnimmt.
space-invite-revoke = Zurückziehen
space-invite-resend = Erneut senden
space-invite-mail-unsent = Die Einladung wurde angelegt, aber die E-Mail konnte nicht gesendet werden. Sende sie später erneut.
space-role = Rolle
space-role-member = Mitglied
space-role-admin = Space-Admin
space-role-guest = Gast
space-member-remove-confirm = { $name } aus dem Space entfernen? Die Person verlässt auch seine Kanäle und kann dort keine neuen Nachrichten mehr lesen.
space-member-integration = Integration
space-member-integration-hint = Das Bot-Konto einer Integration. Hinzufügen und entfernen in den Kanaleinstellungen unter Integrationen.
space-categories-hint = Kategorien gruppieren die Kanäle in der Seitenleiste für alle im Space.
space-channels = Kanäle
space-archive-hint = Beim Archivieren eines Space werden seine offenen Kanäle mitarchiviert: Sie werden schreibgeschützt und verschwinden aus der Seitenleiste. Mitglieder, Verlauf und Verschlüsselung bleiben unverändert. Beim Wiederherstellen kommen genau die Kanäle zurück, die das Archivieren mitgenommen hat; vorher archivierte Kanäle bleiben archiviert.
space-archive-confirm = Diesen Space für alle archivieren?
channel-new-title = Neuer Kanal
channel-name = Name
channel-topic = Thema
channel-private = Privat (nur auf Einladung)
channel-category = Kategorie
channel-uncategorized = Keine Kategorie
channel-history = Was neue Mitglieder lesen können
history-default = Standard des Workspace
history-from-join = Nur Nachrichten ab dem Beitritt
history-full = Den gesamten Verlauf
channel-settings-title = Kanaleinstellungen
channel-missing = Dieser Kanal ist nicht verfügbar.
channel-move-category = In Kategorie verschieben
channel-privacy = Datenschutz
channel-privacy-hint-public = Alle im Space können diesen Kanal finden und beitreten.
channel-privacy-hint-private = Nur eingeladene Personen sehen diesen Kanal.
channel-make-private = Privat machen
channel-make-public = Öffentlich machen
channel-make-private-confirm = Diesen Kanal privat machen? Personen, die nicht Mitglied sind, verlieren den Zugriff.
channel-make-public-confirm = Diesen Kanal öffentlich machen? Alle im Space können beitreten und neue Nachrichten lesen.
channel-archive = Archivieren
channel-archive-action = Diesen Kanal archivieren
channel-roles-hint = Admins verwalten Mitglieder, Rollen und Einstellungen. Moderatoren entfernen Mitglieder und löschen Nachrichten.
channel-roles-read-only = Nur Kanal-Admins ändern Rollen.
channel-roles-review-title = Rollen dieses Kanals prüfen
channel-roles-review-hint = Dieses Gerät oder das eines Mitglieds kann nicht für jede Rolle hier einstehen, oder die Mitgliederliste zeigt eine, die niemand bestätigt hat. Du kannst sie prüfen, wenn du möchtest: Was du bestätigst, gilt auf den Geräten aller Mitglieder. Der Chat ist davon nicht betroffen.
channel-roles-review-hint-quiet = Du kannst die Rollen dieses Kanals prüfen, wenn du möchtest: Was du bestätigst, gilt auf den Geräten aller Mitglieder.
channel-roles-review-asked = Angefragt von: { $names }. Ihre App sagt, dass sie für diese Rollen nicht einstehen kann.
channel-roles-review-action = Rollen prüfen
channel-roles-review-confirm = Genau diese Rollen bestätigen
channel-roles-review-new = Neu
channel-roles-review-new-hint = Neu: Nur der Server sagt, dass diese Person diese Rolle hat. Stelle sicher, dass es stimmt und dass der Name die Person ist, die du meinst.
channel-roles-review-knows-none = Dieses Gerät kennt keine signierten Rollen für diesen Kanal. Wer anderswo eine hat und nicht auf dieser Liste steht, verliert sie und kann hier nicht genannt werden.
channel-roles-review-key-changed = Schlüssel geändert
channel-roles-review-key-changed-hint = Schlüssel geändert: Dieses Gerät hat für diese Person einen anderen Sicherheitsschlüssel gesehen, als die signierten Rollen nennen. Das ist normal, wenn sie ihr Konto neu eingerichtet hat. Falls nicht, frage sie, bevor du bestätigst.
channel-roles-review-key-uncheckable = Nicht prüfbar
channel-roles-review-uncheckable-refused = Dieses Gerät kann nicht prüfen, ob der Sicherheitsschlüssel einer hier markierten Person wirklich ihrer ist: Das sagt nur der Server. Ein Workspace-Admin, der in diesem Kanal ist, kann diese Rollen bestätigen, sobald die Person in seiner Verschlüsselungsgruppe ist.
channel-roles-alarm = Dieses Gerät und das eines anderen Mitglieds sehen unterschiedliche Rollen für diesen Kanal: Der Server zeigt den Leuten vielleicht verschiedene Listen. Der Chat ist davon nicht betroffen, und das Löschen dieses Kanals dauert auf diesem Gerät bis zum Ablauf der Aufbewahrungsfrist. Sag einem Workspace-Admin Bescheid, der die Rollen hier prüfen kann.
channel-roles-review-dropped = Mit der Bestätigung verlieren ihre Rolle oder werden herabgestuft: { $names }. Das sagt nur die Liste des Servers, prüfe also, ob es stimmt.
channel-roles-review-unknown = Unbekannte Person
channel-roles-review-unknown-refused = Die Mitgliederliste sagt nicht, wer jemand hier ist, darum lassen sich diese Rollen nicht bestätigen. Versuche es noch einmal, sobald die Liste geladen ist.
channel-roles-review-changed = Die Rollen des Kanals haben sich geändert, während du sie angesehen hast, und nichts wurde bestätigt. Prüfe sie noch einmal.
channel-roles-review-no-admin = Ein Kanal braucht einen Admin. Gib zuerst jemandem die Admin-Rolle.
channel-settings-read-only = Nur Kanal-Admins können das ändern.
channel-role = Rolle
channel-role-admin = Kanal-Admin
channel-role-moderator = Moderator
channel-role-member = Mitglied
channel-role-appointed-by = Ernannt von
channel-role-appointer-owner = (Workspace-Eigentümer)
channel-role-appointer-workspace-admin = (Workspace-Admin)
channel-role-appointer-channel-admin = (Kanal-Admin)
channel-role-appointed-by-owner-unnamed = Ernannt von einem Workspace-Eigentümer
channel-role-appointed-by-workspace-admin-unnamed = Ernannt von einem Workspace-Admin
channel-role-appointed-by-channel-admin-unnamed = Ernannt von einem Kanal-Admin
role-change-confirm = Rolle von { $name } auf „{ $role }“ ändern?
channel-archive-hint = Archivierte Kanäle sind schreibgeschützt. Admins können sie wiederherstellen.
channel-archive-confirm = Diesen Kanal für alle archivieren?
channel-restore-action = Diesen Kanal wiederherstellen
channel-restore-hint = Dieser Kanal ist archiviert und schreibgeschützt. Nach dem Wiederherstellen können seine Mitglieder wieder schreiben.
channel-restore-confirm = Diesen Kanal für alle wiederherstellen?
channel-delete = Löschen
channel-delete-action = Diesen Kanal löschen
channel-delete-hint = Löscht den Kanal für alle, mit seinen Nachrichten und Dateien, auch auf ihren Geräten.
channel-delete-confirm = Diesen Kanal für alle löschen? Alle Mitglieder verlieren diesen Kanal mit seinen Nachrichten und Dateien. Das lässt sich nicht rückgängig machen.
channel-delete-name-stale = Der angezeigte Name ist nicht der, den die Apps der Mitglieder für diesen Kanal kennen. Ihre Geräte behalten die Nachrichten deshalb noch 30 Tage, bevor sie sie entfernen.
channel-delete-named-by-founder = { $name } hat diesen Kanal beim Erstellen benannt.
channel-delete-renamed-by-workspace = Zuletzt umbenannt von { $name } als Workspace-Admin.
channel-delete-renamed-by-channel-admin = Zuletzt umbenannt von { $name } als Kanal-Admin.
channel-delete-renamed-by-member = Zuletzt umbenannt von { $name } als Mitglied. Die Geräte der Mitglieder behalten die Nachrichten deshalb noch 30 Tage, bevor sie sie entfernen.
channel-delete-renamed-by = Zuletzt umbenannt von { $name }.
channel-name-stale = Name nicht bestätigt
channel-name-stale-hint = Die Apps der Mitglieder kennen für diesen Kanal einen anderen Namen: Dieser wurde nur auf dem Server geändert oder von einer App, die ihn nicht bestätigen konnte.
channel-anchor-forked-founding = Deine Geräte haben zwei verschiedene Gründungen dieses Kanals gesehen: Womöglich hat jemand eine Kopie seiner verschlüsselten Gruppe angelegt. Bis das geklärt ist, bestätigt sie auf deinen Geräten weder, wer den Kanal gegründet hat, noch wie er heißt.
channel-anchor-forked-properties = Deine Geräte haben für denselben Stand zwei verschiedene Namen oder Spaces dieses Kanals gesehen: Womöglich hat jemand eine Kopie seiner verschlüsselten Gruppe angelegt. Eine spätere Umbenennung oder Verschiebung klärt das; bis dahin bestätigt sie auf deinen Geräten weder Namen noch Space.
channel-anchor-forked = Deine Geräte sind sich über die verschlüsselte Gruppe dieses Kanals uneinig, eine neuere App kann mehr dazu sagen. Bis dahin bestätigt sie auf deinen Geräten weder, wer den Kanal gegründet hat, noch wie er heißt.
space-delete-action = Diesen Space löschen
space-delete-hint = Löscht den Space und alle Kanäle darin für alle, mit Nachrichten und Dateien, auch auf ihren Geräten.
space-delete-confirm = Diesen Space für alle löschen? Kanäle, die mit verschwinden: { $count }, mit ihren Nachrichten und Dateien für alle ihre Mitglieder. Das lässt sich nicht rückgängig machen.
space-delete-listing = Kanäle werden aufgelistet …
space-delete-channels = Kanäle, die mit dem Space verschwinden
space-delete-named-by-founder = Beim Anlegen benannt von { $name }
space-delete-renamed-by-admin = Zuletzt umbenannt von { $name }, einer Admin-Person
space-delete-renamed-by-member = Zuletzt umbenannt von { $name }, einem Mitglied
space-delete-member-name-kept = Ein Mitglied hat diesen Namen gewählt, deshalb behalten die Geräte der Mitglieder den Verlauf noch eine Weile, bevor er verschwindet.
space-delete-unconfirmed-may-be-kept = Die Geräte der Mitglieder behalten den Verlauf dieses Kanals möglicherweise noch eine Weile: Dieses Gerät kann seinen Namen und Space nicht bestätigen.
channel-add-people = Personen hinzufügen
channel-pick-person = Person auswählen
channel-share-history = Bisherigen Verlauf mit ihnen teilen
channel-share-history-on = Sie können alles lesen, was bisher gepostet wurde.
channel-share-history-off = Sie sehen nur Nachrichten ab dem Beitritt.
channel-add = Hinzufügen
channel-add-chosen = Hinzuzufügende Personen
channel-already-member = Schon im Kanal
channel-add-joins-space = Wer noch nicht im Space ist, tritt ihm zuerst als Mitglied bei.
channel-add-space-only = Nur Personen im Space können hinzugefügt werden. Space-Admins holen andere dazu:
browse-title = Kanäle durchsuchen
browse-filter = Kanal suchen
browse-archived = Archivierte Kanäle anzeigen
browse-empty = Keine Kanäle gefunden.
browse-open = Öffnen
browse-join = Beitreten
browse-join-admin = Als Admin beitreten
browse-join-admin-hint = Ein privater Kanal: du trittst als Workspace-Admin bei, und seine Mitglieder sehen, dass du beigetreten bist.
browse-join-ask = Beitritt anfragen
browse-join-ask-hint = Ein privater Kanal: Seine Eigentümer entscheiden, ob du als Workspace-Admin beitrittst, und seine Mitglieder sehen, wenn du es tust.
browse-join-requested = Angefragt
browse-join-requested-hint = Die Eigentümer des Kanals entscheiden. Die Anfrage läuft ab, wenn niemand entscheidet.
browse-join-withdraw = Zurückziehen
browse-leave = Verlassen
invite-title = Personen einladen
invite-role = Einladen als
invite-role-member = Mitglied: sieht die öffentlichen Kanäle des Space
invite-role-guest = Gast: Zugriff nur auf hinzugefügte Kanäle
invite-guests-only = Du kannst Gäste in diesen Space einladen. Mitglieder fügen Space-Admins hinzu.
invite-link-only = Nur Space-Admins können Personen zu diesem Space hinzufügen. Teile den Link unten: Alle in deiner Organisation können diesem offenen Space damit beitreten.
invite-from-directory = Personen in deiner Organisation
invite-chosen = Einzuladende Personen
invite-nobody-found = Niemand gefunden. Wer sich noch nie angemeldet hat, kann per E-Mail eingeladen werden.
invite-by-email = Per E-Mail einladen
invite-email-placeholder = name@example.com, …
invite-email-hint = Für Personen ohne Konto. Sie erhalten eine E-Mail und treten dem Space bei der ersten Anmeldung bei.
invite-email-invalid = Bitte prüfe diese Adressen: { $addresses }
invite-email-too-many = Höchstens { $max } Adressen auf einmal.
invite-email-refused = Der Server hat diese Adressen abgelehnt. Prüfe sie und sende noch einmal.
invite-email-already-open = Für eine dieser Adressen ist in diesem Space schon eine Einladung offen. Unter Personen, Einladungen kannst du sie erneut senden oder zurückziehen.
invite-message = Persönliche Nachricht (optional)
invite-message-hint = Wird den Einladungs-E-Mails hinzugefügt.
invite-done = { $count ->
    [one] { $count } Person eingeladen.
   *[other] { $count } Personen eingeladen.
  }
invite-mail-unsent = { $count ->
    [one] Die Einladung wurde angelegt, aber ihre E-Mail konnte nicht gesendet werden. Sende sie in der Mitgliederliste des Space erneut.
   *[other] { $count } Einladungen wurden angelegt, aber ihre E-Mails konnten nicht gesendet werden. Sende sie in der Mitgliederliste des Space erneut.
  }
invite-link = Space-Link
invite-link-copy = Link kopieren
invite-link-copied = Kopiert
invite-link-hint = Alle in deiner Organisation, die diesen Link öffnen, können diesem offenen Space beitreten.
space-missing = Dieser Space ist nicht verfügbar.
invite-send = Einladung senden

# Workspace system messages
ws-member-added = { $by } hat { $name } hinzugefügt
ws-member-added-history = { $by } hat { $name } hinzugefügt und den bisherigen Verlauf geteilt
ws-member-removed = { $by } hat { $name } entfernt
ws-archived = { $by } hat diesen Kanal archiviert
ws-unarchived = { $by } hat diesen Kanal wiederhergestellt
ws-made-private = { $by } hat diesen Kanal privat gemacht
ws-made-public = { $by } hat diesen Kanal öffentlich gemacht

# Der Server meldet die Änderung; keine Ankündigung eines Mitglieds nennt, wer sie gemacht hat (Issue #818).
ws-archived-unattributed = Dieser Kanal wurde archiviert
ws-unarchived-unattributed = Dieser Kanal wurde wiederhergestellt
ws-made-private-unattributed = Dieser Kanal wurde privat gemacht
ws-made-public-unattributed = Dieser Kanal wurde öffentlich gemacht
ws-pinned = { $by } hat eine Nachricht angeheftet
ws-admin-joined = { $name } ist diesem Kanal als Workspace-Admin beigetreten
ws-admin-joined-approved = { $name } ist diesem Kanal als Workspace-Admin beigetreten, zugelassen von { $by }
ws-admin-joined-added = { $name } ist diesem Kanal als Workspace-Admin beigetreten, hinzugefügt von { $by }
# A device added back into a strict channel tells who is new or gone since its last tree
# (e2ee.md §4.6.2, "Falling out in a strict channel").
ws-joined-while-away = { $name } ist hinzugekommen, während dieses Gerät nicht im Kanal war
ws-gone-while-away = { $name } war nicht mehr im Kanal, als dieses Gerät zurückkam
log-toolbar-label = Optionen der Protokollansicht
log-mode-log = Protokoll
log-mode-chat = Chat
log-filter-level = Mindeststufe
log-filter-text = Protokolltext filtern
log-follow = Mitlaufen
log-filter-none = Keine Protokolleinträge passen zum Filter.
log-filter-truncated = Die neuesten { $count } passenden Einträge werden angezeigt.

# Bookmarks
bookmarks-edit = Lesezeichen bearbeiten
bookmarks-edit-title = Lesezeichen
bookmarks-emoji = Emoji
bookmarks-title = Titel
bookmarks-url = Link
bookmarks-up = Nach oben
bookmarks-down = Nach unten
bookmarks-remove = Lesezeichen entfernen
bookmarks-error-title = Gib einen Titel ein.
bookmarks-error-url = Gib einen Link ein, der mit https:// oder http:// beginnt.

## Aktivität, zuletzt online und Anrufliste
join-requests-title = Beitrittsanfragen
join-request-summary = { $name } möchte { $channel } als Workspace-Admin beitreten
join-request-summary-here = { $name } möchte als Workspace-Admin beitreten
join-request-hint = Wenn du zustimmst, kann die Person lesen, was ab jetzt geschrieben wird, wie bei einem Beitritt aus eigener Kraft. Alle im Kanal sehen, dass ein Workspace-Admin beigetreten ist.
join-request-hint-history = Wenn du zustimmst, kann die Person auch den bisherigen Verlauf lesen. Alle im Kanal sehen, dass ein Workspace-Admin beigetreten ist.
join-request-share-history = Auch den bisherigen Verlauf teilen
join-request-not-admin = Die signierte Rollenliste auf diesem Gerät führt die Person nicht als Workspace-Admin, du kannst nur ablehnen.
join-request-owner-not-signed = Andere Mitglieder würden einen von dir zugelassenen Admin nicht annehmen: Dieses Gerät kann deine Eigentümerrolle in diesem Kanal nicht bestätigen. Ein anderer Kanaleigentümer oder ein Workspace-Admin kann zustimmen oder deine Rolle neu setzen. Bis dahin kannst du nur ablehnen.
join-request-roles-disputed = Die Apps der Mitglieder zeigen für diesen Kanal unterschiedliche Rollen, und signierte Einträge belegen das: Deine eigene Rolle hat sich vielleicht geändert, ohne dass dieses Gerät davon erfahren hat. Zustimmen geht erst wieder, wenn ein Workspace-Admin die Rollen hier geprüft hat. Bis dahin kannst du nur ablehnen.
join-request-approve = Zustimmen
join-request-decline = Ablehnen

# Bereiche: Kanäle verschieben, stummschalten, Suche im Bereich, gruppierte Seitenleiste, Aufbewahrung
ws-moved = { $by } hat diesen Kanal in { $space } verschoben
ws-moved-unnamed = { $by } hat diesen Kanal in einen anderen Bereich verschoben
ws-moved-unattributed = Dieser Kanal wurde in { $space } verschoben
ws-moved-unnamed-unattributed = Dieser Kanal wurde in einen anderen Bereich verschoben
channel-move-space = In einen anderen Bereich verschieben
channel-move-space-hint = Mitglieder, Verlauf und Verschlüsselung bleiben unverändert. Nur der Bereich ändert sich, in dem der Kanal gelistet ist.
channel-move-space-choose = Bereich auswählen…
channel-move-space-action = Kanal verschieben
channel-move-space-confirm = Diesen Kanal verschieben? Alle im Kanal müssen schon Mitglied des neuen Bereichs sein; danach verwalten ihn dessen Admins.
retention-channel-title = Aufbewahrung von Nachrichten
retention-channel-hint = Ältere Nachrichten oder solche über dieser Anzahl werden für alle gelöscht. Lass beide Felder leer, um die Vorgaben des Bereichs und des Arbeitsbereichs zu übernehmen.
retention-channel-effective = Aktuell gilt: { $value }.
retention-channel-limit = Die Administratoren erlauben höchstens { $value }.
retention-channel-saved = Aufbewahrung gespeichert.
retention-unlimited = alles behalten
retention-summary-days = { $days } Tage
retention-summary-messages = die letzten { $count } Nachrichten
retention-summary-both = { $days } Tage oder die letzten { $count } Nachrichten, je nachdem, was strenger ist
retention-error-number = Bitte nur ganze Zahlen eingeben.
retention-error-positive = Werte müssen größer als null sein.
retention-error-refused = Der Server hat diese Einstellung abgelehnt. Sie überschreitet vielleicht die Grenze der Administratoren, oder du darfst diesen Kanal nicht verwalten.
space-notifications = Benachrichtigungen
space-mute-label = Diesen Bereich stummschalten
space-mute-hint = Seine Kanäle benachrichtigen nicht mehr, außer du legst für einen Kanal selbst eine Stufe fest.
space-mute = { $name } stummschalten
space-unmute = Stummschaltung von { $name } aufheben

## Daily-use improvements (docs/ux-backlog.md)
channel-left-toast = Du hast { $name } verlassen

## Getting started (empty workspace)
space-join = Beitreten
spaces-browse-title = Spaces durchsuchen
spaces-browse-filter = Space suchen
spaces-browse-open = Offene Spaces zum Beitreten
spaces-browse-open-none = Es gibt keine offenen Spaces zum Beitreten.
spaces-browse-mine = Deine Spaces
spaces-browse-mine-none = Du bist noch in keinem Space.
spaces-browse-invite-only-hint = Spaces, die nur auf Einladung offen sind, erscheinen hier, sobald dich jemand einlädt.

## Failed actions (an error toast) and the panic overlay
error-admin-join-request-gone = Diese Anfrage ist nicht mehr offen: Sie wurde auf einem anderen Gerät oder von einem anderen Eigentümer entschieden, zurückgezogen oder ist abgelaufen.
error-admin-join-request-too-soon = Du hast kürzlich angefragt, diesem Kanal beizutreten, und die Anfrage wurde abgelehnt oder zurückgezogen. Du kannst erneut anfragen, sobald sie abgelaufen wäre.
error-guest-dm-not-allowed = Gäste können nicht von sich aus Unterhaltungen beginnen. Du kannst antworten, sobald dir jemand zuerst schreibt.
error-recovery-passphrase-not-allowed = Deine Organisation erlaubt nur Wiederherstellungs-Kits, keine Passphrasen. Erstelle stattdessen ein Wiederherstellungs-Kit.

## Settings: sections, search and rows (#327)
# Dateien-Ansicht und Einrichtungs-Checkliste (Issue #301)
channel-kind = Kanaltyp
channel-mode = Modus
channel-mode-normal = Normal
channel-mode-log = Log-Kanal
channel-mode-normal-hint = Ein normaler Kanal für Unterhaltung. Bots können hier ebenfalls schreiben.
channel-mode-log-hint = Maschinelle Ausgabe: als Log dargestellt, nach der Log-Aufbewahrung gelöscht, Push nur bei Erwähnungen.
channel-mode-public-hint = Der Kanal muss privat sein, um ihn als Log-Kanal zu nutzen.
channel-bots = Bots in diesem Kanal
channel-bots-none = Noch keine Bots.
channel-bots-add = Bot hinzufügen
channel-bots-search = Bots nach Namen suchen
channel-bots-hint = Ein Bot liest und schreibt wie ein Mitglied, sieht aber nur, was nach seinem Beitritt geschrieben wird. Bots legen Admins in der Admin-Konsole an.
channel-bots-add-button = Hinzufügen
channel-bots-remove = Entfernen
channel-bots-remove-confirm = Bot entfernen
channel-sources = Quellen
channel-sources-none = Noch keine Quellen.
channel-sources-added-by = Hinzugefügt von { $name } am { $date }
channel-sources-revoke = Widerrufen
channel-sources-revoke-confirm = Quelle widerrufen
channel-sources-rename = Umbenennen
channel-sources-rename-save = Namen speichern
channel-sources-rename-hint = Nachrichten ab jetzt zeigen den neuen Namen. Frühere behalten ihren.
channel-sources-picture = Bild der Quelle
channel-sources-picture-set = Bild festlegen
channel-sources-picture-change = Bild ändern
channel-sources-picture-remove = Bild entfernen
channel-sources-picture-too-large = Dieses Bild bleibt auch verkleinert zu groß. Wähle ein einfacheres.
channel-sources-name = Name der Quelle
channel-sources-name-placeholder = z. B. ci oder nas-logs
channel-sources-name-invalid = Gib einen Namen mit bis zu { $max } Zeichen in einer Zeile ein.
channel-sources-kind = Art
channel-sources-kind-webhook = Webhook
channel-sources-kind-log = Logzeilen
channel-sources-kind-other = Andere
channel-sources-danger-alert = Als „danger“ markierte Anhänge erwähnen Personen
channel-sources-add = Quelle hinzufügen
channel-sources-hint = Grafana, CI oder journalctl auf die Bridge richten. Eine neue Quelle erfährt die Bridge verschlüsselt über diesen Kanal; nichts muss konfiguriert oder neu gestartet werden.
channel-sources-needs-bot = Zuerst einen Bot zu diesem Kanal hinzufügen: Die Bridge erfährt von Quellen über den Kanal.
channel-sources-admins-only = Quellen können vorerst nur Workspace-Admins hinzufügen: Die Bridge vertraut ihrer signierten Rolle und liest Kanalrollen noch nicht.
channel-sources-ask-admins = Quellen können vorerst nur Workspace-Admins hinzufügen: Die Bridge vertraut ihrer signierten Rolle und liest Kanalrollen noch nicht. Frag { $admins }.
channel-sources-no-random = Kein Zufallsgenerator verfügbar, daher konnte kein Token erzeugt werden. Einen anderen Browser versuchen.
channel-sources-created = { $name } ist bereit. Die Adresse jetzt kopieren: Sie wird nur einmal angezeigt.
channel-sources-url = Adresse
channel-sources-example = Beispiel
channel-sources-shown-once = Die Adresse enthält das geheime Token der Quelle. Wer sie hat, kann in diesen Kanal schreiben, also vertraulich behandeln. Zum Ersetzen die Quelle widerrufen und eine neue hinzufügen.
channel-sources-done = Fertig
channel-sources-bridge = Wo die Bridge läuft
channel-sources-bridge-instance = Auf diesem Server
channel-sources-bridge-loopback = Auf eigenem Rechner
channel-sources-bridge-instance-hint = Die Bridge läuft neben dem Server (Deployment-Option teamcraft_bridge); Quellen senden an die Adresse dieses Servers.
channel-sources-bridge-loopback-hint = Die Bridge läuft neben den Quellen und lauscht auf ihrer lokalen Standardadresse. Wurde ihr Listener geöffnet, die eigene Adresse der Bridge verwenden.
channel-sources-bridge-configured = Unter der eingestellten Adresse
channel-sources-bridge-configured-hint = Die Bridge läuft auf einem eigenen Host, Quellen senden an { $url }, die Adresse, die die Admins eingestellt haben.

inactivity-notice-quiet = In diesem Kanal hat länger niemand geschrieben.
legal-hold-notice = Für dieses Gespräch gilt eine Aufbewahrungsanordnung (Legal Hold, { $reference }). Nachrichten und Dateien werden nicht nach den Aufbewahrungsfristen gelöscht, das Gespräch kann nicht gelöscht werden, und eine Nachricht, die du löschst, bleibt verborgen auf dem Server, bis die Anordnung aufgehoben ist.
inactivity-notice-archive-on = In diesem Kanal hat länger niemand geschrieben. Er wird am { $date } archiviert, wenn niemand darin schreibt oder ihn offen hält.
inactivity-notice-archived = Dieser Kanal wurde automatisch archiviert, weil es still war.
inactivity-notice-delete-on = Dieser Kanal wurde archiviert, weil es still war. Er wird am { $date } gelöscht, wenn ihn niemand wiederherstellt oder das Löschen aufschiebt.
inactivity-notice-kept-open = Dieser Kanal bleibt bis zum { $date } offen.
inactivity-notice-keep = Offen halten
inactivity-notice-postpone = Löschen aufschieben

## Strenge Kanäle (e2ee.md §4.6.2): nur signierte Admins ändern die Mitglieder eines privaten Kanals.
channel-strict-title = Mitgliederänderungen
channel-strict-on = Nur die Admins des Kanals und Workspace-Admins ändern die Mitglieder
channel-strict-off = Die App jedes Mitglieds nimmt Mitgliederänderungen von jedem Mitglied an
channel-strict-hint = Wenn das an ist, prüft die App jedes Mitglieds jede Änderung an den Mitgliedern selbst: Nur die Admins des Kanals fügen Personen hinzu und entfernen sie, Moderatoren entfernen nur Mitglieder, und Workspace-Inhaber und -Admins behalten beides. Niemand sonst, auch nicht der Server, kann jemanden hinzufügen. Es hindert Mitglieder nicht daran, weiterzugeben, was sie lesen können.
channel-strict-public-hint = Schalte Mitgliederänderungen nur durch Admins aus, bevor du diesen Kanal öffentlich machst.
channel-strict-role-admin = Admin
channel-strict-role-moderator = Moderator
channel-strict-turn-on = Einschalten
channel-strict-turn-on-confirm = Mitgliederänderungen nur durch Admins einschalten? Die oben genannten Personen verlieren, was neben ihnen steht. Nur die Admins des Kanals oder Workspace-Inhaber und -Admins können es wieder ausschalten.
channel-strict-turn-off = Ausschalten
channel-strict-turn-off-confirm = Mitgliederänderungen nur durch Admins ausschalten? Dann kann die App jedes Mitglieds wieder Personen hinzufügen und entfernen.
channel-strict-ask-workspace-admin = Nur Workspace-Inhaber und -Admins können das einschalten. Frag eine dieser Personen.
channel-strict-nobody-loses = Niemand, der heute Mitglieder ändert, verliert das.
channel-strict-losses = Wer was verliert, wenn es an ist:
channel-strict-loses-changing = kann keine Personen mehr hinzufügen oder entfernen
channel-strict-loses-adding = kann nur noch Mitglieder entfernen, niemanden hinzufügen
channel-strict-make-admin = Zum Admin machen
channel-strict-needs-admin = Gib zuerst mindestens einer Person im Kanal die Admin-Rolle.
channel-strict-ask-hint = Zuerst muss jedes Gerät im Kanal bereit sein. Für niemanden ändert sich schon etwas.
channel-strict-ask = Geräte prüfen
channel-strict-waiting = { $count ->
    [0] Warte darauf, dass die Geräte bereit sind.
    [one] { $count } Gerät hat eine ältere Version oder war nicht online.
   *[other] { $count } Geräte haben eine ältere Version oder waren nicht online.
  }
channel-strict-refreshing = { $count ->
    [one] { $count } Gerät macht sich bereit.
   *[other] { $count } Geräte machen sich bereit.
  }
channel-strict-blocker-device = ein Gerät mit älterer Version oder nicht online
channel-strict-remove-device = Gerät entfernen
channel-strict-remove-device-confirm = Dieses Gerät von { $name } aus dem Kanal entfernen? Die anderen Geräte bleiben. Nach einem Update kann es wieder hinzugefügt werden.
channel-strict-stopped = Eine Änderung an den Mitgliedern dieses Kanals wurde abgelehnt. Nachrichten erreichen weiterhin die Personen, die im Kanal waren. Ein Admin muss entscheiden.
channel-strict-continue = Fortfahren
channel-strict-remove-and-continue = { $name } entfernen und fortfahren
channel-strict-remove-and-continue-confirm = { $name } aus dem Kanal entfernen und fortfahren? Die Änderung dieser Person wird verworfen.
channel-strict-rejoin-waiting = Dieses Gerät hat den Kanal verlassen und wartet darauf, dass ein Admin es wieder hinzufügt.
channel-strict-rejoin-due = { $name } möchte dieses Gerät wieder hinzufügen. Kein Admin des Kanals hat es getan. Prüf, wer im Kanal ist, bevor du beitrittst.
channel-strict-rejoin-joined = Neu, seit dieses Gerät weg war: { $names }
channel-strict-rejoin-gone = Nicht mehr dabei, seit dieses Gerät weg war: { $names }
channel-strict-rejoin = Beitreten
channel-strict-rejoin-accepted = Dieses Gerät tritt mit der nächsten Einladung zurück bei.
channel-strict-someone = Jemand

# TeamCraft UI – Deutsch
# The admin console: people, permissions, policies, the roster, the instance, audit, announcements.

## Administration
admin-title = Administration
admin-nav-label = Bereiche der Administration
admin-nav-search = Einstellung, Person oder Kanal finden
admin-nav-search-placeholder = Einstellung, Person oder Kanal finden
admin-nav-no-match = Nichts gefunden. Versuch ein anderes Wort, etwa „Mail“ oder „Gäste“, oder einen Teil eines Namens.
admin-nav-finding = Personen und Kanäle werden gesucht …
admin-nav-found-people = Passende Personen
admin-nav-found-channels = Passende Kanäle
admin-nav-found-person = Person
admin-group-overview = Übersicht
admin-group-people = Personen
admin-group-conversations = Unterhaltungen
admin-group-security = Sicherheit und Daten
admin-group-appearance = Erscheinungsbild
admin-group-server = Server
admin-group-integrations = Integrationen
admin-nav-health = Systemzustand
admin-nav-health-keywords = identity provider übersicht status warnungen backups prüfungen identitätsanbieter abgleich scim
admin-nav-users = Personen und Gäste
admin-nav-users-keywords = nutzer benutzer konten mitglieder geräte deaktivieren löschen wiederherstellung einladen gäste
admin-nav-people = Verzeichnis
admin-nav-people-keywords = profilfelder namen status benachrichtigungen standard verzeichnis
admin-nav-permissions = Rollen und Berechtigungen
admin-nav-permissions-keywords = benutzer administratoren arbeitsbereich rollen rechte moderatoren wer darf erlaubt
admin-nav-channels = Spaces und Kanäle
admin-nav-channels-keywords = channels räume spaces kanäle besitzer archivieren moderation mitglieder
admin-nav-announcement = Ankündigung
admin-nav-announcement-keywords = banner wartung neuigkeiten nachricht an alle
admin-nav-retention = Aufbewahrung
admin-nav-retention-keywords = behalten löschen tage nachrichten legal hold speicher
admin-nav-calendars = Kalender
admin-nav-calendars-keywords = kalender team caldav frei belegt abonnieren link aufbewahrung app-passwort besprechungen ausgeschiedene
admin-nav-security = Sicherheitsrichtlinie
admin-nav-security-keywords = inhaber owner identity provider arbeitsbereich besitzer signaturen signieren wiederherstellung gäste richtlinie zwei-faktor
admin-nav-audit = Audit-Protokoll
admin-nav-audit-keywords = verlauf aktionen wer geändert export compliance
admin-nav-import = Verlauf importieren
admin-nav-import-keywords = migration anderer chat import konto
admin-nav-brands = Marken
admin-nav-brands-keywords = logo farben hostnamen texte links branding
admin-nav-backgrounds = Anruf-Hintergründe
admin-nav-backgrounds-keywords = kamera video bilder hintergrund
admin-nav-emoji = Eigene Emoji
admin-nav-emoji-keywords = reaktionen kürzel
admin-nav-stickers = Sticker
admin-nav-stickers-keywords = sticker pakete bilder
admin-nav-instance = Server und Speicher
admin-nav-instance-keywords = medienserver push anbieter speicher telefonie instanz
admin-nav-settings = Grenzen und Regeln
admin-nav-settings-keywords = grenzen uploads größen regeln mailtexte instanzeinstellungen konfigurationsdatei
admin-nav-mail = Mailserver
admin-nav-mail-keywords = smtp e-mail einladungen zusammenfassungen
admin-nav-updates = Desktop-Updates
admin-nav-updates-keywords = desktop apps versionen update kanal
admin-nav-integrations = Bots
admin-nav-integrations-keywords = bridge integrationen bots logs monitoring ci
admin-nav-webhooks = Webhooks
admin-nav-webhooks-keywords = channel ereignisse ausgehend urls ticketsystem chat-ops
admin-nav-notetaker = KI-Notetaker
admin-nav-notetaker-keywords = transkript zusammenfassung anrufe ki api-schlüssel
admin-back = Zurück
admin-metadata-only = Nur Metadaten
admin-metadata-detail = Admins verwalten Räume, ohne sie lesen zu können: Nachrichtentext, Dateien und Reaktionen werden nicht angezeigt.
admin-search = Suchen
admin-search-placeholder = Nach Namen suchen …
admin-show-more = Mehr anzeigen
admin-filter = Filter
admin-empty = Keine Treffer.
admin-detail-label = Details
admin-list-tab = Liste
admin-tab-channels = Kanäle
admin-tab-spaces = Spaces
admin-loading = Spaces und Kanäle werden geladen
admin-load-failed = Spaces und Kanäle konnten nicht geladen werden.
admin-col-channels = Kanäle
admin-col-created = Erstellt
admin-space-select = Wähle einen Space, um Details zu sehen.
admin-space-archived = Archiviert
admin-space-invite-only = Nur mit Einladung
admin-space-open = Offen für alle
admin-space-name = Name des Space
admin-space-rename = Umbenennen
admin-space-join = Wer beitreten darf
admin-space-restore = Wiederherstellen
admin-space-members-hint = Mitglieder und Rollen verwalten die Eigentümer des Space; Admins sehen nur die Zahlen.
admin-channels-title = Spaces und Kanäle
admin-channels-subtitle = Alle Spaces und Kanäle, auch private, in denen du nicht Mitglied bist.
admin-filter-all = Alle
admin-filter-private = Privat
admin-filter-guests = Mit Gästen
admin-filter-inactive = Inaktiv
admin-filter-orphaned = Ohne Eigentümer
admin-col-channel = Kanal
admin-col-space = Space
admin-col-members = Mitglieder
admin-col-owner = Eigentümer
admin-col-activity = Letzte Aktivität
admin-col-storage = Speicher
admin-channel-select = Wähle einen Kanal, um Details zu sehen.
admin-kind-private = Privat
admin-orphaned = Ohne Eigentümer
admin-guests = Gäste
admin-messages = Nachrichten
admin-history = Verlauf für neue Mitglieder
admin-history-from_join = Ab dem Beitritt
admin-history-full = Vollständiger Verlauf
admin-retention = Aufbewahrung
admin-retention-days = { $count ->
    [one] { $count } Tag
   *[other] { $count } Tage
  }
admin-retention-messages = { $count ->
    [one] { $count } Nachricht
   *[other] { $count } Nachrichten
  }
admin-retention-forever = Alles behalten
admin-no-content = Nachrichtentext, Dateien und Reaktionen sind Ende-zu-Ende-verschlüsselt und für Admins nicht sichtbar.
admin-join = Mich zu diesem Kanal hinzufügen
admin-join-again = Zugang erneut anfragen
admin-assign-owner = Eigentümer zuweisen
admin-archive = Archivieren
admin-join-adding = Du wirst zum Kanal hinzugefügt. Die App eines Mitglieds, das online ist, fügt dich hinzu, meist innerhalb von Sekunden; danach sehen die Mitglieder, dass ein Workspace-Admin beigetreten ist.
admin-join-no-member-online = Gerade ist kein Mitglied dieses Kanals online. Du wirst hinzugefügt, sobald eines online ist; die Anfrage bleibt bestehen, auch wenn du die App schließt.
admin-join-not-yet = Du wurdest noch nicht hinzugefügt. Mitglieder waren online, aber keine ihrer Apps hat dich hinzugefügt, vielleicht weil sie die Anfrage abgelehnt haben. Diese App fragt von selbst erneut, oder du fragst jetzt erneut Zugang an.
admin-join-member = Du bist Mitglied dieses Kanals.
admin-join-approval = Anfrage gesendet. Die Sicherheitsrichtlinie verlangt die Zustimmung eines Kanal-Eigentümers: Die Eigentümer des Kanals entscheiden, und seine Mitglieder sehen, wenn du beitrittst.
admin-join-disabled = Die Sicherheitsrichtlinie erlaubt Admins nicht, privaten Kanälen beizutreten.
admin-users-title = Personen und Gäste
admin-users-subtitle = Konten, Geräte und externe Gäste.
admin-users-tabs = Kontotyp
admin-tab-people = Personen
admin-tab-bots = Bots
admin-role-bot = Bot
admin-bot-no-devices = Keine: ein Bot meldet sich mit seinem Token an.
admin-bots-hint = Automatische Konten von Integrationen und dem KI-Notetaker. Sie melden sich mit einem Token an, nicht mit einem Gerät, und handeln nur, wo sie hinzugefügt wurden.
admin-bots-where = Integrationen
admin-bots-empty = Noch keine Bots. Integrationen und der KI-Notetaker legen sie an.
admin-tab-guests = Gäste
admin-invite-user = Person anlegen
admin-invite-guest = Gast einladen
admin-col-user = Person
admin-col-role = Rolle
admin-col-devices = Geräte
admin-col-last-seen = Zuletzt gesehen
admin-col-spaces = Spaces
admin-col-sponsor = Pate
admin-col-expires = Läuft ab
admin-user-select = Wähle eine Person, um ihre Geräte zu sehen.
admin-role-owner = Eigentümer
admin-role-admin = Admin
admin-role-member = Mitglied
admin-role-guest = Gast
admin-role-unknown = Sonstige
admin-deactivated = Deaktiviert
admin-devices = Geräte
admin-device-remove = Entfernen
admin-device-confirm = Gerät entfernen
admin-no-devices = Keine Geräte registriert.
admin-deactivate = Person deaktivieren
admin-deactivate-confirm = Deaktivieren und Sitzungen beenden
admin-reactivate = Person reaktivieren
admin-remove-from-chats = Aus allen Chats entfernen
admin-delete-user = Konto löschen
admin-delete-user-title = Dieses Konto löschen?
admin-delete-user-explain = Deaktivieren sperrt ein Konto nur: Die Person kann sich nicht anmelden, und eine Reaktivierung stellt alles wieder her. Löschen ist endgültig: Deine App signiert die Entfernung aus jedem Kanal, dann werden Geräte, Schlüssel und Mitgliedschaften entfernt und die Anmeldung freigegeben, sodass eine neue Anmeldung ein neues, leeres Konto anlegt.
admin-delete-user-dms = Direktnachrichten mit der Person werden gelöscht; ihre Nachrichten in Kanälen bleiben als „Gelöschte Person“ stehen.
admin-delete-user-type-name = Gib { $name } zur Bestätigung ein
admin-delete-user-confirm = Konto löschen
admin-delete-user-channels-title = Kanäle, in denen { $name } der einzige Kanal-Admin ist
admin-delete-user-channels-hint = Wähle für jeden Kanal, was vor dem Löschen des Kontos passiert.
admin-delete-user-channels-loading = Kanäle werden geprüft …
admin-delete-user-channel-unnamed = Kanal ohne Namen
admin-delete-user-channel-others = { $count ->
    [one] 1 weitere Person
   *[other] { $count } weitere Personen
  }
admin-delete-user-channel-only-delete = Nur Gäste oder deaktivierte Konten sind übrig, daher kann niemand Kanal-Admin werden.
admin-delete-user-channel-choose = Auswählen …
admin-delete-user-pass-to = { $name } zum Kanal-Admin machen
admin-delete-user-delete-channel = Kanal für alle löschen
admin-delete-user-choose-error = Wähle, was mit diesem Kanal passiert.
admin-delete-user-not-allowed = Für das Übergeben oder Löschen dieses Kanals fehlen deiner Rolle die Rechte. Frag einen Workspace-Admin, der sie hat.
admin-delete-user-needs-keys = Das Löschen eines Kontos signiert die App eines Admins mit ihren Schlüsseln: Nutze die Desktop-App oder einen Browser, in dem dieses Konto eingerichtet ist.
admin-user-deleted = Dieses Konto wurde gelöscht. Seine Nachrichten in Kanälen bleiben als „Gelöschte Person“ stehen.
admin-remove-from-chats-confirm = Entfernen und Schlüssel erneuern
admin-remove-from-chats-needs-keys = Deaktiviert, aber noch in den Chats. Das Entfernen aus allen Chats signiert die App eines Admins mit ihren Schlüsseln: Nutze die Desktop-App oder einen Browser, in dem dieses Konto eingerichtet ist.
admin-recovery-off = Die Organisations-Wiederherstellung ist für diesen Kontotyp ausgeschaltet.
admin-security-title = Sicherheitsrichtlinie
admin-security-subtitle = Signierte Einstellungen des Workspaces, die jeder Client selbst durchsetzt.
policy-self-join = Admins in privaten Kanälen
policy-self-join-hint = Ein Admin kann sich einem privaten Kanal hinzufügen und dessen Verlauf lesen. Das geschieht nie unbemerkt.
policy-self-join-visible = Sichtbar
policy-self-join-visible-hint = Erlaubt. Mitglieder sehen eine Meldung mit Admin-Kennzeichnung.
policy-self-join-owner_approval = Zustimmung des Eigentümers
policy-self-join-owner_approval-hint = Ein Kanaleigentümer muss zuerst zustimmen.
policy-self-join-disabled = Deaktiviert
policy-self-join-disabled-hint = Admins können privaten Kanälen nicht beitreten.
policy-backup = Schlüssel-Backups
policy-backup-hint = Wie Mitglieder das Backup ihrer Verschlüsselungsschlüssel schützen. Neue Mitglieder bekommen immer ein erzeugtes Wiederherstellungs-Kit.
policy-backup-passphrase = Wiederherstellungs-Passphrasen erlauben
policy-backup-passphrase-hint = Aus: Mitglieder können keine Passphrase mehr festlegen oder ändern und werden gebeten, ihre durch ein Wiederherstellungs-Kit zu ersetzen; bestehende Passphrasen funktionieren bis dahin weiter. Die Smartphone-Apps können ganz neue Konten nicht einrichten, solange dies aus ist, bis sie Wiederherstellungs-Kits unterstützen.
policy-screen-share = Bildschirmfreigabe
policy-screen-share-uhd = Bildschirmfreigabe in 4K erlauben
policy-screen-share-uhd-hint = Personen können für eine Freigabe 4K wählen (bis zu 16 Mbit/s pro Freigabe und Zuschauer statt bis zu 8 bei 1440p). Aus: Jede Freigabe wird mit bis zu 1440p gesendet.
policy-direct-media = Direkte Verbindungen in Anrufen
policy-direct-media-hint = In einem Anruf zwischen zwei Personen können ihre Apps Ton und Bild direkt aneinander senden statt über den Server: weniger Verzögerung und weniger Serververkehr. Anrufe bleiben in beiden Fällen Ende-zu-Ende-verschlüsselt, aber jede Seite sieht die IP-Adressen der anderen, auch Adressen im lokalen Netz. Personen können es für sich weiterhin ausschalten.
policy-direct-media-off = Aus
policy-direct-media-off-hint = Jeder Anruf läuft über den Server.
policy-direct-media-same_organization = Zwischen Mitgliedern
policy-direct-media-same_organization-hint = Zwei Mitglieder dieser Instanz dürfen sich direkt verbinden. Gäste und externe Personen laufen immer über den Server.
policy-direct-media-everyone = Alle, auch Gäste
policy-direct-media-everyone-hint = Auch Gäste dürfen sich direkt mit der angerufenen Person verbinden und erfahren deren IP-Adressen.
policy-voice-messages = Sprachnachrichten
policy-voice-messages-enabled = Sprachnachrichten erlauben
policy-voice-messages-enabled-hint = Personen können im Eingabefeld eine Sprachnachricht aufnehmen. Sie wird wie jede Audiodatei Ende-zu-Ende-verschlüsselt gesendet. Aus: Die Aufnahmetaste fehlt; Audiodateien lassen sich weiterhin anhängen.
policy-voice-messages-max = Längste Sprachnachricht
policy-call-recording = Anrufaufnahme
policy-call-recording-hint = Der Server kann Anrufe nicht aufnehmen: Die Desktop-App einer teilnehmenden Person nimmt auf, was sie hört, und stellt die Datei verschlüsselt in die Unterhaltung des Anrufs. Alle im Anruf sehen, wer aufnimmt, und können den Anruf verlassen. Heimliche Aufnahmen mit anderen Werkzeugen lassen sich damit nicht verhindern. Prüfe die für dich geltenden Einwilligungsregeln, bevor du es erlaubst.
policy-call-recording-off = Niemand
policy-call-recording-admins = Eigentümer und Admins
policy-call-recording-members = Alle außer Gästen
policy-call-recording-recorder-bot-only = Nur der Aufnahme-Bot
policy-call-recording-bot = Aufnahme-Bot
policy-call-recording-bot-none = Kein Aufnahme-Bot
policy-call-recording-bot-hint = Ein Bot-Konto, das die Anrufe jeder Unterhaltung aufnimmt, in der es Mitglied ist, ohne dass jemand einen Knopf drückt, und jede Aufnahme verschlüsselt in die Unterhaltung des Anrufs stellt. Alle im Anruf sehen, dass es aufnimmt. Füge es den Kanälen hinzu, deren Anrufe aufgenommen werden müssen, und betreibe es wie im Betriebshandbuch beschrieben. Für diese Anrufe endet die Ende-zu-Ende-Verschlüsselung auf dem Rechner, auf dem es läuft.
policy-call-recording-bot-required = Wähle den Aufnahme-Bot: In diesem Modus darf nur er aufnehmen.
policy-call-recording-max = Längste Aufnahme
policy-call-recording-limit = Eine Aufnahme stoppt bei dieser Länge von selbst.
policy-call-recording-consent = Alle um Zustimmung bitten
policy-call-recording-video = Auch Video aufnehmen
policy-call-recording-video-hint = Eine Aufnahme in der Desktop-App behält auch ein Bild des Anrufs: das, was der Anrufbildschirm der aufnehmenden Person zeigt, Bildschirmfreigaben zuerst. Wer bei einer Aufnahme mit Zustimmung nicht aufgenommen wird, erscheint als leere Kachel. Etwa 160 MB pro Stunde statt etwa 14 MB. Browser, Telefone und der Aufnahme-Bot nehmen weiterhin nur den Ton auf.
policy-call-recording-consent-hint = Eine Aufnahme fragt zuerst alle im Anruf und nimmt nur die Stimmen derer auf, die zustimmen. Wer ablehnt, bleibt im Anruf, aber nicht in der Aufnahme; wer später dazukommt, wird ebenfalls gefragt. Jede Antwort ist vom Gerät der Person signiert. Ist das aus, werden alle nur informiert, und wer nicht aufgenommen werden möchte, verlässt den Anruf.
policy-call-recording-files = Speichern von Aufnahmen als Datei erlauben
policy-call-recording-files-hint = Wer aufnimmt, kann eine Aufnahme nach einem Warnhinweis als unverschlüsselte Datei auf dem eigenen Gerät speichern. Ist das aus, lässt sich eine Aufnahme nur verschlüsselt in die Unterhaltung des Anrufs stellen oder löschen.
policy-leavers = Personen, die gehen
policy-leavers-hint = Deaktiviert oder löscht der Identitätsanbieter jemanden, sperrt TeamCraft die Person sofort. Aus den verschlüsselten Chats entfernen kann sie nur die App eines Eigentümers oder Admins, die die Entfernung signiert; die Apps der Mitglieder wechseln danach die Schlüssel.
policy-leavers-automatic = Ausgeschiedene automatisch aus allen Chats entfernen
policy-leavers-automatic-hint = Die App eines Eigentümers oder Admins erledigt das selbst, sobald die Wartezeit vorbei ist. Eigentümer und Admins werden so nie entfernt. Aus: Die Seite „Personen und Gäste“ listet sie, und ein Admin entfernt sie von Hand.
policy-leavers-grace = Wartezeit nach der Deaktivierung
policy-leavers-at-once = Sofort
policy-leavers-limit = Höchstens pro Gerät und Tag
policy-leavers-people = { $count ->
    [one] { $count } Person
   *[other] { $count } Personen
  }
policy-hours = { $count ->
    [one] { $count } Stunde
   *[other] { $count } Stunden
  }
policy-recovery = Organisations-Wiederherstellung
policy-recovery-hint = Erlaubt Admins, den Zugang wiederherzustellen, wenn jemand alle Geräte und den Passkey verliert.
policy-recovery-members = Für Mitglieder erlauben
policy-recovery-guests = Für Gäste erlauben
policy-recovery-approvals = Admins, die zustimmen müssen
policy-owners = Eigentümer
policy-owners-unknown = Dieses Gerät hat noch keine Admin-Liste geprüft.
policy-owners-last-signed = zuletzt signiert { $time }
policy-owners-never-signed = auf diesem Gerät noch keine Signatur gesehen
policy-owners-unnamed = Ein Workspace-Eigentümer
policy-owners-valid-until = Die Admin-Rechte gelten auf den Geräten der Mitglieder bis { $time }. Die App eines Eigentümers signiert lange vorher von selbst neu, sobald sie geöffnet ist.
policy-owners-too-few = { $count } von { $minimum } empfohlenen Eigentümern. Füge einen weiteren Eigentümer hinzu, damit der Workspace verwaltbar bleibt, wenn jemand geht oder seine Geräte verliert.
policy-owners-expires-soon = Seit einer Weile hat kein Eigentümer signiert: Die Geräte der Mitglieder erkennen die Admins ab { $time } nicht mehr an. Ein Eigentümer muss TeamCraft vorher öffnen.
policy-owners-expired = Kein Eigentümer hat rechtzeitig signiert: Die Geräte der Mitglieder erkennen die Admins nicht mehr an. Ein Eigentümer muss TeamCraft öffnen, um neu zu signieren.
policy-owners-minimum = Empfohlene Anzahl an Eigentümern
roster-title = Eigentümer und Admins in der signierten Admin-Liste
roster-role-owner = Eigentümer
roster-role-admin = Admin
roster-make-owner = Zum Eigentümer machen
roster-make-admin = Zum Admin machen
roster-remove = Entfernen
roster-key-unverifiable = Schlüssel auf diesem Gerät nicht prüfbar
roster-add-label = Person hinzufügen
roster-add-choose = Person auswählen
roster-add-owner = Als Eigentümer hinzufügen
roster-add-admin = Als Admin hinzufügen
roster-pending = Zu signierende Änderungen
roster-change-add-owner = { $name } als Eigentümer hinzufügen
roster-change-add-admin = { $name } als Admin hinzufügen
roster-change-make-owner = { $name } zum Eigentümer machen
roster-change-make-admin = { $name } zum Admin machen (nicht mehr Eigentümer)
roster-change-remove = { $name } entfernen
roster-no-owner = Die Admin-Liste braucht mindestens einen Eigentümer. Füge den Nachfolger hinzu, bevor du den letzten Eigentümer entfernst.
roster-sign-hint = Die Admin-Liste wird mit deinem Geräteschlüssel signiert; jedes Gerät der Mitglieder prüft sie. Personen müssen TeamCraft einmal eingerichtet haben, bevor sie hinzugefügt werden können.
roster-reset = Änderungen verwerfen
roster-idp-title = Der Identitätsanbieter nennt Eigentümer oder Admins, die noch nicht in der signierten Admin-Liste stehen:
roster-idp-sign = Diese Rollen prüfen und signieren
roster-idp-hint = Hier wird niemand entfernt oder herabgestuft: die Rollenliste des Servers kann veraltet sein. Personen entfernst du selbst in der Liste oben.
roster-confirm-title = Prüfe jede Änderung vor dem Signieren
roster-confirm-hint = Namen kommen vom Server und können gefälscht sein. Vergleiche Benutzer-ID und Schlüssel-Fingerprint mit der Person (zum Beispiel in einem Anruf), bevor du für sie bürgst.
roster-confirm-id = Benutzer-ID { $id }
roster-confirm-fingerprint = Schlüssel { $fingerprint }
roster-confirm-attested = vom Identitätsanbieter bestätigt
roster-confirm-unattested = nicht bestätigt: beim ersten Kontakt vertraut
roster-confirm-own = dein eigener Schlüssel
roster-confirm-new-key = auf diesem Gerät noch kein Schlüssel gespeichert: er wird beim Signieren vom Server übernommen (Vertrauen beim ersten Kontakt)
roster-confirm-changed-key = der Server zeigt inzwischen einen anderen Schlüssel; nimm ihn zuerst an oder lehne ihn ab
roster-confirm-sign = Diese Änderungen signieren
roster-confirm-cancel = Zurück
roster-review = Prüfen und signieren
policy-owners-minimum-hint = Bei weniger Eigentümern erscheint hier eine Warnung. 1 schaltet die Warnung ab.
policy-owners-count = { $count ->
    [one] { $count } Eigentümer
   *[other] { $count } Eigentümer
  }
policy-admins = { $count } Admins
policy-signin = Anmeldung
policy-mfa = Mehrfaktor-Authentifizierung verlangen
policy-session = Sitzungsdauer
policy-days = { $count ->
    [one] { $count } Tag
   *[other] { $count } Tage
  }
policy-idle = Nach Inaktivität abmelden
policy-minutes = { $count ->
    [one] { $count } Minute
   *[other] { $count } Minuten
  }
policy-sharing = Gäste und Nachrichten
policy-guest-domains = Erlaubte E-Mail-Domains für Gäste
policy-history = Standardverlauf für neue Mitglieder
policy-link-previews = Linkvorschauen
policy-link-previews-hint = Eine Vorschau zeigt Titel, einen kurzen Text und ein Bild der verlinkten Seite unter der Nachricht. Das Gerät der sendenden Person öffnet dafür den Link, die verlinkte Seite sieht also deren IP-Adresse. Die App jedes Mitglieds hält sich an diese Einstellung, auch bei Vorschauen, die andere gesendet haben.
policy-link-previews-off = Aus
policy-link-previews-off-hint = Keine Vorschauen. Links bleiben einfache Links.
policy-link-previews-all = Alle Seiten
policy-link-previews-all-hint = Vorschauen von Links zu jeder Seite.
policy-link-previews-except = Alle außer den aufgeführten Seiten
policy-link-previews-except-hint = Vorschauen von Links zu jeder Seite außer den unten aufgeführten.
policy-link-previews-only = Nur aufgeführte Seiten
policy-link-previews-only-hint = Vorschauen nur von Links zu den unten aufgeführten Seiten.
policy-link-previews-domains = Seiten
policy-link-previews-domains-hint = Ein Hostname pro Zeile, höchstens { $max }. Ein Name umfasst seine Subdomains: example.com umfasst auch docs.example.com.
policy-link-previews-error-invalid = „{ $entry }“ ist kein Hostname. Schreib nur den Namen, etwa example.com, ohne https:// und ohne Pfad.
policy-link-previews-error-empty = Führe mindestens eine Seite auf oder wähle eine andere Option.
policy-link-previews-error-too-many = { $count ->
    [one] Führe höchstens { $count } Seite auf.
   *[other] Führe höchstens { $count } Seiten auf.
  }
policy-dm = Wer Direktnachrichten starten darf
policy-dm-anyone = Alle
policy-dm-shared_spaces = Nur Personen mit gemeinsamem Space
policy-signing = Richtlinienversion { $version } gilt. Beim Speichern signiert dieses Gerät deine Änderungen, damit die App jedes Mitglieds prüfen kann, dass ein Eigentümer sie gemacht hat.
policy-saved = Als Richtlinienversion { $version } gespeichert.
policy-save = Richtlinie speichern
admin-backgrounds-title = Anruf-Hintergründe
admin-backgrounds-subtitle = Bilder für den Kamera-Hintergrund aller und ob sie verwendet werden müssen. Jede Änderung ist eine neue signierte Richtlinienversion.
admin-backgrounds-pictures = Bilder der Organisation
admin-backgrounds-default = Standard
admin-backgrounds-up = Nach oben
admin-backgrounds-down = Nach unten
admin-backgrounds-delete = Löschen
admin-backgrounds-name = Name (optional)
admin-backgrounds-add = Bild hinzufügen
admin-backgrounds-choose-file = Wähle zuerst ein JPEG- oder PNG-Bild.
admin-backgrounds-unreadable = Das Bild konnte nicht gelesen werden.
admin-emoji-title = Eigene Emoji
admin-emoji-subtitle = Die eigenen Emoji des Workspace, in Nachrichten und Reaktionen als :kurzname: verwendet. Jede Änderung wird von deinem Gerät signiert; die Apps zeigen nur Emoji, die ein Admin signiert hat.
admin-emoji-storage-note = Die Bilder liegen unverschlüsselt auf dem Server, wie die Anruf-Hintergründe: Der Betreiber des Servers kann sie sehen. Nachrichten, die ein Emoji verwenden, bleiben verschlüsselt.
admin-emoji-list = Emoji des Workspace
admin-emoji-count = { $count } von { $max } Emoji
admin-emoji-none = Noch keine eigenen Emoji.
admin-emoji-name = Kurzname
admin-emoji-file = Bild
admin-emoji-file-hint = Ein unbewegtes PNG- oder WebP-Bild, höchstens { $kb } KB und { $px }×{ $px } Pixel. Quadratische Bilder mit durchsichtigem Hintergrund sehen am besten aus.
admin-emoji-add = Emoji hinzufügen
admin-emoji-rename = Umbenennen
admin-emoji-delete = Löschen
admin-emoji-delete-confirm = { $name } löschen? Nachrichten, die es verwenden, zeigen dann den Namen, außer auf Geräten, die das Bild schon haben.
admin-emoji-signed-by = Signiert von { $name }
admin-emoji-choose-file = Wähle ein PNG- oder WebP-Bild.
admin-emoji-error-name = Verwende 2 bis 32 Kleinbuchstaben, Ziffern, _ oder -.
admin-emoji-error-built-in = Ein eingebautes Emoji hat diesen Kurznamen schon.
admin-emoji-error-taken = Ein anderes eigenes Emoji hat diesen Kurznamen schon.
admin-emoji-error-too-large = Das Bild ist größer als erlaubt.
admin-emoji-error-too-wide = Das Bild ist breiter oder höher als erlaubt.
admin-emoji-error-animated = Bewegte Bilder werden noch nicht unterstützt. Wähle ein unbewegtes Bild.
admin-stickers-title = Sticker
admin-stickers-subtitle = Bilderpakete, die alle als Nachricht senden können. Jede Änderung signiert dein Gerät; die Apps zeigen nur Pakete, die ein Admin signiert hat.
admin-stickers-storage-note = Die Bilder liegen unverschlüsselt auf dem Server, wie die eigenen Emoji: Der Betreiber des Servers kann sie sehen. Nachrichten mit einem Sticker bleiben verschlüsselt.
admin-stickers-pack-count = { $count } von { $max } Paketen
admin-stickers-none = Noch keine Sticker-Pakete.
admin-stickers-pack-name = Name des Pakets
admin-stickers-create = Paket anlegen
admin-stickers-delete-pack = Paket löschen
admin-stickers-delete-pack-confirm = Das Paket { $name } löschen? Nachrichten mit seinen Stickern zeigen dann deren Text, außer auf Geräten, die die Bilder schon haben.
admin-stickers-name = Name
admin-stickers-alt = Beschreibung
admin-stickers-alt-hint = Was ein Screenreader vorliest und Apps ohne das Bild zeigen, zum Beispiel „Winkende Hand“.
admin-stickers-file-hint = Ein unbewegtes PNG- oder WebP-Bild, bis { $kb } KB und { $px }×{ $px } Pixel. Bilder mit transparentem Hintergrund sehen am besten aus.
admin-stickers-add = Sticker hinzufügen
admin-stickers-edit = Bearbeiten
admin-stickers-remove = Entfernen
admin-stickers-remove-confirm = { $name } aus dem Paket entfernen? Nachrichten mit diesem Sticker zeigen dann seinen Text, außer auf Geräten, die das Bild schon haben.
admin-stickers-move-up = Nach oben
admin-stickers-move-down = Nach unten
admin-stickers-pack-full = Dieses Paket hat so viele Sticker, wie das Limit erlaubt.
admin-stickers-error-pack-name = Gib dem Paket einen Namen mit bis zu 64 Zeichen.
admin-stickers-error-alt = Beschreibe den Sticker mit bis zu 200 Zeichen.
admin-stickers-error-taken = Ein anderer Sticker dieses Pakets hat schon diesen Namen.
admin-emoji-error-format = Wähle ein PNG- oder WebP-Bild.
policy-backgrounds-mode = Regel für Kamera-Hintergründe
policy-backgrounds-free = Freie Wahl
policy-backgrounds-free-hint = Bilder der Organisation werden zuerst angeboten, neben Weichzeichnen, den eingebauten Bildern und eigenen Bildern.
policy-backgrounds-org-only = Nur Bilder der Organisation
policy-backgrounds-org-only-hint = Zur Wahl stehen die Bilder der Organisation, Weichzeichnen und kein Hintergrund.
policy-backgrounds-required = Vorgeschrieben
policy-backgrounds-required-hint = Hinter der Person ist immer eines der Bilder der Organisation zu sehen; welches, entscheidet jede Person selbst. Geräte, die den Hintergrund nicht ersetzen können, können die Kamera nicht einschalten.
policy-backgrounds-guests-exempt = Gäste wählen frei
policy-backgrounds-required-needs-picture = Füge zuerst mindestens ein Bild hinzu, bevor du eines vorschreibst.
admin-updates-title = Desktop-Updates
admin-updates-subtitle = Wie sich die Desktop-Apps dieser Organisation aktualisieren. Von einem Eigentümer signiert; jede App hält sich daran.
policy-updates-mode = Selbstaktualisierung
policy-updates-allowed = Erlaubt
policy-updates-allowed-hint = Apps aktualisieren sich so, wie es die jeweilige Person eingestellt hat (standardmäßig automatisch).
policy-updates-disabled = Ausgeschaltet
policy-updates-disabled-hint = Apps aktualisieren sich nie selbst; eure IT verteilt neue Versionen. Apps unter der Mindestversion bitten trotzdem um ein Update.
policy-updates-releases = Versionen
policy-updates-channel = Kanal
policy-updates-channel-stable = Stabile Versionen
policy-updates-channel-prerelease = Beta: Release-Kandidaten und stabile Versionen
policy-updates-pinned = Feste Version
policy-updates-pinned-hint = Apps aktualisieren genau auf diese Version und nicht weiter. Leer: die neueste Version des Kanals.
policy-updates-minimum = Mindestversion
policy-updates-minimum-hint = Ältere Apps zeigen einen Hinweis, der um ein Update bittet. Der Server kann eine höhere verlangen.
policy-updates-feed = Update-Spiegel
policy-updates-feed-hint = Eine https-Adresse eurer eigenen Kopie von latest.json. Updates müssen trotzdem die Release-Signatur tragen.
policy-updates-invalid-version = Gib eine Version wie 1.2.3 oder 1.2.3-rc.1 ein.
policy-updates-invalid-url = Gib eine Adresse ein, die mit https:// beginnt.
policy-updates-defaults = Auf die Standardwerte zurücksetzen
admin-retention-title = Aufbewahrung
admin-retention-subtitle = Wie lange jeder Kanal seine Nachrichten behält. Ein Kanal ohne eigene Einstellung folgt seinem Bereich und der Vorgabe der Instanz; gelten Tage und Anzahl zugleich, entscheidet die strengere.
admin-retention-limited = Nur die letzten behalten
admin-retention-unit-days = { $count ->
    [one] Tag
   *[other] Tage
  }
admin-retention-unit-messages = { $count ->
    [one] Nachricht
   *[other] Nachrichten
  }
admin-retention-choice-days = { $channel }: wie lange Nachrichten behalten werden
admin-retention-choice-messages = { $channel }: wie viele Nachrichten behalten werden
admin-retention-error-days = Gib eine ganze Zahl von Tagen von 1 bis { $max } ein.
admin-retention-error-messages = Gib eine ganze Zahl von Nachrichten von 1 bis { $max } ein.
admin-retention-default-title = Vorgabe der Instanz
admin-retention-default = Kanäle ohne eigene Einstellung behalten
admin-retention-limit = Kanaleigentümer behalten höchstens
admin-retention-no-limit = Keine Grenze
admin-retention-no-limit-short = keine Grenze
admin-retention-pinned = Angeheftete Nachrichten
admin-retention-pinned-kept = Bleiben, was die Aufbewahrung auch löscht
admin-retention-pinned-deleted = Werden wie alle anderen gelöscht
admin-retention-default-hint = Vorgabe und Grenze gehören zur signierten Richtlinie des Workspace. Ein Space kann eine eigene setzen; seine Kanäle folgen ihr.
admin-retention-read-only = Nur Admins, die Kanaleigenschaften ändern dürfen, können hier die Aufbewahrung ändern.
admin-retention-follow-default = Vorgabe ({ $value })
admin-retention-follow-space = Bereich ({ $value })
admin-retention-follow-plain = Vorgabe
admin-retention-own = Eigene Einstellung
admin-retention-changed = Nicht gespeichert
admin-retention-reset = Vorgabe nutzen
admin-retention-select = { $channel } auswählen
admin-retention-select-all = Alle Kanäle der Liste auswählen
admin-retention-selected = { $count ->
    [one] 1 Kanal ausgewählt
   *[other] { $count } Kanäle ausgewählt
  }
admin-retention-bulk-label = Ausgewählte Kanäle ändern
admin-retention-bulk-days = Ausgewählte Kanäle: wie lange Nachrichten behalten werden
admin-retention-bulk-messages = Ausgewählte Kanäle: wie viele Nachrichten behalten werden
admin-retention-bulk-apply = Für Auswahl setzen
admin-retention-bulk-reset = Zurück zur Vorgabe
admin-retention-bulk-clear = Auswahl aufheben
admin-retention-save = { $count ->
    [0] Speichern
    [one] 1 Kanal speichern
   *[other] { $count } Kanäle speichern
  }
admin-list-cut = Diese Liste ist abgeschnitten: Die Konsole zeigt die ersten 1000 Einträge, die Instanz hat mehr.
admin-error-rate-limited = Der Server hat zu viele Anfragen von dieser Netzwerkadresse erhalten. Die Konsole pausiert und versucht es gleich erneut.
admin-error-read-failed = Einige Daten konnten nicht geladen werden. Die Konsole versucht es gleich erneut.
admin-error-unreachable = Der Server war nicht erreichbar. Die Konsole versucht es gleich erneut.
admin-audit-title = Audit-Protokoll
admin-audit-subtitle = Admin-Aktionen, Wiederherstellungen und Geräteänderungen. Nur Metadaten, nie Nachrichteninhalte.
audit-filter-action = Aktion
audit-all-actions = Alle Aktionen
audit-export = Exportieren
audit-col-time = Zeit
audit-col-actor = Von
audit-col-action = Aktion
audit-col-target = Betroffen
audit-col-detail = Details
audit-policy-changed = Richtlinie geändert
audit-retention-changed = Aufbewahrung geändert
audit-device-removed = Gerät entfernt
audit-user-deactivated = Person deaktiviert
audit-user-reactivated = Person reaktiviert
audit-user-removed-from-chats = Person aus allen Chats entfernt
audit-user-deleted = Konto gelöscht
audit-recovery-started = Wiederherstellung gestartet
audit-admin-joined-channel = Admin ist Kanal beigetreten
audit-owner-assigned = Eigentümer zugewiesen
audit-guest-invited = Gast eingeladen
audit-channel-archived = Kanal archiviert
audit-channel-deleted = Kanal gelöscht
audit-space-deleted = Space gelöscht

## Geräte-Freigabe, Verknüpfung und Schlüsseländerungen
admin-left-in-group-title = Noch in verschlüsselten Gruppen, obwohl der Server sie nicht mehr als Mitglied führt
admin-left-in-group-hint = Dahinter steht keine signierte Entfernung, daher entfernt keine App die Person allein auf das Wort des Servers. Entferne sie hier: Deine App signiert die Entfernung, und die Schlüssel werden erneuert. Mitglieder sehen diesen Hinweis nicht.
admin-left-in-group-row = { $name } in { $conversation }
admin-left-in-group-remove = Aus der Gruppe entfernen
admin-left-in-group-remove-all = Alle entfernen
admin-conversation-channel = #{ $name }
admin-conversation-direct = der Direktnachricht mit { $names }
admin-conversation-direct-unnamed = einer Direktnachricht
admin-conversation-deleted = einer gelöschten Unterhaltung
admin-account-deactivated-name = { $name } (deaktiviert)

## Einrichtung der Schlüssel
# ---- Meetings ----
policy-blocked-not-owner = Nur Eigentümer können die signierte Richtlinie ändern. Hier kannst du sie lesen.
policy-blocked-no-keys = Die Richtlinie wird mit deinen Verschlüsselungsschlüsseln signiert. Öffne die Desktop-App, um sie zu ändern.
policy-not-stored = Noch nicht Teil der signierten Richtlinie. Diese Regeln kommen von deinem Identitätsanbieter.
admin-error-roster-changed = Ein anderer Eigentümer hat die Admin-Liste inzwischen geändert. Es wurde nichts signiert; prüfe die aktuelle Liste und nimm deine Änderung erneut vor.
admin-error-roster-key-unusable = Die Admin-Liste behält jemanden, dessen Schlüssel auf diesem Gerät nicht prüfbar ist, und kann daher nicht so signiert werden. Entferne die Person ausdrücklich oder lass einen anderen Eigentümer signieren.
admin-error-not-an-owner = Nur Eigentümer der signierten Admin-Liste können sie signieren, und laut diesem Gerät bist du keiner.
audit-member-added = Mitglied hinzugefügt
audit-member-removed = Mitglied entfernt
audit-member-role-changed = Rolle geändert
audit-channel-updated = Kanal aktualisiert
audit-space-created = Space erstellt
audit-space-updated = Space aktualisiert
audit-session-ended = Sitzung beendet
audit-other = Sonstiges
policy-saving = Wird signiert und veröffentlicht…

## Administration console: permissions, people, announcement, instance
admin-permissions-title = Rollen und Berechtigungen
admin-permissions-subtitle = Was jede Rolle darf. Änderungen werden gesammelt und unter der Tabelle beschrieben; erst „Änderungen anwenden“ setzt sie in Kraft. Ein Kanal kann Berechtigungen nur wieder entziehen.
permissions-scope = Gilt für
permissions-instance = Die ganze Instanz
permissions-instance-hint = Diese Änderungen gelten überall, sofern ein Bereich sie nicht überschreibt.
permissions-space-hint = Änderungen hier gelten nur in diesem Bereich und haben Vorrang vor der Instanz.
permissions-legend = Zelle anklicken, um zu erlauben oder zu entziehen. Eine markierte Zelle weicht vom Standard ab; erneutes Anklicken stellt ihn wieder her. Eigentümer und Signierrecht lassen sich nicht ändern.
permissions-permission = Berechtigung
permissions-granted = erlaubt
permissions-revoked = entzogen
permissions-role-guest = Gast
permissions-role-member = Mitglied
permissions-role-space_admin = Bereichsadmin
permissions-role-channel_admin = Kanaladmin
permissions-role-admin = Admin
permissions-role-owner = Eigentümer
permissions-group-content = In Unterhaltungen
permissions-group-channel = Kanal verwalten
permissions-group-space = Bereich verwalten
permissions-group-instance = Instanzweit
permissions-scope-locked = Vor dem Wechsel die Änderungen anwenden oder verwerfen.
permissions-cell = { $permission }: { $role }
permissions-default = Standard
permissions-review = { $count ->
    [one] Änderung ansehen
   *[other] { $count } Änderungen ansehen
  }
permissions-apply = Änderungen anwenden
permissions-changes-instance = Beim Anwenden, überall, sofern ein Bereich nichts anderes festlegt:
permissions-changes-space = Beim Anwenden, nur in { $space }:
permissions-change-grant = { $role } erhalten „{ $permission }“.
permissions-change-revoke = { $role } verlieren „{ $permission }“.
permissions-change-inherit-instance = { $role }: „{ $permission }“ kehrt zum eingebauten Standard zurück.
permissions-change-inherit-space = { $role }: „{ $permission }“ folgt wieder der ganzen Instanz.
permissions-roles-guest = Gäste
permissions-roles-member = Mitglieder
permissions-roles-space_admin = Bereichsadmins
permissions-roles-channel_admin = Kanaladmins
permissions-roles-admin = Admins
permissions-roles-owner = Eigentümer
admin-moderation = Was Personen hier dürfen
admin-moderation-hint = Schalte etwas aus, um es den Mitgliedern oder Gästen dieses Kanals zu nehmen. Was an bleibt, folgt den Berechtigungen; Kanal-Admins behalten alles.
admin-moderation-action = Aktion
admin-moderation-on = An
admin-moderation-off = Aus
admin-moderation-members-may = Mitglieder: { $action }
admin-moderation-guests-may = Gäste: { $action }
admin-moderation-read-only = Nur Admins, die die Einstellungen des Workspace ändern dürfen, können das ändern.
admin-retention-source-own = { $value } (eigene Einstellung)
admin-retention-source-space = { $value } (vom Bereich)
admin-retention-source-default = { $value } (Vorgabe der Instanz)
admin-guests-count = { $count ->
    [0] Keine
    [one] 1 Gast
   *[other] { $count } Gäste
  }
admin-messages-count = { $count ->
    [0] Noch keine
    [one] 1 Nachricht
   *[other] { $count } Nachrichten
  }
admin-assign = Zuweisen
admin-assign-owner-hint = Dieser Kanal hat keinen Eigentümer. Wähle eines seiner Mitglieder; du musst selbst kein Mitglied sein.
admin-owner-candidate = Neuer Eigentümer
admin-owner-choose = Mitglied wählen
admin-owner-assigned = Eigentümer zugewiesen.
policy-no-limit = Keine Begrenzung
policy-server-default = Standard des Servers
policy-chars = { $count } Zeichen
policy-signin-hint = Gilt für alle. Sitzungen über dem Limit enden bei der nächsten Anfrage.
policy-mfa-hint = Tokens des Identitätsanbieters brauchen einen zweiten Faktor; lokale Konten einen Authenticator-Code.
policy-password = Kürzestes Passwort lokaler Konten
policy-password-hint = Nur für Konten, die in TeamCraft liegen, etwa lokale Gäste.
policy-call-recording-off-hint = Niemand kann in TeamCraft Anrufe aufzeichnen.
policy-call-recording-admins-hint = Eigentümer und Admins können aufzeichnen; alle im Anruf sehen das.
policy-call-recording-members-hint = Jedes Mitglied kann aufzeichnen, Gäste nicht.
policy-call-recording-recorder-bot-only-hint = Nur der Aufnahme-Bot nimmt auf. Die Aufnahmeknöpfe der Leute sagen, dass die Organisation mit ihrem Aufnahme-Bot aufnimmt.
policy-session-consequence-none = Man bleibt angemeldet, bis man sich abmeldet oder länger als unten erlaubt inaktiv ist.
policy-session-consequence = { $count ->
    [one] Alle melden sich einen Tag nach der Anmeldung neu an, egal was sie gerade tun.
   *[other] Alle melden sich { $count } Tage nach der Anmeldung neu an, egal was sie gerade tun.
  }
policy-idle-consequence-none = Niemand wird wegen Inaktivität abgemeldet.
policy-idle-consequence = { $count ->
    [one] Wer eine Minute lang nichts tut, wird abgemeldet.
   *[other] Wer { $count } Minuten lang nichts tut, wird abgemeldet.
  }
policy-recovery-approvals-consequence = { $count ->
    [one] Der Zugang wird wiederhergestellt, sobald ein Admin zustimmt.
   *[other] Der Zugang wird erst wiederhergestellt, wenn { $count } verschiedene Admins zugestimmt haben; so kann kein einzelner Admin ein Konto übernehmen.
  }
policy-guest-dm-consequence-default = Die Konfigurationsdatei des Servers entscheidet.
policy-guest-dm-consequence-nobody = Gäste können nicht zuerst schreiben. Sie antworten, wenn ihnen jemand schreibt.
policy-guest-dm-consequence-shared = Gäste können Personen zuerst schreiben, mit denen sie schon einen Kanal oder eine Unterhaltung teilen.
policy-guest-dm-consequence-anyone = Gäste können allen zuerst schreiben, die sie per Namen finden.
policy-guest-expiry-consequence-default = Die Konfigurationsdatei des Servers entscheidet, wann der Zugang eines neuen Gasts endet.
policy-guest-expiry-consequence-never = Ein neuer Gast behält den Zugang, bis ihn jemand entfernt.
policy-guest-expiry-consequence = { $count ->
    [one] Der Zugang eines neuen Gasts endet einen Tag nach der Einladung, sofern ihn kein Sponsor oder Admin verlängert.
   *[other] Der Zugang eines neuen Gasts endet { $count } Tage nach der Einladung, sofern ihn kein Sponsor oder Admin verlängert.
  }
policy-history-consequence-from_join = Wer zu einem neuen Kanal hinzukommt, liest nur, was danach geschrieben wird.
policy-history-consequence-full = Wer zu einem neuen Kanal hinzukommt, kann auch alles lesen, was vorher geschrieben wurde.
policy-guests = Gäste
policy-guest-domains-hint = Gäste können nur mit diesen Domains und deren Subdomains eingeladen werden. Leer: die Serverdatei entscheidet.
policy-guest-dm = Gäste dürfen Direktnachrichten beginnen mit
policy-guest-dm-nobody = Niemand (sie antworten nur)
policy-guest-dm-shared = Personen, mit denen sie eine Unterhaltung teilen
policy-guest-dm-hint = Mitglieder, Admins und Eigentümer können Gästen immer schreiben, und Gäste können dort antworten und in den Kanälen schreiben, zu denen sie hinzugefügt wurden.
policy-guest-expiry = Gastzugang endet nach
policy-guest-never = Nie
admin-people-title = Verzeichnis
admin-people-subtitle = Wie Namen erscheinen, welche Status es gibt und was Benachrichtigungen standardmäßig zeigen.
policy-directory = Verzeichnis und Datenschutz
policy-directory-hint = Was andere über eine Person sehen. Gäste sehen nie E-Mail-Adressen.
policy-name-format = Format des Anzeigenamens
policy-name-as_provided = Wie der Identitätsanbieter ihn liefert
policy-name-first_last = Vorname Nachname
policy-name-last_first = Nachname, Vorname
policy-name-username = Nur Benutzername
policy-full-name = Vollständigen Namen zeigen
policy-full-name-hint = Aus zeigt nur den Benutzernamen, falls vorhanden.
policy-show-email = E-Mail-Adressen für Mitglieder zeigen
policy-show-email-hint = In Verzeichnissuchen.
policy-name-override = Mitgliedern erlauben, ihren Namen zu ändern
policy-name-override-hint = Statt des Namens vom Identitätsanbieter. Wer ihn löscht, bekommt den Namen des Anbieters zurück; bereits gewählte Namen bleiben, bis sie gelöscht werden.
policy-avatar-source = Profilbilder
policy-avatar-source-user = Mitglieder laden ihr eigenes hoch
policy-avatar-source-identity_provider = Vom Identitätsanbieter
policy-avatar-source-hint = Vom Identitätsanbieter: Das Bild der Anmeldung (OIDC-Claim picture) oder der SCIM-Bereitstellung wird übernommen und angezeigt. Wer keins hat, behält das eigene Bild oder die Initialen.
policy-avatar-override = Mitgliedern erlauben, das Bild des Anbieters zu ersetzen
policy-avatar-override-hint = Dann wird ihr eigenes Bild angezeigt. Ohne diese Option können Mitglieder ihr Bild nur ändern, solange der Anbieter keins für sie hat.
policy-status = Status
policy-statuses = Status erlauben
policy-statuses-hint = Aus zeigt nur die Anwesenheit, ohne eigene Status oder „in einem Meeting“.
policy-custom-status = Eigene Status erlauben
policy-custom-status-hint = Aus lässt den Leuten nur die Vorgaben unten.
policy-away = Abwesend nach
policy-away-device = Geräte entscheiden
policy-presets = Status-Vorgaben
policy-presets-hint = Status, die man mit einem Klick wählt. Das Ende gilt, wenn man keines setzt.
policy-preset-add = Vorgabe hinzufügen
policy-preset-new = Neuer Status
policy-preset-remove = Diese Vorgabe entfernen
policy-notifications = Standard für Benachrichtigungen
policy-notifications-hint = Was eine Push-Benachrichtigung auf dem Sperrbildschirm zeigt. Das Empfangsgerät wendet es nach dem Öffnen der versiegelten Nutzlast an, der Push-Dienst erfährt also nie mehr.
policy-push-generic = Allgemein
policy-push-generic-hint = Nur „Neue Nachricht“.
policy-push-sender = Absender
policy-push-sender-hint = Wer wo geschrieben hat, nicht der Text.
policy-push-full = Vollständig
policy-push-full-hint = Absender, Unterhaltung und der Textanfang.
policy-auto-follow = Threads folgen, in denen man erwähnt wird
policy-auto-follow-hint = Der Standard für Leute, die nichts gewählt haben.
policy-threads = Threads
policy-threaded-view = Antworten in Threads erlauben
policy-threaded-view-hint = Aus macht den Workspace flach: der Server lehnt Thread-Antworten ab. Bestehende Threads bleiben lesbar.
admin-announcement-title = Ankündigung
admin-announcement-subtitle = Ein Banner über der App für alle, etwa für Wartung oder Neuigkeiten.
announcement-current = Gerade aktiv
announcement-none = Es wird keine Ankündigung angezeigt.
announcement-edit = Ankündigung verfassen
announcement-text = Text
announcement-count = { $count } von { $max } Zeichen
announcement-level = Wichtigkeit
announcement-level-info = Information
announcement-level-warning = Warnung
announcement-level-critical = Kritisch
announcement-expiry = Anzeigen für
announcement-no-expiry = Bis zum Entfernen
announcement-1h = 1 Stunde
announcement-1d = 1 Tag
announcement-expires = Endet { $time }
announcement-dismissible = Man kann sie wegklicken
announcement-preview = Vorschau
announcement-publish = Veröffentlichen
announcement-clear = Ankündigung entfernen
admin-instance-title = Server und Speicher
admin-instance-subtitle = Worauf diese Instanz läuft: Medienserver, Push, Speicher. Geheimnisse werden nicht angezeigt.
instance-loading = Status wird geladen …
instance-yes = Ja
instance-no = Nein
instance-never = Nie
instance-sfu = Medienserver (SFU)
instance-sfu-off = Nicht eingerichtet
instance-sfu-unknown = Eingerichtet, noch kein Bericht
instance-sfu-ok = Meldet sich
instance-sfu-silent = Seit einer Weile still
instance-sfu-registration = Meldet Anrufe an den Server
instance-sfu-controls = Host-Steuerung erreicht ihn
instance-sfu-contact = Letzter Kontakt
instance-sfu-calls = Laufende Anrufe
instance-sfu-hint = Eingerichtet in der Serverdatei unter [calls] und in der Umgebung des SFU. Siehe Admin-Handbuch.
instance-push = Push-Anbieter
instance-push-provider = Anbieter
instance-push-state = Zustand
instance-push-devices = Geräte
instance-push-last-success = Letzte Zustellung
instance-push-failures = Fehler
instance-push-endpoint-failures = An von Personen registrierten Endpunkten fehlgeschlagen (Web Push, UnifiedPush); diese markieren den Anbieter nie als fehlerhaft
instance-push-last-error = Letzter Fehler
instance-provider-webpush = Web Push (Browser)
instance-provider-fcm = FCM (Android)
instance-provider-unifiedpush = UnifiedPush
instance-provider-apns = APNs (iOS)
instance-push-active = Aktiv
instance-push-not-configured = Nicht eingerichtet
instance-push-failing = Fehlerhaft
instance-push-unknown = Unbekannt
instance-push-hint = Gezählt seit dem Start des Servers. Ein fehlerhafter Anbieter wurde vom Push-Dienst abgewiesen oder war nicht erreichbar; prüfe seine Zugangsdaten. Web Push und UnifiedPush senden an Endpunkte, die Personen registriert haben: deren Fehler stehen in Klammern und markieren den Anbieter nie als fehlerhaft.
instance-storage = Speicher
instance-storage-attachments = Anhänge
instance-storage-index = Suchindex-Segmente
instance-storage-hint = Verschlüsselte Objekte wie gespeichert; der Server kann nicht hineinsehen. Nutzung je Bereich ist nicht verfügbar.
instance-storage-off = Es ist kein Objektspeicher eingerichtet, Anhänge sind deshalb aus.
instance-telephony = Telefonie
instance-telephony-soon = SIP-Anschlüsse und die KI-Hotline sind noch nicht Teil dieses Servers.
instance-coming-soon = Demnächst
audit-filter-actor = Nach Person filtern
audit-all-actors = Alle
audit-filter-since = Von
audit-filter-until = Bis
audit-permissions-changed = Berechtigungen geändert
audit-moderation-changed = Moderation geändert
audit-announcement-changed = Ankündigung geändert
permission-create_post = Nachrichten schreiben
permission-create_post-hint = In einer Unterhaltung schreiben.
permission-add_reaction = Auf Nachrichten reagieren
permission-add_reaction-hint = Emoji-Reaktionen hinzufügen.
permission-remove_others_reactions = Reaktionen anderer entfernen
permission-remove_others_reactions-hint = Reaktionen anderer löschen.
permission-edit_others_posts = Nachrichten anderer bearbeiten
permission-edit_others_posts-hint = Ändern, was jemand anderes geschrieben hat.
permission-delete_others_posts = Nachrichten anderer löschen
permission-delete_others_posts-hint = Durch Löschen von Nachrichten moderieren.
permission-use_channel_mentions = @channel und @here nutzen
permission-use_channel_mentions-hint = Alle in einem Kanal benachrichtigen.
permission-use_group_mentions = Gruppen erwähnen
permission-use_group_mentions-hint = Eine Benutzergruppe benachrichtigen.
permission-create_poll = Umfragen erstellen
permission-create_poll-hint = Eine Umfrage in die Unterhaltung senden.
permission-manage_bookmarks = Lesezeichen verwalten
permission-manage_bookmarks-hint = Die Lesezeichenleiste eines Kanals bearbeiten.
permission-manage_members = Kanalmitglieder verwalten
permission-manage_members-hint = Personen hinzufügen und entfernen.
permission-manage_channel_roles = Kanalrollen verwalten
permission-manage_channel_roles-hint = Personen zu Kanaladmins machen.
permission-manage_channel_properties = Kanaleigenschaften ändern
permission-manage_channel_properties-hint = Name, Thema, Verlaufsregel.
permission-convert_channel_privacy = Kanäle öffentlich oder privat machen
permission-convert_channel_privacy-hint = Die Sichtbarkeit eines Kanals ändern.
permission-delete_channel = Kanäle löschen
permission-delete_channel-hint = Einen Kanal für alle löschen, mit Nachrichten und Dateien.
permission-create_dm = Direktnachrichten beginnen
permission-create_dm-hint = Eine Unterhaltung mit einer Person öffnen.
permission-create_group_dm = Gruppennachrichten beginnen
permission-create_group_dm-hint = Eine Unterhaltung mit wenigen Personen öffnen.
permission-create_channel = Kanäle erstellen
permission-create_channel-hint = In einem Bereich, dem die Person angehört.
permission-create_user_group = Benutzergruppen erstellen
permission-create_user_group-hint = Für Erwähnungen und Zugriff.
permission-manage_user_group_members = Gruppenmitglieder verwalten
permission-manage_user_group_members-hint = Personen in Gruppen hinzufügen und entfernen.
permission-invite_guest = Gäste einladen
permission-invite_guest-hint = Externe Personen in einen Bereich einladen.
permission-promote_guest = Gäste zu Mitgliedern machen
permission-promote_guest-hint = Einem Gast vollen Zugriff geben.
permission-demote_to_guest = Mitglieder zu Gästen machen
permission-demote_to_guest-hint = Ein bestehendes Konto einschränken.
permission-create_emoji = Eigene Emojis hinzufügen
permission-create_emoji-hint = Emojis hochladen.
permission-delete_others_emoji = Emojis anderer löschen
permission-delete_others_emoji-hint = Hochgeladene Emojis entfernen.
permission-manage_webhooks = Webhooks verwalten
permission-manage_webhooks-hint = Integrationen, die in Kanäle schreiben.
permission-create_bot = Bots erstellen
permission-create_bot-hint = Bridge-Konten registrieren.
permission-use_slash_commands = Slash-Befehle nutzen
permission-use_slash_commands-hint = Befehle im Eingabefeld ausführen.
permission-create_share_link = Freigabelinks erstellen
permission-create_share_link-hint = Externe eine Datei herunterladen lassen.
permission-read_audit_log = Audit-Log lesen
permission-read_audit_log-hint = Metadaten von Admin-Aktionen.
permission-manage_branding = Branding ändern
permission-manage_branding-hint = Name, Logo und Farben.
permission-create_space = Bereiche erstellen
permission-create_space-hint = Oberste Gruppen von Kanälen.
permission-manage_space_properties = Bereichseigenschaften ändern
permission-manage_space_properties-hint = Name und Einstellungen eines Bereichs.
permission-delete_space = Spaces löschen
permission-delete_space-hint = Einen Space für alle löschen, mit Kanälen, Nachrichten und Dateien.
permission-manage_space_members = Bereichsmitglieder verwalten
permission-manage_space_members-hint = Personen in einem Bereich hinzufügen und entfernen.
permission-manage_workspace = Workspace verwalten
permission-manage_workspace-hint = Alle Bereiche und Kanäle sehen (Metadaten).
permission-manage_users = Personen verwalten
permission-manage_users-hint = Personen deaktivieren, Geräte entfernen.
permission-sign_workspace = Richtlinie signieren
permission-sign_workspace-hint = Nur Eigentümer; nicht änderbar.

## Aktivität, zuletzt online und Anrufliste
policy-last-seen = Anzeigen, wann Personen zuletzt aktiv waren
policy-last-seen-hint = Jede Person kann ihre Zeit weiterhin in den Datenschutzeinstellungen verbergen.

## Getting started (empty workspace)
# Runtime settings: brands, mail, calendar and instance settings in the admin console
audit-brand-changed = Marke geändert
audit-mail-settings-changed = Mail-Einstellungen geändert
audit-calendar-settings-changed = Kalender-Einstellungen geändert
audit-settings-changed = Instanzeinstellungen geändert
audit-call-recording-started = Anrufaufzeichnung gestartet
audit-call-recording-stopped = Anrufaufzeichnung beendet
audit-team-calendar-created = Teamkalender erstellt
audit-team-calendar-deleted = Teamkalender gelöscht
audit-team-calendar-protection-changed = Schutz eines Teamkalenders geändert
audit-calendar-access-created = CalDAV-Zugang erstellt
audit-calendar-access-revoked = CalDAV-Zugang widerrufen
audit-left-behind-meeting-cancelled = Meeting eines ausgeschiedenen Mitglieds abgesagt
# Detail of an audit entry: devices in the call when the recording started.
audit-detail-recording-started = { $count ->
    [one] 1 Gerät im Anruf
   *[other] { $count } Geräte im Anruf
}
# Detail of an audit entry: how long the recording ran ($length like 12:34) and the most devices in the call.
audit-detail-recording-stopped = { $count ->
    [one] Dauer { $length }, 1 Gerät im Anruf
   *[other] Dauer { $length }, bis zu { $count } Geräte im Anruf
}
audit-detail-recording-left = { $count ->
    [one] Dauer { $length }, 1 Gerät im Anruf; das aufzeichnende Gerät hat den Anruf ohne Beenden verlassen
   *[other] Dauer { $length }, bis zu { $count } Geräte im Anruf; das aufzeichnende Gerät hat den Anruf ohne Beenden verlassen
}
admin-source-config = Aus der Konfigurationsdatei
admin-source-database = In der Konsole geändert
admin-save = Speichern
admin-save-unsaved = Ungespeicherte Änderungen
admin-save-saving = Wird gespeichert…
admin-save-saved = Gespeichert
admin-save-failed = Nicht gespeichert: { $reason }
admin-save-failed-unknown = Der Server hat die Änderung nicht bestätigt. Versuche es erneut.
admin-save-discard = Änderungen verwerfen
admin-reset-to-config = Auf Konfigurationsdatei zurücksetzen
admin-settings-loading = Einstellungen werden geladen …
admin-secrets-unavailable = Passwörter können nicht gespeichert werden: Der Server hat keinen Schlüssel für Geheimnisse. Richte zuerst den Abschnitt [secrets] in der Konfigurationsdatei ein.
admin-test-running = Test läuft …
admin-test-ok = Der Test war erfolgreich.
admin-test-failed = Der Test ist fehlgeschlagen: { $detail }
admin-error-required = Dieses Feld ist erforderlich.
admin-error-too-long = Dieser Text ist zu lang.
admin-error-host = Gib einen Hostnamen oder eine IP-Adresse ein, zum Beispiel smtp.example.com.
admin-error-port = Gib einen Port zwischen 1 und 65535 ein.
admin-error-email = Gib eine E-Mail-Adresse wie name@example.com ein.
admin-error-url = Gib einen Link ein, der mit https:// beginnt.
admin-error-domains = Gib Domainnamen wie example.com ein, einen pro Zeile.
admin-error-color = Gib eine Farbe wie #0b7f78 oder #fff ein.
admin-error-brand-id = Verwende 1 bis 32 Kleinbuchstaben, Ziffern oder Bindestriche.
admin-error-number = Gib eine nicht negative Zahl ein, die nicht zu groß ist.
admin-error-ids = Gib numerische IDs ein, eine pro Zeile.
admin-error-invalid = Diese Werte können so nicht gespeichert werden. Prüfe die Felder.
admin-error-image-type = Verwende ein Bild als PNG, JPEG, WebP, SVG oder ICO.
admin-error-image-size = Das Bild ist leer oder größer als erlaubt.
admin-error-image-unreadable = Das Bild konnte nicht gelesen werden.
admin-mail-title = Mailserver
admin-mail-subtitle = Der Mailserver für alles, was der Server selbst versendet: Einladungen, Aktivierungen, Zusammenfassungen und Meeting-Einladungen. Eine Marke kann einen eigenen Mailserver haben.
admin-mail-server = SMTP-Server
admin-mail-none = Es ist kein Mailserver eingerichtet, daher wird keine Mail gesendet.
admin-mail-host = Host
admin-mail-port = Port
admin-mail-security = Verbindungssicherheit
admin-mail-security-start-tls = STARTTLS (erforderlich)
admin-mail-security-tls = TLS von Beginn an (Port 465)
admin-mail-security-none = Keine (nur für einen Mail-Catcher auf demselben Rechner)
admin-mail-username = Benutzername
admin-mail-password = Passwort
admin-mail-password-hint = Wird nie wieder angezeigt. Leer lassen, um das gespeicherte Passwort zu behalten.
admin-mail-clear-password = Gespeichertes Passwort entfernen
admin-mail-from-address = Absenderadresse
admin-mail-from-address-hint = Wird für alle Mails verwendet, außer eine Marke hat einen eigenen Absender.
admin-mail-from-name = Absendername
admin-mail-status = Zustellung
admin-mail-never = Seit dem Serverstart nicht
admin-mail-last-success = Letzte erfolgreiche Mail
admin-mail-last-failure = Letzte fehlgeschlagene Mail
admin-mail-last-error = Antwort des Mailservers
admin-mail-test-hint = Der Test verwendet die gespeicherten Einstellungen. Speichere zuerst deine Änderungen.
admin-mail-test-to = Testmail senden an
admin-mail-test-send = Testmail senden
admin-mail-senders = Mail je Marke
admin-mail-senders-hint = Der Absender jeder Marke und der Mailserver, über den ihre Mails laufen. Beides änderst du in der Marke selbst.
admin-mail-sender-default = (Standard)
admin-mail-open-brands = Marken öffnen
admin-mail-brand-server = Mailserver
admin-mail-brand-server-instance = Mailserver der Instanz
admin-mail-brand-delivery-ok = Funktioniert
admin-mail-brand-delivery-failed = Fehlgeschlagen { $time }
admin-mail-brand-delivery-unknown = Noch keine Mail
admin-brands-own-mail = Eigener Mailserver
admin-brands-own-mail-hint = Mails dieser Marke laufen über diesen Server, mit dem oben eingestellten Absender. Fällt er aus, scheitert die Mail: Sie wird nie über den Mailserver der Instanz verschickt. Lass den Host leer, um den Mailserver der Instanz zu verwenden.
admin-brands-own-mail-active = Diese Marke verwendet ihren eigenen Mailserver.
admin-brands-own-mail-instance = Diese Marke verwendet den Mailserver der Instanz.
admin-brands-own-mail-needs-sender = Trage zuerst eine Absenderadresse für diese Marke ein und speichere sie: Ihr Mailserver sendet mit dieser Adresse.
admin-brands-own-mail-remove = Mailserver der Instanz verwenden
admin-brands-title = Marken
admin-brands-subtitle = Wie sich der Server unter jedem Hostnamen zeigt: Name, Farben, Bilder, Texte und Links. Marken aus der Konfigurationsdatei kannst du übernehmen, um sie hier zu bearbeiten.
admin-brands-list = Alle Marken
admin-brands-new = Neue Marke
admin-brands-name = Marke
admin-brands-default = Standard
admin-brands-overrides = Ersetzt die Konfigurationsdatei
admin-brands-view = Ansehen
admin-brands-edit = Bearbeiten
admin-brands-source-builtin = Eingebaut
admin-brands-source-config = Aus der Konfigurationsdatei
admin-brands-source-database = In der Datenbank
admin-brands-builtin-note = Die eingebaute Marke gilt, wenn keine andere Marke Standard ist. Sie kann nicht geändert werden.
admin-brands-config-note = Diese Marke stammt aus der Konfigurationsdatei und ist schreibgeschützt. Übernimm sie in die Datenbank, um sie hier zu bearbeiten.
admin-brands-id = Marken-ID
admin-brands-id-hint = Kleinbuchstaben, Ziffern und Bindestriche. Sie kann später nicht geändert werden.
admin-brands-display-name = Anzeigename
admin-brands-organization = Organisation
admin-brands-organization-hint = Wird in der Fußzeile der Anmeldeseite angezeigt. Optional.
admin-brands-is-default = Standardmarke
admin-brands-is-default-hint = Gilt für Hostnamen, die keine Marke beansprucht.
admin-brands-hosts = Hostnamen und Personen
admin-brands-hosts-hint = Nur Hostnamen, für die der Server eingerichtet ist, stehen zur Auswahl. Der zuerst gewählte ist die kanonische Adresse.
admin-brands-host-active = aktiv
admin-brands-host-used-by = von { $brand } verwendet
admin-brands-host-unused = nicht verwendet
admin-brands-host-not-served = wird von diesem Server nicht bedient
admin-brands-email-domains = E-Mail-Domains
admin-brands-email-domains-hint = Personen mit einer Adresse in diesen Domains haben diese Marke als Heimatmarke. Eine pro Zeile.
admin-brands-login = Anmeldeseite
admin-brands-title-en = Titel (Englisch)
admin-brands-title-de = Titel (Deutsch)
admin-brands-text-en = Text (Englisch)
admin-brands-text-de = Text (Deutsch)
admin-brands-links = Links
admin-brands-link-support = Support
admin-brands-link-documentation = Dokumentation
admin-brands-link-privacy = Datenschutz
admin-brands-link-terms = Nutzungsbedingungen
admin-brands-link-imprint = Impressum
admin-brands-link-download = Download-Seite der Apps
admin-brands-mail = Mail-Absender
admin-brands-mail-hint = Mails, die unter dieser Marke versendet werden. Ohne Adresse gilt der Standardabsender des Mailservers.
admin-brands-sender-name = Absendername
admin-brands-from-address = Absenderadresse
admin-brands-colors = Farben
admin-brands-colors-hint = Alle Farben sind optional. Leere Felder behalten die eingebaute Farbe.
admin-brands-colors-light = Helles Design
admin-brands-colors-dark = Dunkles Design
admin-brands-color-accent = Akzent
admin-brands-color-accent-strong = Akzent, kräftig
admin-brands-color-on-accent = Text auf Akzent
admin-brands-color-accent-soft = Akzent, dezent
admin-brands-color-sidebar = Seitenleiste
admin-brands-color-sidebar-current = Seitenleiste, aktueller Eintrag
admin-brands-color-chrome = Fensterleiste
admin-brands-color-picker = Farbe wählen
admin-brands-preview-button = Schaltfläche
admin-brands-preview-soft = Hervorhebung
admin-brands-contrast-on-accent = Kontrast des Textes auf dem Akzent: { $ratio }:1
admin-brands-contrast-default-text = Kontrast des Oberflächentextes auf dem Akzent: { $ratio }:1
admin-brands-contrast-warning = Unter 4,5:1, schwer lesbar.
admin-brands-themes = Farbschemata
admin-brands-themes-hint = Das Schema, das alle standardmäßig bekommen, und was sie daran ändern dürfen. Eine Auswahl, die diese Marke nicht zulässt, zeigt hier den Standard und bleibt gespeichert, weil eine andere Marke sie zulassen kann.
admin-brands-theme-default = Standardschema
admin-brands-theme-brand-colors = Farben der Marke
admin-brands-theme-own-colors = Eigene Farben
admin-brands-theme-contrast-hint = Farben, die schwer lesbar wären, werden in jedem Schema automatisch angepasst.
admin-brands-theme-allowed = Was alle wählen dürfen
admin-brands-theme-allow-custom = Eigene Farbschemata erlauben
admin-brands-theme-allow-all-presets = Alle Vorlagen, auch später hinzukommende
admin-brands-theme-allow-all-presets-hint = Ausschalten für ein festes Firmen-Design. Die Vorlagen zur Barrierefreiheit helfen Menschen mit Farbsehschwächen, behalte sie möglichst bei.
admin-brands-theme-allowed-hint = Nur diese Vorlagen stehen zur Wahl. Das Standardschema ist immer verfügbar.
admin-brands-images = Bilder
admin-brands-images-hint = PNG, JPEG, WebP, SVG oder ICO, höchstens { $max }.
admin-brands-images-unavailable = Bilder können nicht hochgeladen werden: Der Server hat keinen Objektspeicher eingerichtet.
admin-brands-slot-logo = Logo
admin-brands-slot-logo-dark = Logo, dunkles Design
admin-brands-slot-icon = App-Symbol
admin-brands-slot-icon-dark = App-Symbol, dunkles Design
admin-brands-slot-favicon = Favicon
admin-brands-slot-favicon-dark = Favicon, dunkles Design
admin-brands-slot-sso-icon = Symbol des Anmeldeanbieters
admin-brands-sso-label = Anmeldeanbieter
admin-brands-sso-label-hint = Steht auf der Anmeldeschaltfläche als „Anmelden mit …“, z. B. Microsoft. Leer: der Anzeigename.
admin-brands-image-set = Bild gesetzt
admin-brands-image-none = Kein Bild
admin-brands-image-delete = Entfernen
admin-brands-take-over = In die Datenbank übernehmen
admin-brands-take-over-hint = Kopiert die Marke in die Datenbank. Danach gilt die Version der Konsole statt der der Datei.
admin-brands-delete = Marke löschen
admin-brands-delete-restore = Löschen und Konfigurationsdatei wieder verwenden
admin-brands-delete-confirm = Zum Löschen erneut klicken
admin-brands-close = Schließen
admin-settings-title = Grenzen und Regeln
admin-settings-subtitle = Grenzen, Regeln und Mailtexte, für die früher die Konfigurationsdatei nötig war. Eine Gruppe, die du nicht änderst, behält die Werte der Datei.

## Key names in keyboard shortcuts (the caps shown on a keyboard)

## Settings: sections, search and rows (#327)
# Dateien-Ansicht und Einrichtungs-Checkliste (Issue #301)
admin-integrations-unavailable = Bots sind in diesem Build nicht verfügbar.
admin-integrations-title = Bots
admin-integrations-subtitle = Bot-Konten für die Integrations-Bridge: Logs, Monitoring-Alarme und CI-Ergebnisse in verschlüsselten Kanälen.
admin-integrations-name = Neuer Bot
admin-integrations-name-example = z. B. NAS-Bridge
admin-integrations-create = Bot anlegen
admin-integrations-hint = Ein Bot ist ein Gastkonto ohne Passwort. Hier anlegen, die Bridge mit seinem Token starten und den Bot danach in den Kanaleinstellungen unter Integrationen zu Kanälen hinzufügen.
admin-integrations-col-bot = Bot
admin-integrations-col-created = Angelegt
admin-integrations-col-status = Status
admin-integrations-empty = Noch keine Bots.
admin-integrations-active = Aktiv
admin-integrations-revoked = Widerrufen
admin-integrations-paused = Pausiert
admin-integrations-paused-hint = Die Person, die diesen Bot angelegt hat, wurde deaktiviert und kennt sein Token. Ein neues Token holt den Bot zurück.
admin-integrations-rotate = Neues Token
admin-integrations-picture = Bild
admin-integrations-picture-remove = Bild entfernen
admin-integrations-revoke = Widerrufen
admin-integrations-revoke-confirm = Endgültig widerrufen
admin-integrations-reveal-title = Token von { $name }
admin-integrations-reveal-once = Jetzt kopieren: Es wird nur einmal angezeigt und lässt sich später nicht nachschlagen. Ein neues Token ersetzt dieses sofort.
admin-integrations-token = Bot-Token (in /run/secrets/teamcraft-bridge-token speichern)
admin-integrations-config = Bridge-Konfiguration (teamcraft-bridge.toml)
admin-integrations-reveal-done = Ich habe es gespeichert
admin-integrations-next-steps = Danach: den Bot zu den Kanälen hinzufügen, die er bedient (Kanaleinstellungen, Integrationen), und die Bridge einmal starten, damit sie ihr Gerät einrichtet.

## Outgoing webhooks (docs/webhooks.md)
admin-webhooks-title = Webhooks
admin-webhooks-subtitle = Andere Systeme (Ticketsystem, CI, Chat-Ops) benachrichtigen, wenn Kanäle angelegt oder archiviert werden, Personen beitreten oder gehen, oder Anrufe beginnen und enden. Gesendet werden nur IDs und Zeiten: nie Namen oder Nachrichten und nichts über Direktnachrichten.
admin-webhooks-secret-title = Signaturschlüssel
admin-webhooks-secret-once = Jetzt kopieren: Er wird nur einmal angezeigt. Der Empfänger prüft damit den Header webhook-signature (Standard Webhooks). Ein neuer Schlüssel ersetzt diesen sofort.
admin-webhooks-secret = Schlüssel
admin-webhooks-secrets-unavailable = Webhooks brauchen einen Einstellungsschlüssel, um ihre Schlüssel zu speichern ([secrets] in der Konfigurationsdatei).
admin-webhooks-new = Neuer Webhook
admin-webhooks-url-hint = Die URL muss https nutzen und auf eine öffentliche Adresse zeigen; Adressen im eigenen Netz des Servers werden abgelehnt.
admin-webhooks-url-hint-private = Dieser Server erlaubt Ziele in privaten Netzen und unverschlüsseltes http ([webhooks] allow_private_targets).
admin-webhooks-create = Webhook hinzufügen
admin-webhooks-empty = Noch keine Webhooks.
admin-webhooks-status-on = Aktiv
admin-webhooks-status-off = Aus
admin-webhooks-status-failing = Fehlerhaft
admin-webhooks-queued = { $count ->
    [one] { $count } Ereignis wartet
   *[other] { $count } Ereignisse warten
  }
admin-webhooks-dropped = { $count ->
    [one] { $count } verworfen
   *[other] { $count } verworfen
  }
admin-webhooks-last-success = Zuletzt zugestellt
admin-webhooks-last-failure = Letzter Fehler
admin-webhooks-paused-until = Nächster Versuch
admin-webhooks-events = Ereignisse
admin-webhooks-edit = Bearbeiten
admin-webhooks-test = Test senden
admin-webhooks-test-ok = Das Testereignis wurde angenommen.
admin-webhooks-rotate = Neuer Schlüssel
admin-webhooks-rotate-warning = Der alte Schlüssel gilt sofort nicht mehr: Der Empfänger lehnt Anfragen ab, bis er den neuen hat.
admin-webhooks-rotate-confirm = Schlüssel ersetzen
admin-webhooks-deliveries = Zustellungen
admin-webhooks-deliveries-empty = Noch nichts gesendet.
admin-webhooks-delete = Löschen
admin-webhooks-delete-confirm = Mit wartenden Ereignissen löschen
admin-webhooks-col-time = Zeit
admin-webhooks-col-attempt = Versuch
admin-webhooks-col-result = Ergebnis
admin-webhooks-outcome-delivered = Zugestellt
admin-webhooks-outcome-retrying = Fehlgeschlagen, wird wiederholt
admin-webhooks-outcome-failed = Fehlgeschlagen, verworfen
admin-webhooks-url = URL
admin-webhooks-description = Beschreibung
admin-webhooks-description-hint = Optional: Wer die Ereignisse empfängt, für die Admins.
admin-webhooks-enabled = Ereignisse senden
admin-webhooks-error-description = Eine Zeile mit höchstens 200 Zeichen.
admin-webhooks-error-events = Mindestens ein Ereignis auswählen.
admin-webhooks-event-channel-created = Kanal angelegt
admin-webhooks-event-channel-archived = Kanal archiviert
admin-webhooks-event-channel-unarchived = Kanal wiederhergestellt
admin-webhooks-event-channel-deleted = Kanal gelöscht
admin-webhooks-event-member-joined = Mitglied beigetreten
admin-webhooks-event-member-left = Mitglied gegangen
admin-webhooks-event-call-started = Anruf begonnen
admin-webhooks-event-call-ended = Anruf beendet
admin-webhooks-event-health-alert_raised = Systemwarnung ausgelöst
admin-webhooks-event-health-alert_resolved = Systemwarnung beendet
admin-webhooks-event-ping = Test

## Notetaker (admin.md §3.7)
admin-import-title = Verlauf importieren
admin-import-subtitle = Verlauf aus einem anderen Chat: das Konto, mit dem sich das Import-Werkzeug anmeldet, und bis wann es importieren und Unterhaltungen beitreten darf.
import-e2ee-warning = Solange der Import läuft, ist das Import-Konto Mitglied der Unterhaltungen, in die es importiert, auch von Direktnachrichten und Notizen, und kann lesen, was dort geschrieben wird, bis alle dabei sind und es geht. In diesen Direktnachrichten sehen die Beteiligten einen Hinweis.
import-account = Import-Konto
import-account-none = Kein Import
import-account-hint = Ein Konto des Identitätsanbieters mit der Admin-Rolle, nur für den Import. Von ihm importierte Nachrichten zeigen ihren ursprünglichen Verfasser nur, solange es hier eingetragen ist.
import-until = Darf importieren bis
import-open = Der Import ist offen.
import-closed = Der Import ist geschlossen: Importierte Nachrichten behalten ihre Herkunft, Neues wird nicht importiert.
import-end = Import beenden
admin-notetaker-title = KI-Notetaker
admin-notetaker-subtitle = Ein KI-Teilnehmer, der zu Anrufen hinzugefügt werden kann: Er erstellt ein Transkript des Anrufs und schreibt Zusammenfassung und Transkript in die Unterhaltung des Anrufs.
notetaker-e2ee-warning = Anrufe mit dem Notetaker sind nicht Ende-zu-Ende-verschlüsselt, solange er dabei ist: Der Ton geht an den Notetaker und weiter an OpenRouter und den Anbieter des Modells. Alle im Anruf sehen, dass er dabei ist. Lies die Hinweise zur Auftragsverarbeitung im Admin-Handbuch (DSGVO), bevor du ihn einschaltest.
notetaker-enabled = Notetaker an
notetaker-enabled-hint = Er kann zu Anrufen hinzugefügt werden: Im Anruf fügt „Notetaker hinzufügen“ ihn bei Bedarf erst der Unterhaltung hinzu (Kanäle, in denen man Mitglieder verwaltet, und eigene Meetings). Beim Planen eines Meetings steht er als Erstes unter „Personen einladen“.
notetaker-bot = Notetaker-Konto
notetaker-bot-none = Bot-Konto wählen
notetaker-bot-hint = Lege unter Integrationen ein Bot-Konto an und starte teamcraft-notetaker mit seinem Token. Alle Apps zeigen dieses Konto als Notetaker.
notetaker-inviters = Wer ihn hinzufügen darf
notetaker-inviters-members = Mitglieder (keine Gäste)
notetaker-inviters-admins = Nur Admins
notetaker-anyone-stop = Alle dürfen ihn entfernen
notetaker-anyone-stop-hint = Alle in der Unterhaltung, auch Gäste, können ihn aus einem Anruf entfernen. Aus: nur wer ihn hinzugefügt hat, wer ihn hinzufügen darf, und Admins.
notetaker-models = Modelle und Sprache
notetaker-models-hint = Modell-IDs von OpenRouter (anbieter/modell). Die Voreinstellungen kosten etwa 0,22 USD pro Meeting-Stunde.
notetaker-transcription-model = Transkriptionsmodell
notetaker-summary-model = Modell für die Zusammenfassung
notetaker-language = Sprache von Transkript und Zusammenfassung
notetaker-language-auto = Automatisch
notetaker-language-de = Deutsch
notetaker-language-en = Englisch
notetaker-language-fr = Französisch
notetaker-language-es = Spanisch
notetaker-language-it = Italienisch
notetaker-language-nl = Niederländisch
notetaker-prompt = Anweisungen für die Zusammenfassung
notetaker-prompt-hint = Leer lassen für die eingebauten Anweisungen (Zusammenfassung, Entscheidungen, Aufgaben mit Verantwortlichen, offene Fragen). {"{"}language{"}"}, {"{"}date{"}"} und {"{"}participants{"}"} werden eingesetzt.
notetaker-zdr = Nur ohne Datenspeicherung
notetaker-zdr-hint = Anfragen gehen nur an Endpunkte, die keine Daten aufbewahren und nicht damit trainieren.
notetaker-key = OpenRouter-API-Schlüssel
notetaker-key-hint = Nur schreibbar: verschlüsselt auf dem Server gespeichert und nur an das Konto des Notetakers ausgegeben. Sein Fingerabdruck wird mit der Richtlinie signiert, der Notetaker nimmt also keinen anderen Schlüssel.
notetaker-key-stored = Auf dem Server ist ein Schlüssel gespeichert (seit { $date }).
notetaker-key-stored-undated = Auf dem Server ist ein Schlüssel gespeichert.
notetaker-key-not-stored = Auf dem Server ist kein Schlüssel gespeichert.
notetaker-key-no-secrets = Dieser Server kann keine Schlüssel speichern (kein Settings-Schlüssel): Trag den Schlüssel in die Konfiguration des Notetakers ein und gib ihn auch hier ein; dann wird nur sein Fingerabdruck signiert.
notetaker-key-signed = Signierter Fingerabdruck: { $fingerprint }…
notetaker-key-remove = Gespeicherten Schlüssel entfernen
notetaker-error-bot = Wähle das Konto des Notetakers, bevor du ihn einschaltest.
notetaker-error-key = Gib den OpenRouter-API-Schlüssel ein, bevor du den Notetaker einschaltest.
notetaker-error-model = Modell-IDs sehen aus wie anbieter/modell, kleingeschrieben.
notetaker-error-language = Wähle eine Sprache.
notetaker-error-prompt = Die Anweisungen sind leer oder länger als 8000 Zeichen.
notetaker-error-other = Diese Einstellungen lassen sich nicht signieren. Lade die Seite neu und versuche es noch einmal.

## Systemzustand (Issue #213)
admin-health-title = Systemzustand
admin-health-subtitle = Ob der Server, seine Dienste und seine Backups funktionieren. Nur Namen, Zustände und Zeiten: nichts aus einer Unterhaltung.
health-loading = Prüfungen werden geladen …
health-summary-ok = Alle Prüfungen sind in Ordnung.
health-summary-failing = { $count ->
    [one] Eine Prüfung schlägt fehl. Das ist noch keine Warnung.
   *[other] { $count } Prüfungen schlagen fehl. Das sind noch keine Warnungen.
}
health-summary-alerts = { $count ->
    [one] Eine Prüfung braucht Aufmerksamkeit.
   *[other] { $count } Prüfungen brauchen Aufmerksamkeit.
}
health-alerting-on = { $count ->
    [one] Warnungen sind an: Eine Prüfung muss eine Minute lang fehlschlagen, bevor Admins Bescheid bekommen.
   *[other] Warnungen sind an: Eine Prüfung muss { $count } Minuten lang fehlschlagen, bevor Admins Bescheid bekommen.
}
health-alerting-off = Warnungen sind aus. Die Prüfungen werden hier trotzdem angezeigt.
health-open-settings = In den Einstellungen ändern
health-checks = Prüfungen
health-checked = Geprüft { $when }.
health-not-checked = Noch nicht geprüft.
health-footnote = Diese Seite aktualisiert sich, wenn sich eine Warnung ändert, und alle 30 Sekunden, solange sie offen ist.
health-alerts = Warnungen
health-alerts-none = Seit dem Start des Servers gab es keine Warnungen.
health-alerts-hint = Admins und Eigentümer sehen neue Warnungen hier und im Menü Administration, per E-Mail, wenn das in den Einstellungen an ist, und über Webhooks, die Systemwarnungen abonniert haben. Die Liste beginnt neu, wenn der Server neu startet.
health-alert-open = Ausgelöst { $raised }, noch offen.
health-alert-resolved = Ausgelöst { $raised }, behoben { $resolved }.
health-failing-since = Schlägt fehl seit { $when }.
health-status-ok = In Ordnung
health-status-failing = Fehlerhaft
health-status-alert = Warnung
health-status-no-data = Noch keine Daten
health-status-not-configured = Nicht eingerichtet
health-detail-backup = Letztes Backup { $when }.
health-detail-report = Letzte Meldung { $when }.
health-detail-job = Zuletzt gelaufen { $when }.
health-detail-holiday-feed = Kopie abgerufen { $when }.
health-detail-job-not-yet = Seit dem Start des Servers noch nicht gelaufen.
health-detail-certificate = { $count ->
    [one] Noch ein Tag bis zum Ablauf.
   *[other] Noch { $count } Tage bis zum Ablauf.
}
health-detail-certificate-expired = Abgelaufen.
health-detail-disk = { $percent } % belegt.
health-detail-probe = Hat die letzte Prüfung in { $ms } ms beantwortet.
health-detail-loss = Paketverlust der schlechtesten 5 % der Anrufmessungen: { $percent } % oder mehr.
health-check-database = Datenbank
health-check-database-hint = Beantwortet die Abfragen des Servers.
health-check-object_storage = Objektspeicher
health-check-object_storage-hint = Speichert Anhänge. Der Server fragt ihn alle paar Sekunden an, auch wenn niemand hochlädt. Aus, wenn keiner eingerichtet ist.
health-check-identity_provider = Identitätsanbieter
health-check-identity_provider-hint = Meldet Personen an und beantwortet die Anfragen des Servers.
health-check-push_gateway = Push-Gateway
health-check-push_gateway-hint = Stellt die Weckrufe für die Store-Apps zu. Der Server fragt es regelmäßig an, auch wenn niemand einen Weckruf braucht. Aus, wenn keines eingerichtet ist.
health-check-push_service = Push-Dienste
health-check-push_service-hint = Die Dienste, an die der Server direkt sendet. Schlägt fehl, wenn der letzte Versuch eines Dienstes abgewiesen wurde.
health-check-media_server = Medienserver
health-check-media_server-hint = Meldet sich im Betrieb alle paar Sekunden beim Server.
health-check-media_udp_ipv4 = Medienserver erreichbar (IPv4)
health-check-media_udp_ipv4-hint = Der Server klopft am öffentlichen UDP-Port des Medienservers an wie eine App. Schlägt fehl, wenn nichts antwortet, meist weil eine Firewall ihn sperrt: Anrufe weichen dann auf den langsameren TCP-Weg aus. Aus ohne Anrufe oder wenn die Prüfungen in den Einstellungen aus sind.
health-check-media_udp_ipv6 = Medienserver erreichbar (IPv6)
health-check-media_udp_ipv6-hint = Dasselbe über IPv6. Aus, wenn der Medienserver keine IPv6-Adresse hat oder der Server selbst keine IPv6-Verbindung.
health-check-call_quality = Anrufqualität
health-check-call_quality-hint = Aus den Zahlen des Medienservers der letzten Minuten. Schlägt fehl, wenn Anrufe mehr Pakete verlieren als das Limit in den Einstellungen, oder wenn fast jeder Anruf über den TCP-Ausweichweg kommt, weil UDP gesperrt ist. Wenige Anrufe reichen für kein Urteil.
health-check-secret_expiry = Ablaufende Schlüssel
health-check-secret_expiry-hint = Die Schlüssel des Servers, die ablaufen und deren Ablauf er lesen kann: der Schlüssel des FCM-Dienstkontos und das Client-Secret beim Identitätsanbieter. Schlägt fehl, wenn einer innerhalb des Limits in den Einstellungen abläuft. Aus, wenn keiner davon eingerichtet ist.
health-check-oidc_sync = Abgleich mit dem Identitätsanbieter
health-check-oidc_sync-hint = Gleicht die Personen regelmäßig mit dem Identitätsanbieter ab. Überfällig nach der eingestellten Zahl verpasster Läufe, standardmäßig drei.
oidc-sync-title = Abgleich mit dem Identitätsanbieter
settings-group-mappings = Gruppen des Identitätsanbieters
settings-group-mappings-hint = Mitglieder einer Gruppe beim Identitätsanbieter treten diesen Spaces und darin diesen öffentlichen Kanälen bei, jeweils einmal, beim nächsten Lauf des Abgleichs. Wer die Gruppe verlässt, wird nicht entfernt.
settings-group-mappings-rule = Regel
settings-group-mappings-path = Gruppenpfad
settings-group-mappings-path-error = Den Pfad der Gruppe eingeben, zum Beispiel /engineering.
settings-group-mappings-spaces = Spaces
settings-group-mappings-spaces-error = Mindestens einen Space wählen.
settings-group-mappings-channels = Öffentliche Kanäle dieser Spaces (optional)
settings-group-mappings-add = Regel hinzufügen
settings-group-mappings-remove = Regel entfernen
provider-events-title = Ereignisse des Identitätsanbieters
provider-events-hint = Mit einem Secret kann der Identitätsanbieter Änderungen (Person deaktiviert, Rolle oder Gruppe geändert) an POST /api/v1/identity-provider/events melden, mit dem Header „Authorization: Bearer“ und dem Secret. Der Abgleich läuft dann binnen Sekunden statt erst beim nächsten Intervall. Die Meldung startet nur einen Lauf: Der Abgleich liest den Provider selbst.
provider-events-needs-sync = Ereignisse starten nur den Abgleich, und der läuft auf dieser Instanz nicht.
provider-events-off = Aus: Änderungen kommen mit dem nächsten Intervall des Abgleichs an.
provider-events-none-yet = An. Noch kein Ereignis eingegangen.
provider-events-last = An. Letztes Ereignis { $when }.
provider-events-secret-once = Jetzt kopieren: Es wird nur einmal angezeigt. Im Event-Listener des Identitätsanbieters eintragen. Ein neues Secret ersetzt dieses sofort.
provider-events-create = Secret erstellen
provider-events-rotate = Neues Secret
provider-events-delete = Ausschalten
provider-events-delete-question = Ereignisse ausschalten? Meldungen des Providers werden abgelehnt; der Abgleich läuft weiter im Intervall.
provider-events-delete-yes = Ausschalten
scim-title = SCIM-Provisionierung
scim-hint = Identitätsanbieter, die Konten und Gruppen übertragen, etwa per SCIM, nutzen diese Basis-URL und einen hier erstellten Token.
scim-base-url = Basis-URL
scim-loading = SCIM-Clients werden geladen…
scim-empty = Noch kein SCIM-Client.
scim-limit-reached = { $count ->
    [one] Höchstens { $count } SCIM-Client. Widerrufe einen, um einen weiteren hinzuzufügen.
   *[other] Höchstens { $count } SCIM-Clients. Widerrufe einen, um einen weiteren hinzuzufügen.
  }
scim-token = Token
scim-token-once = Jetzt kopieren: Er wird nur einmal angezeigt. Im Identitätsanbieter als Bearer-Token eintragen. Ein neuer Token ersetzt diesen sofort.
scim-client-attribute = Anmelde-Subjekt: { $attribute }
scim-client-users = { $count ->
    [one] { $count } Konto
   *[other] { $count } Konten
  }
scim-client-groups = { $count ->
    [one] { $count } Gruppe
   *[other] { $count } Gruppen
  }
scim-client-last-used = Zuletzt genutzt { $when }
scim-client-never-used = Noch nicht genutzt
scim-client-token-rotated = Token vom { $date }
scim-rotate = Neuer Token
scim-rotate-question = Neuen Token erstellen? Der aktuelle funktioniert sofort nicht mehr.
scim-rotate-yes = Neuen Token erstellen
scim-revoke = Widerrufen
scim-revoke-question = Diesen Client widerrufen? Sein Token funktioniert nicht mehr; die Konten, die er angelegt hat, bleiben.
scim-revoke-yes = Widerrufen
scim-new = Neuer SCIM-Client
scim-name = Name
scim-name-hint = Woran du ihn erkennst, zum Beispiel der Name der Anwendung im Identitätsanbieter.
scim-error-name = Gib einen Namen mit höchstens 100 Zeichen ein.
scim-attribute = Identitätsattribut
scim-attribute-hint = Das SCIM-Attribut, das dem Anmelde-Subjekt (sub) entspricht, damit die erste Anmeldung das von SCIM angelegte Konto findet.
scim-attribute-external-id-hint = Okta und Anbieter, die dort ihre eigene Benutzer-ID senden.
scim-attribute-user-name-hint = Wenn der Benutzername das Anmelde-Subjekt ist.
scim-create = Client hinzufügen
oidc-sync-not-configured = Nicht eingerichtet. Ohne ihn behält eine beim Identitätsanbieter gesperrte Person ihren Zugang, bis ihre Anmeldung endet. Setze oidc.sync.client_secret: für den Betrieb ist er erforderlich.
oidc-sync-switched-off = Durch oidc.sync.is_enabled = false ausgeschaltet. Eine beim Identitätsanbieter gesperrte Person behält ihren Zugang, bis ihre Anmeldung endet. Für den Betrieb ist er erforderlich.
oidc-sync-dry-run = Probelauf: Der Abgleich meldet nur, was er ändern würde, und ändert nichts.
oidc-sync-stale = { $count ->
    [one] Der Abgleich ist seit mehr als einem Intervall nicht gelaufen. Prüfe den Identitätsanbieter und das Dienstkonto.
   *[other] Der Abgleich ist seit mehr als { $count } Intervallen nicht gelaufen. Prüfe den Identitätsanbieter und das Dienstkonto.
}
oidc-sync-held = { $count ->
    [one] Die Sicherheitsbremse hält 1 Deaktivierung zurück.
   *[other] Die Sicherheitsbremse hält { $count } Deaktivierungen zurück.
}
oidc-sync-held-hint = Das sieht eher nach einem Fehler beim Identitätsanbieter aus als nach Personen, die gehen. Prüfe zuerst den Anbieter: War es ein Fehler, behebe ihn dort, dann leert sich diese Liste von selbst. Andere Abgänge werden weiterhin wie gewohnt deaktiviert.
oidc-sync-leavers-held = { $count ->
    [one] Diese App hat ihr Tageslimit automatischer Entfernungen erreicht: { $count } weitere ausgeschiedene Person wartet, bis ein Admin sie aus allen Chats entfernt.
   *[other] Diese App hat ihr Tageslimit automatischer Entfernungen erreicht: { $count } weitere ausgeschiedene Personen warten, bis ein Admin sie aus allen Chats entfernt.
  }
oidc-sync-confirm = Diese Deaktivierungen bestätigen
oidc-sync-confirm-question = { $count ->
    [one] Diese Person jetzt deaktivieren? Ihre Sitzungen enden sofort. Das wird rückgängig gemacht, sobald der Identitätsanbieter sie wieder freigibt.
   *[other] Diese { $count } Personen jetzt deaktivieren? Ihre Sitzungen enden sofort. Das wird rückgängig gemacht, sobald der Identitätsanbieter sie wieder freigibt.
}
oidc-sync-confirm-yes = Ja, deaktivieren
oidc-sync-confirmed = Bestätigt
oidc-sync-cause-removed = beim Identitätsanbieter entfernt
oidc-sync-cause-disabled = beim Identitätsanbieter gesperrt
oidc-sync-cause-no-role = keine TeamCraft-Rolle mehr beim Identitätsanbieter
oidc-sync-cause-other = anderer Grund
oidc-sync-never-ran = Noch nicht gelaufen.
oidc-sync-last-run = Letzter Lauf
oidc-sync-outcome = Ergebnis
oidc-sync-changes-title = Änderungen
oidc-sync-duration = { $when }, Dauer { $seconds } s
oidc-sync-outcome-ok = Abgeschlossen
oidc-sync-outcome-partial = Mit Fehlern abgeschlossen: Einige Änderungen sind fehlgeschlagen und werden beim nächsten Lauf wiederholt
oidc-sync-outcome-held = Abgeschlossen, Sicherheitsbremse aktiv
oidc-sync-outcome-dry-run = Als Probelauf abgeschlossen
oidc-sync-outcome-failed = Fehlgeschlagen, es wurde nichts geändert
oidc-sync-error-unreachable = Der Identitätsanbieter hat nicht geantwortet.
oidc-sync-error-refused = Der Identitätsanbieter hat das Dienstkonto abgelehnt.
oidc-sync-error-invalid = Der Identitätsanbieter hat eine unerwartete Antwort geschickt.
oidc-sync-error-no-users = Der Identitätsanbieter hat keine Personen aufgelistet.
oidc-sync-error-database = Die Datenbank hat abgelehnt.
oidc-sync-failures = { $count } Fehlschläge in Folge.
oidc-sync-changes = { $deactivated } deaktiviert, { $reactivated } reaktiviert, { $roles } Rollenänderungen, { $groups } Gruppenänderungen, { $created } Konten vor der ersten Anmeldung angelegt, { $deleted } nie angemeldet und entfernt, { $failed } fehlgeschlagen
oidc-sync-unfinished = { $count ->
    [one] 1 Deaktivierung wird noch abgeschlossen; der Zugang ist bereits gesperrt.
   *[other] { $count } Deaktivierungen werden noch abgeschlossen; der Zugang ist bereits gesperrt.
}
oidc-sync-pending-removals = { $count ->
    [one] 1 deaktiviertes Konto hat noch Geräte in Verschlüsselungsgruppen. Nur „Aus allen Chats entfernen“ durch einen Admin nimmt sie heraus.
   *[other] { $count } deaktivierte Konten haben noch Geräte in Verschlüsselungsgruppen. Nur „Aus allen Chats entfernen“ durch einen Admin nimmt sie heraus.
}
oidc-sync-open-users = Personen öffnen
oidc-sync-preview = Prüfen, was ein Lauf ändern würde
oidc-sync-preview-title = Was ein Lauf jetzt ändern würde
oidc-sync-preview-summary = { $deactivate } deaktiviert, { $held } zurückgehalten, { $reactivate } reaktiviert, { $roles } Rollenänderungen, { $created } Konten vor der ersten Anmeldung angelegt. Ein Lauf darf { $allowed } von { $active } aktiven Personen deaktivieren.
health-detail-held = { $count ->
    [one] 1 Deaktivierung wartet auf eine Entscheidung.
   *[other] { $count } Deaktivierungen warten auf eine Entscheidung.
}
health-check-oidc_sync_brake = Abgleich mit dem Identitätsanbieter: Sicherheitsbremse
health-check-oidc_sync_brake-hint = Hält Deaktivierungen zurück, wenn ein Lauf zu viele Personen auf einmal deaktivieren würde. Schlägt an, solange welche auf eine Entscheidung warten.
health-check-retention = Aufbewahrungsjob
health-check-retention-hint = Löscht, was seine Aufbewahrungsfrist überschritten hat. Überfällig nach drei verpassten Läufen.
health-check-partition_maintenance = Nachrichten-Partitionen
health-check-partition_maintenance-hint = Legt den Speicher für die kommenden Monate im Voraus an. Überfällig nach drei verpassten Läufen.
health-check-backup = Backup
health-check-backup-hint = Wird vom Deployment gemeldet. Schlägt fehl, wenn das letzte Backup älter ist als das Limit in den Einstellungen.
health-check-certificate = Zertifikat
health-check-certificate-hint = Wird vom Deployment gemeldet. Schlägt fehl, wenn das ausgelieferte Zertifikat innerhalb des Limits in den Einstellungen abläuft.
health-check-disk_space = Speicherplatz
health-check-disk_space-hint = Vom Server gemessen und, wo es das tut, vom Deployment gemeldet; die vollere Platte zählt. Schlägt fehl, wenn sie voller ist als das Limit in den Einstellungen.
health-check-holiday_feed = Feiertags-Feed
health-check-holiday_feed-hint = Der iCalendar-Feed mit Feiertagen aus den Einstellungen. Schlägt fehl, wenn seine Kopie älter ist als das Limit dort oder noch kein Abruf geklappt hat. Aus ohne Feed.
policy-owners-hint = Eigentümer halten den Workspace in Ordnung, und ihre Apps signieren die Admin-Liste und diese Richtlinie von selbst. Behalte mindestens zwei: Verlässt der einzige Eigentümer die Organisation oder verliert alle Geräte und das Wiederherstellungs-Kit, kann niemand den Workspace mehr verwalten. Um einen Eigentümer zu ersetzen, füge zuerst den neuen hinzu.
roster-by-hand = Admin-Liste von Hand ändern
roster-signing-no-role-claim = Rollen können dem Identitätsanbieter noch nicht von selbst folgen, weil seine ID-Tokens sie nicht dort enthalten, wo dieser Workspace sie liest. Dein Betreiber muss den Rollen-Mapper hinzufügen, oder, wenn der Provider die Rollen in einem anderen Claim nennt, trägst du ihn unten unter „Einstellungen zum Identitätsanbieter“ ein; siehe „Role signing“ in der Betriebsanleitung. Bis dahin änderst du Rollen unten von Hand.
roster-signing-no-key-claim = Rollen können dem Identitätsanbieter noch nicht von selbst folgen, weil er das Attribut mit den Identitätsschlüsseln nicht speichert. Dein Betreiber muss es einrichten; siehe „Role signing“ in der Betriebsanleitung. Bis dahin änderst du Rollen unten von Hand.
roster-signing-provider-changed-detail = Die Anmeldung dieser App kommt von { $issuer }, nicht von dem Identitätsanbieter, dem der Workspace vertraut, daher ändern sich Rollen nicht von selbst. Wenn ihr absichtlich gewechselt habt, wähle unten „Dem Provider vertrauen, bei dem ich mich als Nächstes anmelde“.
policy-role-signing = Wer Rollenänderungen signiert
policy-role-signing-automatic = Die Apps der Eigentümer, nach dem Identitätsanbieter (empfohlen)
policy-role-signing-manual = Ein Eigentümer, von Hand
policy-role-signing-hint = Automatisch heißt: Wer den Identitätsanbieter kontrolliert, kann Admins ernennen, soweit er sich ohnehin als diese Personen anmelden kann. Alte Inhalte können Admins so oder so nicht lesen. Von Hand muss ein Eigentümer hier jede Änderung bestätigen.
policy-key-attestation = Schlüssel der Kollegen
policy-key-attestation-optional = Vom Identitätsanbieter bestätigt, wo möglich (empfohlen)
policy-key-attestation-required = Nur vom Identitätsanbieter bestätigte Schlüssel
policy-key-attestation-hint = Apps prüfen beim Identitätsanbieter, dass der Schlüssel eines Kollegen zu ihm gehört, damit ein kompromittierter Server keinen falschen unterschieben kann. Vorerst gilt das für Eigentümer und Admins, deren Provider-Konten die Apps der Eigentümer signiert haben; den Schlüsseln anderer Mitglieder wird in jedem Fall bei der ersten Nutzung vertraut. „Nur bestätigte Schlüssel“ lehnt unbestätigte Schlüssel von Eigentümern und Admins ab. Schlüssel, denen Apps schon vertraut haben, bleiben vertraut.
policy-role-owner-name = Eigentümer-Rolle beim Identitätsanbieter
policy-role-admin-name = Admin-Rolle beim Identitätsanbieter
policy-role-names-hint = Die Client-Rollen, die jemanden zum Eigentümer oder Admin machen. Ändere sie nur, wenn dein Identitätsanbieter andere Namen verwendet.
policy-role-name-empty = Gib den Namen der Rolle ein. Leer gespeichert gilt wieder der übliche Name.
policy-roles-claim = Claim mit den Rollen
policy-roles-claim-hint = Wo die ID-Tokens des Identitätsanbieters die Rollen nennen, als Claim-Namen mit Punkten getrennt, zum Beispiel groups. Leer gelassen gelten die Client-Rollen (Keycloak). Welchen Claim der Server liest, weiß dein Betreiber.
policy-roles-claim-unusable = Dieser Claim nennt die Person, nicht ihre Rollen, daher wird keine Rolle daraus gelesen. Gib einen Claim ein, den nur der Identitätsanbieter setzt, oder lass das Feld leer.
policy-role-provider = Vertrauter Identitätsanbieter: { $issuer }
policy-role-provider-reset = Dem Provider vertrauen, bei dem ich mich als Nächstes anmelde
policy-role-provider-details = Einstellungen zum Identitätsanbieter
roster-signing-reported-gone = Der Server meldet, dass { $names } keine Admin-Rolle mehr hat. Wenn der Identitätsanbieter nichts anderes sagt, verschwindet die Person in einigen Tagen von der Admin-Liste, immer eine nach der anderen. Wenn das falsch ist, prüfe den Server: Mehr ist nicht nötig.
roster-signing-awaiting-owner = Der Identitätsanbieter macht dich zum Eigentümer. Das gilt, sobald die App eines anderen Eigentümers geöffnet war. Ist kein anderer Eigentümer mehr da, bitte deinen Betreiber, dem früheren Eigentümer die Rolle kurz zurückzugeben.

# Contradictions about people and the owner's correction of a member's account (issue #1880)
roster-signing-contradictory-roles = Was der Identitätsanbieter oder der Server über { $names } sagt, passt nicht zur Admin-Liste. Prüfe die Rolle beim Provider und ändere sie bei Bedarf unten unter „Admin-Liste von Hand ändern“.
roster-signing-contradictory-accounts = Das beim Identitätsanbieter vermerkte Konto von { $names } ist nicht das, mit dem sich ihre App anmeldet, daher können die Apps der Kollegen ihren Schlüssel nicht bestätigen. Vielleicht ist ein anderes Konto zuerst durchgekommen, oder ihr Konto beim Provider hat sich geändert. Frag nach, welches Konto ihres ist, und vergiss dann das vermerkte.
roster-forget-account = Vermerktes Konto vergessen
roster-forget-confirm-title = Das für { $name } vermerkte Konto vergessen?
roster-forget-confirm-what = Der Schlüssel bleibt unbestätigt, bis sich die App der Person das nächste Mal anmeldet; dann wird das Konto vermerkt, mit dem sie sich anmeldet. Kein Konto von vor jetzt kann für sie wieder vermerkt werden.
roster-forget-confirm-close = Wenn das vermerkte Konto nicht ihres ist, schließe es auch beim Identitätsanbieter, sonst kann es es mit einer neuen Anmeldung wieder versuchen.
roster-forget-confirm = Konto vergessen
roster-account-noted = Vermerktes Konto:
roster-account-signing-in = Meldet sich an mit:
roster-account-unseen = auf diesem Gerät nicht gesehen
roster-account-id = ID { $id }

policy-scheduled = Geplante Nachrichten
policy-scheduled-hint = Der Server hebt sie verschlüsselt auf und gibt sie zu ihrer Zeit frei, egal ob die Geräte der Verfassenden an sind. Er setzt diese Regel durch.
policy-scheduled-enabled = Nachrichten dürfen geplant werden
policy-scheduled-enabled-hint = Aus: „Später senden“ verschwindet, und schon geplante Nachrichten gehen nicht von selbst raus: Sie warten, bis ihre Besitzer sie senden oder verwerfen.
policy-scheduled-horizon = Wie weit im Voraus
policy-scheduled-cap = Wartende Nachrichten pro Person
admin-channel-restore = Wiederherstellen
admin-channel-archive-confirm = Diesen Kanal für alle archivieren? Mitglieder können ihn weiter lesen, aber niemand kann schreiben, und er verschwindet aus ihren Listen. Nichts wird gelöscht, und du kannst ihn hier wiederherstellen.
admin-guests-filter = Anzeigen
admin-guests-filter-all = Alle Gäste
admin-guests-filter-expiring = Laufen bald ab
admin-guests-filter-no-sponsor = Ohne Betreuung
admin-guests-filter-never = Nie angemeldet
admin-guests-sponsor-placeholder = Nach Paten suchen …
admin-guests-any = Alle
admin-guests-bulk = Ausgewählte Gäste
admin-guests-selected = { $count ->
    [one] { $count } Gast ausgewählt
   *[other] { $count } Gäste ausgewählt
}
admin-guests-select = { $name } auswählen
admin-guests-remove = Entfernen
admin-guests-remove-confirm = { $count ->
    [one] Diesen Gast jetzt entfernen? Der Zugang zum Space und seinen Kanälen endet, die betreuende Person wird nicht benachrichtigt. Nachrichten bleiben nach den Aufbewahrungsregeln erhalten.
   *[other] Diese { $count } Gäste jetzt entfernen? Der Zugang zum Space und seinen Kanälen endet, die betreuenden Personen werden nicht benachrichtigt. Nachrichten bleiben nach den Aufbewahrungsregeln erhalten.
}
admin-guests-never = Nie angemeldet
admin-guests-no-sponsor = Keine Betreuung
admin-guests-no-expiry = Nie
policy-guest-notices = Hinweise, bevor der Zugang eines Gastes endet
policy-guest-notices-hint = Der Gast, die betreuende Person und die Admins des Space bekommen einen Hinweis in der App. Der Gast und die betreuende Person bekommen außerdem eine E-Mail, die weder Gast noch Space nennt.
policy-guest-notices-default = 14 und 3 Tage vorher
policy-guest-notices-long = 30, 14 und 3 Tage vorher
policy-guest-notices-short = 7 Tage und 1 Tag vorher
policy-guest-notices-off = Keine Hinweise
policy-guest-sponsor-extension = Wie weit Betreuende einen Gast verlängern dürfen
policy-guest-sponsor-extension-hint = Ab heute. Für Admins gibt es keine Grenze.
policy-guest-sponsor-none = Betreuende dürfen nicht verlängern
policy-guest-sponsor-days = { $count ->
    [one] Bis zu { $count } Tag
   *[other] Bis zu { $count } Tage
}
audit-guest-extended = Gast verlängert
audit-guest-sponsor-changed = Betreuung von Gästen geändert
audit-channel-restored = Kanal wiederhergestellt
admin-guests-skipped = { $count ->
    [one] Einer davon läuft nie ab und wird beim Verlängern ausgelassen.
   *[other] { $count } davon laufen nie ab und werden beim Verlängern ausgelassen.
}

## Problemmeldungen (docs/bug-reports.md)
policy-bug-reports = Problemmeldungen
policy-bug-reports-hint = „Problem melden“ sendet die Beschreibung einer Person, ein optionales Bildschirmfoto und das aktuelle Protokoll der App Ende-zu-Ende-verschlüsselt als Direktnachricht. Wähle, wer sie erhält.
policy-bug-reports-admins = Eigentümer und Admins
policy-bug-reports-admins-hint = Alle mit einer Rolle in der signierten Admin-Liste des Workspace. Nichts einzurichten.
policy-bug-reports-named = Diese Personen
policy-bug-reports-named-hint = Zum Beispiel die Personen, die TeamCraft betreuen. Solange du niemanden wählst, gehen Meldungen an Eigentümer und Admins.
policy-bug-reports-chosen = Empfänger von Problemmeldungen

## Inaktive Kanäle und ungenutzte Gastkonten (Issue #212)
policy-guest-deactivate = Lokales Gastkonto deaktivieren, nachdem sein letzter Space endete
policy-guest-deactivate-never = Nie
policy-guest-deactivate-hint = Gilt für Gäste mit eigenem Passwort, die keinem Space mehr angehören. Das Konto wird nur deaktiviert, nicht gelöscht, und ein Admin kann es wieder aktivieren.
policy-inactivity = Inaktive Kanäle
policy-inactivity-hint = Der Server sieht nur, wann die letzte Nachricht gespeichert wurde, nie ihren Inhalt. Standardmäßig aus: Nichts wird angekündigt, archiviert oder gelöscht, bis du es einschaltest.
policy-inactivity-enable = Kanäle im Blick behalten, in denen niemand schreibt
policy-inactivity-enable-hint = Die Verantwortlichen eines ruhigen Kanals bekommen zuerst eine E-Mail. Der Kanal wird später nur archiviert, wenn niemand darin schreibt oder ihn offen hält. Kanäle, bei denen niemand benachrichtigt werden kann, bleiben unberührt.
policy-inactivity-notice = Verantwortliche informieren nach so langer Zeit ohne Nachricht
policy-inactivity-archive = Nach dem Hinweis archivieren
policy-inactivity-archive-hint = Archivierte Kanäle bleiben lesbar, und ein Admin kann sie wiederherstellen. Bei „Nur Hinweise“ wird nichts archiviert.
policy-inactivity-notice-only = Nur Hinweise, nie archivieren
policy-inactivity-snooze = „Offen halten“ gilt für
policy-inactivity-limit = Höchstens so viele Kanäle pro Durchlauf
policy-inactivity-limit-hint = Eine Sicherung für Hinweise, Archivieren und Löschen, je stündlichem Durchlauf. Das Audit-Log zeigt, wenn sie etwas zurückgehalten hat.
policy-inactivity-channels = { $count ->
    [one] { $count } Kanal
   *[other] { $count } Kanäle
  }
policy-inactivity-delete = Kanäle löschen, die die Regel archiviert hat
policy-inactivity-delete-never = Nie
policy-inactivity-delete-hint = Der einzige Weg, auf dem diese Regel Nachrichten löscht. Gelöscht werden nur Kanäle, die sie selbst archiviert hat und die niemand wiederhergestellt hat; die Verantwortlichen werden 7 Tage vorher gewarnt. Nicht rückgängig zu machen.
admin-inactivity-notified = Die Verantwortlichen wurden informiert, dass dieser Kanal ruhig ist.
admin-inactivity-archive-on = Wird am { $date } archiviert, sofern niemand darin schreibt oder ihn offen hält.
admin-inactivity-archived = Automatisch archiviert, weil er ruhig war.
admin-inactivity-delete-on = Wird am { $date } gelöscht, sofern ihn niemand wiederherstellt oder die Löschung verschiebt.
admin-inactivity-kept-open = Bleibt offen bis { $date }.
admin-inactivity-keep-open = Offen halten
admin-inactivity-postpone-delete = Löschung verschieben
audit-inactivity-notice = Verantwortliche über ruhigen Kanal informiert
audit-channel-auto-archived = Ruhiger Kanal archiviert
audit-channel-auto-deleted = Archivierter Kanal gelöscht
audit-inactivity-snoozed = Kanal offen gehalten
audit-inactivity-limited = Durchlauf der Inaktivitätsregel an der Grenze gestoppt
audit-legal-hold-placed = Aufbewahrungsanordnung (Legal Hold) gesetzt
audit-legal-hold-released = Aufbewahrungsanordnung (Legal Hold) aufgehoben
audit-audit-exported = Audit-Protokoll exportiert
legal-hold-title = Aufbewahrungsanordnung (Legal Hold)
legal-hold-intro = Eine gehaltene Unterhaltung behält alles: Die Aufbewahrungsfristen löschen keine Nachrichten und Dateien, niemand kann sie löschen, und eine Nachricht, die ihr Verfasser löscht, bleibt verborgen auf dem Server, bis die Anordnung aufgehoben ist. Halte einen Kanal oder eine Person: Dann gilt die Anordnung für jede Unterhaltung, in der sie ist, auch für ihre Direktnachrichten und Gruppen. Alle Mitglieder sehen, dass die Unterhaltung gehalten wird, mit dem Aktenzeichen. Nur Eigentümer setzen und heben Anordnungen auf; ihre App signiert die Änderung.
legal-hold-none = Für keinen Kanal und keine Person gilt eine Aufbewahrungsanordnung.
legal-hold-col-reference = Aktenzeichen
legal-hold-col-since = Seit
legal-hold-release = Aufheben
legal-hold-release-label = Aufbewahrungsanordnung für { $channel } aufheben
legal-hold-place-title = Aufbewahrungsanordnung setzen
legal-hold-choose-channel = Kanal wählen
legal-hold-reference = Aktenzeichen
legal-hold-reference-hint = Eine Fall- oder Vorgangsnummer. Alle Mitglieder des Kanals lesen sie: keine Namen, keine Gründe.
legal-hold-place = Anordnung setzen
legal-hold-error-channel = Wähle den Kanal, der gehalten werden soll.
legal-hold-error-held = Für diesen Kanal gilt schon eine Anordnung.
legal-hold-error-full = Höchstens { $max } Kanäle und Personen können gehalten werden. Hebe zuerst eine Anordnung auf.
legal-hold-error-reference = Gib ein Aktenzeichen mit 1 bis { $max } Zeichen in einer Zeile ein.
audit-space-archived = Space mit seinen Kanälen archiviert
audit-space-restored = Space wiederhergestellt

# Legal hold on people and direct messages (issue #2135)
audit-legal-hold-deletions-applied = Zurückgehaltene Löschungen ausgeführt
legal-hold-col-held = Gehalten
legal-hold-col-covers = Umfasst
legal-hold-covers-channel = Diesen Kanal
legal-hold-covers-direct = Diese Unterhaltung
legal-hold-target = Was gehalten wird
legal-hold-target-channel = Ein Kanal
legal-hold-target-person = Eine Person
legal-hold-person = Person
legal-hold-choose-person = Person wählen
legal-hold-scope = Was die Anordnung umfasst
legal-hold-scope-all = Alle ihre Unterhaltungen
legal-hold-scope-all-hint = Jeden Kanal, jede Direktnachricht und Gruppe, in der sie ist, und die, die sie während der Anordnung verlässt. Meeting-Chats sind nicht umfasst.
legal-hold-scope-direct = Ihre Direktnachrichten und Gruppen
legal-hold-scope-direct-hint = Auch wenn die Person oder ihr Gegenüber später gelöscht wird. Ihre Kanäle werden nicht gehalten.
legal-hold-person-release-label = Aufbewahrungsanordnung für { $person } aufheben
legal-hold-error-person = Wähle die Person, die gehalten werden soll.
legal-hold-error-person-held = Für diese Person gilt schon eine Anordnung.

## Personen: Zugang und Aktionen, die sich nicht zurücknehmen lassen (Issue #958)
admin-user-access = Zugang
admin-user-danger = Einschränken oder entfernen
admin-deactivate-what = { $name } wird auf allen Geräten abgemeldet und kann sich nicht anmelden. Chats, Geräte und Nachrichten bleiben, eine Reaktivierung stellt alles wieder her.
admin-deactivate-question = { $name } deaktivieren?
admin-deactivated-done = Deaktiviert und in keinem Chat mehr.
admin-remove-from-chats-what = Deine App signiert die Entfernung von { $name } aus jedem Kanal; die Apps der Mitglieder entfernen dann die Geräte und rotieren die Schlüssel. Auch Direktnachrichten und Spaces werden verlassen. Eine Reaktivierung macht das nicht rückgängig.
admin-remove-from-chats-question = { $name } aus allen Chats entfernen?
admin-delete-user-what = Endgültig: Geräte, Schlüssel und Mitgliedschaften von { $name } werden entfernt, Direktnachrichten mit der Person gelöscht. Ihre Nachrichten in Kanälen bleiben als „Gelöschte Person“.

## Was Aufmerksamkeit braucht, oben im Systemzustand (Issue #958)
admin-attention-title = Braucht deine Aufmerksamkeit
admin-attention-open = { $page } öffnen
admin-attention-open-activity = Aktivität öffnen
admin-attention-unverifiable-owners = { $count ->
    [one] Der Schlüssel eines Eigentümers lässt sich auf diesem Gerät nicht prüfen: Er kann nicht signieren und zählt nicht als Eigentümer.
   *[other] Die Schlüssel von { $count } Eigentümern lassen sich auf diesem Gerät nicht prüfen: Sie können nicht signieren und zählen nicht als Eigentümer.
}
admin-attention-roles-owner = Admin-Rollen können dem Identitätsanbieter gerade nicht von selbst folgen: Ein Eigentümer muss sich die Betroffenen ansehen.
admin-attention-roles-operator = Admin-Rollen können dem Identitätsanbieter nicht von selbst folgen: Der Anbieter braucht eine Einstellung, die der Betreiber der Instanz vornimmt.
admin-attention-join-requests = { $count ->
    [one] Ein Admin bittet, einem deiner privaten Kanäle beizutreten.
   *[other] { $count } Admins bitten, deinen privaten Kanälen beizutreten.
}

## Administration > Kalender (docs/calendar.md §9)
admin-calendars-title = Kalender
admin-calendars-subtitle = Kalenderregeln, Teamkalender, CalDAV-Zugänge und Meetings ausgeschiedener Personen. Einträge sind hier nicht einsehbar.
admin-calendars-policy = Kalenderregeln
admin-calendars-caldav = CalDAV-Zugriff
admin-calendars-caldav-allowed = Persönliche und Teamkalender
admin-calendars-caldav-team-calendars-only = Nur Teamkalender
admin-calendars-caldav-forbidden = Nicht erlaubt
admin-calendars-caldav-consequence = Über CalDAV erreichbare Kalender sind für den Server lesbar. Jeder Kalender wird einzeln freigegeben.
admin-calendars-free-busy = Belegte Zeiten für die Terminplanung
admin-calendars-free-busy-published = Für Kolleginnen und Kollegen sichtbar
admin-calendars-free-busy-off = Nicht sichtbar
admin-calendars-free-busy-consequence = Nur belegte Zeiten, keine Details.
admin-calendars-links = Abonnement-Links
admin-calendars-links-forbidden = Nicht erlaubt
admin-calendars-links-allowed = Erlaubt
admin-calendars-links-consequence = Jeder mit dem Link kann den Kalender lesen. Widerrufene Links werden ungültig.
admin-calendars-email-reminders = E-Mail-Erinnerungen
admin-calendars-email-reminders-allowed = Erlaubt
admin-calendars-email-reminders-off = Aus
admin-calendars-email-reminders-consequence = Mitglieder können E-Mail-Erinnerungen wählen. Bei verschlüsselten Kalendern erhält der Server dafür Titel, Zeit und Ort des Termins.
admin-calendars-email-reminders-no-mail = Richte zuerst den E-Mail-Versand ein (Administration > Mailserver): Ohne ihn kann der Server keine E-Mail-Erinnerungen verschicken.
admin-calendars-max-reminders = Erinnerungen pro Termin
admin-calendars-max-reminders-unit = höchstens
admin-calendars-max-reminders-range = Gib eine ganze Zahl von 1 bis { $max } ein.
admin-calendars-retention = Kalendereinträge aufbewahren
admin-calendars-retention-hint = Ältere beendete Einträge werden automatisch gelöscht. Wiederkehrende Einträge und offene Aufgaben bleiben erhalten. Bei Aufbewahrungspflicht (Legal Hold) wird nichts gelöscht.
admin-calendars-retention-keep = Immer
admin-calendars-retention-after = Einträge löschen, die beendet sind seit mehr als
admin-calendars-retention-months-label = Monate
admin-calendars-retention-unit = { $count ->
    [one] Monat
   *[other] Monaten
}
admin-calendars-retention-range = Gib eine ganze Zahl von Monaten zwischen 1 und { $max } ein.
admin-calendars-team = Teamkalender
admin-calendars-team-hint = Alle Space-Mitglieder außer Gästen können lesen und schreiben. Umbenennen können Space-Admins im Kalender.
admin-calendars-space = Space
admin-calendars-no-spaces = Es gibt noch keine Spaces.
admin-calendars-loading = Wird geladen…
admin-calendars-team-empty = Dieser Space hat keine Teamkalender.
admin-calendars-readable = Für den Server lesbar (CalDAV)
admin-calendars-encrypted = Ende-zu-Ende-verschlüsselt
admin-calendars-archived = Archiviert
admin-calendars-members = { $count ->
    [one] { $count } Mitglied
   *[other] { $count } Mitglieder
}
admin-calendars-entries = { $count ->
    [one] { $count } Eintrag
   *[other] { $count } Einträge
}
admin-calendars-changed = geändert { $when }
admin-calendars-archive = Archivieren
admin-calendars-restore = Wiederherstellen
admin-calendars-delete = Löschen…
admin-calendars-delete-question = { $count ->
    [one] Den Kalender und seinen Eintrag für alle Mitglieder löschen?
   *[other] Den Kalender und seine { $count } Einträge für alle Mitglieder löschen?
}
admin-calendars-delete-yes = Kalender löschen
admin-calendars-left-behind = Meetings ausgeschiedener Personen
admin-calendars-left-behind-hint = Meetings von deaktivierten Konten. Beim Absagen werden die Eingeladenen benachrichtigt.
admin-calendars-left-behind-empty = Keine offenen Meetings.
admin-calendars-organizer = Organisiert von { $name }
admin-calendars-series-since = wiederholt sich seit { $date }
admin-calendars-cancel-meeting = Meeting absagen…
admin-calendars-cancel-meeting-question = Das Meeting für alle Eingeladenen absagen?
admin-calendars-cancel-meeting-yes = Meeting absagen
admin-calendars-access = CalDAV-Zugänge einer Person
admin-calendars-access-hint = App-Passwörter und Abonnement-Links, die eine Person für Kalender-Apps erstellt hat. Ein Widerruf wirkt sofort.
admin-calendars-access-person = Person suchen
admin-calendars-access-empty = Diese Person hat keine App-Passwörter oder Abonnement-Links.
admin-calendars-access-password = App-Passwort
admin-calendars-access-link = Abonnement-Link
admin-calendars-access-calendars = { $count ->
    [one] { $count } Kalender
   *[other] { $count } Kalender
}
admin-calendars-access-all-shared = Alle freigegebenen Kalender
admin-calendars-access-last-used = zuletzt verwendet { $when }
admin-calendars-access-never-used = nie verwendet
admin-calendars-access-revoke = Widerrufen…
admin-calendars-access-revoke-question = Widerrufen? Kalender-Apps, die ihn nutzen, verlieren sofort den Zugriff.
admin-calendars-access-revoke-yes = Widerrufen

## The runtime settings' fields and their errors (only the console shows them)
settings-f-methods = Anmeldearten
settings-f-help_text-en = Hilfetext (Englisch)
settings-f-help_text-de = Hilfetext (Deutsch)
settings-f-help_link = Hilfeseite
settings-f-is_login_page_always_shown = Immer die Anmeldeseite des Identitätsanbieters zeigen (man sieht das Konto und kann es wechseln)
settings-f-invites_require_verified_email = Einladungen brauchen eine bestätigte E-Mail-Adresse
settings-f-default_spaces = Spaces, denen jedes neue Mitglied beitritt
settings-f-default_channels = Öffentliche Kanäle, denen sie mit beitreten
settings-f-remove_deactivated_after_days = Deaktivierte Personen aus allen Chats entfernen nach (leer: nie)
settings-f-admin_join_request_days = Beitrittsanfragen von Admins zu privaten Kanälen laufen ab nach
settings-f-one_to_one_call_ends_for_both = 1:1-Anrufe enden für beide, wenn eine Seite auflegt
settings-f-guest_reconnect_secs = Gäste von Meetings mit unterbrochener Verbindung können zurückkommen innerhalb von
settings-f-read_receipts_default = Lesebestätigungen standardmäßig senden
settings-f-default_level = Standardmäßig benachrichtigen über
settings-f-urgent_repeat_interval_secs = Dringende Nachrichten wiederholen alle
settings-f-urgent_max_pushes = Höchstzahl Pushes je dringender Nachricht
settings-f-mobile_push_delay_secs = Push aufs Handy verzögern, solange der Desktop genutzt wird
settings-f-is_desktop_attention_enabled = Aufmerksamkeit am Desktop berücksichtigen
settings-f-is_admins_mention_enabled = @admins erwähnt die Admins und Eigentümer
settings-f-is_enabled = Aktiviert
settings-f-default_interval_secs = Standardintervall
settings-f-min_interval_secs = Kürzestes wählbares Intervall
settings-f-grace_secs = Eine Erwähnung gilt als verpasst nach
settings-f-subject_one = Betreff, eine Erwähnung
settings-f-subject_many = Betreff, mehrere Erwähnungen
settings-f-body_one = Text, eine Erwähnung
settings-f-body_many = Text, mehrere Erwähnungen
settings-f-default_expiry_days = Standard-Ablauf
settings-f-max_expiry_days = Längster Ablauf
settings-f-max_downloads_cap = Höchstzahl Downloads je Link (0: unbegrenzt)
settings-f-max_links_per_user = Höchstzahl Links je Person
settings-f-max_attachment_bytes = Größter Anhang
settings-f-max_attachment_bytes_per_user = Anhänge je Person insgesamt
settings-f-max_avatar_bytes = Größtes Profilbild
settings-f-avatar_side_px = Größe der Profilbilder
settings-f-max_space_image_bytes = Größtes Space- oder Kanalbild
settings-f-max_background_bytes = Größter Anrufhintergrund
settings-f-max_backgrounds_per_user = Anrufhintergründe je Person
settings-f-max_group_dm_participants = Höchstzahl Personen in einer Gruppennachricht
settings-f-max_user_group_members = Höchstzahl Mitglieder einer Benutzergruppe
settings-f-max_meeting_mails_per_user_per_hour = Meeting-Mails je Person und Stunde
settings-f-max_large_mentions_per_user_per_hour = Nachrichten an viele Erwähnte je Person und Stunde
settings-f-max_custom_emoji = Eigene Emoji im Workspace
settings-f-max_custom_emoji_bytes = Größtes Bild eines eigenen Emoji
settings-f-max_custom_emoji_side_px = Längste Seite eines eigenen Emoji-Bilds
settings-f-max_sticker_packs = Sticker-Pakete im Workspace
settings-f-max_stickers_per_pack = Sticker je Paket
settings-f-max_sticker_bytes = Größtes Sticker-Bild
settings-f-max_sticker_side_px = Längste Seite eines Sticker-Bilds
settings-f-max_poll_options = Höchstzahl der Optionen einer Umfrage
settings-f-max_poll_question_chars = Längste Umfragefrage
settings-f-max_poll_option_chars = Längste Umfrageoption
settings-f-max_poll_open_days = Spätester Endzeitpunkt einer Umfrage
settings-f-allows_motion_parts = Live Photos und Bewegungsfotos mit Bewegung senden
settings-f-max_motion_part_bytes = Größte Bewegung eines Live Photos
settings-f-max_personal_calendars = Persönliche Kalender pro Person
settings-f-max_team_calendars_per_space = Teamkalender pro Space
settings-f-max_events_per_calendar = Termine und Aufgaben pro Kalender
settings-f-max_calendar_payload_bytes = Größter Termin oder größte Aufgabe
settings-f-calendar_tombstone_retention_days = Gelöschte Termine für synchronisierende Geräte aufbewahren
settings-f-max_busy_sources_per_user = Kalender, deren belegte Zeiten eine Person veröffentlicht
settings-f-max_busy_records_per_user = Belegte Zeiten pro Person
settings-f-max_email_reminders_per_user = Wartende E-Mail-Erinnerungen pro Person
settings-f-max_busy_record_dates = Geänderte Vorkommen einer wiederkehrenden belegten Zeit
settings-f-max_free_busy_users = Personen in einer Terminsuche
settings-f-max_free_busy_range_days = Tage einer Terminsuche
settings-f-max_calendar_shares = Personen, mit denen ein persönlicher Kalender geteilt wird
settings-f-max_calendar_access_per_user = CalDAV-App-Passwörter und Links pro Person
settings-f-max_calendars_per_access = Kalender pro CalDAV-App-Passwort
settings-f-default_retention_days = Aufbewahrung von Integrationskanälen (0: behalten)
settings-f-bridge_public_url = Öffentliche Adresse der Bridge
settings-f-require_totp = Authenticator-App verlangen
settings-f-activation_ttl_hours = Aktivierungslink gültig für
settings-f-session_ttl_hours = Sitzung gültig für
settings-f-max_failed_attempts = Fehlgeschlagene Anmeldungen bis zur Sperre
settings-f-lockout_secs = Sperre dauert
settings-f-invite_subject = Einladung, Betreff
settings-f-invite_body = Einladung, Text
settings-f-activation_subject = Aktivierung, Betreff
settings-f-activation_body = Aktivierung, Text
settings-f-max_invitees = Höchstzahl Personen je Meeting
settings-f-invitation_subject = Einladung, Betreff
settings-f-invitation_body = Einladung, Text
settings-f-update_subject = Änderung, Betreff
settings-f-update_body = Änderung, Text
settings-f-cancellation_subject = Absage, Betreff
settings-f-cancellation_body = Absage, Text
settings-f-dpop_policy = An ein Gerät gebundene Tokens
settings-f-proof_max_age_secs = Nachweise gelten für
settings-f-proof_leeway_secs = Erlaubter Uhrenunterschied
settings-f-nonce_rotation_secs = Die Nonce des Servers wechselt alle
settings-f-replay_cache_max_entries = Gemerkte Nachweise im gemeinsamen Vorrat aller Konten, um Wiederholungen abzulehnen
settings-f-replay_cache_max_entries_per_user = Höchstens für ein Konto
settings-f-replay_cache_reserved_per_user = Für jedes Konto freigehalten, egal was andere senden
settings-f-android_package_names = Android-Anwendungs-IDs
settings-f-android_cert_fingerprints = Android-Signaturzertifikate (SHA-256)
settings-f-apple_team_id = Apple-Team-ID
settings-f-apple_bundle_id = iOS-Bundle-ID
settings-f-hold_secs = Eine Prüfung muss fehlschlagen für
settings-f-clear_secs = Eine Warnung endet, wenn die Prüfung in Ordnung war für
settings-f-backup_max_age_secs = Das letzte Backup ist zu alt nach
settings-f-certificate_min_days = Das Zertifikat läuft zu bald ab bei weniger als
settings-f-disk_max_percent = Die Platte ist zu voll über
settings-f-is_email_enabled = Warnungen auch per E-Mail an Eigentümer und Admins senden
settings-f-history_days = Beendete Warnungen im Verlauf behalten für
settings-f-secret_min_days = Ein Schlüssel läuft zu bald ab bei weniger als
settings-f-is_probing_enabled = Push-Gateway und UDP-Port des Medienservers prüfen
settings-f-probe_interval_secs = Prüfen alle
settings-f-probe_timeout_secs = Eine Prüfung schlägt fehl ohne Antwort innerhalb von
settings-f-call_max_loss_percent = Anrufe laufen schlecht bei einem Paketverlust über
settings-f-call_max_fallback_percent = Oder mit mehr neuen Anrufsitzungen über den TCP-Ausweichweg als
settings-f-call_window_secs = Anrufe beurteilen über die letzten
settings-error-health-minutes = Gib 1 bis 1.440 Minuten ein.
settings-error-health-backup-hours = Gib 1 bis 720 Stunden ein.
settings-error-health-days = Gib 1 bis 365 Tage ein.
settings-error-health-percent = Gib 50 bis 99 Prozent ein.
settings-error-health-history-days = Gib 1 bis 3.650 Tage ein.
settings-error-health-probe-interval = Gib 10 bis 3.600 Sekunden ein.
settings-error-health-probe-timeout = Gib 1 bis 60 Sekunden ein, höchstens so viel wie den Abstand.
settings-error-health-call-loss = Gib 1 bis 50 Prozent ein.
settings-error-health-call-fallback = Gib 10 bis 100 Prozent ein.
settings-error-health-call-window = Gib 1 bis 60 Minuten ein.
settings-f-mode = Absturzberichte gehen an
settings-f-dsn = DSN des Backend-Projekts
settings-f-sample_percent = Anteil gesendeter behandelter Fehler (Abstürze werden immer gesendet)
settings-f-trace_percent = Anteil gemessener Vorgänge, deren Leistungsdaten gesendet werden (Start, Kanalwechsel, Senden, Abgleich; mit wachsender Instanz senken)
settings-f-slow_job_ms = Job im Core der Mobil-Apps als langsam melden nach (nennt den Job, seine Wartezeit und seine Warteschlange; 0: nie)
settings-f-call_reports_per_call = Höchstens so viele Problemberichte pro Anruf (Verschlüsselungsfehler, eingefrorenes Video, Neuverbindungen; wie andere Fehler gesampelt; 0: keine)
settings-f-environment = Name der Umgebung
settings-f-allows_opt_out = Personen dürfen Absturzberichte in ihren Datenschutzeinstellungen abschalten
settings-f-shows_notice = Beim ersten Start darauf hinweisen, dass die App Absturzberichte sendet
settings-error-dsn = Gib die DSN des Projekts ein, etwa https://key@errors.example.com/1.
settings-error-bridge-url = Gib eine https-Adresse ohne Benutzername, Query und #Fragment ein (http nur für localhost).
settings-error-crash-percent = Gib 0 bis 100 Prozent ein.
settings-error-slow-job = Gib 0 bis 60000 Millisekunden ein.
settings-error-avatar-side = Gib 64 bis 2048 Pixel ein.
settings-error-poll-options = Gib 2 bis 32 Optionen ein.
settings-error-poll-text = Gib 1 bis 1000 Zeichen ein.
settings-error-poll-days = Gib 1 bis 3650 Tage ein.
settings-error-motion-bytes = Gib 1 bis 64 MiB ein.
settings-error-personal-calendars = Gib 1 bis 100 Kalender ein.
settings-error-team-calendars = Gib 0 bis 1000 Kalender ein.
settings-error-calendar-events = Gib 100 bis 1000000 Termine ein.
settings-error-calendar-payload = Gib 1 bis 1024 KiB ein.
settings-error-calendar-tombstones = Gib 1 bis 3650 Tage ein.
settings-error-busy-sources = Gib 1 bis 1000 Kalender ein.
settings-error-busy-records = Gib 100 bis 1000000 belegte Zeiten ein.
settings-error-email-reminders = Gib 10 bis 100000 E-Mail-Erinnerungen ein.
settings-error-busy-dates = Gib 10 bis 10000 Vorkommen ein.
settings-error-free-busy-users = Gib 1 bis 500 Personen ein.
settings-error-free-busy-days = Gib 1 bis 366 Tage ein.
settings-error-calendar-shares = Gib 1 bis 500 Personen ein.
settings-error-calendar-access = Gib 1 bis 200 App-Passwörter und Links ein.
settings-error-calendars-per-access = Gib 1 bis 500 Kalender ein.
settings-error-call-reports = Gib 0 bis 50 Berichte ein.
settings-error-crash-environment = Verwende 1 bis 64 Kleinbuchstaben, Ziffern, „-“, „_“ oder „.“.
settings-f-region = Region
settings-f-feed_url = iCalendar-Feed
settings-f-feed_refresh_secs = Feed abrufen alle
settings-f-feed_max_age_secs = Warnen, wenn die Kopie des Feeds älter ist als
settings-error-holiday-refresh-hours = Gib 1 bis 168 Stunden ein.
settings-error-holiday-max-age-days = Gib 1 bis 90 Tage ein, mindestens einen Abrufabstand.
settings-f-max_workspace_calendars = Kalender fürs ganze Team
settings-error-workspace-calendars = Gib 0 bis 1000 Kalender ein.

## Organisations-Wiederherstellung: Einrichtung, Anfragen und Personenseite (docs/e2ee.md §6.3.1)
admin-recovery-heading = Kontowiederherstellung
admin-recovery-unknown = Status auf diesem Gerät nicht verfügbar.
admin-recovery-not-set-up = Nicht eingerichtet. Ein Eigentümer richtet sie in der Sicherheitsrichtlinie ein.
admin-recovery-no-key = Nicht möglich. Für { $name } ist noch kein Wiederherstellungsschlüssel hinterlegt. Die App hinterlegt ihn, sobald sie wieder online ist.
admin-recovery-possible = Möglich. { $name } startet sie selbst: auf dem neuen Gerät anmelden und „Meine IT-Abteilung fragen“ wählen. Die Anfrage erscheint dann hier.
admin-recovery-requested = { $name } hat eine Wiederherstellung angefragt.
admin-recovery-open-security = Sicherheitsrichtlinie öffnen
org-recovery-panel-title = Kontowiederherstellung
org-recovery-not-set-up = Nicht eingerichtet. Bis dahin kann kein Konto wiederhergestellt werden.
org-recovery-set-up = Wiederherstellung einrichten
org-recovery-renew = Wiederherstellungsschlüssel erneuern
org-recovery-set-up-hint = Erstellt einen neuen Wiederherstellungsschlüssel und teilt ihn auf die Geräte aller Admins auf. Die Apps der Mitglieder übernehmen ihn, sobald sie online sind.
org-recovery-owner-only = Das kann nur ein Eigentümer.
org-recovery-too-few-admins = { $count ->
    [one] Dafür braucht es mindestens einen Admin mit Gerät.
   *[other] Dafür braucht es mindestens { $count } Admins mit je einem Gerät.
  }
org-recovery-admins-uncovered = Admins können ihre eigene Wiederherstellung nicht genehmigen. Damit auch Admins wiederherstellbar sind, braucht es mindestens { $count } Admins.
org-recovery-protected = { $count ->
    [one] { $count } Konto kann wiederhergestellt werden.
   *[other] { $count } Konten können wiederhergestellt werden.
  }
org-recovery-holders = Admins mit Schlüsselanteil:
org-recovery-renewal-used = Der Wiederherstellungsschlüssel wurde benutzt. Erneuere ihn jetzt: Der Admin, der die Wiederherstellung abgeschlossen hat, könnte ihn behalten haben.
org-recovery-renewal-too-few = Zu wenige Admins haben einen Schlüsselanteil. Bis der Schlüssel erneuert ist, kann kein Konto wiederhergestellt werden.
org-recovery-renewal-without-share = Noch kein Schlüsselanteil: { $names }. Erneuere den Wiederherstellungsschlüssel, um sie einzubeziehen.
org-recovery-renewal-former = Keine Admins mehr, aber noch mit Schlüsselanteil: { $names }. Erneuere den Wiederherstellungsschlüssel.
org-recovery-renewal-approvals = Die Zahl der nötigen Genehmigungen hat sich geändert. Erneuere den Wiederherstellungsschlüssel, damit sie gilt.
org-recovery-requests = Offene Anfragen
org-recovery-asked = Angefragt { $time }.
org-recovery-progress = { $count ->
    [one] { $approvals } von { $count } Genehmigung.
   *[other] { $approvals } von { $count } Genehmigungen.
  }
org-recovery-enter-code = Code von { $name }
org-recovery-enter-code-hint = Ruf { $name } unter einer bekannten Nummer an oder sprecht persönlich, und lass dir den Code vorlesen. Nimm ihn nie per Chat oder E-Mail an.
org-recovery-code-missing = Gib den Code ein.
org-recovery-approve = Genehmigen
org-recovery-deny = Ablehnen
org-recovery-deny-question = Wiederherstellung von { $name } ablehnen?
org-recovery-standing-sending = Deine Genehmigung wird gesendet, sobald du online bist.
org-recovery-standing-own = Das ist deine eigene Anfrage. Andere Admins müssen sie genehmigen.
org-recovery-standing-no-share = Dieses Gerät hat keinen Schlüsselanteil und kann nicht genehmigen.
org-recovery-standing-not-covered = Die Sicherheitsrichtlinie erlaubt für dieses Konto keine Wiederherstellung.
org-recovery-standing-approved = Du hast genehmigt. Es fehlen noch andere Admins.
org-recovery-standing-unlocking = Genehmigt. Abgeschlossen wird, sobald die Geräte der genehmigenden Admins online sind.
org-recovery-standing-failed = Der Schlüssel ließ sich nicht wiederherstellen. Lehne die Anfrage ab und bitte um eine neue.
admin-attention-recovery-requests = { $count ->
    [one] Eine Person wartet auf ihre Kontowiederherstellung.
   *[other] { $count } Personen warten auf ihre Kontowiederherstellung.
  }
admin-attention-recovery-renewal = Der Wiederherstellungsschlüssel muss erneuert werden.
admin-attention-recovery-not-set-up = Die Organisations-Wiederherstellung ist erlaubt, aber nicht eingerichtet.

## Resetting a person's encryption (docs/e2ee.md §6.7)
admin-reset = Verschlüsselung zurücksetzen
admin-reset-what = Wenn { $name } alle Geräte und das Wiederherstellungs-Kit verloren hat. Die Person startet mit neuen Schlüsseln, ihre alten Nachrichten sind verloren.
admin-reset-needs-keys = Das Zurücksetzen signiert die App eines Admins mit ihren Schlüsseln: Nutze die Desktop-App oder einen Browser, in dem dieses Konto eingerichtet ist.
admin-reset-title = Verschlüsselung zurücksetzen?
admin-reset-explain-stays = Konto, Name, Anmeldung, Spaces und Kanäle bleiben.
admin-reset-explain-lost = Alle Geräte werden abgemeldet und entfernt. Die Person kann ihre bisherigen Nachrichten nicht mehr lesen, und ihre verschlüsselten persönlichen Kalender und geplanten Nachrichten werden gelöscht. Das lässt sich nicht rückgängig machen.
admin-reset-explain-after = Bei der nächsten Anmeldung richtet sie die App neu ein und kommt zurück in ihre Chats. Muss ihr neuer Schlüssel bestätigt werden, liest sie dir dafür einen Code vor.
admin-reset-heading = Zurücksetzen der Verschlüsselung
admin-reset-unfinished = Das Zurücksetzen von { $name } wurde unterbrochen. Die Geräte sind abgemeldet, die App lässt sich aber noch nicht neu einrichten.
admin-reset-continue = Fortsetzen
admin-reset-withdraw = Zurücksetzen abbrechen
admin-reset-waiting = Zurückgesetzt. { $name } kann sich jetzt anmelden und die App neu einrichten.
admin-reset-enrolled = { $name } hat die App neu eingerichtet. Bestätige den neuen Schlüssel, damit die Person zurück in ihre Chats kommt.
admin-reset-progress = { $count ->
    [one] { $confirmed } von { $count } Bestätigung.
   *[other] { $confirmed } von { $count } Bestätigungen.
  }
admin-reset-confirm-key = Schlüssel bestätigen
admin-reset-confirmed = Du hast bestätigt. Andere Admins fehlen noch.
admin-attention-reset-confirm = Neuer Schlüssel wartet auf deine Bestätigung: { $names }.
admin-attention-reset-unfinished = Zurücksetzen der Verschlüsselung unterbrochen: { $names }.
policy-encryption-reset = Zurücksetzen der Verschlüsselung
policy-encryption-reset-hint = Für Personen, die alle Geräte verloren haben und nicht wiederhergestellt werden können. Ein Admin setzt die Verschlüsselung auf der Seite der Person unter „Personen und Gäste“ zurück.
policy-encryption-reset-confirmations = Admins, die den neuen Schlüssel bestätigen müssen
policy-encryption-reset-admins = { $count ->
    [one] { $count } Admin
   *[other] { $count } Admins
  }
policy-encryption-reset-consequence = { $count ->
    [one] Die Person ist zurück in ihren Chats, sobald ein Admin ihren Code verglichen hat.
   *[other] Die Person ist erst zurück in ihren Chats, wenn { $count } verschiedene Admins ihren Code verglichen haben.
  }
audit-encryption-reset-started = Zurücksetzen der Verschlüsselung gestartet
audit-encryption-reset-finished = Verschlüsselung zurückgesetzt
audit-encryption-reset-withdrawn = Zurücksetzen der Verschlüsselung abgebrochen
audit-encryption-reset-key-confirmed = Neuer Schlüssel nach dem Zurücksetzen bestätigt

## Gäste bekommen eine neue Betreuung (Issue #212)
admin-sponsor-save = Betreuung ändern
admin-sponsor-assign = Betreuung zuweisen
admin-sponsor-choose = Betreuung auswählen…
admin-sponsor-later = Keine neue Betreuung
admin-sponsor-choose-error = Wähle eine Betreuung für diese Gäste.
admin-sponsor-previous = Bisher { $name }
admin-sponsor-loading = Mitglieder werden geladen…
admin-sponsor-nobody = Niemand in diesem Space darf Gäste betreuen. Mache zuerst ein Mitglied zum Space-Admin.
admin-sponsor-not-allowed = Du kannst die Betreuung in diesem Space nicht ändern.
admin-sponsor-cut = Nicht alle Mitglieder sind aufgeführt.
admin-sponsor-checking = Betreute Gäste werden geprüft…
admin-sponsor-unknown = Betreute Gäste konnten nicht geladen werden.
admin-sponsor-running = Betreuung wird geändert…
admin-sponsor-leaving-title = { $name } betreut Gäste
admin-sponsor-leaving-hint = Wähle für jeden Space eine neue Betreuung. Sonst behalten diese Gäste ihren Zugang ohne Betreuung, bis er endet, und offene Einladungen warten.
admin-sponsor-left-title = Von früheren Betreuenden hinterlassen
admin-sponsor-left-hint = Diese Gäste behalten ihren Zugang, bis er endet. Offene Einladungen warten, bis sie eine Betreuung haben.
admin-deactivate-title = Diese Person deaktivieren?
admin-attention-without-sponsor = Ohne Betreuung: { $what }.

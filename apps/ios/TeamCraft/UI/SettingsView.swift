import SwiftUI
import UIKit

/// Settings as a hub, like the Android app: name, presence and status on top, then one page each
/// for notifications, chats, privacy and security and devices, and sign-out.
struct SettingsView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let account: Account

  @AppStorage("presence") private var presenceRaw = PresenceChoice.online.rawValue
  @State private var resetAfter = ResetAfter.never
  @State private var resetAt = Date().addingTimeInterval(60 * 60)
  @State private var statusEmoji = ""
  @State private var statusText = ""
  @State private var statusExpiry = StatusExpiryValue.never
  @State private var maybeStatusProblem: TextProblem?
  @State private var isSavingStatus = false
  @State private var maybeProfileJSON: String?
  @State private var maybeOwnPicture: UIImage?
  @State private var maybePictureProblem: TextProblem?
  @State private var isEditingName = false
  @State private var nameText = ""
  @State private var maybeNameProblem: TextProblem?
  @State private var isSavingName = false
  @FocusState private var isNameFocused: Bool
  @AccessibilityFocusState private var isNameAccessibilityFocused: Bool
  @FocusState private var isStatusFocused: Bool
  @AccessibilityFocusState private var isStatusAccessibilityFocused: Bool

  var body: some View {
    NavigationStack {
      Form {
        Section {
          HStack(spacing: 12) {
            ProfileAvatarMenu(
              account: account,
              maybeProfileJSON: maybeProfileJSON,
              maybePicture: $maybeOwnPicture,
              maybeProblem: $maybePictureProblem,
              onEditName: startEditingName,
              onResetName: { if let profile = maybeProfileJSON { Task { await saveName(profile: profile, name: nil) } } },
              onChanged: { maybeProfileJSON = await model.ownProfileJSON() }
            )
            VStack(alignment: .leading, spacing: 2) {
              Text(account.displayName).font(.app(.headline))
              HStack(spacing: 6) {
                PresenceDot(presence: currentPresence)
                Text(currentPresence.pickTitle).font(.app(.subheadline)).foregroundStyle(Theme.textMuted)
              }
            }
          }
          FieldMessage(maybeError: maybePictureProblem?.message)
        }
        if isEditingName, let profile = maybeProfileJSON {
          displayNameSection(profile: profile)
        }
        HolidayRegionSection()
        statusSection
        customStatusSection
        Section {
          NavigationLink { NotificationsSettingsPage(account: account) } label: {
            SettingsEntry(title: "notifications_title", summary: "settings_notifications_summary", icon: "bell")
          }
          NavigationLink { CalendarSettingsView() } label: {
            SettingsEntry(title: "calendar_settings_title", summary: "calendar_settings_summary", icon: "calendar")
          }
          NavigationLink { ChatsSettingsPage() } label: {
            SettingsEntry(title: "settings_chats_title", summary: "settings_chats_summary", icon: "bubble.left.and.bubble.right")
          }
          NavigationLink { ColorThemeSettingsView() } label: {
            SettingsEntry(title: "color_theme", summary: "color_theme_summary", icon: "paintpalette")
          }
          NavigationLink { SecuritySettingsPage(account: account) } label: {
            SettingsEntry(title: "settings_security_title", summary: "settings_security_summary", icon: "lock.shield")
          }
          NavigationLink { ScheduledMessagesView() } label: {
            SettingsEntry(title: "scheduled_title", summary: "settings_scheduled_summary", icon: "clock")
          }
          NavigationLink { RemindersView() } label: {
            SettingsEntry(title: "reminders_title", summary: "settings_reminders_summary", icon: "bell.badge")
          }
          NavigationLink { ApproveLinkView() } label: {
            SettingsEntry(title: "devices_title", summary: "settings_devices_summary", icon: "iphone")
          }
        }
        Section {
          DiagnosticsExportRow()
          AppVersionRow()
        }
        Section {
          Button("sign_out", role: .destructive) {
            Task {
              await model.signOut()
              dismiss()
            }
          }
        }
      }
      .navigationTitle("settings_title")
      .navigationBarTitleDisplayMode(.inline)
      // A font chosen here applies to the app once Settings is gone (RootView).
      .onDisappear { NotificationCenter.default.post(name: AppFont.mayHaveChanged, object: nil) }
      // The name changes through the profile update event; the profile is read again with it.
      .task(id: account.displayName) { maybeProfileJSON = await model.ownProfileJSON() }
      // The picture shown follows the profile's version: a new one, or one the provider sent.
      .task(id: maybeProfileJSON.flatMap(OwnProfileDocument.avatarVersion(in:))) {
        guard let profile = maybeProfileJSON else { return }
        if OwnProfileDocument.hasAvatar(in: profile), let data = await model.ownAvatarData(userId: account.userId) {
          maybeOwnPicture = UIImage(data: data)
        } else if !OwnProfileDocument.hasAvatar(in: profile) {
          maybeOwnPicture = nil
        }
      }
      .toolbar {
        ToolbarItem(placement: .confirmationAction) { Button("done") { dismiss() } }
      }
    }
  }

  /// The field that changes the name under the picture (issue #408), opened from the picture's
  /// menu while the workspace policy lets people.
  private func displayNameSection(profile: String) -> some View {
    Section {
      VStack(alignment: .leading, spacing: 6) {
        LabeledContent("profile_name_label") {
          TextField("profile_name_label", text: $nameText)
            .multilineTextAlignment(.trailing)
            .textContentType(.name)
            .focused($isNameFocused)
            .accessibilityFocused($isNameAccessibilityFocused)
            .fieldError(maybeNameProblem?.message)
            .onChange(of: nameText) { maybeNameProblem = nil }
        }
        FieldMessage(maybeError: maybeNameProblem?.message)
      }
      Button("profile_name_save") { Task { await saveName(profile: profile, name: nameText) } }
        .disabled(isSavingName)
      Button("cancel", role: .cancel) {
        isEditingName = false
        maybeNameProblem = nil
      }
      .disabled(isSavingName)
    }
  }

  private func startEditingName() {
    guard let profile = maybeProfileJSON else { return }
    nameText = OwnProfileDocument.displayNameOverride(in: profile) ?? account.displayName
    maybeNameProblem = nil
    isEditingName = true
    isNameFocused = true
  }

  /// A blank or invalid name is said at the field; so is the server's refusal, with the input kept.
  private func saveName(profile: String, name maybeName: String?) async {
    guard !isSavingName else { return }
    if let name = maybeName, let problem = OwnProfileDocument.problem(typed: name) {
      showNameProblem(problem)
      return
    }
    isSavingName = true
    let trimmed = maybeName?.trimmingCharacters(in: .whitespacesAndNewlines)
    if let problem = await model.setDisplayName(profileJSON: profile, to: trimmed) {
      if isEditingName { showNameProblem(problem) } else { maybePictureProblem = problem }
    } else {
      isEditingName = false
      maybeProfileJSON = await model.ownProfileJSON()
    }
    isSavingName = false
  }

  private func showNameProblem(_ problem: TextProblem) {
    maybeNameProblem = problem
    isNameFocused = true
    isNameAccessibilityFocused = true
  }

  private var currentPresence: Presence { PresenceChoice(rawValue: presenceRaw)?.presence ?? .online }

  /// The Teams-style status list (#1578): the order of every platform, the current status checked,
  /// a "Reset after" for the next pick, and "Reset status" back to automatic.
  private var statusSection: some View {
    Section("presence_title") {
      ForEach(Presence.pickerOrder, id: \.self) { choice in
        Button { pickStatus(choice) } label: {
          HStack(spacing: 12) {
            PresenceDot(presence: choice, size: 12)
            Text(choice.pickTitle).foregroundStyle(Theme.text)
            Spacer()
            if choice == currentPresence {
              Image(systemName: "checkmark").foregroundStyle(Theme.accentStrong).accessibilityHidden(true)
            }
          }
        }
        .accessibilityAddTraits(choice == currentPresence ? .isSelected : [])
      }
      Picker("status_duration_reset_after", selection: $resetAfter) {
        ForEach(ResetAfter.allCases) { choice in Text(choice.title).tag(choice) }
      }
      if resetAfter == .untilTime {
        DatePicker("status_duration_until_label", selection: $resetAt, in: Date()...)
      }
      if currentPresence != .online {
        Button("status_reset") { pickStatus(.online) }
      }
    }
  }

  private func pickStatus(_ choice: Presence) {
    // Available is automatic: nothing to end.
    let maybeUntil: Date? = switch (choice, resetAfter) {
    case (.online, _): nil
    case (_, .untilTime): resetAt > Date() ? resetAt : nil
    default: resetAfter.end(from: Date())
    }
    presenceRaw = PresenceChoice(choice).rawValue
    Task { await model.setPresence(choice, until: maybeUntil) }
  }

  private var customStatusSection: some View {
    Section("custom_status_title") {
      // The core's list, so every client offers the same statuses (#2072): a pick fills emoji,
      // text and end, which stay editable.
      VStack(alignment: .leading, spacing: 8) {
        Text("status_presets_title")
          .font(.footnote)
          .foregroundStyle(.secondary)
        ScrollView(.horizontal, showsIndicators: false) {
          HStack(spacing: 8) {
            ForEach(statusPresets(), id: \.id) { preset in
              Button { pick(preset) } label: {
                Text("\(preset.emoji) \(StatusPresetText.text(for: preset.id))")
              }
              .buttonStyle(.bordered)
              .controlSize(.small)
            }
          }
        }
      }
      LabeledContent("custom_status_emoji_label") {
        TextField("custom_status_emoji", text: $statusEmoji)
          .multilineTextAlignment(.trailing)
      }
      VStack(alignment: .leading, spacing: 6) {
        LabeledContent("custom_status_text_label") {
          TextField("custom_status_text", text: $statusText)
            .multilineTextAlignment(.trailing)
            .focused($isStatusFocused)
            .accessibilityFocused($isStatusAccessibilityFocused)
            .fieldError(maybeStatusProblem?.message)
            .onChange(of: statusText) { maybeStatusProblem = nil }
        }
        FieldMessage(maybeError: maybeStatusProblem?.message)
      }
      Picker("custom_status_expiry", selection: $statusExpiry) {
        ForEach(StatusExpiryValue.allCases) { expiry in Text(expiry.title).tag(expiry) }
      }
      Button("custom_status_save") { Task { await saveStatus() } }
        .disabled(isSavingStatus)
      Button("custom_status_clear", role: .destructive) {
        statusEmoji = ""
        statusText = ""
        maybeStatusProblem = nil
        Task { await model.perform(.setCustomStatus(nil)) }
      }
      .disabled(isSavingStatus)
    }
  }

  private func pick(_ preset: StatusPresetInfo) {
    statusEmoji = preset.emoji
    statusText = StatusPresetText.text(for: preset.id)
    statusExpiry = StatusExpiryValue(rawValue: preset.expiry) ?? .today
    maybeStatusProblem = nil
  }

  /// An empty status is said at the text field; so is the core's refusal, with the input kept.
  private func saveStatus() async {
    guard !isSavingStatus else { return }
    if statusEmoji.isEmpty, let problem = TextProblem.required(statusText, missing: "custom_status_missing") {
      showStatusProblem(problem)
      return
    }
    isSavingStatus = true
    let status = CustomStatusValue(emoji: statusEmoji, text: statusText, expiry: statusExpiry)
    if let failure = await model.performReporting(.setCustomStatus(status)) {
      showStatusProblem(.refused(failure))
    }
    isSavingStatus = false
  }

  private func showStatusProblem(_ problem: TextProblem) {
    maybeStatusProblem = problem
    isStatusFocused = true
    isStatusAccessibilityFocused = true
  }
}

/// One entry of the settings hub: what the page is and what it holds.
private struct SettingsEntry: View {
  let title: LocalizedStringKey
  let summary: LocalizedStringKey
  let icon: String

  var body: some View {
    Label {
      VStack(alignment: .leading, spacing: 2) {
        Text(title)
        Text(summary).font(.app(.caption)).foregroundStyle(Theme.textMuted)
      }
    } icon: {
      Image(systemName: icon)
    }
  }
}

/// Push, the badge, do not disturb, the mention rules and the diagnostics.
private struct NotificationsSettingsPage: View {
  @Environment(AppModel.self) private var model
  @AppStorage(AppSettingsStores.countsMutedKey) private var countsMuted = false
  let account: Account

  var body: some View {
    Form {
      Section("push_title") {
        switch model.pushStatus {
        case .enabled: Label("push_registered", systemImage: "checkmark.circle")
        case .denied:
          Button("push_denied_open_settings") {
            if let url = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(url) }
          }
        case .unknown: Button("push_enable") { Task { await model.enablePush() } }
        }
      }
      Section {
        Toggle("badge_count_muted", isOn: $countsMuted)
      } header: {
        Text("badge_title")
      } footer: {
        Text("badge_count_muted_hint")
      }
      Section {
        NavigationLink("notification_content_title") { NotificationContentView() }
        NavigationLink("dnd_title") { DndSettingsView() }
        NavigationLink("meeting_reminder_title") { MeetingReminderSettingsView() }
        NavigationLink("receipts_title") { ReceiptsSettingsView() }
        NavigationLink("rules_title") { NotificationRulesView() }
        NavigationLink("diagnostics_title") { NotificationDiagnosticsView(account: account) }
      }
    }
    .navigationTitle("notifications_title")
    .navigationBarTitleDisplayMode(.inline)
  }
}

/// Typing indicator, call sounds, original pictures and the search download.
private struct ChatsSettingsPage: View {
  @Environment(AppModel.self) private var model
  @AppStorage("share_typing") private var isSharingTyping = true
  @AppStorage(ChatListLayout.key) private var chatListLayout = ChatListLayout.spaces.rawValue
  @AppStorage(ChatListGrouping.key) private var chatListGrouping = ChatListGrouping.mixed.rawValue
  @AppStorage(FavoritesSort.key) private var favoritesSort = FavoritesSort.alphabetical.rawValue
  @AppStorage(MessageLayout.key) private var messageLayout = MessageLayout.bubbles.rawValue
  @AppStorage(CallStatusSoundsSetting.key) private var statusSounds = CallStatusSoundsSetting.all.rawValue
  @AppStorage(CallDirectSetting.key) private var isDirectAllowed = true
  @AppStorage(OriginalDownloadSetting.key) private var originalDownload = OriginalDownloadSetting.fallback.rawValue
  @AppStorage(AnimatedImagesSetting.key) private var animatedImages = AnimatedImagesSetting.fallback.rawValue
  @AppStorage(LivePhotoMotion.settingKey) private var isSendingLiveMotion = true
  @AppStorage(AppFont.key) private var appFontRaw = AppFont.system.rawValue
  @State private var prefetch = SegmentPrefetchMode.unmeteredOnly
  @State private var isPrefetchLoaded = false

  private var appFont: AppFont { AppFont(rawValue: appFontRaw) ?? .system }

  var body: some View {
    Form {
      Section {
        Toggle("share_typing", isOn: $isSharingTyping)
      }
      Section {
        NavigationLink { FontSettingsView() } label: {
          LabeledContent("font") {
            FontName(font: appFont)
          }
        }
      } footer: {
        Text("font_hint")
      }
      Section {
        Picker("chat_list_layout", selection: $chatListLayout) {
          Text("chats_tab_spaces").tag(ChatListLayout.spaces.rawValue)
          Text("chat_list_layout_list").tag(ChatListLayout.list.rawValue)
        }
      } footer: {
        Text("chat_list_layout_hint")
      }
      // Only the list has this order to choose (#1345).
      if chatListLayout == ChatListLayout.list.rawValue {
        Section {
          Picker("chat_list_grouping", selection: $chatListGrouping) {
            Text("chat_list_grouping_mixed").tag(ChatListGrouping.mixed.rawValue)
            Text("chat_list_grouping_by_space").tag(ChatListGrouping.bySpace.rawValue)
          }
        } footer: {
          Text("chat_list_grouping_hint")
        }
      } else {
        // The spaces layout's Favorites; the list keeps its favorites by recency.
        Section {
          Picker("favorites_sort", selection: $favoritesSort) {
            Text("favorites_sort_recent").tag(FavoritesSort.recent.rawValue)
            Text("favorites_sort_alphabetical").tag(FavoritesSort.alphabetical.rawValue)
          }
        } footer: {
          Text("favorites_sort_hint")
        }
      }
      Section {
        Picker("message_layout", selection: $messageLayout) {
          Text("message_layout_bubbles").tag(MessageLayout.bubbles.rawValue)
          Text("message_layout_comfortable").tag(MessageLayout.comfortable.rawValue)
          Text("message_layout_compact").tag(MessageLayout.compact.rawValue)
        }
      } footer: {
        Text("message_layout_hint")
      }
      Section {
        Picker("call_status_sounds", selection: $statusSounds) {
          Text("call_status_sounds_all").tag(CallStatusSoundsSetting.all.rawValue)
          Text("call_status_sounds_own_only").tag(CallStatusSoundsSetting.ownOnly.rawValue)
          Text("call_status_sounds_off").tag(CallStatusSoundsSetting.off.rawValue)
        }
      } footer: {
        Text("call_status_sounds_hint")
      }
      Section {
        Toggle("call_direct_connections", isOn: $isDirectAllowed)
          .onChange(of: isDirectAllowed) {
            Task { await model.followCallDirectSetting() }
          }
      } footer: {
        Text("call_direct_connections_hint")
      }
      Section {
        Picker("original_download_title", selection: $originalDownload) {
          Text("original_download_always").tag(OriginalDownloadSetting.always.rawValue)
          Text("original_download_unmetered").tag(OriginalDownloadSetting.unmeteredOnly.rawValue)
          Text("original_download_never").tag(OriginalDownloadSetting.never.rawValue)
        }
      } footer: {
        Text("original_download_hint")
      }
      Section {
        Picker("animated_images_title", selection: $animatedImages) {
          Text("animated_images_autoplay").tag(AnimatedImagesSetting.autoplay.rawValue)
          Text("animated_images_tap").tag(AnimatedImagesSetting.onTap.rawValue)
        }
      } footer: {
        Text("animated_images_hint")
      }
      Section {
        Toggle("live_send_motion", isOn: $isSendingLiveMotion)
      } footer: {
        Text("live_send_motion_hint")
      }
      Section {
        Picker("prefetch_title", selection: $prefetch) {
          Text("prefetch_off").tag(SegmentPrefetchMode.off)
          Text("prefetch_unmetered").tag(SegmentPrefetchMode.unmeteredOnly)
          Text("prefetch_always").tag(SegmentPrefetchMode.always)
        }
      } header: {
        Text("search_title")
      } footer: {
        Text("prefetch_hint")
      }
    }
    .task {
      prefetch = await model.segmentPrefetch()
      isPrefetchLoaded = true
    }
    .onChange(of: prefetch) { _, mode in
      if isPrefetchLoaded { Task { await model.setSegmentPrefetch(mode) } }
    }
    .navigationTitle("settings_chats_title")
    .navigationBarTitleDisplayMode(.inline)
  }
}

/// The key backup, the security code, the app lock and the app switcher cover.
private struct SecuritySettingsPage: View {
  let account: Account
  @Environment(AppModel.self) private var model
  @State private var backup: BackupSnapshot.KeyBackup?
  @State private var isAccountMismatched = false
  @State private var keyChanges: [KeyChange] = []

  var body: some View {
    Form {
      if isAccountMismatched {
        AccountMismatchSection()
      }
      if let backup {
        KeyBackupSection(backup: backup)
      }
      Section {
        Text(account.identityFingerprint)
          .font(.system(.footnote, design: .monospaced))
          .textSelection(.enabled)
      } header: {
        Text("fingerprint_title")
      } footer: {
        Text("fingerprint_hint")
      }
      KeyChangesSection(changes: $keyChanges)
      DeviceSecuritySection()
      CrashReportsSection()
    }
    .navigationTitle("settings_security_title")
    .navigationBarTitleDisplayMode(.inline)
    .task {
      isAccountMismatched = await model.isOwnAccountMismatched()
      backup = await model.keyBackup()
    }
    .task(id: model.changeCount) { keyChanges = await model.keyChanges() }
  }
}

/// The owners noted another identity provider account for this user than the one they sign in with
/// (issue #1378), so colleagues can't confirm their key: only an owner corrects it, in the console.
private struct AccountMismatchSection: View {
  var body: some View {
    Section {
      Label {
        Text("account_mismatch_title")
      } icon: {
        Image(systemName: "exclamationmark.shield")
          .foregroundStyle(Color.orange)
      }
      .accessibilityElement(children: .combine)
    } footer: {
      Text("account_mismatch_hint")
    }
  }
}

/// People whose security code changed: their old key stays in use until the user compared the new code
/// and accepts exactly that one (docs/e2ee.md §3).
private struct KeyChangesSection: View {
  @Binding var changes: [KeyChange]
  @Environment(AppModel.self) private var model
  @State private var isAccepting = false
  @State private var maybeFailure: AppFailure?

  var body: some View {
    // A refusal stays readable when the change it was about is gone.
    if !changes.isEmpty || maybeFailure != nil {
      Section {
        ForEach(changes) { change in
          VStack(alignment: .leading, spacing: 8) {
            Text(change.name).font(.app(.headline))
            Text("key_changes_new \(change.fingerprint)")
              .font(.system(.footnote, design: .monospaced))
              .textSelection(.enabled)
            Button("key_changes_accept") { Task { await accept(change) } }
              .buttonStyle(.bordered)
              .disabled(isAccepting)
          }
          .padding(.vertical, 4)
        }
        if let maybeFailure {
          Text(maybeFailure.message).font(.app(.footnote)).foregroundStyle(Theme.danger)
        }
      } header: {
        Text("key_changes_title")
      }
    }
  }

  private func accept(_ change: KeyChange) async {
    isAccepting = true
    maybeFailure = await model.performReporting(
      .acceptKeyChange(userId: change.userId, fingerprint: change.fingerprint))
    changes = await model.keyChanges()
    isAccepting = false
  }
}

/// The key backup in plain words (issue #410): stored or not, and how it is protected.
private struct KeyBackupSection: View {
  let backup: BackupSnapshot.KeyBackup

  var body: some View {
    Section {
      Label {
        Text(title)
      } icon: {
        Image(systemName: isOk ? "checkmark.shield" : "exclamationmark.shield")
          .foregroundStyle(isOk ? Color.green : Color.orange)
      }
      .accessibilityElement(children: .combine)
    } header: {
      Text("backup_title")
    } footer: {
      VStack(alignment: .leading, spacing: 4) {
        Text(detail)
        if backup.hasOrganization {
          Text("backup_organization")
        }
      }
    }
  }

  private var isOk: Bool { backup.isStored && backup.hasPassphrase }

  private var title: LocalizedStringKey {
    if !backup.isStored { return "backup_missing" }
    return backup.hasPassphrase ? "backup_ok" : "backup_no_recovery"
  }

  private var detail: String {
    if !backup.isStored { return String(localized: "backup_missing_hint") }
    if !backup.hasPassphrase { return String(localized: "backup_no_recovery_hint") }
    guard let date = backup.passphraseSetDate else { return String(localized: "backup_passphrase") }
    return String(format: String(localized: "backup_passphrase_set"), date.formatted(date: .abbreviated, time: .omitted))
  }
}

/// The status this device last picked, kept across launches (`@AppStorage`).
enum PresenceChoice: String, CaseIterable, Identifiable {
  case online, busy, doNotDisturb, beRightBack, away, offline

  var id: String { rawValue }

  init(_ presence: Presence) {
    switch presence {
    case .online: self = .online
    case .busy: self = .busy
    case .doNotDisturb: self = .doNotDisturb
    case .beRightBack: self = .beRightBack
    case .away: self = .away
    case .offline: self = .offline
    }
  }

  var presence: Presence {
    switch self {
    case .online: return .online
    case .busy: return .busy
    case .doNotDisturb: return .doNotDisturb
    case .beRightBack: return .beRightBack
    case .away: return .away
    case .offline: return .offline
    }
  }
}

/// The text of a built-in status preset of the core (`status_preset_<id>`), resolved here so the
/// string catalog check sees every key.
enum StatusPresetText {
  static func text(for id: String) -> String {
    switch id {
    case "meeting": return String(localized: "status_preset_meeting")
    case "commuting": return String(localized: "status_preset_commuting")
    case "focusing": return String(localized: "status_preset_focusing")
    case "sick": return String(localized: "status_preset_sick")
    default: return String(localized: "status_preset_vacation")
    }
  }
}

extension StatusExpiryValue {
  var title: LocalizedStringKey {
    switch self {
    case .never: return "expiry_never"
    case .thirtyMinutes: return "expiry_30_minutes"
    case .oneHour: return "expiry_1_hour"
    case .today: return "expiry_today"
    case .thisWeek: return "expiry_this_week"
    }
  }
}

/// Existing device: joins a new device by the code it shows (scanned or typed), then the user types the
/// short code the new device shows (e2ee.md §5). This device never shows that code.
struct ApproveLinkView: View {
  @Environment(AppModel.self) private var model

  private enum Step: Equatable {
    case enterCode, typeCode, done
  }

  @State private var code = ""
  @State private var step = Step.enterCode
  /// Why the last attempt ended (on the new device); not about the code typed here.
  @State private var maybeNotice: LocalizedStringKey?
  /// A missing code or the server's refusal of it, shown at the code field.
  @State private var maybeProblem: TextProblem?
  @State private var isWorking = false
  @State private var isScanning = false
  @FocusState private var isCodeFocused: Bool
  @AccessibilityFocusState private var isCodeAccessibilityFocused: Bool

  var body: some View {
    Form {
      switch step {
      case .enterCode:
        Section {
          if let notice = maybeNotice {
            Text(notice).font(.app(.footnote)).foregroundStyle(Theme.danger)
          }
          Text("approve_hint").foregroundStyle(Theme.textMuted)
          Button("approve_scan", systemImage: "qrcode.viewfinder") { isScanning = true }
            .disabled(isWorking)
          Text("approve_new_phone_hint").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
          VStack(alignment: .leading, spacing: 6) {
            TextField("approve_code", text: $code, axis: .vertical)
              .textInputAutocapitalization(.never)
              .autocorrectionDisabled()
              .font(.system(.body, design: .monospaced))
              .focused($isCodeFocused)
              .accessibilityFocused($isCodeAccessibilityFocused)
              .fieldError(maybeProblem?.message)
              .onChange(of: code) { maybeProblem = nil }
            FieldMessage(maybeError: maybeProblem?.message)
          }
          Button("approve_start") { Task { await approveTyped() } }
            .disabled(isWorking)
        }
      case .typeCode:
        Section {
          LinkTypedCodeForm(
            onApproved: { step = .done },
            onEnded: { reason in restart(with: LocalizedStringKey(reason)) },
            onCancel: {
              Task { await model.cancelLinkApproval() }
              restart(with: nil)
            })
        }
      case .done:
        Section { Label("approve_done", systemImage: "checkmark.circle") }
      }
    }
    .navigationTitle("approve_title")
    .navigationBarTitleDisplayMode(.inline)
    .sheet(isPresented: $isScanning) {
      ScanLinkCodeView { scanned in
        isScanning = false
        code = scanned
        Task { await approve(scanned) }
      }
    }
    .onDisappear {
      // Leaving the typed-code step: nothing is sent, the attempt is dropped.
      if step == .typeCode { Task { await model.cancelLinkApproval() } }
    }
  }

  /// A typed code: an empty field is said at the field, not sent.
  private func approveTyped() async {
    if let problem = TextProblem.required(code, missing: "approve_code_missing") {
      showAtField(problem)
      return
    }
    await approve(code)
  }

  /// Joins the new device whose code was scanned or typed; the typed-code step follows. The
  /// server's refusal of the code (expired, for the other device) goes to the code field.
  private func approve(_ text: String) async {
    guard !isWorking else { return }
    isWorking = true
    maybeNotice = nil
    maybeProblem = nil
    do {
      try await model.approveLink(code: text)
      step = .typeCode
    } catch {
      showAtField(.refused(AppFailure(CoreFailure(error))))
    }
    isWorking = false
  }

  private func showAtField(_ problem: TextProblem) {
    maybeProblem = problem
    isCodeFocused = true
    isCodeAccessibilityFocused = true
  }

  private func restart(with maybeMessage: LocalizedStringKey?) {
    code = ""
    maybeProblem = nil
    maybeNotice = maybeMessage
    step = .enterCode
  }
}

/// What counts as a mention besides `@username`: `@channel`, the first name and the user's own
/// keywords. The core saves the rules in the encrypted store; the notification extension applies
/// them to pushed messages too.
struct NotificationRulesView: View {
  @Environment(AppModel.self) private var model

  @State private var rules = MentionSettings(isFirstNameMention: true, doChannelMentionsNotify: true, keywords: [])
  @State private var isLoaded = false
  @State private var newKeyword = ""
  @State private var maybeKeywordProblem: TextProblem?
  @FocusState private var isKeywordFocused: Bool
  @AccessibilityFocusState private var isKeywordAccessibilityFocused: Bool

  var body: some View {
    Form {
      Section {
        Toggle("rules_first_name", isOn: $rules.isFirstNameMention)
        Toggle("rules_channel", isOn: $rules.doChannelMentionsNotify)
      } footer: {
        Text("rules_hint")
      }
      Section("rules_keywords") {
        ForEach(rules.keywords, id: \.self) { keyword in Text(keyword) }
          .onDelete { offsets in rules.keywords.remove(atOffsets: offsets) }
        VStack(alignment: .leading, spacing: 6) {
          HStack {
            TextField("rules_keyword_hint", text: $newKeyword)
              .textInputAutocapitalization(.never)
              .autocorrectionDisabled()
              .focused($isKeywordFocused)
              .accessibilityFocused($isKeywordAccessibilityFocused)
              .accessibilityLabel(Text("rules_keyword_label"))
              .fieldError(maybeKeywordProblem?.message)
              .onSubmit(addKeyword)
              .onChange(of: newKeyword) { maybeKeywordProblem = nil }
            Button("rules_keyword_add", action: addKeyword)
          }
          FieldMessage(maybeError: maybeKeywordProblem?.message)
        }
      }
    }
    .navigationTitle("rules_title")
    .navigationBarTitleDisplayMode(.inline)
    .task {
      rules = await model.mentionSettings()
      isLoaded = true
    }
    .onChange(of: rules) { _, updated in
      if isLoaded { Task { await model.setMentionSettings(updated) } }
    }
  }

  /// Adds the typed keyword; an empty one or one already in the list is said at the field.
  private func addKeyword() {
    if let problem = keywordProblem(newKeyword, existing: rules.keywords) {
      maybeKeywordProblem = problem
      isKeywordFocused = true
      isKeywordAccessibilityFocused = true
      return
    }
    rules.keywords.append(newKeyword.trimmingCharacters(in: .whitespacesAndNewlines))
    newKeyword = ""
  }
}

import SwiftUI

/// The calendar list (§10.1; a sheet on the iPhone, the sidebar on the iPad): personal calendars,
/// then the team calendars per space; each with show/hide, the user's own colour, the protection
/// badge and where its copy stands (waiting for access, writes waiting or failed); the quiet line
/// after another device or member switched the protection, and the one question a device restored
/// from a backup alone asks about a readable calendar (§5.1); "Tell me about new and changed
/// events" for team calendars (§8).
struct CalendarListView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let store: CalendarStore
  /// In a sheet: a Done button.
  var isSheet = true

  @State private var maybeConfirming: CalendarInfo?
  @State private var maybeColoring: CalendarInfo?
  /// "Connect a calendar app" (§7.2): for every calendar (empty ID) or one.
  @State private var maybeConnecting: ConnectTarget?
  @State private var maybeEncrypting: CalendarInfo?
  /// With people (§5.4): the calendar being shared, the one being given up, and the offered ones.
  @State private var maybeSharing: CalendarInfo?
  @State private var maybeLeaving: CalendarInfo?
  @State private var isAddingShared = false
  /// Sharing is among the team: guests neither share nor add offered calendars.
  @State private var isGuest = true
  /// Names for the protection notice ("Space admin A made this calendar readable").
  @State private var userNames: [String: String] = [:]

  var body: some View {
    List {
      Section {
        ForEach(personal) { calendar in row(calendar) }
      } header: {
        Text("calendar_list_personal")
      }
      if !sharedWithMe.isEmpty || !isGuest {
        Section {
          ForEach(sharedWithMe) { calendar in row(calendar) }
          if !isGuest {
            Button("calendar_offers_open", systemImage: "calendar.badge.plus") { isAddingShared = true }
          }
        } header: {
          Text("calendar_list_shared")
        }
      }
      // Whole-team calendars (§4.2a) above the spaces.
      if !wholeTeam.isEmpty {
        Section {
          ForEach(wholeTeam) { calendar in row(calendar) }
        } header: {
          Text("calendar_list_whole_team")
        }
      }
      ForEach(teamSpaces, id: \.self) { spaceId in
        Section {
          ForEach(team.filter { $0.scope.spaceId == spaceId }) { calendar in row(calendar) }
        } header: {
          Text("calendar_list_team \(spaceName(spaceId))")
        }
      }
      ColleaguesListSection(store: store)
      Section {
        Button("calendar_connect_entry", systemImage: "iphone.and.arrow.forward") { maybeConnecting = ConnectTarget(maybeCalendarId: nil) }
        Button("calendar_list_refresh", systemImage: "arrow.clockwise") {
          Task { await model.calendarCommand(.refresh) }
        }
      }
    }
    .navigationTitle("calendar_list_title")
    .navigationBarTitleDisplayMode(.inline)
    .toolbar {
      if isSheet {
        ToolbarItem(placement: .confirmationAction) { Button("done") { dismiss() } }
      }
    }
    .task { isGuest = await model.browseSnapshot()?.me.isGuest ?? true }
    .task(id: model.changeCount) {
      await store.refresh(model)
      if store.calendars.contains(where: { $0.maybeProtectionNotice?.maybeChangedBy != nil }) {
        userNames = await model.displayNames()
      }
    }
    .alert(
      "calendar_readable_keep_title",
      isPresented: Binding(get: { maybeConfirming != nil }, set: { if !$0 { maybeConfirming = nil } }),
      presenting: maybeConfirming
    ) { calendar in
      Button("calendar_readable_keep") {
        Task { await model.calendarCommand(.confirmReadable(calendarId: calendar.id)) }
      }
      Button("cancel", role: .cancel) {}
    } message: { calendar in
      Text("calendar_readable_keep_text \(calendarName(calendar))")
    }
    .sheet(item: $maybeConnecting) { target in
      CalendarConnectView(maybeCalendarId: target.maybeCalendarId, spaceNames: store.spaceNames)
    }
    .alert(
      "calendar_encrypt_question",
      isPresented: Binding(get: { maybeEncrypting != nil }, set: { if !$0 { maybeEncrypting = nil } }),
      presenting: maybeEncrypting
    ) { calendar in
      Button("calendar_encrypt_confirm", role: .destructive) {
        Task { await model.calendarCommand(.setProtection(calendarId: calendar.id, isReadable: false)) }
      }
      Button("cancel", role: .cancel) {}
    } message: { _ in
      Text("calendar_encrypt_consequences")
    }
    .sheet(item: $maybeSharing) { calendar in CalendarShareView(store: store, calendar: calendar) }
    .sheet(isPresented: $isAddingShared) { CalendarOffersView(store: store) }
    .alert(
      "calendar_leave_question",
      isPresented: Binding(get: { maybeLeaving != nil }, set: { if !$0 { maybeLeaving = nil } }),
      presenting: maybeLeaving
    ) { calendar in
      Button("calendar_leave", role: .destructive) {
        Task { await model.leaveCalendar(calendar.id) }
      }
      Button("cancel", role: .cancel) {}
    } message: { _ in
      Text("calendar_leave_consequences")
    }
    .sheet(item: $maybeColoring) { calendar in
      ColorChoiceSheet(calendar: calendar, selected: calendar.maybeColor) { maybeColor in
        change(calendar, isHidden: calendar.isHidden, maybeColor: maybeColor)
      }
      .presentationDetents([.height(260)])
    }
  }

  private var shown: [CalendarInfo] { store.calendars.filter { !$0.isArchived } }
  private var personal: [CalendarInfo] { shown.filter { !$0.isShared && !$0.isSharedWithMe } }
  private var sharedWithMe: [CalendarInfo] { shown.filter(\.isSharedWithMe) }
  private var wholeTeam: [CalendarInfo] { shown.filter(\.isWorkspace) }
  private var team: [CalendarInfo] { shown.filter(\.isTeam) }

  private var teamSpaces: [String] {
    var seen: [String] = []
    for calendar in team {
      let spaceId = calendar.scope.spaceId ?? ""
      if !seen.contains(spaceId) { seen.append(spaceId) }
    }
    return seen.sorted { (store.spaceNames[$0] ?? "") < (store.spaceNames[$1] ?? "") }
  }

  private func spaceName(_ spaceId: String) -> String {
    store.spaceNames[spaceId] ?? String(localized: "calendar_list_space_unknown")
  }

  private func row(_ calendar: CalendarInfo) -> some View {
    CalendarListRow(
      calendar: calendar, maybeSettings: store.maybeSettings, userNames: userNames,
      onShow: { isShown in change(calendar, isHidden: !isShown, maybeColor: store.maybeSettings?.colorOf(calendar.id)) },
      onColor: { maybeColoring = calendar },
      onConfirm: { maybeConfirming = calendar },
      onNotify: { isOn in
        guard let settings = store.maybeSettings else { return }
        Task { await store.save(settings.withNotifiesChanges(calendar.id, isOn), model) }
      },
      onKeepPrivate: { isOn in
        guard let settings = store.maybeSettings else { return }
        Task { await store.save(settings.withFreeBusyExcluded(calendar.id, isOn), model) }
      },
      onConnect: { maybeConnecting = ConnectTarget(maybeCalendarId: calendar.id) },
      onEncrypt: canEncryptAgain(calendar) ? { maybeEncrypting = calendar } : nil,
      onShare: !isGuest && calendar.canManage && !calendar.isShared ? { maybeSharing = calendar } : nil,
      onLeave: { maybeLeaving = calendar })
  }

  /// Who made a team calendar readable may encrypt it again, besides its managers (§7.2).
  private func canEncryptAgain(_ calendar: CalendarInfo) -> Bool {
    guard !calendar.isEncrypted else { return false }
    if calendar.canManage { return true }
    guard let notice = calendar.maybeProtectionNotice, notice.isReadable, let changedBy = notice.maybeChangedBy else { return false }
    return changedBy == model.maybeUserId
  }

  /// Show/hide and the own colour are the user's synced settings (`CalendarLook`, §10.4).
  private func change(_ calendar: CalendarInfo, isHidden: Bool, maybeColor: String?) {
    guard let settings = store.maybeSettings else { return }
    Task { await store.save(settings.withLook(calendar.id, isHidden: isHidden, maybeColor: maybeColor), model) }
  }
}

/// A calendar of the list: a check to show it, its name and state, the lock, its colour.
private struct CalendarListRow: View {
  let calendar: CalendarInfo
  let maybeSettings: CalendarSettings?
  let userNames: [String: String]
  let onShow: (Bool) -> Void
  let onColor: () -> Void
  let onConfirm: () -> Void
  let onNotify: (Bool) -> Void
  let onKeepPrivate: (Bool) -> Void
  let onConnect: () -> Void
  let onEncrypt: (() -> Void)?
  /// Nil where the user can't share it: guests, and calendars that aren't their own.
  let onShare: (() -> Void)?
  let onLeave: () -> Void

  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 12) {
        Button { onShow(calendar.isHidden) } label: {
          HStack(spacing: 12) {
            Image(systemName: calendar.isHidden ? "circle" : "checkmark.circle.fill")
              .font(.system(size: 20))
              .foregroundStyle(calendar.isHidden ? Theme.textMuted : (calendarColor(calendar.maybeColor) ?? Theme.accent))
            VStack(alignment: .leading, spacing: 2) {
              Text(verbatim: calendarName(calendar)).foregroundStyle(Theme.text).lineLimit(1)
              sharedLine
              if let status = statusKey {
                Text(status).font(.app(.footnote)).foregroundStyle(Theme.textMuted)
              }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
          }
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(calendar.isHidden ? [] : .isSelected)
        .accessibilityHint(Text("calendar_list_show_hint"))
        ProtectionBadge(calendar: calendar)
        Button(action: onColor) {
          Circle()
            .fill(calendarColor(calendar.maybeColor) ?? Theme.accent)
            .frame(width: 20, height: 20)
            .frame(width: 44, height: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(Text("calendar_color_change \(calendarName(calendar))"))
      }
      if let notice = calendar.maybeProtectionNotice {
        // Who and when (§7.2).
        HStack(spacing: 4) {
          Text(noticeKey(notice))
          Text(verbatim: "· " + Date(timeIntervalSince1970: Double(notice.atMs) / 1000).formatted(.relative(presentation: .named)))
        }
        .font(.app(.footnote)).foregroundStyle(Theme.textMuted)
      }
      // Only a device restored from a backup alone asks, once (§5.1, case 4).
      if calendar.needsReadableConfirmation {
        Text("calendar_readable_restored").font(.app(.footnote))
        Button("calendar_readable_review", action: onConfirm).buttonStyle(.borderless).font(.app(.subheadline))
      }
      // "Tell me about new and changed events" (§8): calendars others write to only, off by default.
      if calendar.hasOthers, let settings = maybeSettings {
        Toggle(
          "calendar_list_notify_changes",
          isOn: Binding(get: { settings.notifiesChanges(calendar.id) }, set: { onNotify($0) })
        )
        .font(.app(.footnote))
      }
      // "Keep private" (§6.3): colleagues don't see busy times from this calendar. Somebody else's
      // stays out of the user's busy times and apps anyway.
      if !calendar.isSharedWithMe, let settings = maybeSettings {
        Toggle(
          "calendar_keep_private",
          isOn: Binding(get: { settings.isFreeBusyExcluded(calendar.id) }, set: { onKeepPrivate($0) })
        )
        .font(.app(.footnote))
      }
      HStack {
        if let onShare {
          Button("calendar_people_open", action: onShare).buttonStyle(.borderless)
        }
        if calendar.isSharedWithMe {
          Button("calendar_leave_open", action: onLeave).buttonStyle(.borderless)
        } else {
          Button("calendar_use_in_app", action: onConnect).buttonStyle(.borderless)
        }
        if let onEncrypt {
          Button("calendar_encrypt_again", action: onEncrypt).buttonStyle(.borderless)
        }
      }
      .font(.app(.subheadline))
    }
  }

  /// Whose calendar it is, or with whom the user shares theirs.
  @ViewBuilder
  private var sharedLine: some View {
    Group {
      if let owner = calendar.maybeOwnerName {
        if owner != calendarName(calendar) { Text(verbatim: owner) }
      } else if let sharing = calendar.maybeOwnSharing {
        if sharing.maybeTeam != nil {
          Text("calendar_shared_with_team")
        } else if !sharing.people.isEmpty {
          Text("calendar_shared_with \(sharing.people.count)")
        }
      }
    }
    .font(.app(.footnote)).foregroundStyle(Theme.textMuted)
  }

  /// The quiet line after another device or member switched the protection (§5.1).
  private func noticeKey(_ notice: ProtectionNotice) -> LocalizedStringKey {
    guard let changedBy = notice.maybeChangedBy else {
      return notice.isReadable ? "calendar_protection_notice_readable_own" : "calendar_protection_notice_encrypted_own"
    }
    let name = userNames[changedBy] ?? String(localized: "calendar_notice_someone")
    return notice.isReadable ? "calendar_protection_notice_readable \(name)" : "calendar_protection_notice_encrypted \(name)"
  }

  /// Where a calendar's copy stands, in words; nil when all is well.
  private var statusKey: LocalizedStringKey? {
    if calendar.failedWrites > 0 { return "calendar_status_failed_writes \(calendar.failedWrites)" }
    // The calendar's group hasn't let this device in yet (§4.2, §5.4).
    if calendar.isWaiting {
      if calendar.isSharedWithMe { return "calendar_status_waiting_owner" }
      return calendar.maybeOwnSharing == nil ? "calendar_status_waiting_for_access" : "calendar_status_waiting_own_device"
    }
    if calendar.sync == "failed" { return "calendar_status_failed" }
    if calendar.pendingWrites > 0 { return "calendar_status_pending_writes \(calendar.pendingWrites)" }
    if calendar.sync == "stale" { return "calendar_status_updating" }
    return nil
  }
}

/// The lock for an end-to-end encrypted calendar, the open lock for one the server can read (§5.1).
struct ProtectionBadge: View {
  let calendar: CalendarInfo

  var body: some View {
    Image(systemName: calendar.isEncrypted ? "lock.fill" : "lock.open")
      .font(.app(.footnote))
      .foregroundStyle(Theme.textMuted)
      .accessibilityLabel(
        Text(calendar.isEncrypted ? "calendar_protection_encrypted" : "calendar_protection_readable"))
  }
}

/// The colours to pick from, the selected one marked; "Calendar's colour" goes back to none.
private struct ColorChoiceSheet: View {
  @Environment(\.dismiss) private var dismiss
  let calendar: CalendarInfo
  let selected: String?
  let onPick: (String?) -> Void

  var body: some View {
    NavigationStack {
      VStack(spacing: 20) {
        LazyVGrid(columns: Array(repeating: GridItem(.flexible()), count: 4), spacing: 16) {
          ForEach(Array(calendarColors.enumerated()), id: \.offset) { index, hex in
            let isSelected = hex.caseInsensitiveCompare(selected ?? "") == .orderedSame
            Button {
              onPick(hex)
              dismiss()
            } label: {
              Circle()
                .fill(calendarColor(hex) ?? Theme.accent)
                .frame(width: 36, height: 36)
                .overlay { if isSelected { Image(systemName: "checkmark").foregroundStyle(.white) } }
                .frame(width: 44, height: 44)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(Text("calendar_color_number \(index + 1)"))
            .accessibilityAddTraits(isSelected ? .isSelected : [])
          }
        }
        Button("calendar_color_reset") {
          onPick(nil)
          dismiss()
        }
      }
      .padding()
      .navigationTitle(Text(verbatim: calendarName(calendar)))
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button("cancel") { dismiss() } }
      }
    }
  }
}

/// Which calendars the connect sheet is for: all (nil) or one.
struct ConnectTarget: Identifiable, Equatable {
  let maybeCalendarId: String?

  var id: String { maybeCalendarId ?? "" }
}

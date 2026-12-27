import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// Where the sheet is.
private enum ConnectStep: Equatable {
  /// "Use in another app…" on a calendar that can't be shared: why.
  case cannotShare
  /// The one-time notice before the calendar is shared.
  case notice
  /// The switch is sent; the sheet goes on once the calendar reads as shared.
  case sharing
  /// Shared: looking whether an app connection shows it already.
  case checking
  /// It will appear in the connected apps.
  case shared
  /// "Connect a calendar app": the form.
  case form
}

/// Calendars in other apps (docs/calendar.md §7.2). With `maybeCalendarId` ("Use in another app…")
/// the calendar is shared: a one-time notice (remembered in the synced settings), then the switch to
/// readable with the name apps show for it; once it reads as shared (the calendar mark moves, no
/// polling), a user with an app connection for every shared calendar is told it will appear there,
/// anyone else goes on to the form. Without it ("Connect a calendar app…") the form makes an app
/// password, shown once, for every shared calendar (also those shared later) unless the user picks
/// "Only these calendars". From "Use in another app…" a read-only subscribe link for that calendar
/// can be chosen when the policy allows.
struct CalendarConnectView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let maybeCalendarId: String?
  let spaceNames: [String: String]

  @State private var maybePlan: ConnectPlan?
  /// The plan narrowed to the calendar being shared: its notice is the one marked seen.
  @State private var maybeTargetPlan: ConnectPlan?
  @State private var isPlanFailed = false
  @State private var maybeStep: ConnectStep?
  @State private var isSwitchPending = false
  @State private var isNoticeShown = false
  @State private var name = ""
  @State private var isReadOnly = false
  @State private var isLink = false
  @State private var isOnlyChosen = false
  @State private var chosen: Set<String> = []
  @State private var wasRefused = false
  @State private var isSaving = false
  @State private var maybeFailure: LocalizedStringKey?
  @State private var maybeMade: CreatedCalendarAccess?
  @FocusState private var isNameFocused: Bool

  var body: some View {
    NavigationStack {
      Form {
        if let made = maybeMade {
          MadeSections(made: made, plan: maybePlan, spaceNames: spaceNames)
        } else if let plan = maybePlan, let step = maybeStep {
          stepSections(step, plan: plan)
        } else if isPlanFailed {
          Text("calendar_connect_unavailable")
        } else {
          ProgressView()
        }
      }
      .navigationTitle(title)
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { toolbar }
      .task(id: model.changeCount) { await readPlan() }
      .task(id: maybeStep) { await checkConnection() }
      .alert("calendar_connect_notice_title", isPresented: $isNoticeShown) {
        Button("calendar_connect_notice_confirm") { share() }
        Button("cancel", role: .cancel) { dismiss() }
      } message: {
        Text(verbatim: noticeText)
      }
    }
  }

  private var maybeTarget: ConnectCalendar? {
    guard let calendarId = maybeCalendarId else { return nil }
    return maybePlan?.calendar(calendarId)
  }

  private var title: LocalizedStringKey {
    if maybeMade != nil { return "calendar_connect_made_title" }
    return maybeStep == .form ? "calendar_connect_title" : "calendar_connect_one_title"
  }

  @ToolbarContentBuilder
  private var toolbar: some ToolbarContent {
    ToolbarItem(placement: .cancellationAction) {
      Button(maybeMade == nil && maybeStep == .form ? "cancel" : "calendar_connect_done") { dismiss() }
    }
    if maybeMade == nil && maybeStep == .form {
      ToolbarItem(placement: .confirmationAction) {
        if isSaving {
          ProgressView()
        } else {
          Button(isLink ? "calendar_connect_make_link" : "calendar_connect_make", action: submit)
            .disabled(maybePlan == nil || maybePlan?.isCaldavForbidden == true)
        }
      }
    }
  }

  @ViewBuilder
  private func stepSections(_ step: ConnectStep, plan: ConnectPlan) -> some View {
    switch step {
    case .cannotShare:
      Section { Text(cannotShareKey(plan)) }
    case .notice, .sharing, .checking:
      Section {
        HStack {
          ProgressView()
          Text("calendar_connect_switching")
        }
      }
    case .shared:
      Section {
        Text("calendar_connect_shared \(maybeTarget.map(connectName) ?? "")")
        Button("calendar_connect_another") { maybeStep = .form }
      }
    case .form:
      formSections(plan)
    }
  }

  private func cannotShareKey(_ plan: ConnectPlan) -> LocalizedStringKey {
    if plan.isCaldavForbidden { return "calendar_connect_forbidden" }
    switch maybeTarget?.standing.standing {
    case "not_allowed": return "calendar_share_not_allowed"
    case "encrypted": return "calendar_share_not_yours"
    case "shared_with_people": return "calendar_connect_shared_with_people"
    default: return "calendar_connect_unavailable"
    }
  }

  @ViewBuilder
  private func formSections(_ plan: ConnectPlan) -> some View {
    Section {
      Text("calendar_connect_intro").font(.app(.footnote))
      if plan.isCaldavForbidden {
        Text("calendar_connect_forbidden").foregroundStyle(Theme.danger)
      }
    }
    if !plan.isCaldavForbidden {
      let nameError = nameErrorKey(plan)
      Section {
        TextField("calendar_connect_name", text: $name, prompt: Text("calendar_connect_name_example"))
          .focused($isNameFocused)
          .submitLabel(.done)
          .accessibilityHint(nameError.map { Text($0) } ?? Text("calendar_connect_name_hint"))
        if let error = nameError {
          Text(error).font(.app(.footnote)).foregroundStyle(Theme.danger)
        }
      } footer: {
        Text("calendar_connect_name_hint")
      }
      if maybeTarget?.isShared == true && plan.allowsSubscribeLinks {
        Section {
          Picker("calendar_connect_kind", selection: $isLink) {
            Text("calendar_connect_kind_password").tag(false)
            Text("calendar_connect_kind_link").tag(true)
          }
          .pickerStyle(.inline)
        } footer: {
          if isLink { Text("calendar_connect_link_warning") }
        }
      }
      if !isLink {
        Section {
          Picker("calendar_connect_access", selection: $isReadOnly) {
            Text("calendar_connect_read_write").tag(false)
            Text("calendar_connect_read_only").tag(true)
          }
          .pickerStyle(.inline)
        }
        calendarSection(plan)
      }
      if let failure = maybeFailure {
        Section { Text(failure).foregroundStyle(Theme.danger) }
      }
    }
  }

  @ViewBuilder
  private func calendarSection(_ plan: ConnectPlan) -> some View {
    let isMissing = wasRefused && requestOf(plan).problems.contains(ConnectRequest.noCalendars)
    Section {
      Picker("calendar_connect_calendars", selection: $isOnlyChosen) {
        Text("calendar_connect_reach_all").tag(false)
        Text("calendar_connect_reach_only").tag(true)
      }
      .pickerStyle(.inline)
      .labelsHidden()
      .disabled(plan.shared.isEmpty)
      ForEach(plan.shared) { calendar in
        let isOn = !isOnlyChosen || chosen.contains(calendar.calendarId)
        Toggle(
          isOn: Binding(
            get: { isOn },
            set: { isChosen in
              if isChosen { chosen.insert(calendar.calendarId) } else { chosen.remove(calendar.calendarId) }
            })
        ) {
          Text(verbatim: connectName(calendar))
        }
        .disabled(!isOnlyChosen)
      }
      if isMissing {
        Text("calendar_connect_error_calendars").font(.app(.footnote)).foregroundStyle(Theme.danger)
      }
    } header: {
      Text("calendar_connect_calendars")
    } footer: {
      VStack(alignment: .leading, spacing: 4) {
        if !isOnlyChosen { Text("calendar_connect_reach_all_hint") }
        Text(plan.shared.isEmpty ? "calendar_connect_none_shared" : "calendar_connect_add_hint")
      }
    }
    .accessibilityHint(isMissing ? Text("calendar_connect_error_calendars") : Text(verbatim: ""))
  }

  /// The notice, and for a team calendar what changes for everyone in it.
  private var noticeText: String {
    guard let calendar = maybeTarget else { return "" }
    var lines = [String(localized: "calendar_connect_notice \(connectName(calendar))")]
    if calendar.isTeam { lines.append(String(localized: "calendar_connect_notice_team")) }
    lines.append(String(localized: "calendar_readable_consequences"))
    return lines.joined(separator: "\n\n")
  }

  private func readPlan() async {
    if let plan = await model.connectPlan(calendarId: nil) {
      maybePlan = plan
    } else if maybePlan == nil {
      isPlanFailed = true
    }
    if let calendarId = maybeCalendarId, let targetPlan = await model.connectPlan(calendarId: calendarId) {
      maybeTargetPlan = targetPlan
    }
    advance()
  }

  /// Where the sheet starts once the plans are in, and the step after the switch once the calendar
  /// reads as shared.
  private func advance() {
    guard let plan = maybePlan else { return }
    guard let calendarId = maybeCalendarId else {
      if maybeStep == nil { maybeStep = .form }
      return
    }
    if maybeStep == .sharing && !isSwitchPending && maybeTarget?.isShared == true {
      maybeStep = .checking
      return
    }
    guard maybeStep == nil, maybeTargetPlan != nil else { return }
    let target = plan.calendar(calendarId)
    if target?.isShared == true {
      maybeStep = .checking
    } else if target?.isToSwitch == true {
      if target?.needsNotice == true {
        maybeStep = .notice
        isNoticeShown = true
      } else {
        share()
      }
    } else {
      maybeStep = .cannotShare
    }
  }

  /// Shares the calendar: the settings with its notice seen, then the switch with the name apps show.
  private func share() {
    guard let calendarId = maybeCalendarId, let targetPlan = maybeTargetPlan else { return }
    maybeStep = .sharing
    isSwitchPending = true
    Task {
      var isQueued = true
      if let settings = await model.calendarSettings(), let seen = model.settingsWithNoticesSeen(settings, plan: targetPlan) {
        isQueued = await model.calendarCommand(.setSettings(seen))
      }
      let sharedName = model.sharedName(
        calendarId: calendarId, plan: targetPlan, defaultName: String(localized: "calendar_default_name"))
      if isQueued {
        isQueued = await model.calendarCommand(
          .setProtection(calendarId: calendarId, isReadable: true, maybeSharedName: sharedName))
      }
      isSwitchPending = false
      if isQueued {
        advance()
      } else {
        maybeStep = .notice
        isNoticeShown = true
      }
    }
  }

  private func checkConnection() async {
    guard maybeStep == .checking else { return }
    maybeStep = await model.hasCalendarAppConnection() ? .shared : .form
  }

  private func requestOf(_ plan: ConnectPlan) -> ConnectRequest {
    if isLink, let calendarId = maybeCalendarId {
      return model.subscribeLinkRequest(name: name, calendarId: calendarId, plan: plan)
    }
    let maybeOnly = isOnlyChosen ? plan.shared.map(\.calendarId).filter(chosen.contains) : nil
    return model.appPasswordRequest(name: name, isReadOnly: isReadOnly, maybeOnly: maybeOnly, plan: plan)
  }

  private func nameErrorKey(_ plan: ConnectPlan) -> LocalizedStringKey? {
    guard wasRefused else { return nil }
    let problems = requestOf(plan).problems
    if problems.contains(ConnectRequest.nameMissing) { return "calendar_connect_error_name" }
    if problems.contains(ConnectRequest.nameTooLong) { return "calendar_connect_error_name_long" }
    return nil
  }

  private func submit() {
    guard let plan = maybePlan else { return }
    let request = requestOf(plan)
    guard let body = request.maybeBody else {
      wasRefused = true
      if request.problems.contains(where: { $0 != ConnectRequest.noCalendars }) { isNameFocused = true }
      return
    }
    maybeFailure = nil
    isSaving = true
    Task {
      switch await model.createCalendarAccess(body: body, isLink: isLink) {
      case .success(let created): maybeMade = created
      case .failure(.notAllowed): maybeFailure = "calendar_connect_not_allowed_error"
      case .failure(.other): maybeFailure = "calendar_connect_failed"
      }
      isSaving = false
    }
  }

  private func connectName(_ calendar: ConnectCalendar) -> String {
    connectCalendarName(calendar, spaceNames: spaceNames)
  }
}

/// A calendar's name in the sheet: the default one's word, a team calendar with its space.
private func connectCalendarName(_ calendar: ConnectCalendar, spaceNames: [String: String]) -> String {
  let name = calendar.name.isEmpty ? String(localized: "calendar_default_name") : calendar.name
  guard let spaceId = calendar.scope.spaceId, let space = spaceNames[spaceId] else { return name }
  return "\(name) · \(space)"
}

/// The password, shown once, with what each app needs.
private struct MadeSections: View {
  @Environment(AppModel.self) private var model
  let made: CreatedCalendarAccess
  let plan: ConnectPlan?
  let spaceNames: [String: String]

  var body: some View {
    Section {
      Text(made.access.isLink ? "calendar_connect_link_once \(made.access.name)" : "calendar_connect_once \(made.access.name)")
    }
    if made.access.isLink {
      Section {
        ValueRow(label: "calendar_connect_link", value: model.subscribeURL(made), isSecret: true)
      } footer: {
        Text("calendar_connect_link_warning")
      }
    } else {
      let maybeAddresses = model.connectAddresses(made, sharedNow: plan?.shared.map(\.calendarId) ?? [])
      Section {
        if let addresses = maybeAddresses {
          ValueRow(label: "calendar_connect_server", value: addresses.serverUrl, isSecret: false)
        }
        ValueRow(label: "calendar_connect_username", value: made.username, isSecret: false)
        ValueRow(label: "calendar_connect_password", value: made.secret, isSecret: true)
      }
      if let addresses = maybeAddresses, !addresses.calendarUrls.isEmpty {
        Section("calendar_connect_calendar_urls") {
          ForEach(addresses.calendarUrls, id: \.calendarId) { url in
            VStack(alignment: .leading, spacing: 4) {
              if let calendar = plan?.calendars.first(where: { $0.calendarId == url.calendarId }) {
                Text(verbatim: connectCalendarName(calendar, spaceNames: spaceNames)).font(.app(.footnote))
              }
              ValueRow(label: "calendar_connect_calendar_url", value: url.url, isSecret: false)
            }
          }
        }
      }
      Section("calendar_connect_hints") {
        Text("calendar_connect_hint_apple")
        Text("calendar_connect_hint_davx5")
        Text("calendar_connect_hint_thunderbird")
        Text("calendar_connect_hint_outlook")
      }
      .font(.app(.footnote))
    }
  }
}

/// A value to copy into the app; the password and the link leave the clipboard after a minute and
/// stay on this device.
private struct ValueRow: View {
  let label: LocalizedStringKey
  let value: String
  let isSecret: Bool

  var body: some View {
    HStack {
      VStack(alignment: .leading, spacing: 2) {
        Text(label).font(.app(.footnote)).foregroundStyle(Theme.textMuted)
        Text(verbatim: value).font(.system(.body, design: .monospaced)).textSelection(.enabled)
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      Button {
        if isSecret {
          UIPasteboard.general.setItems(
            [[UTType.plainText.identifier: value]],
            options: [.expirationDate: Date().addingTimeInterval(60), .localOnly: true])
        } else {
          UIPasteboard.general.string = value
        }
      } label: {
        Image(systemName: "doc.on.doc").frame(width: 44, height: 44)
      }
      .buttonStyle(.borderless)
      .accessibilityLabel(Text("calendar_connect_copy"))
    }
  }
}

/// Settings > Calendar > App passwords (docs/calendar.md §7.2): name, calendars, made and last used;
/// each can be revoked after a confirm, and "Connect a calendar app…" makes a new one.
struct AppPasswordsSection: View {
  @Environment(AppModel.self) private var model
  @State private var maybeTokens: [CalendarAccessToken]?
  @State private var isFailed = false
  @State private var version = 0
  @State private var isConnecting = false
  @State private var maybeRevoking: CalendarAccessToken?
  /// The chosen calendars' names as this app shows them; one it doesn't know any more is left out.
  @State private var calendarNames: [String: String] = [:]

  var body: some View {
    Section {
      if let tokens = maybeTokens {
        if tokens.isEmpty { Text("calendar_app_passwords_empty") }
        ForEach(tokens) { token in row(token) }
      } else if isFailed {
        Button("calendar_app_passwords_failed") { version += 1 }
      } else {
        ProgressView()
      }
      Button("calendar_connect_entry", systemImage: "plus") { isConnecting = true }
    } header: {
      Text("calendar_app_passwords")
    } footer: {
      Text("calendar_app_passwords_footer")
    }
    .task(id: model.changeCount) {
      guard let plan = await model.connectPlan(calendarId: nil) else { return }
      calendarNames = Dictionary(
        plan.calendars.map { ($0.calendarId, connectCalendarName($0, spaceNames: [:])) }, uniquingKeysWith: { first, _ in first })
    }
    .task(id: version) {
      if let tokens = await model.calendarAccessTokens() {
        maybeTokens = tokens
        isFailed = false
      } else {
        isFailed = true
      }
    }
    .sheet(isPresented: $isConnecting, onDismiss: { version += 1 }) {
      CalendarConnectView(maybeCalendarId: nil, spaceNames: [:])
    }
    .alert(
      "calendar_app_passwords_revoke_title",
      isPresented: Binding(get: { maybeRevoking != nil }, set: { if !$0 { maybeRevoking = nil } }),
      presenting: maybeRevoking
    ) { token in
      Button("calendar_app_passwords_revoke", role: .destructive) {
        Task {
          if await model.revokeCalendarAccess(token.id) { version += 1 }
        }
      }
      Button("cancel", role: .cancel) {}
    } message: { token in
      Text("calendar_app_passwords_revoke_text \(token.name)")
    }
  }

  private func row(_ token: CalendarAccessToken) -> some View {
    HStack {
      VStack(alignment: .leading, spacing: 2) {
        Text(verbatim: token.name)
        Text(token.isLink ? "calendar_app_passwords_link" : "calendar_app_passwords_password")
          .font(.app(.footnote)).foregroundStyle(Theme.textMuted)
        if token.reach.isAllShared {
          Text("calendar_app_passwords_all_shared").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
        } else {
          Text(verbatim: token.reach.calendars.compactMap { calendarNames[$0] }.joined(separator: ", "))
            .font(.app(.footnote)).foregroundStyle(Theme.textMuted)
        }
        Text(usedText(token)).font(.app(.footnote)).foregroundStyle(Theme.textMuted)
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      Button("calendar_app_passwords_revoke", role: .destructive) { maybeRevoking = token }
        .buttonStyle(.borderless)
    }
    .accessibilityElement(children: .combine)
  }

  private func usedText(_ token: CalendarAccessToken) -> LocalizedStringKey {
    let made = Date(timeIntervalSince1970: Double(token.createdAt) / 1000).formatted(date: .abbreviated, time: .omitted)
    guard let lastUsed = token.maybeLastUsedAt else { return "calendar_app_passwords_never_used \(made)" }
    let used = Date(timeIntervalSince1970: Double(lastUsed) / 1000).formatted(date: .abbreviated, time: .omitted)
    return "calendar_app_passwords_last_used \(made) \(used)"
  }
}

/// "Find a time" (docs/calendar.md §6.3): the invitees' and the user's busy times of the start's day,
/// the working hours shaded and the chosen time outlined; a tap on a row or a free time sets the
/// start, the length stays. Read again when the calendar changes (the answer comes in then).
struct FindTimeSection: View {
  @Environment(AppModel.self) private var model
  @Binding var form: EditorForm
  let inviteeIds: [String]
  let maybeSettings: CalendarSettings?

  @State private var isOpen = false
  @State private var maybeDay: FindTimeDay?
  @State private var names: [String: String] = [:]

  var body: some View {
    Section {
      Button(isOpen ? "calendar_find_time_hide" : "calendar_find_time", systemImage: "rectangle.split.3x1") {
        isOpen.toggle()
      }
      if isOpen, let day = maybeDay {
        if day.isLoading {
          Text("calendar_find_time_loading").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
        } else if day.isFailed {
          Text("calendar_find_time_failed").font(.app(.footnote)).foregroundStyle(Theme.danger)
        }
        ForEach(day.grid.rows, id: \.userId) { row in
          HStack(spacing: 8) {
            Text(verbatim: name(row.userId)).font(.app(.footnote)).lineLimit(1).frame(width: 88, alignment: .leading)
            track(row, grid: day.grid)
          }
          .accessibilityElement(children: .ignore)
          .accessibilityLabel(Text("calendar_find_time_row \(name(row.userId)) \(row.blocks.count)"))
        }
        let free = Array(day.grid.freeStarts.prefix(8))
        Text(free.isEmpty ? "calendar_find_time_none_free" : "calendar_find_time_free").font(.app(.footnote))
        ScrollView(.horizontal, showsIndicators: false) {
          HStack {
            ForEach(free, id: \.self) { start in
              Button(clock(start)) { pick(start) }.buttonStyle(.bordered)
            }
          }
        }
      }
    }
    .task(id: taskKey) { await read() }
  }

  private var taskKey: String {
    "\(isOpen) \(form.start.timeIntervalSince1970) \(form.end.timeIntervalSince1970) \(inviteeIds) \(model.changeCount)"
  }

  private func track(_ row: FindTimeRow, grid: FindTimeGrid) -> some View {
    GeometryReader { proxy in
      let span = CGFloat(max(grid.toMinute - grid.fromMinute, 1))
      let width = proxy.size.width
      let x = { (minute: Int) in CGFloat(min(max(minute - grid.fromMinute, 0), Int(span))) / span * width }
      ZStack(alignment: .leading) {
        RoundedRectangle(cornerRadius: 6).fill(Theme.border.opacity(0.5))
        if let hours = grid.maybeWorking {
          Rectangle().fill(Theme.accent.opacity(0.15)).frame(width: x(hours.end) - x(hours.start)).offset(x: x(hours.start))
        }
        ForEach(Array(row.blocks.enumerated()), id: \.offset) { _, block in
          Rectangle()
            .fill(block.kind == "out_of_office" ? Theme.textMuted : Theme.accent.opacity(block.kind == "tentative" ? 0.45 : 1))
            .frame(width: x(block.span.end) - x(block.span.start))
            .offset(x: x(block.span.start))
        }
        if let chosen = chosenSpan {
          RoundedRectangle(cornerRadius: 4).stroke(Theme.text, lineWidth: 2)
            .frame(width: x(chosen.end) - x(chosen.start)).offset(x: x(chosen.start))
        }
      }
      .contentShape(Rectangle())
      .onTapGesture { location in
        let minute = grid.fromMinute + Int(location.x / max(width, 1) * span)
        pick(min(max((minute + 15) / 30 * 30, 0), 24 * 60 - 30))
      }
    }
    .frame(height: 24)
    .clipShape(RoundedRectangle(cornerRadius: 6))
  }

  private var chosenSpan: MinuteSpan? {
    guard let length = form.lengthMinutes, length > 0 else { return nil }
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = form.timeZone
    let parts = calendar.dateComponents([.hour, .minute], from: form.start)
    let start = (parts.hour ?? 0) * 60 + (parts.minute ?? 0)
    return MinuteSpan(start: start, end: start + length)
  }

  private func name(_ userId: String) -> String {
    if userId == model.maybeUserId { return String(localized: "calendar_find_time_you") }
    return names[userId] ?? String(localized: "calendar_notice_someone")
  }

  private func clock(_ minute: Int) -> String { String(format: "%02d:%02d", minute / 60, minute % 60) }

  private func pick(_ minute: Int) {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = form.timeZone
    guard let start = calendar.date(bySettingHour: minute / 60, minute: minute % 60, second: 0, of: form.start) else { return }
    form = form.starting(at: start)
  }

  private func read() async {
    guard isOpen, let settings = maybeSettings else { return }
    if names.isEmpty { names = await model.displayNames() }
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = form.timeZone
    let parts = calendar.dateComponents([.year, .month, .day], from: form.start)
    let day = String(format: "%04d-%02d-%02d", parts.year ?? 1970, parts.month ?? 1, parts.day ?? 1)
    maybeDay = await model.findTime(
      day: day, zone: form.timeZone.identifier, inviteeIds: inviteeIds, settings: settings,
      lengthMinutes: max(form.lengthMinutes ?? 30, 1))
  }
}

import Foundation
import OSLog
import UserNotifications

private let calendarLog = Logger(subsystem: "de.zeitgleich.teamcraft", category: "calendar")

/// The calendar of the core (docs/calendar.md §10, `calendar.rs` of teamcraft-ffi), decoded. Reads
/// come from the local store and never wait on the network; changes are queued commands, whose
/// failures come back as the core's command failures (the queued-failure alert, #2242). Every call
/// is an async FFI export, so nothing here holds the main thread (#2184).
extension AppModel {
  /// The calendar marks: `calendars` moves when anything the screens show changed, `reminders`
  /// when the reminders to schedule changed. Nil while the core can't be asked.
  func calendarMarks() async -> CalendarMarks? {
    try? await core().calendarMarks()
  }

  /// The calendars, the default one first; the first read without one makes it.
  func calendars() async -> [CalendarInfo]? {
    guard let json = try? await core().calendarsJson() else { return nil }
    return CalendarJSON.decode([CalendarInfo].self, from: json)
  }

  /// The occurrences from `fromMs` to `toMs` in `zone`, laid out as `layout`.
  func calendarRange(fromMs: Int64, toMs: Int64, zone: String, layout: RangeLayout) async -> CalendarRange? {
    // The app's language goes along: e-mail reminders are written in it (§8.2).
    let language = Bundle.main.preferredLocalizations.first ?? "en"
    let query = CalendarQuery.range(fromMs: fromMs, toMs: toMs, zone: zone, language: language, layout: layout)
    guard let json = try? await core().calendarRangeJson(queryJson: query.text) else { return nil }
    return CalendarJSON.decode(CalendarRange.self, from: json)
  }

  /// Every task of the shown calendars, for the Tasks list.
  func calendarTasks() async -> [Occurrence]? {
    guard let json = try? await core().calendarTasksJson() else { return nil }
    return CalendarJSON.decode([Occurrence].self, from: json)
  }

  /// The editor's view of an entry; `.gone` when it is no longer there, nil while unreadable.
  func calendarEntry(_ entry: EntryRef) async -> EntryRead? {
    guard let json = try? await core().calendarEntryJson(entryJson: CalendarJSON.encode(entry)) else { return nil }
    if json == "null" { return .gone }
    return CalendarJSON.decode(EntryDetails.self, from: json).map(EntryRead.found)
  }

  /// The user's synced settings (§10.4), as the core holds them.
  func calendarSettings() async -> CalendarSettings? {
    guard let json = try? await core().calendarSettingsJson(), let value = JSONValue.parse(json) else { return nil }
    return CalendarSettings(value)
  }

  func calendarConflicts() async -> [ConflictNotice] {
    guard let json = try? await core().calendarConflictsJson() else { return [] }
    return CalendarJSON.decode([ConflictNotice].self, from: json) ?? []
  }

  func calendarChangeNotices() async -> [CalendarChangeNotice]? {
    guard let json = try? await core().calendarChangeNoticesJson() else { return nil }
    return CalendarJSON.decode([CalendarChangeNotice].self, from: json)
  }

  /// The core's checks of a draft, at their fields (forms.md); nil when it couldn't check.
  /// `maybeSavedReminders`: the rows as the entry was opened (nil for a new one), so an e-mail
  /// reminder it had stays allowed while e-mail is off.
  func checkCalendarDraft(_ draft: EntryDraft, savedReminders maybeSavedReminders: [ReminderDraft]?) async
    -> [DraftProblem]?
  {
    let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
    let maybeSavedJson = maybeSavedReminders.map { CalendarJSON.encode($0) }
    guard
      let json = try? await core().checkCalendarDraft(
        draftJson: CalendarJSON.encode(draft), nowMs: nowMs, savedRemindersJson: maybeSavedJson)
    else { return nil }
    return CalendarJSON.decode([DraftProblem].self, from: json)
  }

  /// What reminder rows may hold (§8): read with the other calendar reads, again when the calendar
  /// mark moves.
  func calendarReminderRules() async -> ReminderRules? {
    guard let json = try? await core().calendarReminderRulesJson() else { return nil }
    return CalendarJSON.decode(ReminderRules.self, from: json)
  }

  /// Queues a command built by `CalendarCommand`; false when the core didn't take it (signed out,
  /// store closed). A refusal later comes as a queued failure.
  @discardableResult
  func calendarCommand(_ command: CalendarCommand) async -> Bool {
    do {
      try await core().calendarCommand(commandJson: command.json.text)
      return true
    } catch {
      calendarLog.warning("a calendar command was not queued: \(String(describing: CoreFailure(error)), privacy: .public)")
      return false
    }
  }

  /// Runs commands of a dialog that waits for them; the first failure, or nil when all went through.
  /// Closing the dialog doesn't stop them.
  func runCalendarCommands(_ commands: [CalendarCommand]) async -> AppFailure? {
    do {
      let json = JSONValue.array(commands.map(\.json)).text
      return try await core().runCalendarCommands(commandsJson: json).map { AppFailure($0) }
    } catch {
      return AppFailure(CoreFailure(error))
    }
  }

  /// Gives up access to somebody else's calendar; a failure shows as a queued action's.
  func leaveCalendar(_ calendarId: String) async {
    if let failure = await runCalendarCommands([.leave(calendarId: calendarId)]) { maybeQueuedFailure = failure }
  }

  /// `calendars` with the names of the people who share theirs with the user.
  func withOwnerNames(_ calendars: [CalendarInfo]) async -> [CalendarInfo] {
    guard calendars.contains(where: \.isSharedWithMe) else { return calendars }
    let names = await displayNames()
    return calendars.map { calendar in
      var named = calendar
      named.maybeOwnerName = calendar.maybeOwnerId.flatMap { names[$0] }
      return named
    }
  }

  /// A page of the calendars colleagues offer to everyone in the team (§5.4); nil when it couldn't be read.
  func calendarOffers(after maybeAfter: String?) async -> CalendarOffers? {
    let path = "/calendar-offers" + (maybeAfter.map { "?after=\($0)" } ?? "")
    guard let json = try? await core().apiRequest(method: "GET", path: path, maybeBody: nil) else { return nil }
    return CalendarJSON.decode(CalendarOffers.self, from: json)
  }

  /// Asks the owner's devices for an offered calendar, or takes the request back; the failure, if any.
  func requestOfferedCalendar(_ calendarId: String, wantsIt: Bool) async -> AppFailure? {
    do {
      _ = try await core().apiRequest(
        method: wantsIt ? "PUT" : "DELETE", path: "/calendars/\(calendarId)/share-request", maybeBody: nil)
      return nil
    } catch {
      return AppFailure(CoreFailure(error))
    }
  }
}

/// An entry read for the editor.
enum EntryRead: Equatable {
  case found(EntryDetails)
  case gone
}

/// The queries of the core's calendar views.
enum CalendarQuery {
  static func range(fromMs: Int64, toMs: Int64, zone: String, language: String, layout: RangeLayout) -> JSONValue {
    .object([
      "from_ms": .int(fromMs), "to_ms": .int(toMs), "zone": .string(zone), "language": .string(language),
      "layout": layout.json,
    ])
  }

  static func colleagues(fromMs: Int64, toMs: Int64, zone: String) -> JSONValue {
    .object(["from_ms": .int(fromMs), "to_ms": .int(toMs), "zone": .string(zone)])
  }
}

/// The range layouts of the core: a list, day columns, or month rows with chip lanes.
enum RangeLayout: Equatable {
  case agenda
  case days
  case month(maxLanes: Int)

  var json: JSONValue {
    switch self {
    case .agenda: return .object(["kind": .string("agenda")])
    case .days: return .object(["kind": .string("days")])
    case .month(let lanes): return .object(["kind": .string("month"), "max_lanes": .int(Int64(lanes))])
    }
  }
}

/// The user's calendar settings as JSON with typed accessors; each `with…` changes one field and
/// keeps the rest (fields of a newer core stay). Same rules as Android's `CalendarSettings`.
struct CalendarSettings: Equatable {
  let fields: [String: JSONValue]

  init(_ value: JSONValue) {
    fields = value.maybeObject ?? [:]
  }

  var json: JSONValue { .object(fields) }

  /// Monday-first wire days (`mon`); Monday to Friday when none are stored.
  var workDays: [String] {
    guard case .array(let days) = fields["work_days"] else { return Array(wireWeekdays.prefix(5)) }
    return days.compactMap(\.maybeString)
  }

  var workStartMinute: Int { hours?["start_minute"]?.maybeInt ?? 8 * 60 }
  var workEndMinute: Int { hours?["end_minute"]?.maybeInt ?? 18 * 60 }
  var defaultLengthMinutes: Int { fields["default_length_minutes"]?.maybeInt ?? 30 }

  /// The older single default (minutes before; nil: none), read where no rows are stored. Ten
  /// minutes while nothing is stored (§10.4).
  var maybeDefaultReminderMinutes: Int? {
    guard let value = fields["default_reminder_minutes"] else { return 10 }
    return value.maybeInt
  }

  /// Reminder rows of new timed events and tasks with a due time (§10.4); the older minute value
  /// without them.
  var defaultTimedReminders: [ReminderDraft] {
    reminderRows("default_timed_reminders") ?? (maybeDefaultReminderMinutes.map { [ReminderDraft.appBefore(minutes: $0)] } ?? [])
  }

  /// Reminder rows of new all-day events and tasks due on a day; none by default.
  var defaultAllDayReminders: [ReminderDraft] { reminderRows("default_all_day_reminders") ?? [] }

  /// Sets the timed rows, and the older single minute value to the first app row before the start,
  /// for older apps (the core's `set_default_timed_reminders`).
  func withDefaultTimedReminders(_ rows: [ReminderDraft]) -> CalendarSettings {
    let maybeMinutes = rows.first { $0.channel == ReminderDraft.app && $0.timing.isBefore }?.timing.maybeMinutesBefore
    return with("default_timed_reminders", Self.rowsJson(rows))
      .with("default_reminder_minutes", maybeMinutes.map { JSONValue.int(Int64($0)) } ?? JSONValue.null)
  }

  func withDefaultAllDayReminders(_ rows: [ReminderDraft]) -> CalendarSettings {
    with("default_all_day_reminders", Self.rowsJson(rows))
  }

  /// The chosen first day (`mon`), or nil for the language's.
  var maybeFirstDay: String? {
    guard let rule = fields["first_day_of_week"]?.maybeObject, rule["kind"]?.maybeString == "day" else { return nil }
    return rule["day"]?.maybeString
  }

  /// The user's own colour of a calendar, if any.
  func colorOf(_ calendarId: String) -> String? { look(calendarId)?["color"]?.maybeString }

  /// "Tell me about new and changed events" of a team calendar (§8); off by default.
  func notifiesChanges(_ calendarId: String) -> Bool { look(calendarId)?["notifies_changes"]?.maybeBool ?? false }

  func with(_ key: String, _ value: JSONValue) -> CalendarSettings {
    var changed = fields
    changed[key] = value
    return CalendarSettings(.object(changed))
  }

  func withWorkDays(_ days: [String]) -> CalendarSettings {
    with("work_days", .array(wireWeekdays.filter(days.contains).map(JSONValue.string)))
  }

  func withHours(startMinute: Int, endMinute: Int) -> CalendarSettings {
    with("working_hours", .object(["start_minute": .int(Int64(startMinute)), "end_minute": .int(Int64(endMinute))]))
  }

  func withFirstDay(_ maybeDay: String?) -> CalendarSettings {
    guard let day = maybeDay else { return with("first_day_of_week", .object(["kind": .string("from_locale")])) }
    return with("first_day_of_week", .object(["kind": .string("day"), "day": .string(day)]))
  }

  func withNotifiesChanges(_ calendarId: String, _ isOn: Bool) -> CalendarSettings {
    withLook(calendarId) { $0["notifies_changes"] = .bool(isOn) }
  }

  func withLook(_ calendarId: String, isHidden: Bool, maybeColor: String?) -> CalendarSettings {
    withLook(calendarId) {
      $0["is_hidden"] = .bool(isHidden)
      $0["color"] = maybeColor.map(JSONValue.string) ?? .null
    }
  }

  /// The first day of the week as ISO (1 Monday … 7 Sunday) for `locale` (`de-DE`), from the core's
  /// rule. A pure function of the core over memory.
  func weekStart(locale: Locale = .current) -> Int {
    Int((try? calendarWeekStart(settingsJson: json.text, locale: locale.identifier(.bcp47))) ?? 1)
  }

  /// The repeat menu's view of `maybeRule`; "Custom" (kept) when the core can't say.
  func repeatOf(_ maybeRule: String?) -> RepeatView {
    guard let json = try? calendarRepeatJson(maybeRule: maybeRule, settingsJson: self.json.text),
      let view = CalendarJSON.decode(RepeatView.self, from: json)
    else { return RepeatView(preset: maybeRule == nil ? RepeatPreset.never : RepeatPreset.custom) }
    return view
  }

  /// The rule of a preset of the repeat menu; nil when the core couldn't answer.
  func presetRule(_ preset: String) -> RepeatRuleAnswer? {
    guard let json = try? calendarPresetRule(presetJson: JSONValue.string(preset).text, settingsJson: self.json.text)
    else { return nil }
    return CalendarJSON.decode(RepeatRuleAnswer.self, from: json)
  }

  private var hours: [String: JSONValue]? { fields["working_hours"]?.maybeObject }

  private func reminderRows(_ key: String) -> [ReminderDraft]? {
    guard let value = fields[key], case .array = value else { return nil }
    return CalendarJSON.decode([ReminderDraft].self, from: value.text)
  }

  private static func rowsJson(_ rows: [ReminderDraft]) -> JSONValue {
    JSONValue.parse(CalendarJSON.encode(rows)) ?? .array([])
  }

  private func look(_ calendarId: String) -> [String: JSONValue]? {
    fields["calendars"]?.maybeObject?[calendarId]?.maybeObject
  }

  private func withLook(_ calendarId: String, _ change: (inout [String: JSONValue]) -> Void) -> CalendarSettings {
    var calendars = fields["calendars"]?.maybeObject ?? [:]
    var look = calendars[calendarId]?.maybeObject ?? [:]
    change(&look)
    calendars[calendarId] = .object(look)
    return with("calendars", .object(calendars))
  }
}

/// The rule of the custom repeat form, for an all-day or timed entry in `maybeZone`; nil when the
/// core couldn't answer.
func customRepeatRule(_ custom: RepeatCustom, isAllDay: Bool, maybeZone: String?) -> RepeatRuleAnswer? {
  let customJson = CalendarJSON.encode(custom)
  guard let json = try? calendarCustomRule(customJson: customJson, isAllDay: isAllDay, maybeZone: maybeZone) else {
    return nil
  }
  return CalendarJSON.decode(RepeatRuleAnswer.self, from: json)
}

/// The core's `CalendarCommand`s (tag `command`).
enum CalendarCommand: Equatable {
  /// A new entry carries a fresh random event ID, so a retry can't make two.
  case save(EntryRef, scope: EditScope, draft: EntryDraft)
  case delete(EntryRef, scope: EditScope)
  /// The user's answer to a meeting (§6.1): accepting also keeps it as an entry of the default calendar.
  case answerMeeting(meetingId: String, answer: String)
  case setTaskDone(EntryRef, isDone: Bool)
  case retryWrites(maybeCalendarId: String?)
  case discardWrite(EntryRef)
  case confirmReadable(calendarId: String)
  /// Readable by the server for calendar apps, or end-to-end encrypted again (§5.1, §7.2). Sharing a
  /// personal calendar passes the name calendar apps show for it (its own is sealed).
  case setProtection(calendarId: String, isReadable: Bool, maybeSharedName: String? = nil)
  /// Gives a person of the team access to a personal calendar, or changes their level (§5.4).
  case share(calendarId: String, userId: String, level: String)
  case withdrawShare(calendarId: String, userId: String)
  /// Lets everyone in the team add a personal calendar themselves, or changes at which level.
  case offerToTeam(calendarId: String, level: String)
  /// Takes the offer back; whoever added the calendar through it loses access.
  case endTeamOffer(calendarId: String)
  /// Gives up access to somebody else's calendar.
  case leave(calendarId: String)
  case setSettings(CalendarSettings)
  /// The user's own reminders of an entry (a team calendar's: account data, not the shared entry).
  case setEntryReminders(EntryRef, reminders: [ReminderDraft])
  case handleReminder(EntryRef, occurrenceStartsAtMs: Int64, action: ReminderAction)
  case dismissChangeNotice(id: UInt64)
  case dismissConflict(id: UInt64)
  case loadOlder(fromMs: Int64)
  case refresh

  var json: JSONValue {
    var fields: [String: JSONValue]
    switch self {
    case .save(let entry, let scope, let draft):
      fields = [
        "command": .string("save_entry"), "entry": Self.value(entry), "scope": .string(scope.rawValue),
        "draft": JSONValue.parse(CalendarJSON.encode(draft)) ?? .null,
      ]
    case .delete(let entry, let scope):
      fields = ["command": .string("delete_entry"), "entry": Self.value(entry), "scope": .string(scope.rawValue)]
    case .answerMeeting(let meetingId, let answer):
      fields = ["command": .string("answer_meeting"), "meeting": .string(meetingId), "answer": .string(answer)]
    case .setTaskDone(let entry, let isDone):
      fields = ["command": .string("set_task_done"), "entry": Self.value(entry), "is_done": .bool(isDone)]
    case .retryWrites(let maybeCalendarId):
      fields = ["command": .string("retry_writes")]
      if let calendarId = maybeCalendarId { fields["calendar"] = .string(calendarId) }
    case .discardWrite(let entry):
      fields = ["command": .string("discard_write"), "entry": Self.value(entry)]
    case .confirmReadable(let calendarId):
      fields = ["command": .string("confirm_readable"), "calendar": .string(calendarId)]
    case .setProtection(let calendarId, let isReadable, let maybeSharedName):
      fields = ["command": .string("set_protection"), "calendar": .string(calendarId), "is_readable": .bool(isReadable)]
      if let sharedName = maybeSharedName { fields["shared_name"] = .string(sharedName) }
    case .share(let calendarId, let userId, let level):
      fields = [
        "command": .string("share_calendar"), "calendar": .string(calendarId), "user": .string(userId),
        "level": .string(level),
      ]
    case .withdrawShare(let calendarId, let userId):
      fields = ["command": .string("withdraw_share"), "calendar": .string(calendarId), "user": .string(userId)]
    case .offerToTeam(let calendarId, let level):
      fields = ["command": .string("offer_to_team"), "calendar": .string(calendarId), "level": .string(level)]
    case .endTeamOffer(let calendarId):
      fields = ["command": .string("end_team_offer"), "calendar": .string(calendarId)]
    case .leave(let calendarId):
      fields = ["command": .string("leave_calendar"), "calendar": .string(calendarId)]
    case .setSettings(let settings):
      fields = ["command": .string("set_settings"), "settings": settings.json]
    case .setEntryReminders(let entry, let reminders):
      fields = [
        "command": .string("set_entry_reminders"), "entry": Self.value(entry),
        "reminders": JSONValue.parse(CalendarJSON.encode(reminders)) ?? .array([]),
      ]
    case .handleReminder(let entry, let startsAtMs, let action):
      fields = [
        "command": .string("handle_reminder"), "entry": Self.value(entry),
        "occurrence_starts_at_ms": .int(Int64(startsAtMs)), "action": action.json,
      ]
    case .dismissChangeNotice(let id):
      fields = ["command": .string("dismiss_change_notice"), "id": .int(Int64(id))]
    case .dismissConflict(let id):
      fields = ["command": .string("dismiss_conflict"), "id": .int(Int64(id))]
    case .loadOlder(let fromMs):
      fields = ["command": .string("load_older"), "from_ms": .int(Int64(fromMs))]
    case .refresh:
      fields = ["command": .string("refresh")]
    }
    return .object(fields)
  }

  private static func value(_ entry: EntryRef) -> JSONValue {
    var fields: [String: JSONValue] = ["calendar_id": .string(entry.calendarId), "event_id": .string(entry.eventId)]
    if let key = entry.maybeRecurrenceKey { fields["recurrence_key"] = .string(key) }
    return .object(fields)
  }
}

/// Which occurrences a change of a series covers (the core's `EditScope`).
enum EditScope: String, Equatable {
  case thisOccurrence = "this_occurrence"
  case thisAndFollowing = "this_and_following"
  case series
}

/// What the user did on a reminder (§8.1): recorded in account data, so every device withdraws it.
enum ReminderAction: Equatable {
  case dismiss
  case snooze(untilMs: Int64)
  case complete

  var json: JSONValue {
    switch self {
    case .dismiss: return .object(["action": .string("dismiss")])
    case .snooze(let untilMs): return .object(["action": .string("snooze"), "until_ms": .int(Int64(untilMs))])
    case .complete: return .object(["action": .string("complete")])
    }
  }
}

/// A reminder or change notice asked to open an entry (nil: the calendar only, the entry is gone).
struct CalendarOpenRequest: Equatable {
  let maybeEntry: EntryRef?
  let occurrenceStartsAtMs: Int64
  /// Two taps on the same reminder open it twice.
  let id = UUID()
}

extension AppModel {
  /// An action or a tap on a calendar reminder or change notice the app posted (docs/calendar.md
  /// §8.1). Only notifications with the app's tag over their identifier count; a server alert or a
  /// pushed notification can't pose as one.
  func handleCalendarNotification(action: String, info: [AnyHashable: Any], notificationId: String) async {
    guard let found = CalendarReminders.authenticEntry(info, notificationId: notificationId) else {
      // A deleted entry's notice names no entry: a tap opens the calendar.
      if info[NotificationKeys.kind] as? String == CalendarReminders.noticeKind,
        action == UNNotificationDefaultActionIdentifier,
        NotificationAuthenticator().isValid(tag: info[NotificationAuthenticator.tagKey] as? String, for: notificationId)
      {
        calendarToOpen = CalendarOpenRequest(maybeEntry: nil, occurrenceStartsAtMs: 0)
      }
      return
    }
    let (entry, startsAtMs) = found
    let reminders = calendarReminders
    let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
    switch action {
    case UNNotificationDismissActionIdentifier, NotificationCategories.calendarDismissAction:
      guard info[NotificationKeys.kind] as? String == CalendarReminders.kind else { return }
      await reminders.handle(.dismiss, info: info, notificationId: notificationId, model: self)
    case NotificationCategories.calendarSnooze5Action:
      await reminders.handle(.snooze(untilMs: nowMs + 5 * 60_000), info: info, notificationId: notificationId, model: self)
    case NotificationCategories.calendarSnooze15Action:
      await reminders.handle(.snooze(untilMs: nowMs + 15 * 60_000), info: info, notificationId: notificationId, model: self)
    case NotificationCategories.calendarTomorrowAction:
      let tomorrow = Calendar.current.date(byAdding: .day, value: 1, to: Calendar.current.startOfDay(for: Date())) ?? Date()
      let at = Calendar.current.date(bySettingHour: 9, minute: 0, second: 0, of: tomorrow) ?? tomorrow
      await reminders.handle(
        .snooze(untilMs: Int64(at.timeIntervalSince1970 * 1000)), info: info, notificationId: notificationId, model: self)
    case NotificationCategories.calendarDoneAction:
      await reminders.handle(.complete, info: info, notificationId: notificationId, model: self)
    case NotificationCategories.calendarJoinAction, NotificationCategories.calendarOpenChatAction:
      await openReminderMeeting(info, isJoining: action == NotificationCategories.calendarJoinAction)
      await reminders.handle(.dismiss, info: info, notificationId: notificationId, model: self)
    default:
      UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [notificationId])
      calendarToOpen = CalendarOpenRequest(maybeEntry: entry, occurrenceStartsAtMs: startsAtMs)
    }
  }

  /// Join (the call screen) or Open chat of a meeting's reminder: the meeting from the upcoming
  /// list, as the Meetings tab joins it.
  private func openReminderMeeting(_ info: [AnyHashable: Any], isJoining: Bool) async {
    guard let meetingId = info[NotificationKeys.meetingId] as? String,
      let meeting = await meetingsWithLobbies()?.meetings.first(where: { $0.id == meetingId })
    else {
      // Not on this device (yet): the calendar opens at the entry instead.
      if let entry = CalendarReminders.entry(info) {
        calendarToOpen = CalendarOpenRequest(
          maybeEntry: entry, occurrenceStartsAtMs: CalendarReminders.int64(info[CalendarReminders.startsAtKey]) ?? 0)
      }
      return
    }
    openConversationId = meeting.conversationId
    guard isJoining else { return }
    await prepareMeetingJoinFromNotice(meetingId: meeting.id)
    calls.startCall(conversationId: meeting.conversationId, displayName: meeting.title)
  }
}

import Foundation

// The calendar's screen data as the core hands it over (`teamcraft_client_api::calendar::view`,
// docs/calendar.md §10): decoded only, never interpreted here. Tagged enums of the core are flat
// structs with their tag (`kind`, `state`, `problem`) as a string and the variants' fields, all
// optional, so a newer core's variant reads as an unknown value instead of failing the whole read.
// Same shapes as the Android app's `CalendarWire.kt`.

/// The calendar's JSON in both directions: snake_case on the wire. Fields named `maybe…` here map
/// their wire name in their `CodingKeys` (in camel case, which the strategy turns into snake case).
enum CalendarJSON {
  static func decode<T: Decodable>(_ type: T.Type, from json: String) -> T? {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    do {
      return try decoder.decode(type, from: Data(json.utf8))
    } catch {
      Wire.logUnreadable(type)
      return nil
    }
  }

  static func encode<T: Encodable>(_ value: T) -> String {
    let encoder = JSONEncoder()
    encoder.keyEncodingStrategy = .convertToSnakeCase
    encoder.outputFormatting = .sortedKeys
    guard let data = try? encoder.encode(value) else { return "{}" }
    return String(decoding: data, as: UTF8.self)
  }
}

/// A calendar of the list. The default calendar's `name` is empty: the app names it.
struct CalendarInfo: Decodable, Equatable, Identifiable, Sendable {
  let id: String
  let scope: CalendarScope
  let name: String
  var maybeColor: String?
  /// `encrypted`, `server_readable` or `server_readable_unconfirmed` (readable, on a device restored
  /// from a backup alone that hasn't confirmed it yet, §5.1).
  let protection: String
  let isDefault: Bool
  let isArchived: Bool
  let isHidden: Bool
  let canManage: Bool
  let canWrite: Bool
  /// `synced`, `stale` or `failed`.
  let sync: String
  let pendingWrites: Int
  let failedWrites: Int
  /// A team calendar whose members group hasn't let this device in yet (§4.2): shown, not writable.
  var isWaitingForAccess: Bool?
  /// The last protection switch another device or member made, shown as one quiet line (§5.1).
  var maybeProtectionNotice: ProtectionNotice?
  /// Personal calendars only: with whom the user shares it, or whose it is (docs/calendar.md §5.4).
  var maybeSharing: CalendarSharing?
  /// The name of who shares it with the user, filled in by the app (`CalendarStore`); not on the wire.
  var maybeOwnerName: String?

  enum CodingKeys: String, CodingKey {
    case id, scope, name, protection, isDefault, isArchived, isHidden, canManage, canWrite, sync
    case pendingWrites, failedWrites, isWaitingForAccess
    case maybeColor = "color"
    case maybeProtectionNotice = "protectionNotice"
    case maybeSharing = "sharing"
  }

  /// Who shares it with the user; nil for the user's own and for team calendars.
  var maybeOwnerId: String? { maybeSharing?.kind == "with_me" ? maybeSharing?.maybeOwner : nil }
  var isSharedWithMe: Bool { maybeOwnerId != nil }
  /// The user's own that is or was shared with people; nil for one never shared.
  var maybeOwnSharing: CalendarSharing? { maybeSharing?.kind == "mine" ? maybeSharing : nil }
  /// Other people can write to it, so there may be changes to tell about.
  var hasOthers: Bool {
    isShared || isSharedWithMe || maybeOwnSharing.map { !$0.people.isEmpty || $0.maybeTeam != nil } == true
  }
  /// The entries' reminders are somebody else's: the user's are their own choice (§8).
  var hasOwnReminders: Bool { isShared || isSharedWithMe }
  var isTeam: Bool { scope.kind == "team" }
  /// A whole-team calendar of the workspace (docs/calendar.md §4.2a).
  var isWorkspace: Bool { scope.kind == "workspace" }
  /// Shared with others (a space's or the whole team's): change notices, the edit rule.
  var isShared: Bool { isTeam || isWorkspace }
  var isEncrypted: Bool { protection == "encrypted" }
  var needsReadableConfirmation: Bool { protection == "server_readable_unconfirmed" }
  var isWaiting: Bool { isWaitingForAccess == true }
  /// New entries can go in: writable, not archived, not waiting for access.
  var takesEntries: Bool { canWrite && !isArchived && !isWaiting }
}

/// A personal calendar shared with people: the user's own (`mine`) with everybody who has access, or
/// somebody else's (`with_me`).
struct CalendarSharing: Decodable, Equatable, Sendable {
  let kind: String
  var maybeOwner: String?
  var maybePeople: [SharedPerson]?
  /// Whether they can read the entries from before the first share: `all`, `sealing` or `waiting`.
  var maybeEntries: String?
  /// Everyone in the team may add the calendar.
  var maybeTeam: TeamShare?

  enum CodingKeys: String, CodingKey {
    case kind
    case maybeOwner = "owner"
    case maybePeople = "people"
    case maybeEntries = "entries"
    case maybeTeam = "team"
  }

  var people: [SharedPerson] { maybePeople ?? [] }
}

struct SharedPerson: Decodable, Equatable, Identifiable, Sendable {
  let userId: String
  /// `read` or `edit`.
  let level: String
  /// `active`, `no_device`, `granting` or `withdrawing`.
  let state: String
  /// They added a calendar offered to everyone in the team: their level is the offer's.
  var isThroughTeam: Bool?

  var id: String { userId }
}

struct TeamShare: Decodable, Equatable, Sendable {
  let level: String
  /// Decided, and nobody can add the calendar yet.
  var isPending: Bool?
}

/// A page of the calendars offered to everyone in the team (`GET /calendar-offers`).
struct CalendarOffers: Decodable, Equatable, Sendable {
  let offers: [CalendarOffer]
  var maybeNextAfter: String?

  enum CodingKeys: String, CodingKey {
    case offers
    case maybeNextAfter = "nextAfter"
  }
}

/// Shown by its owner: its name is sealed for the people who have it.
struct CalendarOffer: Decodable, Equatable, Identifiable, Sendable {
  let calendarId: String
  let owner: OfferOwner
  let level: String
  /// The user asked for it and waits for one of the owner's devices.
  var isRequested: Bool?

  var id: String { calendarId }
}

struct OfferOwner: Decodable, Equatable, Sendable {
  let id: String
  let displayName: String
}

/// Who switched a calendar's protection and to what; no `maybeChangedBy` means another of the
/// user's own devices.
struct ProtectionNotice: Decodable, Equatable, Sendable {
  let isReadable: Bool
  var maybeChangedBy: String?
  let atMs: Int64

  enum CodingKeys: String, CodingKey {
    case isReadable, atMs
    case maybeChangedBy = "changedBy"
  }
}

struct CalendarScope: Decodable, Equatable, Sendable {
  /// `personal` or `team`.
  let kind: String
  var spaceId: String?
}

/// An entry, or one occurrence of a series (`maybeRecurrenceKey`).
struct EntryRef: Codable, Hashable, Sendable {
  let calendarId: String
  let eventId: String
  var maybeRecurrenceKey: String?

  enum CodingKeys: String, CodingKey {
    case calendarId, eventId
    case maybeRecurrenceKey = "recurrenceKey"
  }

  /// A list key: the calendar, the entry and the occurrence.
  var key: String { "\(calendarId)/\(eventId)/\(maybeRecurrenceKey ?? "")" }
}

/// One occurrence in a range or the Tasks list. Tasks without a due date have `startsAtMs` 0.
struct Occurrence: Decodable, Equatable, Identifiable, Sendable {
  let entry: EntryRef
  /// `event` or `task`.
  let kind: String
  let title: String
  var maybeLocation: String?
  var maybeColor: String?
  let startsAtMs: Int64
  let endsAtMs: Int64
  let isAllDay: Bool
  /// `YYYY-MM-DD`, all-day entries only.
  var firstDay: String?
  var lastDay: String?
  let isRecurring: Bool
  let isChangedOccurrence: Bool
  let isCancelled: Bool
  let isDone: Bool
  let showAs: String
  let hasMeeting: Bool
  /// The meeting record it is linked to: Join joins it directly (§6.1).
  var maybeMeetingId: String?
  /// A meeting the user is invited to without an entry of theirs: answered, not edited (§6.1).
  var maybeInvitation: Invitation?
  let writeState: WriteState
  /// `verified`, `unsigned`, `unverifiable_author` or `suspicious`.
  let author: String

  enum CodingKeys: String, CodingKey {
    case entry, kind, title, startsAtMs, endsAtMs, isAllDay, firstDay, lastDay, isRecurring
    case isChangedOccurrence, isCancelled, isDone, showAs, hasMeeting, writeState, author
    case maybeLocation = "location"
    case maybeColor = "color"
    case maybeMeetingId = "meetingId"
    case maybeInvitation = "invitation"
  }

  var id: String { entry.key }
  var isTask: Bool { kind == "task" }
  var hasDueDate: Bool { startsAtMs != 0 }
}

/// An invitation in the calendar (§6.1, §6.2): the meeting, its organizer, the user's answer and the
/// invited space.
struct Invitation: Decodable, Equatable, Sendable {
  let meetingId: String
  let organizer: String
  /// `needs_action`, `accepted`, `tentative` or `declined`.
  let answer: String
  var maybeSpaceId: String?
  var isOrganizer: Bool?

  enum CodingKeys: String, CodingKey {
    case meetingId, organizer, answer, isOrganizer
    case maybeSpaceId = "spaceId"
  }
}

/// Whether this device's change of an entry is out: `synced`, `pending`, `needs_confirmation`, `failed`.
struct WriteState: Decodable, Equatable, Sendable {
  let state: String
  /// Why a write failed: `not_allowed`, `calendar_gone`, `archived`, `too_large`, `full`, `no_keys`, `refused`.
  var reason: String?

  var isPending: Bool { state == "pending" || state == "needs_confirmation" }
  var isFailed: Bool { state == "failed" }
}

struct CalendarRange: Decodable, Equatable, Sendable {
  let occurrences: [Occurrence]
  var days: [DayColumn]?
  var weeks: [WeekRow]?
  let isTruncated: Bool
  let isLoadingOlder: Bool

  /// The column of a day (`YYYY-MM-DD`) of the day and week views.
  func column(_ day: String) -> DayColumn? { days?.first { $0.day == day } }

  func occurrence(_ index: Int) -> Occurrence? { occurrences.indices.contains(index) ? occurrences[index] : nil }
}

/// A day of the day and week views: all-day rows and timed placements side by side.
struct DayColumn: Decodable, Equatable, Sendable {
  let day: String
  let allDay: [Int]
  let timed: [TimedPlacement]
}

struct TimedPlacement: Decodable, Equatable, Sendable {
  let occurrence: Int
  let startMinute: Int
  let endMinute: Int
  let column: Int
  let span: Int
  let columns: Int
}

/// A week of the month view: its chips in lanes and the occurrences that didn't fit ("+n").
struct WeekRow: Decodable, Equatable, Sendable {
  let chips: [MonthChip]
  let more: [Int]
}

struct MonthChip: Decodable, Equatable, Sendable {
  let occurrence: Int
  let firstColumn: Int
  let span: Int
  let lane: Int
  let continuesFromBefore: Bool
  let continuesAfter: Bool
}

/// The editor's fields (§10.2). Times are wall-clock text (`YYYY-MM-DDTHH:MM`).
struct EntryDraft: Codable, Equatable, Sendable {
  var kind = "event"
  var title = ""
  var maybeLocation: String?
  var maybeDescription: String?
  var maybeColor: String?
  var maybeTiming: DraftTiming?
  var maybeDue: DraftTime?
  var priority = 0
  var isDone = false
  var assignees: [String] = []
  var showAs = "busy"
  /// The reminder rows (§8): before a timed start, or a day and time of an all-day entry.
  var reminders: [ReminderDraft] = []
  var maybeRule: String?
  /// The meeting record the entry is linked to (§6.1); kept by edits.
  var maybeMeeting: String?

  enum CodingKeys: String, CodingKey {
    case kind, title, priority, isDone, assignees, showAs, reminders
    case maybeLocation = "location"
    case maybeDescription = "description"
    case maybeColor = "color"
    case maybeTiming = "timing"
    case maybeDue = "due"
    case maybeRule = "rule"
    case maybeMeeting = "meeting"
  }

  init() {}

  init(from decoder: Decoder) throws {
    let values = try decoder.container(keyedBy: CodingKeys.self)
    kind = try values.decodeIfPresent(String.self, forKey: .kind) ?? "event"
    title = try values.decodeIfPresent(String.self, forKey: .title) ?? ""
    maybeLocation = try values.decodeIfPresent(String.self, forKey: .maybeLocation)
    maybeDescription = try values.decodeIfPresent(String.self, forKey: .maybeDescription)
    maybeColor = try values.decodeIfPresent(String.self, forKey: .maybeColor)
    maybeTiming = try values.decodeIfPresent(DraftTiming.self, forKey: .maybeTiming)
    maybeDue = try values.decodeIfPresent(DraftTime.self, forKey: .maybeDue)
    priority = try values.decodeIfPresent(Int.self, forKey: .priority) ?? 0
    isDone = try values.decodeIfPresent(Bool.self, forKey: .isDone) ?? false
    assignees = try values.decodeIfPresent([String].self, forKey: .assignees) ?? []
    showAs = try values.decodeIfPresent(String.self, forKey: .showAs) ?? "busy"
    reminders = try values.decodeIfPresent([ReminderDraft].self, forKey: .reminders) ?? []
    maybeRule = try values.decodeIfPresent(String.self, forKey: .maybeRule)
    maybeMeeting = try values.decodeIfPresent(String.self, forKey: .maybeMeeting)
  }
}

/// `all_day` (first and last day, inclusive) or `timed` (start, end, zone).
struct DraftTiming: Codable, Equatable, Sendable {
  let kind: String
  var maybeFirstDay: String?
  var maybeLastDay: String?
  var maybeStart: String?
  var maybeEnd: String?
  var maybeZone: String?

  enum CodingKeys: String, CodingKey {
    case kind
    case maybeFirstDay = "firstDay"
    case maybeLastDay = "lastDay"
    case maybeStart = "start"
    case maybeEnd = "end"
    case maybeZone = "zone"
  }

  static func allDay(first: String, last: String) -> DraftTiming {
    DraftTiming(kind: "all_day", maybeFirstDay: first, maybeLastDay: last)
  }

  static func timed(start: String, end: String, zone: String) -> DraftTiming {
    DraftTiming(kind: "timed", maybeStart: start, maybeEnd: end, maybeZone: zone)
  }
}

/// A task's due: `date` or `time` (local wall-clock with its zone).
struct DraftTime: Codable, Equatable, Sendable {
  let kind: String
  var maybeDate: String?
  var maybeLocal: String?
  var maybeZone: String?

  enum CodingKeys: String, CodingKey {
    case kind
    case maybeDate = "date"
    case maybeLocal = "local"
    case maybeZone = "zone"
  }
}

/// What the core found wrong with a draft, and at which field; a reminder row's problem
/// (`invalid_reminder`) names the row's `index` and its `issue`.
struct DraftProblem: Decodable, Equatable, Sendable {
  let problem: String
  var field: String?
  var max: Int?
  var index: Int?
  var issue: ReminderIssue?

  static let invalidReminder = "invalid_reminder"
  static let tooManyReminders = "too_many_reminders"
}

/// What is wrong with one reminder row (`ReminderProblem`): `amount_out_of_range` (min, max),
/// `invalid_time`, `duplicate`, `email_not_allowed`, `unknown`.
struct ReminderIssue: Decodable, Equatable, Sendable {
  let reason: String
  var min: Int?
  var max: Int?

  static let amountOutOfRange = "amount_out_of_range"
  static let invalidTime = "invalid_time"
  static let duplicate = "duplicate"
  static let emailNotAllowed = "email_not_allowed"
  static let unknown = "unknown"
}

/// A reminder row (`ReminderDraft`, docs/calendar.md §8): "[App notification] [10] [minutes] before"
/// for timed entries, "[E-mail] [1 day before] at [17:00]" for all-day entries and tasks due on a
/// day. A channel or a `timing` of a newer version is kept as it came and shown as not editable.
struct ReminderDraft: Codable, Hashable, Sendable {
  static let app = "app"
  static let email = "email"

  var channel: String
  var timing: ReminderWhen

  enum CodingKeys: String, CodingKey {
    case channel
    case timing = "when"
  }

  init(channel: String = ReminderDraft.app, timing: ReminderWhen) {
    self.channel = channel
    self.timing = timing
  }

  init(from decoder: Decoder) throws {
    let values = try decoder.container(keyedBy: CodingKeys.self)
    channel = try values.decodeIfPresent(String.self, forKey: .channel) ?? Self.app
    timing = try values.decode(ReminderWhen.self, forKey: .timing)
  }

  var isEmail: Bool { channel == Self.email }

  /// A row this version can show and edit.
  var isKnown: Bool { (channel == Self.app || channel == Self.email) && timing.isKnown }

  static func before(_ amount: Int, _ unit: ReminderUnit, channel: String = ReminderDraft.app) -> ReminderDraft {
    ReminderDraft(channel: channel, timing: ReminderWhen(kind: ReminderWhen.before, maybeAmount: amount, maybeUnit: unit.rawValue))
  }

  static func dayAt(daysBefore: Int, minuteOfDay: Int, channel: String = ReminderDraft.app) -> ReminderDraft {
    ReminderDraft(
      channel: channel,
      timing: ReminderWhen(kind: ReminderWhen.dayAt, maybeDaysBefore: daysBefore, maybeMinuteOfDay: minuteOfDay))
  }

  /// An app reminder `minutes` before the start, in the largest unit that divides it (as the core's
  /// `app_before_minutes`).
  static func appBefore(minutes: Int) -> ReminderDraft {
    let unit = [ReminderUnit.weeks, .days, .hours].first { minutes > 0 && minutes % $0.inMinutes == 0 } ?? .minutes
    return before(minutes / unit.inMinutes, unit)
  }

  /// A new timed row: 10 minutes before.
  static let newTimed = before(10, .minutes)
  /// A new day row: the day before at 17:00.
  static let newDay = dayAt(daysBefore: 1, minuteOfDay: 17 * 60)
}

/// `before` (amount, unit) or `day_at` (days before, minute of the day); another kind is a newer
/// version's.
struct ReminderWhen: Codable, Hashable, Sendable {
  static let before = "before"
  static let dayAt = "day_at"
  /// The furthest a reminder may lie before its entry, days (the core's `MAX_REMINDER_DAYS`).
  static let maxDays = 28

  var kind: String
  var maybeAmount: Int?
  var maybeUnit: String?
  var maybeDaysBefore: Int?
  var maybeMinuteOfDay: Int?

  enum CodingKeys: String, CodingKey {
    case kind
    case maybeAmount = "amount"
    case maybeUnit = "unit"
    case maybeDaysBefore = "daysBefore"
    case maybeMinuteOfDay = "minuteOfDay"
  }

  var unit: ReminderUnit? { maybeUnit.flatMap(ReminderUnit.init(rawValue:)) }
  var isBefore: Bool { kind == Self.before && maybeAmount != nil && unit != nil }
  var isDayAt: Bool { kind == Self.dayAt && maybeDaysBefore != nil && maybeMinuteOfDay != nil }
  var isKnown: Bool { isBefore || isDayAt }

  /// Minutes before the start of a `before` row; nil for other kinds.
  var maybeMinutesBefore: Int? {
    guard isBefore, let amount = maybeAmount, let unit else { return nil }
    return amount * unit.inMinutes
  }
}

/// The unit menu of a timed row, in its order.
enum ReminderUnit: String, CaseIterable, Sendable {
  case minutes, hours, days, weeks

  var inMinutes: Int {
    switch self {
    case .minutes: return 1
    case .hours: return 60
    case .days: return 24 * 60
    case .weeks: return 7 * 24 * 60
    }
  }

  /// The largest number the unit takes: four weeks in it.
  var maxAmount: Int { ReminderWhen.maxDays * 24 * 60 / inMinutes }
}

/// What reminder rows may hold (`ReminderRules`): rows per entry, whether "E-mail" is offered, and
/// why not (`policy_off`, `no_mail_server`, `no_address`, `not_asked`) when it isn't.
struct ReminderRules: Decodable, Equatable, Sendable {
  var maxPerEntry = 5
  var allowsEmail = false
  var maybeEmailUnavailable: String?

  enum CodingKeys: String, CodingKey {
    case maxPerEntry, allowsEmail
    case maybeEmailUnavailable = "emailUnavailable"
  }

  init(maxPerEntry: Int = 5, allowsEmail: Bool = false, maybeEmailUnavailable: String? = nil) {
    self.maxPerEntry = maxPerEntry
    self.allowsEmail = allowsEmail
    self.maybeEmailUnavailable = maybeEmailUnavailable
  }

  init(from decoder: Decoder) throws {
    let values = try decoder.container(keyedBy: CodingKeys.self)
    maxPerEntry = try values.decodeIfPresent(Int.self, forKey: .maxPerEntry) ?? 5
    allowsEmail = try values.decodeIfPresent(Bool.self, forKey: .allowsEmail) ?? false
    maybeEmailUnavailable = try values.decodeIfPresent(String.self, forKey: .maybeEmailUnavailable)
  }
}

struct EntryDetails: Decodable, Equatable, Sendable {
  let entry: EntryRef
  let draft: EntryDraft
  let isRecurring: Bool
  let writeState: WriteState
  let author: String
  var maybeWriter: String?
  let canEdit: Bool

  enum CodingKeys: String, CodingKey {
    case entry, draft, isRecurring, writeState, author, canEdit
    case maybeWriter = "writer"
  }
}

/// Somebody else created, changed or deleted an entry of a team calendar the user follows (§8).
struct CalendarChangeNotice: Decodable, Equatable, Identifiable, Sendable {
  let id: UInt64
  let entry: EntryRef
  let title: String
  let calendarName: String
  /// `created`, `changed`, `deleted` (or `unknown` from a newer core).
  let change: String
  let changedBy: String
  let atMs: Int64
}

/// "Changed by someone else while you edited": the fields the other change lost.
struct ConflictNotice: Decodable, Equatable, Identifiable, Sendable {
  let id: UInt64
  let entry: EntryRef
  let title: String
  let fields: [String]
}

/// The repeat menu's view of a rule; `maybeCustom` is absent for a rule the form can't show.
struct RepeatView: Decodable, Equatable, Sendable {
  let preset: String
  var maybeCustom: RepeatCustom?

  enum CodingKeys: String, CodingKey {
    case preset
    case maybeCustom = "custom"
  }
}

/// The custom repeat form: every `interval` days, weeks, months or years, on days, with an end.
struct RepeatCustom: Codable, Equatable, Sendable {
  /// `daily`, `weekly`, `monthly` or `yearly`.
  var frequency = "weekly"
  var interval = 1
  /// Wire days, Monday first (`mon`).
  var weekdays: [String] = []
  var end = RepeatEnd()
}

/// `never`, `after_count` (count) or `on_day` (day, inclusive).
struct RepeatEnd: Codable, Equatable, Sendable {
  var kind = "never"
  var count: Int?
  var day: String?
}

/// A rule, or why it can't be written (the problem's tag).
struct RepeatRuleAnswer: Decodable, Equatable, Sendable {
  var rule: String?
  var problem: RepeatRuleProblem?
}

struct RepeatRuleProblem: Decodable, Equatable, Sendable {
  let problem: String
}

/// The repeat menu's choices, in the order of the editor's menu.
enum RepeatPreset {
  static let never = "never"
  static let workingDays = "every_working_day"
  static let custom = "custom"
  static let all = [never, workingDays, "daily", "weekly", "monthly", "yearly", custom]
}

/// The wire's days of the week, Monday first (`teamcraft_proto::Weekday`).
let wireWeekdays = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]

/// A JSON value, for the settings the app edits in place: fields of a newer core stay as they are.
enum JSONValue: Codable, Equatable, Sendable {
  case null
  case bool(Bool)
  case int(Int64)
  case number(Double)
  case string(String)
  case array([JSONValue])
  case object([String: JSONValue])

  init(from decoder: Decoder) throws {
    let value = try decoder.singleValueContainer()
    if value.decodeNil() {
      self = .null
    } else if let bool = try? value.decode(Bool.self) {
      self = .bool(bool)
    } else if let int = try? value.decode(Int64.self) {
      self = .int(int)
    } else if let number = try? value.decode(Double.self) {
      self = .number(number)
    } else if let string = try? value.decode(String.self) {
      self = .string(string)
    } else if let array = try? value.decode([JSONValue].self) {
      self = .array(array)
    } else {
      self = .object(try value.decode([String: JSONValue].self))
    }
  }

  func encode(to encoder: Encoder) throws {
    var value = encoder.singleValueContainer()
    switch self {
    case .null: try value.encodeNil()
    case .bool(let bool): try value.encode(bool)
    case .int(let int): try value.encode(int)
    case .number(let number): try value.encode(number)
    case .string(let string): try value.encode(string)
    case .array(let array): try value.encode(array)
    case .object(let object): try value.encode(object)
    }
  }

  var maybeObject: [String: JSONValue]? {
    if case .object(let object) = self { return object }
    return nil
  }

  var maybeString: String? {
    if case .string(let string) = self { return string }
    return nil
  }

  var maybeInt: Int? {
    switch self {
    case .int(let int): return Int(int)
    case .number(let number): return Int(number)
    default: return nil
    }
  }

  var maybeBool: Bool? {
    if case .bool(let bool) = self { return bool }
    return nil
  }

  /// The JSON text (plain keys: the settings' keys are already the wire's).
  var text: String {
    let encoder = JSONEncoder()
    encoder.outputFormatting = .sortedKeys
    guard let data = try? encoder.encode(self) else { return "null" }
    return String(decoding: data, as: UTF8.self)
  }

  static func parse(_ json: String) -> JSONValue? {
    try? JSONDecoder().decode(JSONValue.self, from: Data(json.utf8))
  }
}

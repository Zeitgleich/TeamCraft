import Foundation
import SwiftUI

/// The editor's fields an error can belong to, top to bottom (forms.md).
enum EditorField: CaseIterable, Hashable {
  case zone, title, start, end, due, repeatRule
}

/// An error of the editor: its message below the field and in its accessibility hint.
struct EditorProblem: FieldProblem, Error {
  let key: String

  var message: LocalizedStringKey { LocalizedStringKey(key) }
}

/// The calendar editor's fields (§10.2) in the app's terms: instants for the times (shown in the
/// entry's zone), the repeat as the menu's choice. `draft` makes the core's draft of them;
/// everything the editor doesn't show (`base`) goes back unchanged. Same rules as Android's
/// `EditorForm`.
struct EditorForm: Equatable {
  var isTask: Bool
  var title = ""
  var maybeCalendarId: String?
  var isAllDay = false
  var start: Date
  var end: Date
  /// The entry's IANA zone (§10.3).
  var zone: String
  var hasDue = false
  var hasDueTime = false
  var due: Date
  var repeatPreset = RepeatPreset.never
  var maybeCustom: RepeatCustom?
  /// A rule the form can't show, kept while "Custom" stays chosen.
  var maybeKeptRule: String?
  var location = ""
  var description = ""
  var maybeColor: String?
  var showAs = "busy"
  /// The reminder rows (§8), of the kind `isDayBased` says.
  var reminders: [ReminderDraft] = []
  /// The rows as the entry was opened; nil for a new entry.
  var maybeSavedReminders: [ReminderDraft]?
  var isDone = false
  var priority = 0
  var assignees: [String] = []
  var base = EntryDraft()

  var timeZone: TimeZone { TimeZone(identifier: zone) ?? .current }

  /// The length shown next to the times; nil for all-day entries.
  var lengthMinutes: Int? { isAllDay ? nil : Int(end.timeIntervalSince(start) / 60) }

  /// Whether the reminders are days and times ("the day before at 17:00"): an all-day event or a
  /// task due on a day, as the core's `is_day_based`.
  var isDayBased: Bool { isTask ? hasDue && !hasDueTime : isAllDay }

  /// The same form starting at `newStart`: the end moves along, keeping the length (§10.2).
  func starting(at newStart: Date) -> EditorForm {
    var form = self
    form.end = newStart.addingTimeInterval(end.timeIntervalSince(start))
    form.start = newStart
    return form
  }

  /// The same wall-clock times in another zone (a flight's times are typed in its zone).
  func inZone(_ newZone: String) -> EditorForm {
    guard let target = TimeZone(identifier: newZone) else { return self }
    var form = self
    let source = timeZone
    func moved(_ date: Date) -> Date {
      WireDates.time(WireDates.timeText(date, zone: source), zone: target) ?? date
    }
    form.start = moved(start)
    form.end = moved(end)
    form.due = moved(due)
    form.zone = newZone
    return form
  }

  /// The core's draft, or the repeat form's problem (at the repeat field).
  func draft(settings maybeSettings: CalendarSettings?) -> Result<EntryDraft, EditorProblem> {
    let maybeRule: String?
    switch rule(maybeSettings) {
    case .success(let rule): maybeRule = rule
    case .failure(let problem): return .failure(problem)
    }
    var draft = base
    draft.kind = isTask ? "task" : "event"
    draft.title = title.trimmingCharacters(in: .whitespacesAndNewlines)
    draft.maybeLocation = Self.nonEmpty(location)
    draft.maybeDescription = Self.nonEmpty(description)
    draft.maybeColor = maybeColor
    if isTask {
      // A task keeps a start it came with only while it has a due date.
      draft.maybeTiming = hasDue ? base.maybeTiming : nil
      draft.maybeDue =
        !hasDue
        ? nil
        : hasDueTime
          ? DraftTime(kind: "time", maybeLocal: WireDates.timeText(due, zone: timeZone), maybeZone: zone)
          : DraftTime(kind: "date", maybeDate: WireDates.dayText(due))
    } else if isAllDay {
      draft.maybeTiming = .allDay(first: WireDates.dayText(start), last: WireDates.dayText(end))
      draft.maybeDue = nil
    } else {
      draft.maybeTiming = .timed(
        start: WireDates.timeText(start, zone: timeZone), end: WireDates.timeText(end, zone: timeZone), zone: zone)
      draft.maybeDue = nil
    }
    draft.priority = priority
    draft.isDone = isDone
    draft.assignees = assignees
    draft.showAs = showAs
    draft.reminders = reminders
    draft.maybeRule = maybeRule
    return .success(draft)
  }

  /// The rule of the repeat menu's choice; a preset's from the user's work days.
  private func rule(_ maybeSettings: CalendarSettings?) -> Result<String?, EditorProblem> {
    switch repeatPreset {
    case RepeatPreset.never:
      return .success(nil)
    case RepeatPreset.custom:
      guard let custom = maybeCustom else { return .success(maybeKeptRule) }
      let answer = customRepeatRule(custom, isAllDay: isAllDay || isTask, maybeZone: isAllDay ? nil : zone)
      return Self.ruleOf(answer)
    default:
      return Self.ruleOf(maybeSettings?.presetRule(repeatPreset))
    }
  }

  private static func ruleOf(_ maybeAnswer: RepeatRuleAnswer?) -> Result<String?, EditorProblem> {
    guard let answer = maybeAnswer else { return .failure(EditorProblem(key: "calendar_error_repeat")) }
    if let problem = answer.problem { return .failure(EditorProblem(key: repeatProblemKey(problem.problem))) }
    return .success(answer.rule)
  }

  private static func nonEmpty(_ text: String) -> String? {
    let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
    return trimmed.isEmpty ? nil : trimmed
  }

  /// A new entry: the next half hour (or `maybeAt`), the default length and reminder (§10.4).
  static func new(
    isTask: Bool, at maybeAt: Date?, isAllDay: Bool, calendarId maybeCalendarId: String?,
    settings maybeSettings: CalendarSettings?, now: Date = Date(), calendar: Calendar = .current
  ) -> EditorForm {
    let start = maybeAt ?? nextHalfHour(after: now, calendar: calendar)
    let length = TimeInterval((maybeSettings?.defaultLengthMinutes ?? 30) * 60)
    let day = calendar.startOfDay(for: start)
    let dueAt = calendar.date(bySettingHour: 17, minute: 0, second: 0, of: day) ?? day
    // A task without a due date has nothing to remind of yet.
    let reminders =
      isTask && maybeAt == nil ? [] : defaultReminders(maybeSettings, isDayBased: isTask || isAllDay)
    return EditorForm(
      isTask: isTask, maybeCalendarId: maybeCalendarId, isAllDay: isAllDay,
      start: isAllDay ? day : start, end: isAllDay ? day : start.addingTimeInterval(length),
      zone: calendar.timeZone.identifier, hasDue: maybeAt != nil, due: dueAt,
      reminders: reminders)
  }

  /// The form of a stored entry's draft.
  static func of(
    _ draft: EntryDraft, calendarId: String, settings maybeSettings: CalendarSettings?, calendar: Calendar = .current
  ) -> EditorForm {
    let isTask = draft.kind == "task"
    let timing = draft.maybeTiming
    let isAllDay = timing?.kind == "all_day"
    let zoneId = timing?.maybeZone ?? draft.maybeDue?.maybeZone ?? calendar.timeZone.identifier
    let zone = TimeZone(identifier: zoneId) ?? calendar.timeZone
    let today = calendar.startOfDay(for: Date())
    let fallbackStart = calendar.date(bySettingHour: 9, minute: 0, second: 0, of: today) ?? today
    let maybeStart: Date? =
      isAllDay
      ? timing?.maybeFirstDay.flatMap { WireDates.day($0) } : timing?.maybeStart.flatMap { WireDates.time($0, zone: zone) }
    let start = maybeStart ?? fallbackStart
    let maybeEnd: Date? =
      isAllDay
      ? timing?.maybeLastDay.flatMap { WireDates.day($0) } : timing?.maybeEnd.flatMap { WireDates.time($0, zone: zone) }
    let end = maybeEnd ?? start.addingTimeInterval(30 * 60)
    let due = draft.maybeDue
    let dueAt: Date? =
      switch due?.kind {
      case "time": due?.maybeLocal.flatMap { WireDates.time($0, zone: zone) }
      case "date":
        due?.maybeDate.flatMap { WireDates.day($0) }.flatMap {
          calendar.date(bySettingHour: 17, minute: 0, second: 0, of: $0)
        }
      default: nil
      }
    let repeatView = maybeSettings?.repeatOf(draft.maybeRule)
    var form = EditorForm(
      isTask: isTask, title: draft.title, maybeCalendarId: calendarId, isAllDay: isAllDay, start: start, end: end,
      zone: zoneId, hasDue: dueAt != nil, hasDueTime: due?.kind == "time",
      due: dueAt ?? (calendar.date(bySettingHour: 17, minute: 0, second: 0, of: today) ?? today))
    form.repeatPreset = repeatView?.preset ?? (draft.maybeRule == nil ? RepeatPreset.never : RepeatPreset.custom)
    form.maybeCustom = repeatView?.maybeCustom
    form.maybeKeptRule = draft.maybeRule
    form.location = draft.maybeLocation ?? ""
    form.description = draft.maybeDescription ?? ""
    form.maybeColor = draft.maybeColor
    form.showAs = draft.showAs
    form.reminders = draft.reminders
    form.maybeSavedReminders = draft.reminders
    form.isDone = draft.isDone
    form.priority = draft.priority
    form.assignees = draft.assignees
    form.base = draft
    return form
  }

  static func nextHalfHour(after now: Date, calendar: Calendar = .current) -> Date {
    let parts = calendar.dateComponents([.year, .month, .day, .hour, .minute], from: now)
    let wholeMinute = calendar.date(from: parts) ?? now
    let minute = parts.minute ?? 0
    return wholeMinute.addingTimeInterval(TimeInterval((30 - minute % 30) * 60))
  }
}

/// The core's draft problems as the editor's field errors, with the repeat form's own problem.
func editorErrors(_ problems: [DraftProblem], repeatProblem maybeRepeatProblem: EditorProblem?) -> FieldErrors<
  EditorField, EditorProblem
> {
  var errors: [EditorField: EditorProblem?] = [:]
  for problem in problems {
    // A reminder row's problem shows at its row (`ReminderErrors`).
    guard let found = editorField(of: problem) else { continue }
    let (field, key) = found
    if errors[field] == nil { errors[field] = EditorProblem(key: key) }
  }
  if let repeatProblem = maybeRepeatProblem, errors[.repeatRule] == nil { errors[.repeatRule] = repeatProblem }
  return FieldErrors(errors)
}

/// The field a draft problem belongs to and its text.
private func editorField(of problem: DraftProblem) -> (EditorField, String)? {
  switch problem.problem {
  case DraftProblem.invalidReminder, DraftProblem.tooManyReminders: return nil
  case "empty_title": return (.title, "calendar_error_title")
  case "title_too_long": return (.title, "calendar_error_title_long")
  case "end_before_start": return (.end, "calendar_error_end_before_start")
  case "unknown_zone": return (.zone, "calendar_error_zone")
  case "invalid_rule": return (.repeatRule, "calendar_error_repeat")
  case "missing_time": return (.start, "calendar_error_missing_time")
  case "invalid_time":
    switch problem.field {
    case "end": return (.end, "calendar_error_time")
    case "due": return (.due, "calendar_error_time")
    case "zone": return (.zone, "calendar_error_time")
    default: return (.start, "calendar_error_time")
    }
  default: return (.title, "calendar_error_unknown")
  }
}

/// The text of a problem of the repeat form (`RepeatRuleAnswer.problem`).
func repeatProblemKey(_ problem: String) -> String {
  switch problem {
  case "invalid_interval": return "calendar_error_repeat_interval"
  case "invalid_count": return "calendar_error_repeat_count"
  case "invalid_end_day": return "calendar_error_repeat_end"
  case "no_work_days": return "calendar_error_repeat_work_days"
  default: return "calendar_error_repeat"
  }
}

/// The rows of a new entry (§10.4): the settings' defaults; without settings 10 minutes before
/// (timed) or none.
func defaultReminders(_ maybeSettings: CalendarSettings?, isDayBased: Bool) -> [ReminderDraft] {
  if isDayBased { return maybeSettings?.defaultAllDayReminders ?? [] }
  return maybeSettings?.defaultTimedReminders ?? [ReminderDraft.newTimed]
}

/// Rows of one kind as the other (`toDayBased`), keeping the channel: "At the start" is "On the day
/// at 09:00", N minutes or hours "The day before at 17:00", N days or weeks "N days before at
/// 17:00"; back, "N days before at …" is "N days before", "On the day" "At the start". Rows of a
/// newer version stay; rows that turn equal are kept once. Same rules as Android's.
func convertedReminders(_ rows: [ReminderDraft], toDayBased: Bool) -> [ReminderDraft] {
  var converted: [ReminderDraft] = []
  for row in rows {
    let timing = row.timing
    let changed: ReminderDraft
    if toDayBased, let minutes = timing.maybeMinutesBefore {
      let days = min(max(minutes / (24 * 60), 1), ReminderWhen.maxDays)
      changed =
        minutes == 0
        ? .dayAt(daysBefore: 0, minuteOfDay: 9 * 60, channel: row.channel)
        : .dayAt(daysBefore: days, minuteOfDay: 17 * 60, channel: row.channel)
    } else if !toDayBased, timing.isDayAt {
      let days = min(timing.maybeDaysBefore ?? 0, ReminderWhen.maxDays)
      var before = days == 0 ? ReminderDraft.before(0, .minutes) : ReminderDraft.appBefore(minutes: days * 24 * 60)
      before.channel = row.channel
      changed = before
    } else {
      changed = row
    }
    if !converted.contains(changed) { converted.append(changed) }
  }
  return converted
}

/// The reminder rows' problems (forms.md: each at its row): per row index, and the most rows
/// allowed when there are more.
struct ReminderErrors: Equatable {
  var byIndex: [Int: ReminderIssue] = [:]
  var maybeTooMany: Int?

  var isValid: Bool { byIndex.isEmpty && maybeTooMany == nil }

  /// The first row with a problem, top to bottom.
  var maybeFirstIndex: Int? { byIndex.keys.min() }

  /// The core's problems of the rows.
  static func of(_ problems: [DraftProblem]) -> ReminderErrors {
    var errors = ReminderErrors()
    for problem in problems {
      switch problem.problem {
      case DraftProblem.invalidReminder:
        guard let index = problem.index, errors.byIndex[index] == nil else { continue }
        errors.byIndex[index] = problem.issue ?? ReminderIssue(reason: ReminderIssue.unknown)
      case DraftProblem.tooManyReminders:
        errors.maybeTooMany = errors.maybeTooMany ?? problem.max
      default:
        continue
      }
    }
    return errors
  }
}

/// The checks of reminder rows the settings page makes before it saves them, as the core's
/// `check_reminders` (the editor asks the core): range, time, duplicates, e-mail and the number of
/// rows. An e-mail row of `maybeSavedRows` stays allowed while e-mail is off.
func checkReminderRows(_ rows: [ReminderDraft], rules: ReminderRules, savedRows maybeSavedRows: [ReminderDraft]?)
  -> ReminderErrors
{
  var errors = ReminderErrors()
  for (index, row) in rows.enumerated() {
    let timing = row.timing
    let maybeIssue: ReminderIssue?
    if !row.isKnown {
      maybeIssue = ReminderIssue(reason: ReminderIssue.unknown)
    } else if row.isEmail && !rules.allowsEmail && maybeSavedRows?.contains(row) != true {
      maybeIssue = ReminderIssue(reason: ReminderIssue.emailNotAllowed)
    } else if let unit = timing.unit, timing.isBefore, !(0...unit.maxAmount).contains(timing.maybeAmount ?? 0) {
      maybeIssue = ReminderIssue(reason: ReminderIssue.amountOutOfRange, min: 0, max: unit.maxAmount)
    } else if timing.isDayAt, !(0..<(24 * 60)).contains(timing.maybeMinuteOfDay ?? 0) {
      maybeIssue = ReminderIssue(reason: ReminderIssue.invalidTime)
    } else if timing.isDayAt, !(0...ReminderWhen.maxDays).contains(timing.maybeDaysBefore ?? 0) {
      maybeIssue = ReminderIssue(reason: ReminderIssue.amountOutOfRange, min: 0, max: ReminderWhen.maxDays)
    } else if rows[..<index].contains(row) {
      maybeIssue = ReminderIssue(reason: ReminderIssue.duplicate)
    } else {
      maybeIssue = nil
    }
    if let issue = maybeIssue { errors.byIndex[index] = issue }
  }
  if rows.count > rules.maxPerEntry { errors.maybeTooMany = rules.maxPerEntry }
  return errors
}

import Foundation
import SwiftUI

// The calendar's screen rules (docs/calendar.md §10) that are the app's own: which views a device
// offers, the days a view shows, the Tasks list's groups, the marks of an entry. Pure, so they are
// unit-tested; everything about the entries themselves is the core's.

/// The calendar's views (§10.1), with their menu label and SF Symbol.
enum CalendarViewKind: String, CaseIterable, Identifiable {
  case agenda, day, threeDays, workWeek, week, month, tasks

  var id: String { rawValue }

  var titleKey: LocalizedStringKey {
    switch self {
    case .agenda: return "calendar_view_agenda"
    case .day: return "calendar_view_day"
    case .threeDays: return "calendar_view_three_days"
    case .workWeek: return "calendar_view_work_week"
    case .week: return "calendar_view_week"
    case .month: return "calendar_view_month"
    case .tasks: return "calendar_view_tasks"
    }
  }

  var symbol: String {
    switch self {
    case .agenda: return "list.bullet"
    case .day: return "calendar.day.timeline.left"
    case .threeDays, .workWeek, .week: return "calendar.day.timeline.leading"
    case .month: return "calendar"
    case .tasks: return "checklist"
    }
  }

  /// Day columns with a time grid.
  var isGrid: Bool { self == .day || self == .threeDays || self == .workWeek || self == .week }

  /// Swiped page by page: days, weeks, months.
  var isPaged: Bool { isGrid || self == .month }

  /// What the view menu offers on an iPhone and on an iPad (§10.1).
  static func offered(isWide: Bool) -> [CalendarViewKind] {
    isWide ? [.agenda, .day, .workWeek, .week, .month, .tasks] : [.agenda, .day, .threeDays, .month, .tasks]
  }

  /// Agenda on the iPhone, the week on the iPad (§10.1).
  static func defaultView(isWide: Bool) -> CalendarViewKind { isWide ? .week : .agenda }

  /// The stored choice of this device, or the default when this layout doesn't offer it (a phone's
  /// three days on an iPad in a wide window, and the other way).
  static func stored(_ raw: String, isWide: Bool) -> CalendarViewKind {
    let offered = offered(isWide: isWide)
    return offered.first { $0.rawValue == raw } ?? defaultView(isWide: isWide)
  }
}

/// Days as the calendar counts them: in the device's calendar and zone, starting on the user's
/// first day of the week.
struct CalendarDays {
  let calendar: Calendar

  /// `firstWeekday` ISO (1 Monday … 7 Sunday), from the core's rule (§10.4).
  init(isoFirstWeekday: Int, base: Calendar = .current) {
    var calendar = base
    // Foundation counts Sunday as 1.
    calendar.firstWeekday = isoFirstWeekday % 7 + 1
    self.calendar = calendar
  }

  func startOfDay(_ date: Date) -> Date { calendar.startOfDay(for: date) }

  func adding(days: Int, to date: Date) -> Date {
    calendar.date(byAdding: .day, value: days, to: startOfDay(date)) ?? date
  }

  /// The days a view shows around `anchor`: the day, three days from it, the week it is in, the
  /// month's six weeks; the work week is the week, filtered by the caller.
  func shownDays(_ view: CalendarViewKind, anchor: Date) -> [Date] {
    switch view {
    case .day, .agenda, .tasks: return [startOfDay(anchor)]
    case .threeDays: return (0..<3).map { adding(days: $0, to: anchor) }
    case .week, .workWeek:
      let first = weekStart(of: anchor)
      return (0..<7).map { adding(days: $0, to: first) }
    case .month:
      let monthStart = calendar.date(from: calendar.dateComponents([.year, .month], from: anchor)) ?? anchor
      let first = weekStart(of: monthStart)
      return (0..<42).map { adding(days: $0, to: first) }
    }
  }

  /// `anchor` moved by `pages` pages of `view`: days, three days, weeks or months.
  func moved(_ view: CalendarViewKind, anchor: Date, pages: Int) -> Date {
    switch view {
    case .day, .agenda, .tasks: return adding(days: pages, to: anchor)
    case .threeDays: return adding(days: 3 * pages, to: anchor)
    case .week, .workWeek: return adding(days: 7 * pages, to: anchor)
    case .month: return calendar.date(byAdding: .month, value: pages, to: startOfDay(anchor)) ?? anchor
    }
  }

  func weekStart(of date: Date) -> Date {
    let day = startOfDay(date)
    let weekday = calendar.component(.weekday, from: day)
    let back = (weekday - calendar.firstWeekday + 7) % 7
    return adding(days: -back, to: day)
  }

  /// The wire day of the week of `date` (`mon`).
  func wireWeekday(_ date: Date) -> String {
    // Foundation's weekday: 1 Sunday … 7 Saturday.
    wireWeekdays[(calendar.component(.weekday, from: date) + 5) % 7]
  }

  /// The week's days in the user's order, as wire days (`mon`).
  var orderedWireWeekdays: [String] {
    let firstIndex = (calendar.firstWeekday + 5) % 7
    return (0..<7).map { wireWeekdays[(firstIndex + $0) % 7] }
  }

  func ms(_ date: Date) -> Int64 { Int64(date.timeIntervalSince1970 * 1000) }
}

/// `YYYY-MM-DD` and `YYYY-MM-DDTHH:MM` of the wire, in a given zone (POSIX, Gregorian).
enum WireDates {
  static func dayText(_ date: Date, zone: TimeZone = .current) -> String {
    formatter("yyyy-MM-dd", zone).string(from: date)
  }

  static func day(_ text: String, zone: TimeZone = .current) -> Date? {
    formatter("yyyy-MM-dd", zone).date(from: String(text.prefix(10)))
  }

  static func timeText(_ date: Date, zone: TimeZone) -> String {
    formatter("yyyy-MM-dd'T'HH:mm", zone).string(from: date)
  }

  /// A wall-clock time (`…THH:MM` or `…THH:MM:SS`) in `zone`.
  static func time(_ text: String, zone: TimeZone) -> Date? {
    formatter("yyyy-MM-dd'T'HH:mm", zone).date(from: String(text.prefix(16)))
  }

  private static func formatter(_ format: String, _ zone: TimeZone) -> DateFormatter {
    let formatter = DateFormatter()
    formatter.locale = Locale(identifier: "en_US_POSIX")
    formatter.calendar = Calendar(identifier: .gregorian)
    formatter.timeZone = zone
    formatter.dateFormat = format
    return formatter
  }
}

extension Occurrence {
  var startDate: Date { Date(timeIntervalSince1970: TimeInterval(startsAtMs) / 1000) }
  var endDate: Date { Date(timeIntervalSince1970: TimeInterval(endsAtMs) / 1000) }

  /// The day it starts on as the viewer sees it; all-day entries by their date.
  func firstShownDay(_ days: CalendarDays) -> Date {
    if let first = firstDay, !first.isEmpty, let date = WireDates.day(first, zone: days.calendar.timeZone) { return date }
    return days.startOfDay(startDate)
  }

  /// The last day it covers (an end at midnight belongs to the day before).
  func lastShownDay(_ days: CalendarDays) -> Date {
    if let last = lastDay, !last.isEmpty, let date = WireDates.day(last, zone: days.calendar.timeZone) {
      return max(date, firstShownDay(days))
    }
    let end = max(endsAtMs - 1, startsAtMs)
    return max(days.startOfDay(Date(timeIntervalSince1970: TimeInterval(end) / 1000)), firstShownDay(days))
  }

  func covers(_ day: Date, _ days: CalendarDays) -> Bool {
    let start = days.startOfDay(day)
    return firstShownDay(days) <= start && start <= lastShownDay(days)
  }

  /// Its marks (§10.1): the write state and who wrote it; never hidden for a mark.
  var marks: [EntryMark] {
    var marks: [EntryMark] = []
    if writeState.isFailed {
      marks.append(EntryMark(text: EntryMark.failureText(writeState.reason), isWarning: true))
    } else if writeState.state == "needs_confirmation" {
      marks.append(EntryMark(text: "calendar_mark_needs_confirmation", isWarning: false))
    } else if writeState.isPending {
      marks.append(EntryMark(text: "calendar_mark_pending", isWarning: false))
    }
    if let author = EntryMark.author(author) { marks.append(author) }
    if maybeInvitation?.answer == "needs_action" {
      marks.append(EntryMark(text: "calendar_mark_unanswered", isWarning: false))
    }
    // Meeting details are server-readable (§5.3).
    if hasMeeting { marks.append(EntryMark(text: "calendar_mark_not_e2ee", isWarning: false)) }
    return marks
  }
}

/// A mark under an entry: what it says and whether it is a warning.
struct EntryMark: Equatable, Hashable {
  let text: String
  let isWarning: Bool

  var key: LocalizedStringKey { LocalizedStringKey(text) }

  static func author(_ author: String) -> EntryMark? {
    switch author {
    case "verified": return nil
    case "unsigned": return EntryMark(text: "calendar_mark_unsigned", isWarning: false)
    case "suspicious": return EntryMark(text: "calendar_mark_suspicious", isWarning: true)
    default: return EntryMark(text: "calendar_mark_unverifiable", isWarning: false)
    }
  }

  static func failureText(_ maybeReason: String?) -> String {
    switch maybeReason {
    case "not_allowed": return "calendar_failed_not_allowed"
    case "calendar_gone": return "calendar_failed_gone"
    case "archived": return "calendar_failed_archived"
    case "too_large": return "calendar_failed_too_large"
    case "full": return "calendar_failed_full"
    case "no_keys": return "calendar_failed_no_keys"
    default: return "calendar_failed_refused"
    }
  }
}

/// The groups of the Tasks list (§4.3): overdue, today, upcoming, no date, done.
enum TaskGroup: CaseIterable {
  case overdue, today, upcoming, noDate, done

  var titleKey: LocalizedStringKey {
    switch self {
    case .overdue: return "calendar_tasks_overdue"
    case .today: return "calendar_tasks_today"
    case .upcoming: return "calendar_tasks_upcoming"
    case .noDate: return "calendar_tasks_no_date"
    case .done: return "calendar_tasks_done"
    }
  }

  /// The tasks by group, each soonest first; undated ones by title, done ones latest first.
  static func grouped(_ tasks: [Occurrence], today: Date, days: CalendarDays) -> [(TaskGroup, [Occurrence])] {
    let open = tasks.filter { !$0.isDone }
    let dated = open.filter(\.hasDueDate).sorted { $0.startsAtMs < $1.startsAtMs }
    let day = days.startOfDay(today)
    return [
      (.overdue, dated.filter { $0.firstShownDay(days) < day }),
      (.today, dated.filter { $0.firstShownDay(days) == day }),
      (.upcoming, dated.filter { $0.firstShownDay(days) > day }),
      (.noDate, open.filter { !$0.hasDueDate }.sorted { $0.title.lowercased() < $1.title.lowercased() }),
      (.done, tasks.filter(\.isDone).sorted { $0.startsAtMs > $1.startsAtMs }),
    ]
  }
}

/// The calendar's colours to pick from, as `#rrggbb` (readable in light and dark), as on Android.
let calendarColors = ["#1a73e8", "#0b8043", "#d50000", "#f4511e", "#f6bf26", "#8e24aa", "#039be5", "#616161"]

/// `#rrggbb` as a colour; nil for anything else.
func calendarColor(_ maybeHex: String?) -> Color? {
  guard var hex = maybeHex else { return nil }
  if hex.hasPrefix("#") { hex.removeFirst() }
  guard hex.count == 6, let value = UInt32(hex, radix: 16) else { return nil }
  return Color(
    red: Double((value >> 16) & 0xFF) / 255, green: Double((value >> 8) & 0xFF) / 255, blue: Double(value & 0xFF) / 255)
}

/// The colour an occurrence is drawn in: its own, else its calendar's, else the accent.
func occurrenceColor(_ occurrence: Occurrence, _ calendars: [String: CalendarInfo]) -> Color {
  calendarColor(occurrence.maybeColor ?? calendars[occurrence.entry.calendarId]?.maybeColor) ?? Theme.accent
}

/// The name of a calendar as the user sees it: the default one has the app's word for it.
func calendarName(_ maybeCalendar: CalendarInfo?) -> String {
  guard let calendar = maybeCalendar, !calendar.name.trimmingCharacters(in: .whitespaces).isEmpty else {
    return String(localized: "calendar_default_name")
  }
  return calendar.name
}

/// Reminder choices of timed entries, minutes before the start.
let timedReminderChoices = [0, 5, 10, 15, 30, 60, 120, 1440]

/// Reminder choices of all-day entries and tasks without a time: the day before at 17:00 or 09:00,
/// two days before at 17:00 (minutes before the day's start).
let dayReminderChoices = [7 * 60, 15 * 60, 31 * 60]

/// "At start", "10 min before", "1 hour before", "1 day before"; day reminders as the time of the
/// day before ("The day before at 17:00").
func reminderLabel(_ minutes: Int, isDayBased: Bool) -> String {
  if isDayBased {
    let daysBefore = minutes / (24 * 60) + 1
    let minuteOfDay = (24 * 60 - minutes % (24 * 60)) % (24 * 60)
    let time = timeOfDayText(minuteOfDay)
    return daysBefore == 1
      ? String(localized: "calendar_reminder_day_before \(time)")
      : String(localized: "calendar_reminder_days_before_at \(daysBefore) \(time)")
  }
  if minutes == 0 { return String(localized: "calendar_reminder_at_start") }
  if minutes % (24 * 60) == 0 { return String(localized: "calendar_reminder_days \(minutes / (24 * 60))") }
  if minutes % 60 == 0 { return String(localized: "calendar_reminder_hours \(minutes / 60)") }
  return String(localized: "calendar_reminder_minutes \(minutes)")
}

/// A minute of the day ("17:00" / "5:00 PM") in the user's format.
func timeOfDayText(_ minuteOfDay: Int) -> String {
  var components = DateComponents()
  components.hour = minuteOfDay / 60
  components.minute = minuteOfDay % 60
  let date = Calendar.current.date(from: components) ?? Date()
  return date.formatted(date: .omitted, time: .shortened)
}

/// "30 min", "2 hours", "1 h 30 min".
func lengthText(minutes: Int) -> String {
  if minutes < 60 { return String(localized: "calendar_length_minutes \(minutes)") }
  if minutes % 60 == 0 { return String(localized: "calendar_length_hours \(minutes / 60)") }
  return String(localized: "calendar_length_hours_minutes \(minutes / 60) \(minutes % 60)")
}

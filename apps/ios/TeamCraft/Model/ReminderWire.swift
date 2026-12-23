import Foundation
import SwiftUI

/// The user's own reminders (docs/reminders.md, teamcraft-client-api `reminders`), soonest first.
struct ReminderOverview: Decodable, Equatable, Sendable {
  let reminders: [Reminder]
  /// How far the server's clock is ahead of this phone's.
  let serverOffsetMs: Int64
}

struct Reminder: Decodable, Equatable, Identifiable, Sendable {
  let id: String
  /// Server time: what the screens show and a new time is compared with.
  let dueAt: Int64
  /// The same moment on this phone's clock: what the notification is scheduled for.
  let firesAt: Int64
  /// A device showed it for this time: no other one alerts again.
  var wasShown: Bool? = nil
  let subject: ReminderSubject

  func isDue(now: Date = Date()) -> Bool { firesAt <= ScheduleTimes.ms(now) }
}

/// The user's own words (`note`), or a message as this phone knows it now (`message`).
struct ReminderSubject: Decodable, Equatable, Sendable {
  let kind: String
  var text: String? = nil
  var conversation: String? = nil
  var message: String? = nil
  var maybeThread: String? = nil
  var standing: String? = nil
  var conversationName: String? = nil
  var isNotesToSelf: Bool? = nil
  var authorName: String? = nil
  var body: String? = nil

  var isNote: Bool { kind == "note" }

  /// Whether a tap can lead to the message, or at least to where it was.
  var canOpen: Bool { kind == "message" && standing != "no_access" }

  var isAvailable: Bool { standing == "available" }

  /// The conversation as the lists call it; nil for a note and without access.
  var conversationLabel: String? {
    if isNotesToSelf == true { return conversationListName("", isNotesToSelf: true) }
    guard let name = conversationName, !name.isEmpty else { return nil }
    return name
  }

  /// What the reminder is about in one text: the user's words, the message, or why it isn't there.
  var summary: String {
    if isNote { return text ?? "" }
    switch standing {
    case "available":
      guard let body, !body.isEmpty else { return String(localized: "reminder_attachment") }
      return body
    case "deleted": return String(localized: "reminder_message_deleted")
    case "no_access": return String(localized: "reminder_message_no_access")
    default: return String(localized: "reminder_message_not_loaded")
    }
  }
}

/// The fields of a reminder's editor, top to bottom.
enum ReminderField: CaseIterable, Hashable {
  case text, time
}

enum ReminderProblem: FieldProblem {
  case empty, tooLong, inThePast, tooFarAhead

  var message: LocalizedStringKey {
    switch self {
    case .empty: return "reminder_error_text"
    case .tooLong: return "reminder_error_text_long"
    case .inThePast: return "schedule_error_past"
    case .tooFarAhead: return "reminder_error_far"
    }
  }
}

/// The times "Remind me" offers and what a reminder is refused for, as desktop, web and Android do
/// (teamcraft-client-api `reminders`). Pure, so the rules are tested.
enum ReminderTimes {
  static let maxOpen = 100
  private static let minuteMs: Int64 = 60_000
  private static let maxAheadMs: Int64 = 366 * 24 * 60 * minuteMs
  private static let maxTextLength = 500

  /// In server time. The short ones count from the server's clock, so a wrong clock here doesn't
  /// shift them; the mornings are what this phone's calendar and time zone call that morning.
  static func presets(nowMs: Int64, serverOffsetMs: Int64, calendar: Calendar) -> [(String, Int64)] {
    let serverNowMs = nowMs + serverOffsetMs
    let all: [(String, Int64?)] = [
      ("reminder_in_20_minutes", serverNowMs + 20 * minuteMs),
      ("reminder_in_1_hour", serverNowMs + 60 * minuteMs),
      ("reminder_in_3_hours", serverNowMs + 180 * minuteMs),
      ("schedule_tomorrow", ScheduleTimes.tomorrowMorning(nowMs: nowMs, calendar: calendar)),
      ("schedule_monday", ScheduleTimes.mondayMorning(nowMs: nowMs, calendar: calendar)),
    ]
    return all.compactMap { label, maybeTime in maybeTime.map { (label, $0) } }
  }

  static func timeProblem(dueAtMs: Int64, serverNowMs: Int64) -> ReminderProblem? {
    if dueAtMs <= serverNowMs { return .inThePast }
    if dueAtMs > serverNowMs + maxAheadMs { return .tooFarAhead }
    return nil
  }

  /// What is wrong with a reminder's new text (nil for a message's) and time.
  static func errors(maybeText: String?, dueAtMs: Int64, serverNowMs: Int64) -> FieldErrors<
    ReminderField, ReminderProblem
  > {
    var textProblem: ReminderProblem?
    if let text = maybeText {
      if text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
        textProblem = .empty
      } else if text.unicodeScalars.count > maxTextLength {
        textProblem = .tooLong
      }
    }
    return FieldErrors([.text: textProblem, .time: timeProblem(dueAtMs: dueAtMs, serverNowMs: serverNowMs)])
  }
}

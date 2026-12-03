import Foundation

/// Colleagues' calendars (docs/calendar.md §6.3): the people the user opened next to their own
/// calendar, with their busy blocks laid out by the core (`colleague_calendars_json`). The list is
/// part of the synced calendar settings, so it follows the user to every device.
struct ColleagueCalendars: Decodable, Equatable, Sendable {
  var people: [ColleagueCalendar] = []
  /// Per day of the range, the shown people's blocks laid out together (three days, week, month).
  var overlay: [ColleagueDay] = []
  var isLoading: Bool?
  /// `busy_times_off`, `not_for_guests`, `failed` or a newer one.
  var maybeNotice: String?

  enum CodingKeys: String, CodingKey {
    case people, overlay, isLoading
    case maybeNotice = "notice"
  }

  /// The people shown (not switched off), with their index into `people`.
  var shown: [ShownColleague] {
    people.enumerated().filter { !$0.element.isHiddenFlag }.map { ShownColleague(index: $0.offset, person: $0.element) }
  }

  func overlayBlocks(_ day: String) -> [ColleagueBlock] {
    overlay.first { $0.day == day }?.blocks ?? []
  }
}

/// A shown person and their index into `ColleagueCalendars.people` (the blocks' `person`).
struct ShownColleague: Identifiable, Equatable, Sendable {
  let index: Int
  let person: ColleagueCalendar
  var id: Int { index }
}

struct ColleagueCalendar: Decodable, Equatable, Sendable {
  let userId: String
  let color: String
  var isHidden: Bool?
  var isTruncated: Bool?
  var days: [ColleagueDay] = []

  var isHiddenFlag: Bool { isHidden ?? false }

  func blocks(_ day: String) -> [ColleagueBlock] {
    days.first { $0.day == day }?.blocks ?? []
  }
}

/// The blocks of one day (`YYYY-MM-DD`).
struct ColleagueDay: Decodable, Equatable, Sendable {
  let day: String
  var blocks: [ColleagueBlock] = []
}

/// A busy time placed like an event: minutes after midnight, the person (index into the people)
/// and its column.
struct ColleagueBlock: Decodable, Equatable, Hashable, Sendable {
  let startMinute: Int
  let endMinute: Int
  /// `busy`, `tentative`, `out_of_office`.
  let kind: String
  let person: Int
  let column: Int
  let span: Int
  let columns: Int
}

/// An opened person in the synced settings: switched off in the list or not, and their colour.
struct ColleagueLook: Identifiable, Equatable, Sendable {
  let userId: String
  let isHidden: Bool
  let maybeColor: String?
  var id: String { userId }
}

/// How many calendars can be open at once (`MAX_COLLEAGUES` of the core).
let maxColleagues = 20

extension AppModel {
  /// Colleagues' calendars over `fromMs`..`toMs` in `zone`: never waits; `isLoading` until the
  /// server answered (the calendar mark moves then).
  func colleagueCalendars(fromMs: Int64, toMs: Int64, zone: String) async -> ColleagueCalendars? {
    let query = JSONValue.object(["from_ms": .int(fromMs), "to_ms": .int(toMs), "zone": .string(zone)])
    guard let json = try? await core().colleagueCalendarsJson(queryJson: query.text) else { return nil }
    return CalendarJSON.decode(ColleagueCalendars.self, from: json)
  }

  /// Whether the user may open colleagues' calendars (members, not guests). An empty range asks
  /// the server nothing; the core answers guests with `not_for_guests`.
  func mayOpenColleagues() async -> Bool {
    guard let read = await colleagueCalendars(fromMs: 0, toMs: 0, zone: "UTC") else { return false }
    return read.maybeNotice != "not_for_guests"
  }
}

extension CalendarSettings {
  /// The people opened, in order.
  var colleagues: [ColleagueLook] {
    guard case .array(let looks) = fields["colleagues"] ?? .null else { return [] }
    return looks.compactMap { value in
      guard let look = value.maybeObject, let userId = look["user_id"]?.maybeString else { return nil }
      return ColleagueLook(
        userId: userId, isHidden: look["is_hidden"]?.maybeBool ?? false, maybeColor: look["color"]?.maybeString)
    }
  }

  /// The settings with a person's calendar opened, removed, shown or hidden (`open`, `remove`,
  /// `show`, `hide`); the same settings when the core refuses the change.
  func withColleague(_ userId: String, _ change: String) -> CalendarSettings {
    guard let json = try? calendarSettingsWithColleague(settingsJson: self.json.text, userId: userId, changeJson: "\"\(change)\""),
      let value = JSONValue.parse(json)
    else { return self }
    return CalendarSettings(value)
  }
}

import Foundation
import OSLog

private let accessLog = Logger(subsystem: "de.zeitgleich.teamcraft", category: "calendar-access")

// "Connect a calendar app" and "Find a time" (docs/calendar.md §6.3, §7.2): the core decides which
// calendars an app password reaches, which need the one-time notice, checks the form and lays out
// the day (`calendar_connect.rs` of teamcraft-ffi); the passwords are plain server calls
// (`/me/calendar-access`). Same shapes as the Android app's `CalendarAccess.kt`.

/// The connect sheet's calendars and rules; `json` goes back to the core unchanged.
struct ConnectPlan: Equatable, Sendable {
  let json: String
  let calendars: [ConnectCalendar]
  let isCaldavForbidden: Bool
  let allowsSubscribeLinks: Bool

  init?(json: String) {
    guard let wire = CalendarJSON.decode(ConnectPlanWire.self, from: json) else { return nil }
    self.json = json
    calendars = wire.calendars
    isCaldavForbidden = wire.isCaldavForbidden
    allowsSubscribeLinks = wire.allowsSubscribeLinks
  }

  /// The calendars a new password reaches: readable now, or switched for it.
  var reached: [ConnectCalendar] { calendars.filter(\.isReached) }
  /// Encrypted calendars switched to readable before the password is made.
  var toSwitch: [ConnectCalendar] { calendars.filter(\.isToSwitch) }
  /// Those of `toSwitch` whose one-time notice the user hasn't confirmed yet.
  var needingNotice: [ConnectCalendar] { toSwitch.filter { $0.needsNotice == true } }
  /// Every calendar the password reaches is readable by now.
  var isReady: Bool { toSwitch.isEmpty }

  /// One calendar of the plan as JSON, for a subscribe link.
  func calendarJson(_ calendarId: String) -> String? {
    guard case .object(let fields) = JSONValue.parse(json), case .array(let list) = fields["calendars"] else { return nil }
    return list.first { $0.maybeObject?["calendar_id"]?.maybeString == calendarId }?.text
  }
}

private struct ConnectPlanWire: Decodable {
  let calendars: [ConnectCalendar]
  let isCaldavForbidden: Bool
  let allowsSubscribeLinks: Bool
}

/// One calendar of the sheet. The default calendar's `name` is empty: the app names it.
struct ConnectCalendar: Decodable, Equatable, Identifiable, Sendable {
  let calendarId: String
  let name: String
  let scope: CalendarScope
  let standing: CaldavStanding
  var needsNotice: Bool?

  var id: String { calendarId }
  var isTeam: Bool { scope.kind != "personal" }
  var isToSwitch: Bool { standing.standing == "encrypted" && standing.canMakeReadable == true }
  var isReached: Bool { standing.standing == "included" || isToSwitch }
}

/// `included`, `encrypted` (switchable or not) or `not_allowed`.
struct CaldavStanding: Decodable, Equatable, Sendable {
  let standing: String
  var canMakeReadable: Bool?
}

/// The core's answer to a filled form: the request body, or the problems at their fields.
struct ConnectRequest: Equatable, Sendable {
  let maybeBody: String?
  let problems: [String]

  static let nameMissing = "name_missing"
  static let nameTooLong = "name_too_long"
  static let noCalendars = "no_calendars"

  init(maybeBody: String?, problems: [String]) {
    self.maybeBody = maybeBody
    self.problems = problems
  }

  init(json: String) {
    let fields = JSONValue.parse(json)?.maybeObject ?? [:]
    maybeBody = fields["request"]?.text
    if case .array(let list) = fields["problems"] {
      problems = list.compactMap(\.maybeString)
    } else {
      problems = []
    }
  }
}

/// A new app password or subscribe link as the server answered it: `secret` is shown this once.
struct CreatedCalendarAccess: Decodable, Equatable, Sendable {
  let access: CalendarAccessToken
  let secret: String
  let username: String
  let path: String
}

/// An app password or subscribe link, without its secret.
struct CalendarAccessToken: Decodable, Equatable, Identifiable, Sendable {
  let id: String
  let kind: String
  let name: String
  let calendars: [CalendarAccessScope]
  let createdAt: Int64
  var maybeLastUsedAt: Int64?

  enum CodingKeys: String, CodingKey {
    case id, kind, name, calendars, createdAt
    case maybeLastUsedAt = "lastUsedAt"
  }

  var isLink: Bool { kind == "subscribe_link" }
}

struct CalendarAccessScope: Decodable, Equatable, Sendable {
  let calendarId: String
  var maybeDisplayName: String?

  enum CodingKeys: String, CodingKey {
    case calendarId
    case maybeDisplayName = "displayName"
  }
}

private struct CalendarAccessList: Decodable {
  let tokens: [CalendarAccessToken]
}

/// The addresses shown once with a new app password.
struct ConnectAddresses: Decodable, Equatable, Sendable {
  let serverUrl: String
  let calendarUrls: [CalendarUrl]
}

struct CalendarUrl: Decodable, Equatable, Sendable {
  let calendarId: String
  let url: String
}

/// "Find a time": one day laid out per person, minutes after midnight.
struct FindTimeGrid: Decodable, Equatable, Sendable {
  let fromMinute: Int
  let toMinute: Int
  var maybeWorking: MinuteSpan?
  let rows: [FindTimeRow]
  let freeStarts: [Int]

  enum CodingKeys: String, CodingKey {
    case fromMinute, toMinute, rows, freeStarts
    case maybeWorking = "working"
  }
}

struct MinuteSpan: Codable, Equatable, Sendable {
  let start: Int
  let end: Int
}

struct FindTimeRow: Decodable, Equatable, Sendable {
  let userId: String
  let blocks: [BusyBlock]
  var isTruncated: Bool?
}

struct BusyBlock: Decodable, Equatable, Sendable {
  let span: MinuteSpan
  let kind: String
}

/// What "Find a time" shows: where the answer stands and the day's grid.
struct FindTimeDay: Equatable, Sendable {
  /// `loading`, `ready`, `failed`.
  let state: String
  let grid: FindTimeGrid

  var isLoading: Bool { state == "loading" }
  var isFailed: Bool { state != "loading" && state != "ready" }
}

/// Why a server call of the connect sheet failed.
enum CalendarAccessFailure: Error, Equatable {
  /// The policy doesn't allow calendar apps (`caldav_not_allowed`).
  case notAllowed
  case other
}

extension AppModel {
  /// The connect sheet's plan for every calendar or one (`maybeCalendarId`).
  func connectPlan(calendarId maybeCalendarId: String?) async -> ConnectPlan? {
    guard let json = try? await core().calendarConnectPlanJson(maybeCalendarId: maybeCalendarId) else { return nil }
    return ConnectPlan(json: json)
  }

  /// The settings after the user confirmed the notices of `plan`: each is shown once.
  func settingsWithNoticesSeen(_ settings: CalendarSettings, plan: ConnectPlan) -> CalendarSettings? {
    guard let json = try? calendarSettingsWithNoticesSeen(settingsJson: settings.json.text, planJson: plan.json),
      let value = JSONValue.parse(json)
    else { return nil }
    return CalendarSettings(value)
  }

  func appPasswordRequest(name: String, isReadOnly: Bool, plan: ConnectPlan, defaultName: String) -> ConnectRequest {
    guard
      let json = try? calendarAppPasswordRequestJson(
        name: name, isReadOnly: isReadOnly, planJson: plan.json, defaultName: defaultName)
    else { return ConnectRequest(maybeBody: nil, problems: []) }
    return ConnectRequest(json: json)
  }

  func subscribeLinkRequest(name: String, plan: ConnectPlan, defaultName: String) -> ConnectRequest {
    guard let calendar = plan.reached.first, let calendarJson = plan.calendarJson(calendar.calendarId),
      let json = try? calendarSubscribeLinkRequestJson(name: name, calendarJson: calendarJson, defaultName: defaultName)
    else { return ConnectRequest(maybeBody: nil, problems: [ConnectRequest.noCalendars]) }
    return ConnectRequest(json: json)
  }

  /// Makes the app password (or the subscribe link) of `body`.
  func createCalendarAccess(body: String, isLink: Bool) async -> Result<CreatedCalendarAccess, CalendarAccessFailure> {
    let path = isLink ? "/me/calendar-access/subscribe-links" : "/me/calendar-access/app-passwords"
    do {
      let json = try await core().apiRequest(method: "POST", path: path, maybeBody: body)
      guard let created = CalendarJSON.decode(CreatedCalendarAccess.self, from: json) else { return .failure(.other) }
      return .success(created)
    } catch {
      accessLog.warning("an app password was not made: \(String(describing: CoreFailure(error)), privacy: .public)")
      return .failure(String(describing: error).contains("caldav_not_allowed") ? .notAllowed : .other)
    }
  }

  /// The user's app passwords and subscribe links, newest first; nil when they couldn't be read.
  func calendarAccessTokens() async -> [CalendarAccessToken]? {
    guard let json = try? await core().apiRequest(method: "GET", path: "/me/calendar-access", maybeBody: nil) else {
      return nil
    }
    return CalendarJSON.decode(CalendarAccessList.self, from: json)?.tokens
  }

  /// Revokes one; one already gone counts as revoked.
  func revokeCalendarAccess(_ id: String) async -> Bool {
    do {
      _ = try await core().apiRequest(method: "DELETE", path: "/me/calendar-access/\(id)", maybeBody: nil)
      return true
    } catch {
      return String(describing: error).contains("calendar_access_not_found")
    }
  }

  func connectAddresses(_ created: CreatedCalendarAccess) -> ConnectAddresses? {
    guard let origin = currentServerOrigin, let userId = maybeUserId,
      let json = try? calendarConnectAddressesJson(
        origin: origin, path: created.path, username: created.username, userId: userId,
        calendarIds: created.access.calendars.map(\.calendarId))
    else { return nil }
    return CalendarJSON.decode(ConnectAddresses.self, from: json)
  }

  func subscribeURL(_ created: CreatedCalendarAccess) -> String {
    calendarSubscribeUrl(origin: currentServerOrigin ?? "", path: created.path)
  }

  /// The day `day` (`YYYY-MM-DD`) in `zone` for the user and `inviteeIds`, laid out for an entry of
  /// `lengthMinutes`; the free/busy answer comes from what the device has (`loading` until in).
  func findTime(day: String, zone: String, inviteeIds: [String], settings: CalendarSettings, lengthMinutes: Int) async
    -> FindTimeDay?
  {
    guard let me = maybeUserId else { return nil }
    let people = Array(([me] + inviteeIds.filter { $0 != me }).prefix(50))
    guard let lookup = try? findTimeLookupJson(day: day, zone: zone, userIds: people),
      let viewJson = try? await core().freeBusyJson(lookupJson: lookup),
      let view = JSONValue.parse(viewJson)?.maybeObject
    else { return nil }
    let users = view["users"]?.text ?? "[]"
    guard
      let gridJson = try? findTimeGridJson(
        day: day, zone: zone, usersJson: users, settingsJson: settings.json.text, lengthMinutes: UInt32(max(lengthMinutes, 1))),
      let grid = CalendarJSON.decode(FindTimeGrid.self, from: gridJson)
    else { return nil }
    return FindTimeDay(state: view["state"]?.maybeString ?? "failed", grid: grid)
  }
}

extension CalendarSettings {
  /// "Keep private" of a calendar (§6.3): left out of the busy times colleagues see.
  func isFreeBusyExcluded(_ calendarId: String) -> Bool {
    fields["calendars"]?.maybeObject?[calendarId]?.maybeObject?["is_free_busy_excluded"]?.maybeBool ?? false
  }

  func withFreeBusyExcluded(_ calendarId: String, _ isExcluded: Bool) -> CalendarSettings {
    var calendars = fields["calendars"]?.maybeObject ?? [:]
    var look = calendars[calendarId]?.maybeObject ?? [:]
    look["is_free_busy_excluded"] = .bool(isExcluded)
    calendars[calendarId] = .object(look)
    return with("calendars", .object(calendars))
  }
}

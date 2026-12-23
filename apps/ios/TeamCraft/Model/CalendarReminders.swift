import BackgroundTasks
import Foundation
import OSLog
import UserNotifications

/// Calendar reminders on iOS (docs/calendar.md §8, §8.1): the core plans them from the decrypted
/// entries; this hands the next 50 to `UNUserNotificationCenter` with calendar triggers (iOS keeps at
/// most 64 pending per app), posts the ones missed while nothing ran, and withdraws what another
/// device dismissed, snoozed or completed (the core no longer lists it). Texts are built here, on the
/// device, and follow the notification preview setting and the app lock.
///
/// Runs when the reminder mark moves (a sync, an edit, an action on another device), at launch, in
/// the background refresh (`CalendarRefillTask`) and after a reminder action. One run at a time; a
/// run asked for during one runs once afterwards. The change notices of followed team calendars
/// (§8, "Tell me about new and changed events") go out when the calendar mark moves.
@MainActor
final class CalendarReminders {
  /// iOS keeps 64 pending notifications per app; the rest are the app's own (lobby, requests).
  nonisolated static let maxPending: UInt32 = 50
  nonisolated static let identifierPrefix = "calendar-reminder."
  nonisolated static let noticePrefix = "calendar-notice."
  nonisolated static let kind = "calendar_reminder"
  nonisolated static let noticeKind = "calendar_notice"
  nonisolated static let reminderIdKey = "calendar_reminder_id"
  nonisolated static let calendarIdKey = "calendar_id"
  nonisolated static let eventIdKey = "calendar_event_id"
  nonisolated static let recurrenceKeyKey = "calendar_recurrence_key"
  nonisolated static let startsAtKey = "calendar_starts_at"
  nonisolated static let fireAtKey = "calendar_fire_at"

  private static let log = Logger(subsystem: "de.zeitgleich.teamcraft", category: "calendar-reminders")
  private static let handedKey = "calendar_reminders_handed"
  private static let lastCheckKey = "calendar_reminders_last_check"
  private static let dayMs: Int64 = 24 * 60 * 60 * 1000

  private var isRunning = false
  private var isRunOwed = false
  private var maybeLastReminderMark: UInt64?
  private var maybeLastCalendarMark: UInt64?

  /// The store changed: the marks say whether the reminders or the notices need a look.
  func storeDidChange(_ model: AppModel) {
    Task { [weak self] in
      guard let self, let marks = await model.calendarMarks() else { return }
      if marks.reminders != self.maybeLastReminderMark {
        self.maybeLastReminderMark = marks.reminders
        await self.refill(model)
      }
      if marks.calendars != self.maybeLastCalendarMark {
        // The core keeps a notice until it is dismissed: the first look after launch shows what
        // came while the app was away.
        self.maybeLastCalendarMark = marks.calendars
        await self.postChangeNotices(model)
      }
    }
  }

  /// Plans again: the mark moved, the background refresh ran, a reminder was acted on.
  func refill(_ model: AppModel) async {
    guard !isRunning else {
      isRunOwed = true
      return
    }
    isRunning = true
    defer { isRunning = false }
    repeat {
      isRunOwed = false
      await runOnce(model)
    } while isRunOwed
  }

  /// What the user did on a reminder: recorded in the account data, so every device withdraws it
  /// (§8.1), then planned again.
  func handle(_ action: ReminderAction, info: [AnyHashable: Any], notificationId: String, model: AppModel) async {
    guard let entry = Self.entry(info), let startsAt = Self.int64(info[Self.startsAtKey]) else { return }
    UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [notificationId])
    await model.calendarCommand(.handleReminder(entry, occurrenceStartsAtMs: startsAt, action: action))
    await refill(model)
  }

  /// The entry and occurrence start a reminder's or notice's `userInfo` names; only one this app
  /// posted (its tag over the notification's identifier).
  static func authenticEntry(_ info: [AnyHashable: Any], notificationId: String) -> (EntryRef, Int64)? {
    let tag = info[NotificationAuthenticator.tagKey] as? String
    guard NotificationAuthenticator().isValid(tag: tag, for: notificationId), let entry = entry(info) else { return nil }
    return (entry, int64(info[startsAtKey]) ?? 0)
  }

  // MARK: The run

  private func runOnce(_ model: AppModel) async {
    let center = UNUserNotificationCenter.current()
    let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
    let delivered = await center.deliveredNotifications().filter {
      $0.request.identifier.hasPrefix(Self.identifierPrefix)
    }
    let pending = await center.pendingNotificationRequests().filter { $0.identifier.hasPrefix(Self.identifierPrefix) }
    let defaults = UserDefaults.standard
    let lastCheckMs = (defaults.object(forKey: Self.lastCheckKey) as? NSNumber)?.int64Value ?? nowMs
    // From the earliest reminder still showing, so one handled on another device is seen as gone.
    let shownFireTimes = delivered.compactMap { Self.int64($0.request.content.userInfo[Self.fireAtKey]) }
    let since = min(shownFireTimes.min() ?? lastCheckMs, lastCheckMs)
    let reminders: [CalendarReminder]
    do {
      reminders = try await model.core().nextCalendarReminders(
        nowMs: nowMs, missedSinceMs: since, zone: TimeZone.current.identifier, max: Self.maxPending)
    } catch {
      if case .signedOut = CoreFailure(error) { await withdrawAll() }
      Self.log.info("calendar reminders not read")
      return
    }
    let listed = Dictionary(reminders.map { (Self.identifier($0.id), $0) }, uniquingKeysWith: { first, _ in first })
    // Handled elsewhere (dismissed, snoozed, completed): the core no longer lists it.
    let gone = delivered.map(\.request.identifier).filter { listed[$0] == nil }
    if !gone.isEmpty { center.removeDeliveredNotifications(withIdentifiers: gone) }
    let stale = pending.map(\.identifier).filter { listed[$0] == nil }
    if !stale.isEmpty { center.removePendingNotificationRequests(withIdentifiers: stale) }
    let deliveredIds = Set(delivered.map(\.request.identifier))
    var handed = Self.handed().filter { nowMs - $0.value < Self.dayMs }
    let privacy = await ReminderPrivacy.current(model)
    let allowsTimeSensitive = await center.notificationSettings().timeSensitiveSetting == .enabled
    for reminder in reminders {
      let id = Self.identifier(reminder.id)
      let isDue = reminder.fireAtMs <= nowMs
      // Due and handed to the system before (shown, or cleared by the user): not again.
      if deliveredIds.contains(id) || (isDue && handed[id] == reminder.fireAtMs) { continue }
      // A pending one with the same time stays; a changed time or text replaces it.
      let content = ReminderContent(reminder, nowMs: nowMs, privacy: privacy, allowsTimeSensitive: allowsTimeSensitive)
        .build(identifier: id)
      let trigger: UNNotificationTrigger? = isDue ? nil : Self.trigger(at: reminder.fireAtMs)
      do {
        try await center.add(UNNotificationRequest(identifier: id, content: content, trigger: trigger))
        handed[id] = reminder.fireAtMs
      } catch {
        Self.log.warning("a calendar reminder was not handed to the system")
      }
    }
    Self.saveHanded(handed)
    defaults.set(NSNumber(value: nowMs), forKey: Self.lastCheckKey)
  }

  private func withdrawAll() async {
    let center = UNUserNotificationCenter.current()
    let pending = await center.pendingNotificationRequests().map(\.identifier).filter {
      $0.hasPrefix(Self.identifierPrefix)
    }
    center.removePendingNotificationRequests(withIdentifiers: pending)
    let delivered = await center.deliveredNotifications().map(\.request.identifier).filter {
      $0.hasPrefix(Self.identifierPrefix) || $0.hasPrefix(Self.noticePrefix)
    }
    center.removeDeliveredNotifications(withIdentifiers: delivered)
    Self.saveHanded([:])
  }

  /// Others' changes to followed team calendars: one quiet notification per entry, thread per
  /// calendar; a tap opens the entry. Each is dismissed in the core once posted, so it shows once.
  private func postChangeNotices(_ model: AppModel) async {
    guard let notices = await model.calendarChangeNotices(), !notices.isEmpty else { return }
    let names = await model.messageAuthors()
    let privacy = await ReminderPrivacy.current(model)
    let center = UNUserNotificationCenter.current()
    for notice in notices {
      let id = Self.noticePrefix + "\(notice.entry.calendarId)/\(notice.entry.eventId)"
      let content = UNMutableNotificationContent()
      let calendar = notice.calendarName.isEmpty ? String(localized: "calendar_default_name") : notice.calendarName
      let who = names[notice.changedBy]?.displayName ?? String(localized: "calendar_notice_someone")
      let title = notice.title.isEmpty ? String(localized: "calendar_untitled") : notice.title
      content.title = privacy.showsNames ? calendar : String(localized: "calendar_notice_hidden")
      if privacy.showsContent {
        switch notice.change {
        case "created": content.body = String(localized: "calendar_notice_created \(who) \(title)")
        case "deleted": content.body = String(localized: "calendar_notice_deleted \(who) \(title)")
        default: content.body = String(localized: "calendar_notice_changed \(who) \(title)")
        }
      }
      content.threadIdentifier = "calendar-\(notice.entry.calendarId)"
      content.interruptionLevel = .passive
      var info = Self.info(notice.entry, startsAtMs: 0, kind: Self.noticeKind)
      // An entry that is gone opens the calendar only.
      if notice.change == "deleted" { info[Self.eventIdKey] = nil }
      if let tag = NotificationAuthenticator().tag(for: id) { info[NotificationAuthenticator.tagKey] = tag }
      content.userInfo = info
      do {
        try await center.add(UNNotificationRequest(identifier: id, content: content, trigger: nil))
      } catch {
        Self.log.warning("a calendar change notice was not posted")
      }
      await model.calendarCommand(.dismissChangeNotice(id: notice.id))
    }
  }

  // MARK: Helpers

  static func identifier(_ reminderId: String) -> String { identifierPrefix + reminderId }

  private static func trigger(at fireAtMs: Int64) -> UNCalendarNotificationTrigger {
    let date = Date(timeIntervalSince1970: TimeInterval(fireAtMs) / 1000)
    let components = Calendar.current.dateComponents([.year, .month, .day, .hour, .minute, .second], from: date)
    return UNCalendarNotificationTrigger(dateMatching: components, repeats: false)
  }

  nonisolated static func info(_ entry: EntryRef, startsAtMs: Int64, kind: String) -> [AnyHashable: Any] {
    var info: [AnyHashable: Any] = [
      NotificationKeys.kind: kind, calendarIdKey: entry.calendarId, eventIdKey: entry.eventId,
      startsAtKey: String(startsAtMs),
    ]
    if let key = entry.maybeRecurrenceKey { info[recurrenceKeyKey] = key }
    return info
  }

  nonisolated static func entry(_ info: [AnyHashable: Any]) -> EntryRef? {
    guard let calendarId = info[calendarIdKey] as? String, let eventId = info[eventIdKey] as? String else { return nil }
    return EntryRef(calendarId: calendarId, eventId: eventId, maybeRecurrenceKey: info[recurrenceKeyKey] as? String)
  }

  static func int64(_ value: Any?) -> Int64? {
    if let text = value as? String { return Int64(text) }
    return (value as? NSNumber)?.int64Value
  }

  private static func handed() -> [String: Int64] {
    guard let stored = UserDefaults.standard.dictionary(forKey: handedKey) else { return [:] }
    return stored.compactMapValues { int64($0) }
  }

  private static func saveHanded(_ handed: [String: Int64]) {
    UserDefaults.standard.set(handed.mapValues { NSNumber(value: $0) }, forKey: handedKey)
  }
}

/// What a calendar notification may show (§8.1, "Text privacy"): the stricter of this device's
/// preview setting and the workspace policy, nothing behind the app lock — as message notifications.
struct ReminderPrivacy {
  let showsNames: Bool
  let showsContent: Bool

  @MainActor
  static func current(_ model: AppModel) async -> ReminderPrivacy {
    guard !SharedContainer().isAppLockOn, let settings = try? await model.core().notificationContent() else {
      return ReminderPrivacy(showsNames: false, showsContent: false)
    }
    return ReminderPrivacy(
      showsNames: settings.device != .nothing && settings.workspace != .nothing,
      showsContent: settings.device == .content && settings.workspace == .content)
  }
}

/// A reminder's notification (§8.1): title, "in 10 min · 10:00–11:00" / "All day" / "Due …" /
/// "Overdue since …", the calendar, organizer and location with the full preview; the category of
/// its kind, a thread per calendar, time-sensitive for meetings where the user allows it.
struct ReminderContent {
  let reminder: CalendarReminder
  let nowMs: Int64
  let privacy: ReminderPrivacy
  let allowsTimeSensitive: Bool

  init(_ reminder: CalendarReminder, nowMs: Int64, privacy: ReminderPrivacy, allowsTimeSensitive: Bool) {
    self.reminder = reminder
    self.nowMs = nowMs
    self.privacy = privacy
    self.allowsTimeSensitive = allowsTimeSensitive
  }

  func build(identifier: String) -> UNMutableNotificationContent {
    let content = UNMutableNotificationContent()
    let title = reminder.title.isEmpty ? String(localized: "calendar_untitled") : reminder.title
    content.title = privacy.showsNames ? title : String(localized: "calendar_reminder_hidden_title")
    content.body = privacy.showsContent ? fullText : timeText
    content.threadIdentifier = "calendar-\(reminder.calendarId)"
    content.categoryIdentifier = category
    // A missed one shows without a sound: it is late anyway.
    content.sound = reminder.isMissed ? nil : .default
    content.interruptionLevel =
      reminder.isMissed ? .passive : (reminder.maybeMeetingId != nil && allowsTimeSensitive ? .timeSensitive : .active)
    let entry = EntryRef(
      calendarId: reminder.calendarId, eventId: reminder.eventId, maybeRecurrenceKey: reminder.maybeRecurrenceKey)
    var info = CalendarReminders.info(entry, startsAtMs: reminder.occurrenceStartsAtMs, kind: CalendarReminders.kind)
    info[CalendarReminders.reminderIdKey] = reminder.id
    info[CalendarReminders.fireAtKey] = String(reminder.fireAtMs)
    if let meetingId = reminder.maybeMeetingId { info[NotificationKeys.meetingId] = meetingId }
    if let tag = NotificationAuthenticator().tag(for: identifier) { info[NotificationAuthenticator.tagKey] = tag }
    content.userInfo = info
    return content
  }

  private var category: String {
    if reminder.maybeMeetingId != nil { return NotificationCategories.calendarMeetingCategory }
    return reminder.isTask ? NotificationCategories.calendarTaskCategory : NotificationCategories.calendarEventCategory
  }

  /// When, in a line: the relative start and the times, all day, due or overdue.
  var timeText: String {
    let start = Date(timeIntervalSince1970: TimeInterval(reminder.occurrenceStartsAtMs) / 1000)
    let end = Date(timeIntervalSince1970: TimeInterval(reminder.occurrenceEndsAtMs) / 1000)
    let startText = start.formatted(date: .abbreviated, time: .shortened)
    if reminder.isTask && reminder.occurrenceStartsAtMs > 0 {
      if reminder.occurrenceStartsAtMs < nowMs { return String(localized: "calendar_reminder_overdue \(startText)") }
      return String(localized: "calendar_reminder_due \(startText)")
    }
    if reminder.isAllDay { return String(localized: "calendar_all_day") }
    let times = (start..<max(start, end)).formatted(.interval.hour().minute())
    guard reminder.occurrenceStartsAtMs > nowMs else { return times }
    let relative = start.formatted(.relative(presentation: .named, unitsStyle: .wide))
    return String(localized: "calendar_reminder_soon \(relative) \(times)")
  }

  private var fullText: String {
    var lines = [timeText]
    lines.append(reminder.calendarName.isEmpty ? String(localized: "calendar_default_name") : reminder.calendarName)
    if let organizer = reminder.maybeOrganizer, !organizer.isEmpty {
      lines.append(String(localized: "calendar_reminder_organizer \(organizer)"))
    }
    if let location = reminder.maybeLocation, !location.isEmpty { lines.append(location) }
    return lines.joined(separator: "\n")
  }
}

/// Refills the calendar reminders in the background (§8): iOS runs an app refresh now and then; the
/// next 50 are planned again from the local store, so a week without opening the app still reminds.
enum CalendarRefillTask {
  static let identifier = "de.zeitgleich.teamcraft.calendar-refill"

  /// Must run before the app finished launching.
  static func register() {
    BGTaskScheduler.shared.register(forTaskWithIdentifier: identifier, using: nil) { task in
      guard let refresh = task as? BGAppRefreshTask else {
        task.setTaskCompleted(success: false)
        return
      }
      let work = Task { @MainActor in
        await AppModel.shared.inBackgroundJob("Calendar reminders") {
          await AppModel.shared.calendarReminders.refill(AppModel.shared)
          await AppModel.shared.ownReminders.refill(AppModel.shared)
        }
        refresh.setTaskCompleted(success: true)
        schedule()
      }
      refresh.expirationHandler = {
        work.cancel()
        // The store closes now, before iOS suspends the app (0xdead10cc, #2179).
        AppModel.backgroundTaskExpired()
      }
    }
  }

  /// Asks for a run in some hours. Fails quietly where the system doesn't allow it (simulator).
  static func schedule() {
    let request = BGAppRefreshTaskRequest(identifier: identifier)
    request.earliestBeginDate = Date(timeIntervalSinceNow: 6 * 3600)
    try? BGTaskScheduler.shared.submit(request)
  }
}

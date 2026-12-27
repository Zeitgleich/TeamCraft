import Foundation
import OSLog
import UserNotifications

/// The user's own reminders on iOS (docs/reminders.md): "Remind me" on a message and `/remind`. The
/// core keeps them in the encrypted account data; this hands the next ones to
/// `UNUserNotificationCenter`, posts what came due while nothing ran, and withdraws what was
/// snoozed, dismissed or moved on any device. iOS shows a pending one without asking the app, so its
/// text is the one of the last run: every change of the store that changes the list plans again.
///
/// Runs when the store changed, at launch, after a background catch-up, in the background refresh
/// (`CalendarRefillTask`) and after an action. One run at a time; one asked for during it follows.
@MainActor
final class OwnReminders {
  /// iOS keeps 64 pending notifications per app, 50 of them are the calendar's.
  nonisolated static let maxPending = 8
  nonisolated static let identifierPrefix = "reminder."
  nonisolated static let kind = "own_reminder"
  nonisolated static let idKey = "own_reminder_id"
  nonisolated static let dueAtKey = "own_reminder_due_at"
  nonisolated static let snoozeMs: Int64 = 15 * 60_000

  private static let log = Logger(subsystem: "de.zeitgleich.teamcraft", category: "own-reminders")
  private static let handedKey = "own_reminders_handed"
  private static let debounce = Duration.seconds(1)

  private var isRunning = false
  private var isRunOwed = false
  private var maybeLook: Task<Void, Never>?

  /// The store changed: plans again when the reminders, or the messages they are about, did.
  func storeDidChange(_ model: AppModel) {
    guard maybeLook == nil else { return }
    maybeLook = Task { [weak self] in
      try? await Task.sleep(for: Self.debounce)
      guard let self else { return }
      self.maybeLook = nil
      guard let overview = await model.reminderOverview() else { return }
      // One the system showed meanwhile is reported, also when nothing else changed.
      let hasUnreported = overview.reminders.contains { $0.isDue() && $0.wasShown != true }
      guard overview != model.maybeReminders || hasUnreported else { return }
      await self.refill(model)
    }
  }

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

  /// The reminder a notification's `userInfo` names; only of one this app scheduled (its tag over
  /// the notification's identifier).
  static func authenticId(_ info: [AnyHashable: Any], notificationId: String) -> String? {
    let tag = info[NotificationAuthenticator.tagKey] as? String
    guard NotificationAuthenticator().isValid(tag: tag, for: notificationId) else { return nil }
    return info[idKey] as? String
  }

  static func identifier(_ reminderId: String) -> String { identifierPrefix + reminderId }

  // MARK: The run

  private func runOnce(_ model: AppModel) async {
    let center = UNUserNotificationCenter.current()
    guard let overview = await model.reminderOverview() else {
      if case .signedOut = model.phase { await withdrawAll(model) }
      return
    }
    if model.maybeReminders != overview { model.maybeReminders = overview }
    let delivered = await center.deliveredNotifications().map(\.request).filter(Self.isOurs)
    let pending = await center.pendingNotificationRequests().filter(Self.isOurs)
    let plan = OwnReminderPlan(
      open: overview.reminders, handed: Self.handed(), nowMs: ScheduleTimes.ms(Date()), maxPending: Self.maxPending)
    // On screen for a time that no longer is the reminder's: dismissed, snoozed or moved.
    let dueAt = Dictionary(overview.reminders.map { (Self.identifier($0.id), $0.dueAt) }, uniquingKeysWith: { first, _ in first })
    let gone = delivered.filter { dueAt[$0.identifier] != Self.dueAt($0) }.map(\.identifier)
    if !gone.isEmpty { center.removeDeliveredNotifications(withIdentifiers: gone) }
    let planned = Set(plan.upcoming.map { Self.identifier($0.id) })
    let stale = pending.map(\.identifier).filter { !planned.contains($0) }
    if !stale.isEmpty { center.removePendingNotificationRequests(withIdentifiers: stale) }
    let privacy = await model.notificationPrivacy()
    var handed = plan.keptHanded
    var shown = plan.shownByTheSystem
    for reminder in plan.dueNow + plan.upcoming {
      let isDue = reminder.isDue()
      let id = Self.identifier(reminder.id)
      let request = UNNotificationRequest(
        identifier: id, content: Self.content(reminder, identifier: id, privacy: privacy),
        trigger: isDue ? nil : Self.trigger(at: reminder.firesAt))
      do {
        try await center.add(request)
        handed[reminder.id] = reminder.dueAt
        if isDue { shown.append(reminder) }
      } catch {
        Self.log.warning("a reminder was not handed to the system")
      }
    }
    Self.saveHanded(handed)
    // The other devices stay quiet: this one told the user. Not when iOS shows nothing of ours.
    guard await center.notificationSettings().authorizationStatus == .authorized else { return }
    for reminder in shown { await model.perform(.noteReminderShown(id: reminder.id, dueAtMs: reminder.dueAt)) }
  }

  private func withdrawAll(_ model: AppModel) async {
    let center = UNUserNotificationCenter.current()
    let pending = await center.pendingNotificationRequests().filter(Self.isOurs).map(\.identifier)
    center.removePendingNotificationRequests(withIdentifiers: pending)
    let delivered = await center.deliveredNotifications().map(\.request).filter(Self.isOurs).map(\.identifier)
    center.removeDeliveredNotifications(withIdentifiers: delivered)
    Self.saveHanded([:])
    model.maybeReminders = nil
  }

  // MARK: Helpers

  /// After a span, not at a date: a change of the time zone doesn't move it (docs/reminders.md).
  private static func trigger(at firesAtMs: Int64) -> UNTimeIntervalNotificationTrigger {
    let seconds = ScheduleTimes.date(ms: firesAtMs).timeIntervalSinceNow
    return UNTimeIntervalNotificationTrigger(timeInterval: max(seconds, 1), repeats: false)
  }

  private static func content(
    _ reminder: Reminder, identifier: String, privacy: NotificationPrivacy
  ) -> UNNotificationContent {
    // notification-policy: NotificationPrivacy, title and body below
    let content = UNMutableNotificationContent()
    let subject = reminder.subject
    if privacy.showsNames, let place = subject.conversationLabel {
      content.title = String(localized: "reminder_title_in \(place)")
    } else {
      content.title = String(localized: "reminder_title")
    }
    if privacy.showsContent {
      let author = subject.authorName ?? ""
      content.body = author.isEmpty ? subject.summary : "\(author): \(subject.summary)"
    }
    content.categoryIdentifier = NotificationCategories.reminderCategory
    content.threadIdentifier = "reminders"
    content.sound = .default
    var info: [AnyHashable: Any] = [
      NotificationKeys.kind: kind, idKey: reminder.id, dueAtKey: String(reminder.dueAt),
    ]
    if let tag = NotificationAuthenticator().tag(for: identifier) { info[NotificationAuthenticator.tagKey] = tag }
    content.userInfo = info
    return content
  }

  private static func isOurs(_ request: UNNotificationRequest) -> Bool { request.identifier.hasPrefix(identifierPrefix) }

  private static func dueAt(_ request: UNNotificationRequest) -> Int64? {
    (request.content.userInfo[dueAtKey] as? String).flatMap(Int64.init)
  }

  private static func handed() -> [String: Int64] {
    let stored = UserDefaults.standard.dictionary(forKey: handedKey) ?? [:]
    return stored.compactMapValues { ($0 as? NSNumber)?.int64Value }
  }

  private static func saveHanded(_ handed: [String: Int64]) {
    UserDefaults.standard.set(handed.mapValues { NSNumber(value: $0) }, forKey: handedKey)
  }
}

/// What a run does with the open reminders, given the due time each was last handed to the system
/// for. Pure, so the rules are tested.
struct OwnReminderPlan: Equatable {
  /// Due, never handed to the system for this time, and no device showed it yet.
  let dueNow: [Reminder]
  /// Due and handed before: the system showed it while the app didn't run; the others don't know yet.
  let shownByTheSystem: [Reminder]
  /// The next ones to schedule.
  let upcoming: [Reminder]
  /// What stays noted as handed.
  let keptHanded: [String: Int64]

  init(open: [Reminder], handed: [String: Int64], nowMs: Int64, maxPending: Int) {
    let due = open.filter { $0.firesAt <= nowMs }
    let unknown = due.filter { $0.wasShown != true }
    dueNow = unknown.filter { handed[$0.id] != $0.dueAt }
    shownByTheSystem = unknown.filter { handed[$0.id] == $0.dueAt }
    upcoming = Array(open.filter { $0.firesAt > nowMs }.sorted { $0.firesAt < $1.firesAt }.prefix(maxPending))
    let dueAt = Dictionary(due.map { ($0.id, $0.dueAt) }, uniquingKeysWith: { first, _ in first })
    keptHanded = handed.filter { dueAt[$0.key] == $0.value }
  }
}

extension AppModel {
  /// Snooze, Done or a tap on one of the user's own reminders. A tap opens the message and is done
  /// with it; a note, or a message the user can't open any more, shows in the list.
  func handleOwnReminder(action: String, info: [AnyHashable: Any], notificationId: String) async {
    guard let id = OwnReminders.authenticId(info, notificationId: notificationId) else { return }
    let maybeOverview = await reminderOverview()
    switch action {
    case NotificationCategories.reminderSnoozeAction:
      let dueAtMs = ScheduleTimes.ms(Date()) + (maybeOverview?.serverOffsetMs ?? 0) + OwnReminders.snoozeMs
      await perform(.changeReminder(id: id, dueAtMs: dueAtMs, maybeText: nil))
    case NotificationCategories.reminderDoneAction:
      await perform(.dismissReminder(id: id))
    case UNNotificationDefaultActionIdentifier:
      let maybeSubject = maybeOverview?.reminders.first { $0.id == id }?.subject
      if let subject = maybeSubject, subject.canOpen {
        openReminded(subject)
        await perform(.dismissReminder(id: id))
      } else {
        isRemindersListAsked = true
      }
    default:
      return
    }
    await ownReminders.refill(self)
    await sendPendingWhileClosed()
  }

  /// Opens the message a reminder is about, in its thread or conversation.
  func openReminded(_ subject: ReminderSubject) {
    guard let conversation = subject.conversation else { return }
    focusMessageId = subject.message
    if let thread = subject.maybeThread { openedPlace = OpenedPlace(conversationId: conversation, maybeThreadId: thread) }
    openConversationId = conversation
  }
}

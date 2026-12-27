import Foundation
import UserNotifications

/// Keeps what is on screen within `NotificationPrivacy`: when the workspace policy, the setting or
/// the app lock gets stricter, delivered notifications are taken down (iOS can't word the
/// extension's again without the push), planned reminders are planned again and a running call loses
/// its name in the system's call screen. The last limit is kept, so a change while the app was
/// closed counts at the next start.
@MainActor
final class NotificationLimits {
  private static let levelKey = "notification_shown_level"
  /// The share extension's note names nothing.
  private static let namelessIds: Set<String> = ["share-saved"]

  private let defaults: UserDefaults
  private let read = GatedRead()

  init(defaults: UserDefaults = .standard) {
    self.defaults = defaults
  }

  /// The store changed: the policy belongs to what every screen reads.
  func storeDidChange(_ model: AppModel) {
    read.run(at: model.storeChanges.revision(of: .shared)) { [weak self] in
      await self?.apply(model) ?? true
    }
  }

  /// `false` when the settings couldn't be read: nothing is known, so nothing is taken down.
  @discardableResult
  func apply(_ model: AppModel) async -> Bool {
    guard let settings = try? await model.core().notificationContent() else { return false }
    let privacy = NotificationPrivacy(settings, isAppLockOn: SharedContainer().isAppLockOn)
    let change = note(privacy)
    guard change != .none else { return true }
    if change == .stricter {
      let center = UNUserNotificationCenter.current()
      let ids = await center.deliveredNotifications().map(\.request.identifier)
        .filter { !Self.namelessIds.contains($0) }
      center.removeDeliveredNotifications(withIdentifiers: ids)
      if !privacy.showsNames { model.calls.hideCallerName() }
    }
    await model.calendarReminders.refill(model)
    await model.ownReminders.refill(model)
    return true
  }

  /// Signed out: the next account's workspace has its own policy.
  func forget() {
    defaults.removeObject(forKey: Self.levelKey)
  }

  enum Change {
    case none, stricter, looser
  }

  /// Remembers `privacy` and says how it differs from the last one.
  func note(_ privacy: NotificationPrivacy) -> Change {
    let maybeLast = (defaults.object(forKey: Self.levelKey) as? NSNumber)?.intValue
    let level = privacy.shownLevel
    guard level != maybeLast else { return .none }
    defaults.set(level, forKey: Self.levelKey)
    // The first look, also after the update that brought it: what shows may be from before.
    return level < maybeLast ?? 2 ? .stricter : .looser
  }
}

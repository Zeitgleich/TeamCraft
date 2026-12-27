import Foundation

/// What a notification may show, whatever it is about (#2823): the stricter of this device's
/// setting and the workspace policy, and nothing behind the app lock. Settings that can't be read
/// count as the strictest. Every notification, CallKit name and the widget asks this.
struct NotificationPrivacy: Equatable {
  let showsNames: Bool
  let showsContent: Bool

  init(_ maybeSettings: NotificationContentSettings?, isAppLockOn: Bool) {
    guard !isAppLockOn, let settings = maybeSettings else {
      showsNames = false
      showsContent = false
      return
    }
    showsNames = settings.device != .nothing && settings.workspace != .nothing
    showsContent = settings.device == .content && settings.workspace == .content
  }

  static func current(_ core: TeamCraft) async -> NotificationPrivacy {
    NotificationPrivacy(try? await core.notificationContent(), isAppLockOn: SharedContainer().isAppLockOn)
  }

  /// `name` where names may show, else `placeholder`.
  func name(_ name: String, or placeholder: String) -> String {
    showsNames && !name.isEmpty ? name : placeholder
  }

  /// 0 shows nothing, 1 the names, 2 the content.
  var shownLevel: Int { showsContent ? 2 : (showsNames ? 1 : 0) }
}

extension PushNotification {
  /// For notifications behind the app lock: the core limits a push by the policy and the setting,
  /// the lock is the app's own.
  var withoutNames: PushNotification {
    var unnamed = self
    unnamed.maybeConversationName = nil
    unnamed.maybeSenderName = nil
    return unnamed
  }
}

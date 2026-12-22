import UserNotifications

/// The actions on a notification: reply from the lock screen and mark as read on messages (like the
/// Android notification), answer and decline on an incoming-call alert, approve and decline on an
/// admin's request to join, remove on somebody let into a meeting without a click. The extension puts the category on what it shows; the app on the
/// requests it notifies about itself.
enum NotificationCategories {
  static let messageCategory = "message"
  static let callCategory = "call"
  static let replyAction = "reply"
  static let markReadAction = "mark_read"
  static let meetingCategory = "meeting"
  static let joinMeetingAction = "join_meeting"
  static let answerCallAction = "answer_call"
  static let declineCallAction = "decline_call"
  /// An admin's request to join a channel the user owns (issue #799): Approve and Decline, or
  /// Decline only when the verified roster doesn't list them as an admin.
  static let joinRequestCategory = "join_request"
  static let joinRequestDeclineOnlyCategory = "join_request_decline_only"
  static let approveJoinAction = "approve_join"
  static let declineJoinAction = "decline_join"
  /// The organizer left a meeting's call from CallKit while people still wait in its lobby
  /// (#1859): "Hand over" opens the choice of whom to hand the meeting to.
  static let lobbyLeftCategory = "lobby_left"
  static let handOverAction = "hand_over"
  /// Somebody this device let into a meeting without a click (#2258): "Remove" takes them out.
  static let linkArrivalCategory = "link_arrival"
  static let removeLinkArrivalAction = "remove_link_arrival"
  /// A calendar reminder the app scheduled itself (docs/calendar.md §8.1), one category per kind:
  /// a meeting's Join, Open chat and Snooze; an event's Snooze and Dismiss; a task's Done and Snooze.
  /// A tap opens the entry. Clearing it reports a dismissal, which the user's other devices follow.
  static let calendarMeetingCategory = "calendar_meeting"
  static let calendarEventCategory = "calendar_event"
  static let calendarTaskCategory = "calendar_task"
  static let calendarJoinAction = "calendar_join"
  static let calendarOpenChatAction = "calendar_open_chat"
  static let calendarDoneAction = "calendar_done"
  static let calendarSnooze5Action = "calendar_snooze_5"
  static let calendarSnooze15Action = "calendar_snooze_15"
  static let calendarTomorrowAction = "calendar_snooze_tomorrow"
  static let calendarDismissAction = "calendar_dismiss"
  /// One of the user's own reminders (docs/reminders.md): Snooze and Done.
  static let reminderCategory = "reminder"
  static let reminderSnoozeAction = "reminder_snooze"
  static let reminderDoneAction = "reminder_done"
  /// Key of the conversation ID in a notification's `userInfo`.
  static let conversationKey = "conversation_id"

  static func register(in center: UNUserNotificationCenter) {
    let reply = UNTextInputNotificationAction(
      identifier: replyAction,
      title: String(localized: "notification_reply"),
      // Unlock first: a reply sends as the user.
      options: [.authenticationRequired],
      textInputButtonTitle: String(localized: "send"),
      textInputPlaceholder: String(localized: "composer_hint"))
    let markRead = UNNotificationAction(
      identifier: markReadAction, title: String(localized: "notification_mark_read"), options: [])
    let message = UNNotificationCategory(
      identifier: messageCategory, actions: [reply, markRead], intentIdentifiers: [],
      options: [])
    // Answer opens the app, which joins the call (the microphone needs the app in the foreground).
    let answer = UNNotificationAction(
      identifier: answerCallAction, title: String(localized: "notification_answer_call"),
      options: [.foreground, .authenticationRequired])
    let decline = UNNotificationAction(
      identifier: declineCallAction, title: String(localized: "notification_decline_call"),
      options: [.destructive])
    let call = UNNotificationCategory(
      identifier: callCategory, actions: [answer, decline], intentIdentifiers: [], options: [])
    // A meeting's reminder or start notice: Join opens the app like Answer (the microphone needs
    // the app in the foreground). Clearing the notice reports it to the app (no permission needed),
    // which tells the server so the user's other phones take theirs down.
    let join = UNNotificationAction(
      identifier: joinMeetingAction, title: String(localized: "notification_join_meeting"),
      options: [.foreground, .authenticationRequired])
    let meeting = UNNotificationCategory(
      identifier: meetingCategory, actions: [join], intentIdentifiers: [], options: [.customDismissAction])
    // Letting somebody into a channel needs the unlocked phone; the app decides in the background.
    let approveJoin = UNNotificationAction(
      identifier: approveJoinAction, title: String(localized: "join_request_approve"),
      options: [.authenticationRequired])
    let declineJoin = UNNotificationAction(
      identifier: declineJoinAction, title: String(localized: "join_request_decline"),
      options: [.authenticationRequired])
    let joinRequest = UNNotificationCategory(
      identifier: joinRequestCategory, actions: [approveJoin, declineJoin], intentIdentifiers: [], options: [])
    let joinRequestDeclineOnly = UNNotificationCategory(
      identifier: joinRequestDeclineOnlyCategory, actions: [declineJoin], intentIdentifiers: [], options: [])
    // Handing a meeting over signs with the user's key: unlock first, then the app asks to whom.
    let handOver = UNNotificationAction(
      identifier: handOverAction, title: String(localized: "lobby_left_hand_over"),
      options: [.foreground, .authenticationRequired])
    let lobbyLeft = UNNotificationCategory(
      identifier: lobbyLeftCategory, actions: [handOver], intentIdentifiers: [], options: [])
    // Taking somebody out of a meeting changes who reads it: unlock first; the app does it in the
    // background.
    let removeLinkArrival = UNNotificationAction(
      identifier: removeLinkArrivalAction, title: String(localized: "link_arrival_remove"),
      options: [.destructive, .authenticationRequired])
    let linkArrival = UNNotificationCategory(
      identifier: linkArrivalCategory, actions: [removeLinkArrival], intentIdentifiers: [], options: [])
    let reminder = UNNotificationCategory(
      identifier: reminderCategory,
      actions: [
        UNNotificationAction(identifier: reminderSnoozeAction, title: String(localized: "reminder_snooze"), options: []),
        UNNotificationAction(identifier: reminderDoneAction, title: String(localized: "reminder_done"), options: []),
      ], intentIdentifiers: [], options: [])
    center.setNotificationCategories(
      Set(
        [message, call, meeting, joinRequest, joinRequestDeclineOnly, lobbyLeft, linkArrival, reminder]
          + calendarCategories()))
  }

  /// The calendar reminders' categories (§8.1). Join opens the app like a meeting notice's; Done
  /// changes the user's calendar, so the phone is unlocked first; Snooze and Dismiss run in the
  /// background.
  private static func calendarCategories() -> [UNNotificationCategory] {
    let join = UNNotificationAction(
      identifier: calendarJoinAction, title: String(localized: "calendar_reminder_join"),
      options: [.foreground, .authenticationRequired])
    let openChat = UNNotificationAction(
      identifier: calendarOpenChatAction, title: String(localized: "calendar_reminder_open_chat"),
      options: [.foreground, .authenticationRequired])
    let done = UNNotificationAction(
      identifier: calendarDoneAction, title: String(localized: "calendar_reminder_done"),
      options: [.authenticationRequired])
    let snooze5 = UNNotificationAction(
      identifier: calendarSnooze5Action, title: String(localized: "calendar_reminder_snooze_5"), options: [])
    let snooze15 = UNNotificationAction(
      identifier: calendarSnooze15Action, title: String(localized: "calendar_reminder_snooze_15"), options: [])
    let tomorrow = UNNotificationAction(
      identifier: calendarTomorrowAction, title: String(localized: "calendar_reminder_snooze_tomorrow"), options: [])
    let dismiss = UNNotificationAction(
      identifier: calendarDismissAction, title: String(localized: "calendar_reminder_dismiss"), options: [])
    return [
      UNNotificationCategory(
        identifier: calendarMeetingCategory, actions: [join, openChat, snooze5], intentIdentifiers: [],
        options: [.customDismissAction]),
      UNNotificationCategory(
        identifier: calendarEventCategory, actions: [snooze15, dismiss], intentIdentifiers: [],
        options: [.customDismissAction]),
      UNNotificationCategory(
        identifier: calendarTaskCategory, actions: [done, snooze15, tomorrow], intentIdentifiers: [],
        options: [.customDismissAction]),
    ]
  }
}

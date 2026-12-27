import XCTest

@testable import TeamCraft

/// What notifications may show under each workspace policy, device setting and app lock (#2823).
final class NotificationPrivacyTests: XCTestCase {
  private let all: [NotificationContent] = [.content, .senderOnly, .nothing]

  func testTheStricterOfThePolicyAndTheSettingApplies() {
    for (deviceRank, device) in all.enumerated() {
      for (workspaceRank, workspace) in all.enumerated() {
        let privacy = privacy(device, workspace)
        XCTAssertEqual(privacy.shownLevel, 2 - max(deviceRank, workspaceRank), "\(device) under \(workspace)")
      }
    }
  }

  func testUnreadableSettingsAndTheAppLockShowNothing() {
    XCTAssertEqual(NotificationPrivacy(nil, isAppLockOn: false).shownLevel, 0)
    let open = NotificationContentSettings(device: .content, workspace: .content)
    XCTAssertEqual(NotificationPrivacy(open, isAppLockOn: true).shownLevel, 0)
  }

  func testACallAndTheLobbyReminderAreNamedOnlyWhereNamesShow() {
    for workspace in all {
      let privacy = privacy(.content, workspace)
      let isNamed = workspace != .nothing
      XCTAssertEqual(privacy.name("Alice", or: "TeamCraft"), isNamed ? "Alice" : "TeamCraft")
      for waiting in [1, 3] {
        let title = AppModel.lobbyReminderTitle(meetingTitle: "Planning", waiting: waiting, privacy: privacy)
        XCTAssertEqual(title.contains("Planning"), isNamed, "\(workspace)")
        XCTAssertFalse(title.isEmpty)
      }
    }
  }

  @MainActor
  func testOnlyAStricterLimitTakesNotificationsDownAlsoAfterARestart() throws {
    let suite = "notification-limits-test"
    let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
    defaults.removePersistentDomain(forName: suite)
    defer { defaults.removePersistentDomain(forName: suite) }
    XCTAssertEqual(NotificationLimits(defaults: defaults).note(privacy(.content, .content)), .looser)
    XCTAssertEqual(NotificationLimits(defaults: defaults).note(privacy(.content, .content)), .none)
    XCTAssertEqual(NotificationLimits(defaults: defaults).note(privacy(.content, .senderOnly)), .stricter)
    XCTAssertEqual(NotificationLimits(defaults: defaults).note(privacy(.content, .nothing)), .stricter)
    XCTAssertEqual(NotificationLimits(defaults: defaults).note(privacy(.content, .content)), .looser)
    NotificationLimits(defaults: defaults).forget()
    XCTAssertEqual(
      NotificationLimits(defaults: defaults).note(privacy(.content, .nothing)), .stricter,
      "what shows may be from before the first look")
  }

  private func privacy(_ device: NotificationContent, _ workspace: NotificationContent) -> NotificationPrivacy {
    NotificationPrivacy(NotificationContentSettings(device: device, workspace: workspace), isAppLockOn: false)
  }
}

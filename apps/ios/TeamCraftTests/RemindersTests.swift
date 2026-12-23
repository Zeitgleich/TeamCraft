import XCTest

@testable import TeamCraft

final class RemindersTests: XCTestCase {
  private func reminder(_ id: String, at: Int64, wasShown: Bool? = nil) -> Reminder {
    Reminder(id: id, dueAt: at, firesAt: at, wasShown: wasShown, subject: ReminderSubject(kind: "note", text: "x"))
  }

  func testADueReminderIsPostedOnceAndTheNextOnesAreScheduled() {
    let open = [reminder("a", at: 900), reminder("b", at: 1_500), reminder("c", at: 2_000)]
    let plan = OwnReminderPlan(open: open, handed: [:], nowMs: 1_000, maxPending: 1)
    XCTAssertEqual(plan.dueNow.map(\.id), ["a"])
    XCTAssertEqual(plan.upcoming.map(\.id), ["b"])
  }

  func testOneTheSystemShowedIsReportedNotPostedAgain() {
    let plan = OwnReminderPlan(open: [reminder("a", at: 900)], handed: ["a": 900, "gone": 5], nowMs: 1_000, maxPending: 8)
    XCTAssertTrue(plan.dueNow.isEmpty)
    XCTAssertEqual(plan.shownByTheSystem.map(\.id), ["a"])
    XCTAssertEqual(plan.keptHanded, ["a": 900])
  }

  func testOneAnotherDeviceShowedStaysQuiet() {
    let plan = OwnReminderPlan(open: [reminder("a", at: 900, wasShown: true)], handed: [:], nowMs: 1_000, maxPending: 8)
    XCTAssertTrue(plan.dueNow.isEmpty)
    XCTAssertTrue(plan.shownByTheSystem.isEmpty)
  }

  func testEveryProblemShowsAtItsField() {
    let errors = ReminderTimes.errors(maybeText: " ", dueAtMs: 5, serverNowMs: 5)
    XCTAssertEqual(errors[.text], .empty)
    XCTAssertEqual(errors[.time], .inThePast)
    XCTAssertTrue(ReminderTimes.errors(maybeText: nil, dueAtMs: 6, serverNowMs: 5).isValid)
    XCTAssertEqual(ReminderTimes.timeProblem(dueAtMs: 367 * 86_400_000, serverNowMs: 0), .tooFarAhead)
  }

  func testTheCoresAnswerDecodes() throws {
    let answer = Wire.decode(
      ChatAnswer.self,
      from: """
        {"answer":"reminders","reminders":{"server_offset_ms":7,"reminders":[
        {"id":"message/1/ab","due_at":5,"fires_at":4,"was_shown":true,"subject":{"kind":"message","conversation":"1",
        "message":"2","maybe_thread":null,"standing":"no_access"}},
        {"id":"note/x","due_at":6,"fires_at":5,"was_shown":false,"subject":{"kind":"note","text":"Call back"}}]}}
        """)
    let overview = try XCTUnwrap(answer?.reminders)
    XCTAssertEqual(overview.serverOffsetMs, 7)
    XCTAssertFalse(overview.reminders[0].subject.canOpen)
    XCTAssertEqual(overview.reminders[1].subject.summary, "Call back")
  }
}

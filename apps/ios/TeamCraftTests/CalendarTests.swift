import XCTest

@testable import TeamCraft

/// The calendar's own rules on iOS (docs/calendar.md §10): the days a view shows, the Tasks list's
/// groups, the marks, the editor's errors and the wire JSON both ways.
final class CalendarTests: XCTestCase {
  private let berlin = TimeZone(identifier: "Europe/Berlin")!

  private var gregorian: Calendar {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = berlin
    return calendar
  }

  private func day(_ text: String) -> Date { WireDates.day(text, zone: berlin)! }

  // MARK: Views and days

  /// §10.1: agenda on the iPhone, week on the iPad; a choice the layout doesn't offer falls back.
  func testTheViewIsRememberedPerLayout() {
    XCTAssertEqual(CalendarViewKind.stored("", isWide: false), .agenda)
    XCTAssertEqual(CalendarViewKind.stored("", isWide: true), .week)
    XCTAssertEqual(CalendarViewKind.stored("threeDays", isWide: false), .threeDays)
    XCTAssertEqual(CalendarViewKind.stored("threeDays", isWide: true), .week)
    XCTAssertEqual(CalendarViewKind.stored("workWeek", isWide: false), .agenda)
    XCTAssertEqual(CalendarViewKind.stored("month", isWide: true), .month)
  }

  /// §10.4: the week starts on the user's first day; the month shows six weeks from it.
  func testWeeksStartOnTheChosenDay() {
    let monday = CalendarDays(isoFirstWeekday: 1, base: gregorian)
    let sunday = CalendarDays(isoFirstWeekday: 7, base: gregorian)
    let wednesday = day("2026-12-02")
    XCTAssertEqual(WireDates.dayText(monday.weekStart(of: wednesday), zone: berlin), "2026-11-30")
    XCTAssertEqual(WireDates.dayText(sunday.weekStart(of: wednesday), zone: berlin), "2026-11-29")
    let month = monday.shownDays(.month, anchor: day("2026-12-15"))
    XCTAssertEqual(month.count, 42)
    XCTAssertEqual(WireDates.dayText(month[0], zone: berlin), "2026-11-30")
    XCTAssertEqual(monday.orderedWireWeekdays.first, "mon")
    XCTAssertEqual(sunday.orderedWireWeekdays.first, "sun")
    XCTAssertEqual(monday.wireWeekday(wednesday), "wed")
  }

  /// Swiping moves by a page of the view: a day, three days, a week, a month.
  func testPagesMoveByTheirView() {
    let days = CalendarDays(isoFirstWeekday: 1, base: gregorian)
    let anchor = day("2026-01-31")
    XCTAssertEqual(WireDates.dayText(days.moved(.day, anchor: anchor, pages: 1), zone: berlin), "2026-02-01")
    XCTAssertEqual(WireDates.dayText(days.moved(.threeDays, anchor: anchor, pages: -1), zone: berlin), "2026-01-28")
    XCTAssertEqual(WireDates.dayText(days.moved(.week, anchor: anchor, pages: 2), zone: berlin), "2026-02-14")
    XCTAssertEqual(WireDates.dayText(days.moved(.month, anchor: anchor, pages: 1), zone: berlin), "2026-02-28")
  }

  // MARK: Tasks and marks

  /// §4.3: overdue, today, upcoming, no date, done; done ones whatever their date.
  func testTasksAreGrouped() {
    let days = CalendarDays(isoFirstWeekday: 1, base: gregorian)
    let today = day("2026-12-03").addingTimeInterval(10 * 3600)
    let tasks = [
      task("a", due: "2026-12-01"), task("b", due: "2026-12-03"), task("c", due: "2026-12-05"), task("d", due: nil),
      task("e", due: "2026-12-01", isDone: true),
    ]
    let groups = TaskGroup.grouped(tasks, today: today, days: days)
    XCTAssertEqual(groups.map { $0.1.map(\.title) }, [["a"], ["b"], ["c"], ["d"], ["e"]])
  }

  /// §10.1: pending, failed with its reason, and the author marks; a verified synced entry has none.
  func testEntriesCarryTheirMarks() {
    XCTAssertEqual(occurrence(state: "synced", author: "verified").marks, [])
    XCTAssertEqual(
      occurrence(state: "pending", author: "unsigned").marks.map(\.text),
      ["calendar_mark_pending", "calendar_mark_unsigned"])
    let failed = occurrence(state: "failed", reason: "no_keys", author: "suspicious").marks
    XCTAssertEqual(failed.map(\.text), ["calendar_failed_no_keys", "calendar_mark_suspicious"])
    XCTAssertTrue(failed.allSatisfy(\.isWarning))
    XCTAssertEqual(occurrence(state: "pending", author: "from_the_future").marks.last?.text, "calendar_mark_unverifiable")
  }

  // MARK: Editor

  /// forms.md: the core's problems at their fields, one per field, the repeat form's own too.
  func testDraftProblemsLandAtTheirFields() {
    let problems = [
      DraftProblem(problem: "empty_title"), DraftProblem(problem: "title_too_long", max: 200),
      DraftProblem(problem: "invalid_time", field: "due"), DraftProblem(problem: "end_before_start"),
    ]
    let errors = editorErrors(problems, repeatProblem: EditorProblem(key: "calendar_error_repeat_count"))
    XCTAssertEqual(errors[.title]?.key, "calendar_error_title")
    XCTAssertEqual(errors[.due]?.key, "calendar_error_time")
    XCTAssertEqual(errors[.end]?.key, "calendar_error_end_before_start")
    XCTAssertEqual(errors[.repeatRule]?.key, "calendar_error_repeat_count")
    XCTAssertEqual(errors.maybeFirst, .title)
  }

  /// §10.2: moving the start moves the end, keeping the length; a new entry starts at the next half hour.
  func testTheStartMovesTheEnd() {
    let now = WireDates.time("2026-12-03T10:07", zone: .current)!
    let form = EditorForm.new(isTask: false, at: nil, isAllDay: false, calendarId: "1", settings: nil, now: now)
    XCTAssertEqual(WireDates.timeText(form.start, zone: .current), "2026-12-03T10:30")
    XCTAssertEqual(form.lengthMinutes, 30)
    XCTAssertEqual(form.reminderMinutes, [10])
    let moved = form.starting(at: form.start.addingTimeInterval(3600))
    XCTAssertEqual(moved.lengthMinutes, 30)
  }

  /// A timed draft carries the wall-clock times in the entry's zone; a flight's zone keeps them.
  func testATimedDraftIsWallClockInItsZone() throws {
    var form = EditorForm.new(
      isTask: false, at: WireDates.time("2026-12-03T09:00", zone: berlin), isAllDay: false, calendarId: "1",
      settings: nil)
    form.zone = "Europe/Berlin"
    form.title = "  Planning  "
    let draft = try form.draft(settings: nil).get()
    XCTAssertEqual(draft.title, "Planning")
    XCTAssertEqual(draft.maybeTiming, .timed(start: "2026-12-03T09:00", end: "2026-12-03T09:30", zone: "Europe/Berlin"))
    let moved = try form.inZone("America/New_York").draft(settings: nil).get()
    XCTAssertEqual(moved.maybeTiming?.maybeStart, "2026-12-03T09:00")
    XCTAssertEqual(moved.maybeTiming?.maybeZone, "America/New_York")
  }

  // MARK: Wire

  /// The core's occurrence JSON reads, with the fields it leaves out.
  func testAnOccurrenceDecodes() throws {
    let json = """
      [{"entry":{"calendar_id":"7","event_id":"e1","recurrence_key":"20261203"},"kind":"task","title":"Report",
      "starts_at_ms":0,"ends_at_ms":0,"is_all_day":false,"is_recurring":true,"is_changed_occurrence":false,
      "is_cancelled":false,"is_done":false,"show_as":"busy","has_meeting":false,
      "write_state":{"state":"failed","reason":"too_large"},"author":"verified"}]
      """
    let occurrences = try XCTUnwrap(CalendarJSON.decode([Occurrence].self, from: json))
    XCTAssertEqual(occurrences.first?.entry.maybeRecurrenceKey, "20261203")
    XCTAssertEqual(occurrences.first?.isTask, true)
    XCTAssertEqual(occurrences.first?.hasDueDate, false)
    XCTAssertEqual(occurrences.first?.writeState.reason, "too_large")
    XCTAssertNil(occurrences.first?.maybeColor)
  }

  /// Commands go out in the core's shape (tag `command`, snake_case).
  func testCommandsHaveTheCoresShape() throws {
    let entry = EntryRef(calendarId: "7", eventId: "e1", maybeRecurrenceKey: nil)
    var draft = EntryDraft()
    draft.title = "Dentist"
    draft.maybeTiming = .allDay(first: "2026-12-03", last: "2026-12-03")
    draft.reminderMinutes = [420]
    draft.maybeMeeting = "42"
    let save = try XCTUnwrap(CalendarCommand.save(entry, scope: .series, draft: draft).json.maybeObject)
    XCTAssertEqual(save["command"], .string("save_entry"))
    XCTAssertEqual(save["scope"], .string("series"))
    XCTAssertEqual(save["entry"], .object(["calendar_id": .string("7"), "event_id": .string("e1")]))
    let sentDraft = try XCTUnwrap(save["draft"]?.maybeObject)
    XCTAssertEqual(sentDraft["reminder_minutes"], .array([.int(420)]))
    XCTAssertEqual(sentDraft["timing"]?.maybeObject?["first_day"], .string("2026-12-03"))
    XCTAssertNil(sentDraft["location"])
    XCTAssertEqual(sentDraft["meeting"], .string("42"))
    let following = try XCTUnwrap(CalendarCommand.delete(entry, scope: .thisAndFollowing).json.maybeObject)
    XCTAssertEqual(following["scope"], .string("this_and_following"))
    let answer = try XCTUnwrap(CalendarCommand.answerMeeting(meetingId: "42", answer: "accepted").json.maybeObject)
    XCTAssertEqual(answer["command"], .string("answer_meeting"))
    XCTAssertEqual(answer["answer"], .string("accepted"))
    let snooze = CalendarCommand.handleReminder(entry, occurrenceStartsAtMs: 5, action: .snooze(untilMs: 9)).json.text
    XCTAssertTrue(snooze.contains(#""action":{"action":"snooze","until_ms":9}"#))
  }

  /// Settings are edited in place: the fields of a newer core stay.
  func testSettingsKeepUnknownFields() throws {
    let settings = CalendarSettings(try XCTUnwrap(JSONValue.parse(#"{"future":1,"work_days":["mon","tue"]}"#)))
    XCTAssertEqual(settings.workDays, ["mon", "tue"])
    XCTAssertEqual(settings.maybeDefaultReminderMinutes, 10)
    let changed = settings.withWorkDays(["fri", "mon"]).withNotifiesChanges("9", true)
    XCTAssertEqual(changed.fields["future"], .int(1))
    XCTAssertEqual(changed.workDays, ["mon", "fri"])
    XCTAssertTrue(changed.notifiesChanges("9"))
    XCTAssertNil(settings.with("default_reminder_minutes", .null).maybeDefaultReminderMinutes)
  }

  // MARK: Helpers

  private func task(_ title: String, due maybeDue: String?, isDone: Bool = false) -> Occurrence {
    let startsAt = maybeDue.map { Int64(day($0).addingTimeInterval(17 * 3600).timeIntervalSince1970 * 1000) } ?? 0
    return Occurrence(
      entry: EntryRef(calendarId: "1", eventId: title, maybeRecurrenceKey: nil), kind: "task", title: title,
      startsAtMs: startsAt, endsAtMs: startsAt, isAllDay: false, isRecurring: false, isChangedOccurrence: false,
      isCancelled: false, isDone: isDone, showAs: "busy", hasMeeting: false, writeState: WriteState(state: "synced"),
      author: "verified")
  }

  private func occurrence(state: String, reason: String? = nil, author: String) -> Occurrence {
    Occurrence(
      entry: EntryRef(calendarId: "1", eventId: "e", maybeRecurrenceKey: nil), kind: "event", title: "A",
      startsAtMs: 0, endsAtMs: 0, isAllDay: false, isRecurring: false, isChangedOccurrence: false, isCancelled: false,
      isDone: false, showAs: "busy", hasMeeting: false, writeState: WriteState(state: state, reason: reason),
      author: author)
  }
}

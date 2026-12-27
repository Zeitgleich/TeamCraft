package de.zeitgleich.teamcraft.ui.calendar

import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.CalendarSharing
import de.zeitgleich.teamcraft.core.DraftProblem
import de.zeitgleich.teamcraft.core.DraftTiming
import de.zeitgleich.teamcraft.core.EntryDraft
import de.zeitgleich.teamcraft.core.EntryRef
import de.zeitgleich.teamcraft.core.Occurrence
import de.zeitgleich.teamcraft.core.TeamShare
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.time.DayOfWeek
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId

class CalendarModelTest {
  private val zone = ZoneId.of("Europe/Berlin")
  private val today = LocalDate.of(2026, 12, 3)

  @Test
  fun somebodyElsesCalendarSaysWhoseItIs() {
    val shared = CalendarInfo("8", name = "Work", maybeSharing = CalendarSharing(CalendarSharing.WITH_ME, maybeOwner = "3"), maybeOwnerName = "Bob Example")
    assertEquals("Work (Bob Example)", calendarLabel(shared, "Calendar"))
    assertEquals("Bob Example", calendarLabel(shared.copy(name = "Bob Example"), "Calendar"))
    assertEquals("Calendar", calendarLabel(CalendarInfo("6"), "Calendar"))
  }

  @Test
  fun onlyTheUsersOwnCalendarHasTheirSharing() {
    val own = CalendarInfo("7", maybeSharing = CalendarSharing(CalendarSharing.MINE))
    val others = CalendarInfo("8", maybeSharing = CalendarSharing(CalendarSharing.WITH_ME, maybeOwner = "3"))
    assertEquals(listOf(false, true), listOf(own.isSharedWithMe, others.isSharedWithMe))
    assertEquals(null, others.maybeOwnSharing)
    // Shared once, with nobody now: nobody else writes to it.
    val offered = own.copy(maybeSharing = CalendarSharing(CalendarSharing.MINE, maybeTeam = TeamShare(CalendarSharing.LEVEL_EDIT)))
    assertEquals(listOf(false, true, true, false), listOf(own, offered, others, CalendarInfo("6")).map { it.hasOthers })
  }

  @Test
  fun aWeekStartsOnTheChosenDay() {
    val days = shownDays(CalendarViewKind.Week, today, DayOfWeek.SUNDAY)
    assertEquals(LocalDate.of(2026, 11, 29), days.first())
    assertEquals(7, days.size)
  }

  @Test
  fun aMonthShowsSixWeeksFromTheWeekOfItsFirstDay() {
    val days = shownDays(CalendarViewKind.Month, today, DayOfWeek.MONDAY)
    assertEquals(LocalDate.of(2026, 11, 30), days.first())
    assertEquals(42, days.size)
  }

  @Test
  fun pagesMoveByTheViewsLength() {
    assertEquals(today.plusDays(3), pageMoved(CalendarViewKind.ThreeDays, today, 1))
    assertEquals(today.minusWeeks(2), pageMoved(CalendarViewKind.Week, today, -2))
    assertEquals(today.plusMonths(1), pageMoved(CalendarViewKind.Month, today, 1))
  }

  @Test
  fun aPhonesViewATabletDoesntOfferFallsBack() {
    assertEquals(listOf(CalendarViewKind.Agenda, CalendarViewKind.Day, CalendarViewKind.ThreeDays, CalendarViewKind.Month, CalendarViewKind.Tasks), CalendarViewKind.offered(isWide = false))
    assertEquals(CalendarViewKind.Week, CalendarViewKind.default(isWide = true))
  }

  @Test
  fun tasksAreGroupedOverdueTodayUpcomingNoDateDone() {
    val groups = taskGroups(
      listOf(task("a", dayMs(today.minusDays(1))), task("b", dayMs(today)), task("c", dayMs(today.plusDays(2))), task("d", 0), task("e", dayMs(today), isDone = true)),
      today,
      zone,
    ).toMap()
    assertEquals(listOf("a"), groups.getValue(R.string.calendar_tasks_overdue).map { it.title })
    assertEquals(listOf("b"), groups.getValue(R.string.calendar_tasks_today).map { it.title })
    assertEquals(listOf("c"), groups.getValue(R.string.calendar_tasks_upcoming).map { it.title })
    assertEquals(listOf("d"), groups.getValue(R.string.calendar_tasks_no_date).map { it.title })
    assertEquals(listOf("e"), groups.getValue(R.string.calendar_tasks_done).map { it.title })
  }

  @Test
  fun aSeriesOccurrencesGetDistinctKeysAndRepeatsAreDropped() {
    val first = task("a", dayMs(today))
    val second = task("a", dayMs(today.plusDays(1)))
    assertNotEquals(occurrenceKey(first), occurrenceKey(second))
    val groups = taskGroups(listOf(first, first, second), today, zone).toMap()
    assertEquals(1, groups.getValue(R.string.calendar_tasks_today).size)
    assertEquals(1, groups.getValue(R.string.calendar_tasks_upcoming).size)
  }

  @Test
  fun movingTheStartKeepsTheLength() {
    val form = EditorForm.new(isTask = false, maybeAt = LocalDateTime.of(2026, 12, 3, 9, 0), isAllDay = false, calendarId = "1", settings = null, zone = zone)
    val moved = form.startingAt(LocalDateTime.of(2026, 12, 4, 14, 0))
    assertEquals(LocalDateTime.of(2026, 12, 4, 14, 30), moved.end)
  }

  @Test
  fun aTimedEventDraftCarriesWallTimesAndZone() {
    val form = EditorForm.new(isTask = false, maybeAt = LocalDateTime.of(2026, 12, 3, 9, 0), isAllDay = false, calendarId = "1", settings = null, zone = zone)
    val (draft, maybeError) = form.copy(title = " Review ").toDraft(null)
    assertNull(maybeError)
    assertEquals("Review", draft?.title)
    assertEquals(DraftTiming(DraftTiming.TIMED, maybeStart = "2026-12-03T09:00", maybeEnd = "2026-12-03T09:30", maybeZone = "Europe/Berlin"), draft?.maybeTiming)
  }

  @Test
  fun aStoredAllDayDraftReadsBack() {
    val draft = EntryDraft(title = "Trip", maybeTiming = DraftTiming(DraftTiming.ALL_DAY, maybeFirstDay = "2026-12-24", maybeLastDay = "2026-12-26"))
    val form = EditorForm.of(draft, "1", null, zone)
    assertEquals(true, form.isAllDay)
    assertEquals(LocalDate.of(2026, 12, 26), form.end.toLocalDate())
    assertEquals(draft.maybeTiming, form.toDraft(null).first?.maybeTiming)
  }

  @Test
  fun problemsGoToTheirFieldsFirstFieldFirst() {
    val errors = editorErrors(listOf(DraftProblem("end_before_start"), DraftProblem("empty_title")), maybeRepeatError = null)
    assertEquals(EditorField.Title, errors.maybeFirst)
    assertEquals(R.string.calendar_error_end_before_start, errors[EditorField.End])
  }

  private fun task(title: String, startsAtMs: Long, isDone: Boolean = false) =
    Occurrence(entry = EntryRef("1", title), kind = Occurrence.KIND_TASK, title = title, startsAtMs = startsAtMs, isDone = isDone)

  private fun dayMs(day: LocalDate): Long = day.atTime(12, 0).atZone(zone).toInstant().toEpochMilli()
}

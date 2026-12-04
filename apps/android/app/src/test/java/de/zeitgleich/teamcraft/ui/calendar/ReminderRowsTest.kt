package de.zeitgleich.teamcraft.ui.calendar

import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.DraftProblem
import de.zeitgleich.teamcraft.core.EntryDraft
import de.zeitgleich.teamcraft.core.ReminderDraft
import de.zeitgleich.teamcraft.core.ReminderIssue
import de.zeitgleich.teamcraft.core.ReminderRules
import de.zeitgleich.teamcraft.core.ReminderWhen
import de.zeitgleich.teamcraft.core.WireJson
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.LocalDateTime
import java.time.ZoneId

class ReminderRowsTest {
  private val zone = ZoneId.of("Europe/Berlin")
  private val rules = ReminderRules(maxPerEntry = 2, allowsEmail = false, maybeEmailUnavailable = "policy_off")

  @Test
  fun rowsHaveTheCoresWireForm() {
    val rows = listOf(ReminderDraft.before(2, ReminderWhen.HOURS, ReminderDraft.CHANNEL_EMAIL), ReminderDraft.dayAt(1, 17 * 60))
    val json = WireJson.encodeToString(ListSerializer(ReminderDraft.serializer()), rows)
    assertEquals(
      """[{"channel":"email","when":{"kind":"before","amount":2,"unit":"hours"}},{"channel":"app","when":{"kind":"day_at","days_before":1,"minute_of_day":1020}}]""",
      json,
    )
    assertEquals(rows, WireJson.decodeFromString(ListSerializer(ReminderDraft.serializer()), json))
  }

  @Test
  fun aNewerVersionsRowIsKeptAndNotEditable() {
    val row = WireJson.decodeFromString(ReminderDraft.serializer(), """{"channel":"sms","when":{"kind":"later"}}""")
    assertFalse(row.isKnown)
    assertEquals("sms", row.channel)
    assertEquals("later", row.timing.kind)
  }

  @Test
  fun draftProblemsOfRowsGoToTheirRows() {
    val problems = WireJson.decodeFromString(
      ListSerializer(DraftProblem.serializer()),
      """[{"problem":"empty_title"},{"problem":"invalid_reminder","index":1,"issue":{"reason":"amount_out_of_range","min":0,"max":28}},{"problem":"too_many_reminders","max":2}]""",
    )
    val errors = ReminderErrors.of(problems)
    assertEquals(ReminderIssue(ReminderIssue.AMOUNT_OUT_OF_RANGE, 0, 28), errors.byIndex[1])
    assertEquals(2, errors.maybeTooMany)
    assertEquals(1, errors.maybeFirstIndex)
    // The editor's fields don't get the rows' problems.
    assertTrue(editorErrors(problems.drop(1), null).isValid)
  }

  @Test
  fun aRowsErrorGoesOnceTheRowChanged() {
    val refused = listOf(ReminderDraft.NEW_TIMED, ReminderDraft.before(50, ReminderWhen.DAYS))
    val errors = ReminderErrors(mapOf(1 to ReminderIssue(ReminderIssue.AMOUNT_OUT_OF_RANGE, 0, 28)), null)
    assertEquals(errors, errors.still(refused, refused))
    assertTrue(errors.still(listOf(refused[0], ReminderDraft.before(5, ReminderWhen.DAYS)), refused).isValid)
  }

  @Test
  fun theSettingsPageChecksRowsAsTheCore() {
    val email = ReminderDraft.before(1, ReminderWhen.HOURS, ReminderDraft.CHANNEL_EMAIL)
    val rows = listOf(
      ReminderDraft.NEW_TIMED,
      ReminderDraft.before(41, ReminderWhen.DAYS),
      email,
      ReminderDraft.NEW_TIMED,
      ReminderDraft.dayAt(0, 24 * 60),
    )
    val errors = checkReminderRows(rows, rules, null)
    assertEquals(
      mapOf(
        1 to ReminderIssue(ReminderIssue.AMOUNT_OUT_OF_RANGE, 0, 28),
        2 to ReminderIssue(ReminderIssue.EMAIL_NOT_ALLOWED),
        3 to ReminderIssue(ReminderIssue.DUPLICATE),
        4 to ReminderIssue(ReminderIssue.INVALID_TIME),
      ),
      errors.byIndex,
    )
    assertEquals(2, errors.maybeTooMany)
    // An e-mail reminder saved before may stay while e-mail is off.
    assertTrue(checkReminderRows(listOf(email), rules, listOf(email)).isValid)
  }

  @Test
  fun switchingToAllDayTurnsRowsIntoDaysAndTimes() {
    val timed = listOf(
      ReminderDraft.before(0, ReminderWhen.MINUTES),
      ReminderDraft.NEW_TIMED,
      ReminderDraft.before(2, ReminderWhen.DAYS, ReminderDraft.CHANNEL_EMAIL),
      ReminderDraft.before(1, ReminderWhen.HOURS),
    )
    val days = convertedReminders(timed, toDayBased = true)
    assertEquals(
      listOf(ReminderDraft.dayAt(0, 9 * 60), ReminderDraft.dayAt(1, 17 * 60), ReminderDraft.dayAt(2, 17 * 60, ReminderDraft.CHANNEL_EMAIL)),
      days,
    )
    assertEquals(
      listOf(ReminderDraft.before(0, ReminderWhen.MINUTES), ReminderDraft.before(1, ReminderWhen.DAYS), ReminderDraft.before(2, ReminderWhen.DAYS, ReminderDraft.CHANNEL_EMAIL)),
      convertedReminders(days, toDayBased = false),
    )
  }

  @Test
  fun theFormConvertsRowsWhenTheAllDaySwitchMoves() {
    val form = EditorForm.new(isTask = false, maybeAt = LocalDateTime.of(2026, 12, 3, 9, 0), isAllDay = false, calendarId = "1", settings = null, zone = zone)
    assertEquals(listOf(ReminderDraft.NEW_TIMED), form.reminders)
    val allDay = form.copy(isAllDay = true).withRemindersOf(form)
    assertEquals(listOf(ReminderDraft.NEW_DAY), allDay.reminders)
    assertEquals(allDay.reminders, allDay.copy(title = "x").withRemindersOf(allDay).reminders)
  }

  @Test
  fun defaultRowsReadTheOlderMinutesAndKeepThemInStep() {
    val older = settings("""{"default_reminder_minutes":120}""")
    assertEquals(listOf(ReminderDraft.before(2, ReminderWhen.HOURS)), older.defaultTimedReminders)
    assertTrue(older.defaultAllDayReminders.isEmpty())
    assertTrue(settings("""{"default_reminder_minutes":null}""").defaultTimedReminders.isEmpty())
    assertEquals(listOf(ReminderDraft.NEW_TIMED), settings("{}").defaultTimedReminders)

    val changed = older.withDefaultTimedReminders(listOf(ReminderDraft.before(1, ReminderWhen.DAYS, ReminderDraft.CHANNEL_EMAIL), ReminderDraft.before(30, ReminderWhen.MINUTES)))
    assertEquals("30", changed.json["default_reminder_minutes"].toString())
    assertEquals(2, changed.defaultTimedReminders.size)
    assertEquals(JsonNull, older.withDefaultTimedReminders(emptyList()).json["default_reminder_minutes"])
    assertTrue(older.withDefaultTimedReminders(emptyList()).defaultTimedReminders.isEmpty())
  }

  @Test
  fun aDraftCarriesItsRows() {
    val draft = EntryDraft(reminders = listOf(ReminderDraft.NEW_TIMED))
    val json = WireJson.parseToJsonElement(WireJson.encodeToString(EntryDraft.serializer(), draft)).jsonObject
    assertEquals("""[{"channel":"app","when":{"kind":"before","amount":10,"unit":"minutes"}}]""", json["reminders"].toString())
    assertNull(json["reminder_minutes"])
  }

  private fun settings(json: String) = CalendarSettings(WireJson.parseToJsonElement(json) as JsonObject)
}

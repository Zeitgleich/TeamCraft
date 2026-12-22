package de.zeitgleich.teamcraft.notifications

import de.zeitgleich.teamcraft.core.ChatAnswer
import de.zeitgleich.teamcraft.core.Reminder
import de.zeitgleich.teamcraft.core.ReminderSubject
import de.zeitgleich.teamcraft.core.WireJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class OwnReminderPlanTest {
  @Test
  fun aDueReminderIsPostedOnceAndTheNextOneGetsTheAlarm() {
    val open = listOf(reminder("a", 900), reminder("b", 1_500), reminder("c", 2_000))
    val first = OwnReminderPlan.of(open, posted = emptyMap(), nowMs = NOW)
    assertEquals(listOf("a"), first.due.map { it.id })
    assertEquals(1_500L, first.maybeNextAtMs)
    val second = OwnReminderPlan.of(open, posted = mapOf("a" to 900L), nowMs = NOW)
    assertTrue(second.due.isEmpty())
    assertEquals(mapOf("a" to 900L), second.kept)
  }

  @Test
  fun oneAnotherDeviceShowedStaysQuiet() {
    val plan = OwnReminderPlan.of(listOf(reminder("a", 900, wasShown = true)), emptyMap(), NOW)
    assertTrue(plan.due.isEmpty())
    assertNull(plan.maybeNextAtMs)
  }

  @Test
  fun aDismissedAndASnoozedOneAreWithdrawn() {
    val plan = OwnReminderPlan.of(listOf(reminder("snoozed", 1_900)), mapOf("snoozed" to 900L, "gone" to 800L), NOW)
    assertEquals(setOf("snoozed", "gone"), plan.withdrawn)
    assertEquals(1_900L, plan.maybeNextAtMs)
  }

  @Test
  fun theAlarmFollowsThisPhonesClock() {
    // The server is 10 s ahead: due at 11 000 there is 1 000 here.
    val behind = reminder("a", 11_000).copy(firesAt = 1_000)
    assertEquals(listOf("a"), OwnReminderPlan.of(listOf(behind), emptyMap(), NOW).due.map { it.id })
  }

  @Test
  fun theCoresAnswerIsRead() {
    val answer = WireJson.decodeFromString<ChatAnswer>(
      """{"answer":"reminders","reminders":{"server_offset_ms":7,"reminders":[
        {"id":"message/1/ab","due_at":5,"fires_at":4,"was_shown":true,"subject":{"kind":"message","conversation":"1",
        "message":"2","maybe_thread":null,"standing":"no_access"}},
        {"id":"note/x","due_at":6,"fires_at":5,"subject":{"kind":"note","text":"Call back"}}]}}""",
    )
    val reminders = checkNotNull(answer.ownReminders)
    assertEquals(7L, reminders.serverOffsetMs)
    assertFalse(reminders.reminders[0].subject.canOpen)
    assertEquals("Call back", reminders.reminders[1].subject.text)
  }

  private fun reminder(id: String, at: Long, wasShown: Boolean = false) =
    Reminder(id, dueAt = at, firesAt = at, wasShown = wasShown, subject = ReminderSubject(kind = ReminderSubject.KIND_NOTE, text = "x"))

  private companion object {
    const val NOW = 1_000L
  }
}

package de.zeitgleich.teamcraft.ui

import de.zeitgleich.teamcraft.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.ZoneOffset

class ReminderTimesTest {
  @Test
  fun shortPresetsCountFromTheServersClock() {
    val presets = ReminderTimes.presets(NOW - 5 * HOUR, serverOffsetMs = 5 * HOUR, ZoneOffset.UTC).toMap()
    assertEquals(NOW + HOUR, presets[R.string.reminder_in_1_hour])
  }

  @Test
  fun aPastOrFarTimeIsRefusedAndAMessageNeedsNoText() {
    assertEquals(R.string.schedule_error_past, ReminderTimes.timeError(NOW, NOW))
    assertEquals(R.string.reminder_error_far, ReminderTimes.timeError(NOW + 367 * 24 * HOUR, NOW))
    assertNull(ReminderTimes.timeError(NOW + HOUR, NOW))
    assertTrue(ReminderTimes.errors(maybeText = null, NOW + HOUR, NOW).isValid)
    val errors = ReminderTimes.errors(maybeText = " ", NOW, NOW)
    assertEquals(R.string.reminder_error_text, errors[ReminderField.TEXT])
    assertEquals(R.string.schedule_error_past, errors[ReminderField.TIME])
    assertEquals(R.string.reminder_error_text_long, ReminderTimes.errors("x".repeat(501), NOW + HOUR, NOW)[ReminderField.TEXT])
  }

  private companion object {
    const val HOUR = 3_600_000L
    const val NOW = 1_800_000_000_000L
  }
}

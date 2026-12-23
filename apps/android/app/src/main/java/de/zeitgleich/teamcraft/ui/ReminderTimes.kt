package de.zeitgleich.teamcraft.ui

import androidx.annotation.StringRes
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ReminderOverview
import de.zeitgleich.teamcraft.ui.forms.FieldErrors
import java.time.ZoneId

/** The fields of a reminder's editor, top to bottom. */
enum class ReminderField { TEXT, TIME }

/**
 * The times "Remind me" offers and what a reminder is refused for, as desktop and web do
 * (teamcraft-client-api `reminders`). No Compose: unit tests cover them.
 */
object ReminderTimes {
  private const val MINUTE_MS = 60_000L
  private const val MAX_AHEAD_MS = 366 * 24 * 60 * MINUTE_MS
  private const val MAX_TEXT_CHARS = 500
  private const val MAX_OPEN = 100

  /**
   * In server time. The short ones count from the server's clock, so a wrong clock here doesn't
   * shift them; the mornings are what this phone's calendar and time zone call that morning.
   */
  fun presets(nowMs: Long, serverOffsetMs: Long, zone: ZoneId): List<Pair<Int, Long>> {
    val serverNowMs = nowMs + serverOffsetMs
    return listOf(
      R.string.reminder_in_20_minutes to serverNowMs + 20 * MINUTE_MS,
      R.string.reminder_in_1_hour to serverNowMs + 60 * MINUTE_MS,
      R.string.reminder_in_3_hours to serverNowMs + 180 * MINUTE_MS,
      R.string.schedule_tomorrow to ScheduleTimes.tomorrowMorning(nowMs, zone),
      R.string.schedule_monday to ScheduleTimes.mondayMorning(nowMs, zone),
    )
  }

  @StringRes
  fun timeError(dueAtMs: Long, serverNowMs: Long): Int? = when {
    dueAtMs <= serverNowMs -> R.string.schedule_error_past
    dueAtMs > serverNowMs + MAX_AHEAD_MS -> R.string.reminder_error_far
    else -> null
  }

  /** What is wrong with a reminder's new text ([maybeText] `null` for a message's) and time. */
  fun errors(maybeText: String?, dueAtMs: Long, serverNowMs: Long): FieldErrors<ReminderField> = FieldErrors.of(
    ReminderField.TEXT to when {
      maybeText == null -> null
      maybeText.isBlank() -> R.string.reminder_error_text
      maybeText.codePointCount(0, maybeText.length) > MAX_TEXT_CHARS -> R.string.reminder_error_text_long
      else -> null
    },
    ReminderField.TIME to timeError(dueAtMs, serverNowMs),
  )

  /** Whether another reminder fits. */
  fun isFull(overview: ReminderOverview): Boolean = overview.reminders.size >= MAX_OPEN
}

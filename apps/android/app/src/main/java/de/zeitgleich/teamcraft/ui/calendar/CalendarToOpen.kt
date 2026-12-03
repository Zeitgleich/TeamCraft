package de.zeitgleich.teamcraft.ui.calendar

import android.content.Context
import android.content.Intent
import de.zeitgleich.teamcraft.notifications.CalendarReminders
import de.zeitgleich.teamcraft.notifications.LaunchToken
import de.zeitgleich.teamcraft.ui.MainActivity
import kotlinx.coroutines.flow.MutableStateFlow

/** What a reminder notification asked the app to show (§8.1): the entry, a meeting's call or its chat. */
sealed interface CalendarIntent {
  data class Open(val request: CalendarOpenRequest) : CalendarIntent

  data class Join(val meetingId: String) : CalendarIntent

  data class OpenChat(val meetingId: String) : CalendarIntent

  /** A person's profile opened their calendar next to the user's (§6.3): show the calendar tab. */
  data object Show : CalendarIntent
}

/** The reminder tap waiting for the main screen, taken once. */
object CalendarToOpen {
  val pending = MutableStateFlow<CalendarIntent?>(null)

  /** The request of a reminder's intent; only one the app's own notification made (its launch token). */
  fun of(context: Context, intent: Intent): CalendarIntent? {
    if (!LaunchToken.isValid(context, intent.getStringExtra(MainActivity.EXTRA_LAUNCH_TOKEN))) return null
    val maybeMeeting = intent.getStringExtra(CalendarReminders.EXTRA_MEETING_ID)
    return when (intent.action) {
      CalendarReminders.ACTION_JOIN -> maybeMeeting?.let(CalendarIntent::Join)
      CalendarReminders.ACTION_OPEN_CHAT -> maybeMeeting?.let(CalendarIntent::OpenChat)
      CalendarReminders.ACTION_OPEN -> CalendarReminders.entryOf(intent)?.let { entry ->
        CalendarIntent.Open(CalendarOpenRequest(entry, intent.getLongExtra(CalendarReminders.EXTRA_STARTS_AT_MS, 0L)))
      }
      else -> null
    }
  }
}

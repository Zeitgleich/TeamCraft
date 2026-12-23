package de.zeitgleich.teamcraft.ui

import android.content.Context
import android.content.Intent
import de.zeitgleich.teamcraft.notifications.LaunchToken
import de.zeitgleich.teamcraft.notifications.OwnReminders
import kotlinx.coroutines.flow.MutableStateFlow

/** The reminder whose notification was tapped (docs/reminders.md), waiting for the main screen. */
object RemindersToOpen {
  val pending = MutableStateFlow<String?>(null)

  /** The reminder of an intent; only of one the app's own notification made (its launch token). */
  fun of(context: Context, intent: Intent): String? {
    if (intent.action != OwnReminders.ACTION_OPEN) return null
    if (!LaunchToken.isValid(context, intent.getStringExtra(MainActivity.EXTRA_LAUNCH_TOKEN))) return null
    return intent.getStringExtra(OwnReminders.EXTRA_ID)
  }
}

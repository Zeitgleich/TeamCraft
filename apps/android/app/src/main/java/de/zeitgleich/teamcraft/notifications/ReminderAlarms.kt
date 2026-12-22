package de.zeitgleich.teamcraft.notifications

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.Context
import android.os.Build

/** The one alarm a planner of reminders (the calendar's, the user's own) keeps: for its next one. */
object ReminderAlarms {
  /** Sets [pending] for [maybeAtMs] (this phone's clock) in place of the one before; `null` cancels it. */
  fun set(context: Context, pending: PendingIntent, maybeAtMs: Long?) {
    val alarms = context.getSystemService(AlarmManager::class.java) ?: return
    if (maybeAtMs == null) {
      alarms.cancel(pending)
      return
    }
    val canBeExact = Build.VERSION.SDK_INT < Build.VERSION_CODES.S || alarms.canScheduleExactAlarms()
    try {
      if (canBeExact) {
        alarms.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, maybeAtMs, pending)
      } else {
        // Inexact, also in Doze: within the system's window after the time (docs/calendar.md §8).
        alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, maybeAtMs, pending)
      }
    } catch (denied: SecurityException) {
      // Exact alarms were revoked between the check and the call.
      alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, maybeAtMs, pending)
    }
  }
}

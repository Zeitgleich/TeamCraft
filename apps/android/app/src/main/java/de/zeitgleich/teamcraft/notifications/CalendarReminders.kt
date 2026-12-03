package de.zeitgleich.teamcraft.notifications

import android.Manifest
import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.text.format.DateUtils
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.TeamCraftApplication
import de.zeitgleich.teamcraft.core.CalendarClient
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.ChatClient
import de.zeitgleich.teamcraft.core.CoreRepository
import de.zeitgleich.teamcraft.core.EntryRef
import de.zeitgleich.teamcraft.push.WakeUpWork
import de.zeitgleich.teamcraft.security.AppLockPrefs
import de.zeitgleich.teamcraft.ui.MainActivity
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.teamcraft_ffi.CalendarReminder
import uniffi.teamcraft_ffi.TeamCraftException
import java.time.Instant
import java.time.ZoneId

/**
 * Calendar reminders on Android (docs/calendar.md §8, §8.1): the core plans them from the decrypted
 * entries, this schedules the next one with `AlarmManager` (inexact by default, exact where the user
 * granted it), posts what is due on the "Calendar reminders" channel and withdraws what another
 * device dismissed, snoozed or completed. No title ever goes into an alarm: at its time the alarm
 * asks the core again.
 *
 * Runs when the reminder mark moves (a sync, an edit, an action on another device), at the alarm,
 * after boot, an app update and a time or zone change. One run at a time; a run asked for during
 * one runs once afterwards.
 */
class CalendarReminders(
  private val context: Context,
  private val core: CoreRepository,
  private val contentPrefs: NotificationContentPrefs,
  private val scope: CoroutineScope,
) {
  private val calendar = CalendarClient { core.core() }
  private val manager = NotificationManagerCompat.from(context)
  private val prefs: SharedPreferences by lazy { context.getSharedPreferences(PREFS, Context.MODE_PRIVATE) }
  private val runs = Channel<Unit>(Channel.CONFLATED)
  @Volatile private var lastMark: ULong? = null
  @Volatile private var lastCalendarMark: ULong? = null

  @OptIn(FlowPreview::class)
  fun start() {
    scope.launch { runs.receiveAsFlow().collect { run() } }
    scope.launch {
      core.storeChanges.any.debounce(DEBOUNCE_MS).collect {
        val marks = try {
          calendar.marks()
        } catch (error: TeamCraftException) {
          return@collect
        } catch (error: IllegalStateException) {
          if (error is CancellationException) throw error
          return@collect
        }
        if (marks.reminders != lastMark) {
          lastMark = marks.reminders
          request()
        }
        if (marks.calendars != lastCalendarMark) {
          lastCalendarMark = marks.calendars
          postChangeNotices()
        }
      }
    }
  }

  /** Plans again: the alarm fired, the phone booted, the clock or zone changed. */
  fun request() {
    runs.trySend(Unit)
  }

  /**
   * Asks the core for the reminders from the earliest one still showing: posts what is due and not
   * shown yet, withdraws shown ones the core no longer lists (handled on another device), and sets
   * the alarm for the next one.
   */
  suspend fun run() {
    val nowMs = System.currentTimeMillis()
    val posted = postedReminders()
    val lastCheckMs = prefs.getLong(KEY_LAST_CHECK, nowMs)
    val since = (posted.values.minOrNull() ?: lastCheckMs).coerceAtMost(lastCheckMs)
    val reminders = try {
      calendar.nextReminders(nowMs, since, ZoneId.systemDefault().id, MAX_REMINDERS)
    } catch (error: TeamCraftException) {
      Log.i(TAG, "calendar reminders not read: ${error.javaClass.simpleName}")
      return
    } catch (error: IllegalStateException) {
      if (error is CancellationException) throw error
      // Signed out: nothing to remind of; what shows goes.
      posted.keys.forEach { manager.cancel(tag(it), REMINDER_ID) }
      savePosted(emptyMap())
      return
    }
    val listed = reminders.associateBy { it.id }
    // Handled elsewhere (dismissed, snoozed, completed): the core no longer lists it.
    val shown = posted.filterKeys { id ->
      val isListed = id in listed
      if (!isListed) manager.cancel(tag(id), REMINDER_ID)
      isListed
    }.toMutableMap()
    reminders.filter { it.fireAtMs <= nowMs && it.id !in shown }.forEach { reminder ->
      if (post(reminder, nowMs)) shown[reminder.id] = reminder.fireAtMs
    }
    // Shown for more than a day: kept on screen, no longer watched.
    savePosted(shown.filterValues { nowMs - it < DAY_MS })
    prefs.edit().putLong(KEY_LAST_CHECK, nowMs).apply()
    summarize(reminders.filter { it.id in shown })
    scheduleNext(reminders.filter { it.fireAtMs > nowMs }.minOfOrNull { it.fireAtMs })
  }

  /**
   * Others' changes to team calendars the user follows (§8, "Tell me about new and changed
   * events"): one notification per entry on the calendar channel, a tap opens the entry. Each is
   * dismissed in the core once posted, so it shows once.
   */
  private suspend fun postChangeNotices() {
    val notices = try {
      calendar.changeNotices()
    } catch (error: TeamCraftException) {
      return
    } catch (error: IllegalStateException) {
      if (error is CancellationException) throw error
      return
    }
    if (notices.isEmpty()) return
    val names = try {
      ChatClient { core.core() }.snapshot().users.associate { it.id to it.displayName }
    } catch (error: TeamCraftException) {
      emptyMap()
    } catch (error: IllegalStateException) {
      if (error is CancellationException) throw error
      emptyMap()
    }
    val privacy = MessagePrivacy.of(contentPrefs.content.value, AppLockPrefs.prefs(context).isEnabled, isVerified = true)
    notices.forEach { notice ->
      if (canPost()) {
        val who = names[notice.changedBy] ?: context.getString(R.string.calendar_notice_someone)
        val title = notice.title.ifBlank { context.getString(R.string.calendar_untitled) }
        val text = context.getString(
          when (notice.change) {
            "created" -> R.string.calendar_notice_created
            "deleted" -> R.string.calendar_notice_deleted
            else -> R.string.calendar_notice_changed
          },
          who,
          title,
        )
        val hidden = context.getString(R.string.calendar_notice_hidden)
        val open = Intent(context, MainActivity::class.java)
          .setAction(ACTION_OPEN)
          .setData(Uri.fromParts("teamcraft-calendar-notice", notice.id.toString(), null))
          .putExtra(MainActivity.EXTRA_LAUNCH_TOKEN, LaunchToken.of(context))
          .putExtra(EXTRA_CALENDAR_ID, notice.entry.calendarId)
          .putExtra(EXTRA_EVENT_ID, notice.entry.eventId)
          .putExtra(EXTRA_STARTS_AT_MS, 0L)
          .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
          .apply { notice.entry.maybeRecurrenceKey?.let { putExtra(EXTRA_RECURRENCE_KEY, it) } }
        val builder = NotificationCompat.Builder(context, NotificationChannels.CALENDAR_REMINDERS)
          .setSmallIcon(R.drawable.ic_notification)
          .setCategory(NotificationCompat.CATEGORY_EVENT)
          .setContentTitle(if (privacy.showsNames) notice.calendarName.ifBlank { context.getString(R.string.calendar_default_name) } else hidden)
          .setContentText(if (privacy.showsContent) text else hidden)
          .setSilent(true)
          .setAutoCancel(true)
          .setWhen(notice.atMs)
          .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
          .setPublicVersion(NotificationCompat.Builder(context, NotificationChannels.CALENDAR_REMINDERS).setSmallIcon(R.drawable.ic_notification).setContentTitle(hidden).build())
          // An entry that is gone opens the calendar only.
          .apply { if (notice.change != "deleted") setContentIntent(PendingIntent.getActivity(context, ("notice" + notice.id).hashCode(), open, FLAGS)) }
        try {
          manager.notify("calendar-notice:${notice.entry.calendarId}/${notice.entry.eventId}", NOTICE_ID, builder.build())
        } catch (denied: SecurityException) {
          Log.w(TAG, "calendar notice not posted: permission missing")
        }
      }
      try {
        calendar.command(CalendarCommands.dismissChangeNotice(notice.id))
      } catch (error: TeamCraftException) {
        Log.i(TAG, "calendar notice not dismissed: ${error.javaClass.simpleName}")
      }
    }
  }

  /** What the user did on a notification: recorded in the account data, so every device withdraws it (§8.1). */
  suspend fun handle(id: String, entry: EntryRef, occurrenceStartsAtMs: Long, action: String, maybeSnoozeUntilMs: Long? = null) {
    manager.cancel(tag(id), REMINDER_ID)
    savePosted(postedReminders() - id)
    try {
      calendar.command(CalendarCommands.handleReminder(entry, occurrenceStartsAtMs, action, maybeSnoozeUntilMs))
    } catch (error: TeamCraftException) {
      Log.w(TAG, "reminder action not queued: ${error.javaClass.simpleName}")
    } catch (error: IllegalStateException) {
      if (error is CancellationException) throw error
    }
    run()
  }

  private fun scheduleNext(maybeAtMs: Long?) {
    val alarms = context.getSystemService(AlarmManager::class.java) ?: return
    val pending = alarmIntent()
    if (maybeAtMs == null) {
      alarms.cancel(pending)
      return
    }
    val canBeExact = Build.VERSION.SDK_INT < Build.VERSION_CODES.S || alarms.canScheduleExactAlarms()
    try {
      if (canBeExact) {
        alarms.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, maybeAtMs, pending)
      } else {
        // Inexact, also in Doze: within the system's window after the time (§8).
        alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, maybeAtMs, pending)
      }
    } catch (denied: SecurityException) {
      // Exact alarms were revoked between the check and the call.
      alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, maybeAtMs, pending)
    }
  }

  /** Posts one reminder; `false` when notifications can't be posted. */
  private fun post(reminder: CalendarReminder, nowMs: Long): Boolean {
    if (!canPost()) return false
    val privacy = MessagePrivacy.of(contentPrefs.content.value, AppLockPrefs.prefs(context).isEnabled, isVerified = true)
    val texts = ReminderTexts(context, reminder, nowMs)
    val publicTitle = context.getString(R.string.calendar_reminder_hidden_title)
    val title = if (privacy.showsNames) reminder.title.ifBlank { context.getString(R.string.calendar_untitled) } else publicTitle
    // Location, calendar and organizer only with the full preview (§8.1, "Text privacy").
    val text = if (privacy.showsContent) texts.full else texts.time
    val builder = NotificationCompat.Builder(context, NotificationChannels.CALENDAR_REMINDERS)
      .setSmallIcon(R.drawable.ic_notification)
      .setCategory(if (reminder.maybeMeetingId != null) NotificationCompat.CATEGORY_EVENT else NotificationCompat.CATEGORY_REMINDER)
      .setContentTitle(title)
      .setContentText(text)
      .setStyle(NotificationCompat.BigTextStyle().bigText(text))
      .setWhen(reminder.occurrenceStartsAtMs.takeIf { it > 0 } ?: reminder.fireAtMs)
      .setShowWhen(true)
      .setOnlyAlertOnce(true)
      .setSilent(reminder.isMissed)
      .setAutoCancel(true)
      .setGroup(groupOf(reminder))
      .setContentIntent(activityIntent(reminder, ACTION_OPEN))
      .setDeleteIntent(broadcast(reminder, ACTION_DISMISS))
      .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
      .setPublicVersion(
        NotificationCompat.Builder(context, NotificationChannels.CALENDAR_REMINDERS)
          .setSmallIcon(R.drawable.ic_notification)
          .setContentTitle(publicTitle)
          .setContentText(texts.time)
          .build(),
      )
    actionsOf(reminder, privacy.offersActions).forEach(builder::addAction)
    return try {
      manager.notify(tag(reminder.id), REMINDER_ID, builder.build())
      true
    } catch (denied: SecurityException) {
      Log.w(TAG, "calendar reminder not posted: permission missing")
      false
    }
  }

  /** §8.1: Join and Open chat for a meeting, Done for a task, Open and Dismiss for an event; Snooze for all. */
  private fun actionsOf(reminder: CalendarReminder, offersActions: Boolean): List<NotificationCompat.Action> {
    val actions = mutableListOf<NotificationCompat.Action>()
    when {
      reminder.maybeMeetingId != null -> {
        actions += action(R.string.calendar_reminder_join, activityIntent(reminder, ACTION_JOIN))
        if (offersActions) actions += action(R.string.calendar_reminder_open_chat, activityIntent(reminder, ACTION_OPEN_CHAT))
      }
      reminder.isTask -> if (offersActions) actions += action(R.string.calendar_reminder_done, broadcast(reminder, ACTION_DONE), needsUnlock = true)
      else -> actions += action(R.string.calendar_reminder_dismiss, broadcast(reminder, ACTION_DISMISS))
    }
    val snoozeUntil = if (reminder.maybeMeetingId != null && reminder.occurrenceStartsAtMs > System.currentTimeMillis()) SNOOZE_AT_START else SNOOZE_15
    actions += action(
      if (snoozeUntil == SNOOZE_AT_START) R.string.calendar_reminder_snooze_start else R.string.calendar_reminder_snooze_15,
      PendingIntent.getBroadcast(context, requestOf(reminder, ACTION_SNOOZE), snoozeIntent(reminder, snoozeUntil), FLAGS),
    )
    return actions.take(3)
  }

  private fun action(text: Int, intent: PendingIntent, needsUnlock: Boolean = false): NotificationCompat.Action =
    NotificationCompat.Action.Builder(R.drawable.ic_notification, context.getString(text), intent)
      .setAuthenticationRequired(needsUnlock)
      .build()

  /** One summary per day's reminders, so a day with several shows them together (§8.1). */
  private fun summarize(shown: List<CalendarReminder>) {
    if (!canPost()) return
    shown.groupBy(::groupOf).forEach { (group, inGroup) ->
      if (inGroup.size < 2) return@forEach
      val summary = NotificationCompat.Builder(context, NotificationChannels.CALENDAR_REMINDERS)
        .setSmallIcon(R.drawable.ic_notification)
        .setContentTitle(context.resources.getQuantityString(R.plurals.calendar_reminder_summary, inGroup.size, inGroup.size))
        .setGroup(group)
        .setGroupSummary(true)
        .setSilent(true)
        .setAutoCancel(true)
        .build()
      try {
        manager.notify(group, SUMMARY_ID, summary)
      } catch (denied: SecurityException) {
        Log.w(TAG, "calendar summary not posted: permission missing")
      }
    }
  }

  private fun groupOf(reminder: CalendarReminder): String =
    GROUP_PREFIX + Instant.ofEpochMilli(reminder.occurrenceStartsAtMs.takeIf { it > 0 } ?: reminder.fireAtMs).atZone(ZoneId.systemDefault()).toLocalDate()

  private fun activityIntent(reminder: CalendarReminder, action: String): PendingIntent {
    val intent = Intent(context, MainActivity::class.java)
      .setAction(action)
      .setData(dataOf(reminder, action))
      .putExtra(MainActivity.EXTRA_LAUNCH_TOKEN, LaunchToken.of(context))
      .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
      .putReminder(reminder)
    return PendingIntent.getActivity(context, requestOf(reminder, action), intent, FLAGS)
  }

  private fun broadcast(reminder: CalendarReminder, action: String): PendingIntent =
    PendingIntent.getBroadcast(
      context,
      requestOf(reminder, action),
      Intent(context, CalendarReminderReceiver::class.java).setAction(action).setData(dataOf(reminder, action)).putReminder(reminder),
      FLAGS,
    )

  private fun snoozeIntent(reminder: CalendarReminder, choice: Long): Intent =
    Intent(context, CalendarReminderReceiver::class.java)
      .setAction(ACTION_SNOOZE)
      .setData(dataOf(reminder, ACTION_SNOOZE))
      .putReminder(reminder)
      .putExtra(EXTRA_SNOOZE, choice)

  private fun alarmIntent(): PendingIntent =
    PendingIntent.getBroadcast(context, 0, Intent(context, CalendarReminderReceiver::class.java).setAction(ACTION_ALARM), FLAGS)

  private fun postedReminders(): Map<String, Long> =
    prefs.getStringSet(KEY_POSTED, emptySet()).orEmpty().mapNotNull { line ->
      val at = line.lastIndexOf('|')
      if (at <= 0) null else line.substring(0, at) to (line.substring(at + 1).toLongOrNull() ?: return@mapNotNull null)
    }.toMap()

  private fun savePosted(posted: Map<String, Long>) {
    prefs.edit().putStringSet(KEY_POSTED, posted.map { (id, at) -> "$id|$at" }.toSet()).apply()
  }

  private fun canPost(): Boolean =
    Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
      ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED

  companion object {
    const val ACTION_ALARM = "de.zeitgleich.teamcraft.CALENDAR_ALARM"
    const val ACTION_OPEN = "de.zeitgleich.teamcraft.CALENDAR_OPEN"
    const val ACTION_JOIN = "de.zeitgleich.teamcraft.CALENDAR_JOIN"
    const val ACTION_OPEN_CHAT = "de.zeitgleich.teamcraft.CALENDAR_OPEN_CHAT"
    const val ACTION_DONE = "de.zeitgleich.teamcraft.CALENDAR_DONE"
    const val ACTION_SNOOZE = "de.zeitgleich.teamcraft.CALENDAR_SNOOZE"
    const val ACTION_DISMISS = "de.zeitgleich.teamcraft.CALENDAR_DISMISS"
    const val EXTRA_REMINDER_ID = "calendar_reminder_id"
    const val EXTRA_CALENDAR_ID = "calendar_id"
    const val EXTRA_EVENT_ID = "calendar_event_id"
    const val EXTRA_RECURRENCE_KEY = "calendar_recurrence_key"
    const val EXTRA_STARTS_AT_MS = "calendar_starts_at_ms"
    const val EXTRA_MEETING_ID = "calendar_meeting_id"
    private const val EXTRA_SNOOZE = "calendar_snooze"

    /** Snooze choices (§8.1): 15 minutes, or until a meeting's start. */
    const val SNOOZE_15 = 15L
    const val SNOOZE_AT_START = -1L

    /** The iOS app keeps 50 of its 64; Android needs only the next, the rest come with each run. */
    private const val MAX_REMINDERS = 50
    private const val REMINDER_ID = 8
    private const val SUMMARY_ID = 9
    private const val NOTICE_ID = 10
    private const val DEBOUNCE_MS = 500L
    private const val DAY_MS = 24 * 60 * 60 * 1000L
    private const val PREFS = "calendar_reminders"
    private const val KEY_POSTED = "posted"
    private const val KEY_LAST_CHECK = "last_check_ms"
    private const val GROUP_PREFIX = "calendar-reminders-"
    private const val TAG = "TeamCraftNotify"
    private const val FLAGS = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE

    private fun tag(id: String): String = "calendar:$id"

    private fun dataOf(reminder: CalendarReminder, action: String): Uri = Uri.fromParts("teamcraft-calendar", "${reminder.id}/$action", null)

    private fun requestOf(reminder: CalendarReminder, action: String): Int = (reminder.id + action).hashCode()

    private fun Intent.putReminder(reminder: CalendarReminder): Intent = this
      .putExtra(EXTRA_REMINDER_ID, reminder.id)
      .putExtra(EXTRA_CALENDAR_ID, reminder.calendarId)
      .putExtra(EXTRA_EVENT_ID, reminder.eventId)
      .putExtra(EXTRA_STARTS_AT_MS, reminder.occurrenceStartsAtMs)
      .apply {
        reminder.maybeRecurrenceKey?.let { putExtra(EXTRA_RECURRENCE_KEY, it) }
        reminder.maybeMeetingId?.let { putExtra(EXTRA_MEETING_ID, it) }
      }

    /** The entry an intent of a reminder names. */
    fun entryOf(intent: Intent): EntryRef? {
      val calendarId = intent.getStringExtra(EXTRA_CALENDAR_ID) ?: return null
      val eventId = intent.getStringExtra(EXTRA_EVENT_ID) ?: return null
      return EntryRef(calendarId, eventId, intent.getStringExtra(EXTRA_RECURRENCE_KEY))
    }

    /** What Snooze means in milliseconds from now, or until the start. */
    fun snoozeUntil(intent: Intent, nowMs: Long): Long {
      val choice = intent.getLongExtra(EXTRA_SNOOZE, SNOOZE_15)
      val startsAt = intent.getLongExtra(EXTRA_STARTS_AT_MS, 0L)
      return if (choice == SNOOZE_AT_START && startsAt > nowMs) startsAt else nowMs + choice * 60_000L
    }
  }
}

/** A reminder's text lines (§8.1): "in 10 min · 10:00–11:00", "All day", "Due today 17:00", "Overdue since …". */
private class ReminderTexts(context: Context, reminder: CalendarReminder, nowMs: Long) {
  val time: String
  val full: String

  init {
    val start = reminder.occurrenceStartsAtMs
    time = when {
      reminder.isTask && start in 1 until nowMs -> context.getString(R.string.calendar_reminder_overdue, DateUtils.formatDateTime(context, start, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME))
      reminder.isTask && start > 0 -> context.getString(R.string.calendar_reminder_due, DateUtils.formatDateTime(context, start, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME))
      reminder.isAllDay -> context.getString(R.string.calendar_all_day)
      start > nowMs -> context.getString(
        R.string.calendar_reminder_soon,
        DateUtils.getRelativeTimeSpanString(start, nowMs, DateUtils.MINUTE_IN_MILLIS).toString(),
        DateUtils.formatDateRange(context, start, reminder.occurrenceEndsAtMs, DateUtils.FORMAT_SHOW_TIME),
      )
      else -> DateUtils.formatDateRange(context, start, reminder.occurrenceEndsAtMs, DateUtils.FORMAT_SHOW_TIME)
    }
    val calendarName = reminder.calendarName.ifBlank { context.getString(R.string.calendar_default_name) }
    full = listOfNotNull(
      time,
      calendarName,
      reminder.maybeOrganizer?.takeIf { it.isNotBlank() }?.let { context.getString(R.string.calendar_reminder_organizer, it) },
      reminder.maybeLocation?.takeIf { it.isNotBlank() },
    ).joinToString("\n")
  }
}

/**
 * The alarm, boot, app update, time and zone changes, and the reminder notifications' actions that
 * need no screen (Done, Snooze, Dismiss, swiped away). Runs on the process's scope within the
 * broadcast's budget ([WakeUpWork.RECEIVER_BUDGET_MS]) and goes on after it while the process lives.
 */
class CalendarReminderReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val graph = TeamCraftApplication.graph(context)
    val pending = goAsync()
    val work = graph.scope.launch { act(context, intent) }
    graph.scope.launch {
      try {
        withTimeoutOrNull(WakeUpWork.RECEIVER_BUDGET_MS) { work.join() }
      } finally {
        pending.finish()
      }
    }
  }

  private suspend fun act(context: Context, intent: Intent) {
    val reminders = TeamCraftApplication.graph(context).calendarReminders
    try {
      when (intent.action) {
        CalendarReminders.ACTION_ALARM, Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED,
        Intent.ACTION_TIME_CHANGED, Intent.ACTION_TIMEZONE_CHANGED, AlarmManager.ACTION_SCHEDULE_EXACT_ALARM_PERMISSION_STATE_CHANGED,
        -> reminders.run()
        CalendarReminders.ACTION_DONE, CalendarReminders.ACTION_SNOOZE, CalendarReminders.ACTION_DISMISS -> {
          val id = intent.getStringExtra(CalendarReminders.EXTRA_REMINDER_ID) ?: return
          val entry = CalendarReminders.entryOf(intent) ?: return
          val startsAt = intent.getLongExtra(CalendarReminders.EXTRA_STARTS_AT_MS, 0L)
          when (intent.action) {
            CalendarReminders.ACTION_DONE -> reminders.handle(id, entry, startsAt, CalendarCommands.REMINDER_COMPLETE)
            CalendarReminders.ACTION_SNOOZE ->
              reminders.handle(id, entry, startsAt, CalendarCommands.REMINDER_SNOOZE, CalendarReminders.snoozeUntil(intent, System.currentTimeMillis()))
            else -> reminders.handle(id, entry, startsAt, CalendarCommands.REMINDER_DISMISS)
          }
        }
      }
    } catch (failure: Exception) {
      if (failure is CancellationException) throw failure
      Log.w("TeamCraftNotify", "calendar reminder action failed: ${failure.javaClass.simpleName}")
    }
  }
}

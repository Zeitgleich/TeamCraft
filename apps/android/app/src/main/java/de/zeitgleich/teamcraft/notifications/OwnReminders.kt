package de.zeitgleich.teamcraft.notifications

import android.Manifest
import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Build
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.TeamCraftApplication
import de.zeitgleich.teamcraft.core.CalendarClient
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatClient
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.core.CoreRepository
import de.zeitgleich.teamcraft.core.OutboxWork
import de.zeitgleich.teamcraft.core.Reminder
import de.zeitgleich.teamcraft.core.ReminderOverview
import de.zeitgleich.teamcraft.core.ReminderSubject
import de.zeitgleich.teamcraft.push.WakeUpWork
import de.zeitgleich.teamcraft.security.AppLockPrefs
import de.zeitgleich.teamcraft.ui.MainActivity
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.teamcraft_ffi.TeamCraftException

/**
 * The user's own reminders on Android (docs/reminders.md): "Remind me" on a message and `/remind`.
 * The core keeps them in the encrypted account data; this sets the alarm for the next one, posts
 * what is due, and withdraws what was snoozed, dismissed or moved on any device. The alarm carries
 * nothing: at its time the core is asked again, so an edited message shows as it is then.
 *
 * Runs when the reminders' mark moves, after a background catch-up, at the alarm, after boot, an app
 * update and a time or zone change.
 */
class OwnReminders(
  private val context: Context,
  private val core: CoreRepository,
  private val contentPrefs: NotificationContentPrefs,
  private val scope: CoroutineScope,
) {
  private val chat = ChatClient { core.core() }
  private val marks = CalendarClient { core.core() }
  private val manager = NotificationManagerCompat.from(context)
  private val prefs: SharedPreferences by lazy { context.getSharedPreferences(PREFS, Context.MODE_PRIVATE) }
  private val running = Mutex()
  @Volatile private var lastMark: ULong? = null

  @OptIn(FlowPreview::class)
  fun start() {
    scope.launch {
      core.storeChanges.any.debounce(DEBOUNCE_MS).collect {
        val mark = orNull { marks.marks().ownReminders } ?: return@collect
        if (mark != lastMark) {
          lastMark = mark
          run()
        }
      }
    }
  }

  /** Plans again: the app came to the foreground, notifications may be allowed now. */
  fun request() {
    scope.launch { run() }
  }

  /**
   * The alarm. A desktop in front shows the reminder at the same moment, so this phone gives its word
   * a few seconds to arrive before it rings too; not while the app is open here, nor offline.
   */
  suspend fun alarm() {
    val open = orNull { chat.query(ChatQueries.reminders()).ownReminders }?.reminders.orEmpty()
    val isDue = OwnReminderPlan.of(open, postedReminders(), System.currentTimeMillis()).due.isNotEmpty()
    val isInFront = ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
    if (isDue && !isInFront && isOnline()) {
      delay(OTHERS_GRACE_MS)
      orNull { core.core().catchUpInBackground(CATCH_UP_MS.toULong()) }
    }
    run()
  }

  /** Posts what is due and no device showed yet, withdraws what was handled, sets the next alarm. */
  suspend fun run() = running.withLock {
    val overview = try {
      chat.query(ChatQueries.reminders()).ownReminders ?: return@withLock
    } catch (error: TeamCraftException) {
      Log.i(TAG, "reminders not read: ${error.javaClass.simpleName}")
      return@withLock
    } catch (error: IllegalStateException) {
      if (error is CancellationException) throw error
      // Signed out: nothing to remind of.
      ReminderOverview()
    }
    val nowMs = System.currentTimeMillis()
    val plan = OwnReminderPlan.of(overview.reminders, postedReminders(), nowMs)
    plan.withdrawn.forEach { manager.cancel(tag(it), REMINDER_ID) }
    val posted = plan.kept.toMutableMap()
    for (reminder in plan.due) {
      if (!post(reminder)) continue
      posted[reminder.id] = reminder.dueAt
      // The other devices stay quiet: this one told the user.
      act(ChatActions.noteReminderShown(reminder.id, reminder.dueAt))
    }
    savePosted(posted)
    ReminderAlarms.set(context, alarmIntent(), plan.maybeNextAtMs)
  }

  /** Again in a quarter of an hour, on every device. */
  suspend fun snooze(id: String) {
    val offsetMs = orNull { chat.query(ChatQueries.reminders()).ownReminders }?.serverOffsetMs ?: 0
    act(ChatActions.changeReminder(id, System.currentTimeMillis() + offsetMs + SNOOZE_MS, maybeText = null))
    run()
  }

  /** Done with it, on every device. */
  suspend fun dismiss(id: String) {
    act(ChatActions.dismissReminder(id))
    run()
  }

  /**
   * Tells the server, and so the other devices, what the alarm or a button on the notification
   * changed: nothing syncs while the app is closed. [OutboxWork] sends it when this doesn't get
   * there (no network, the broadcast's time is up).
   */
  suspend fun send() {
    orNull {
      val teamCraft = core.core()
      if (!teamCraft.pendingWork().isEmpty) teamCraft.flushPendingWork(SEND_MS.toULong())
    }
  }

  private suspend fun act(action: String) {
    try {
      chat.act(action)
      OutboxWork.enqueue(context)
    } catch (error: TeamCraftException) {
      Log.w(TAG, "reminder action not taken: ${error.javaClass.simpleName}")
    } catch (error: IllegalStateException) {
      if (error is CancellationException) throw error
    }
  }

  private suspend fun <T> orNull(read: suspend () -> T?): T? = try {
    read()
  } catch (error: TeamCraftException) {
    null
  } catch (error: IllegalStateException) {
    if (error is CancellationException) throw error
    null
  }

  /** Posts one reminder; `false` when notifications can't be posted: another device may still show it. */
  private fun post(reminder: Reminder): Boolean {
    if (!canPost()) return false
    val privacy = MessagePrivacy.of(contentPrefs.content.value, AppLockPrefs.prefs(context).isEnabled, isVerified = true)
    val subject = reminder.subject
    val publicTitle = context.getString(R.string.reminder_title)
    val maybeWhere = conversationLabel(context, subject)
    val title = if (privacy.showsNames && maybeWhere != null) context.getString(R.string.reminder_title_in, maybeWhere) else publicTitle
    val text = when {
      !privacy.showsContent -> null
      subject.authorName.isNotEmpty() -> "${subject.authorName}: ${subjectText(context, subject)}"
      else -> subjectText(context, subject)
    }
    val builder = NotificationCompat.Builder(context, NotificationChannels.REMINDERS)
      .setSmallIcon(R.drawable.ic_notification)
      .setCategory(NotificationCompat.CATEGORY_REMINDER)
      .setContentTitle(title)
      .setContentText(text)
      .setStyle(NotificationCompat.BigTextStyle().bigText(text))
      .setWhen(reminder.firesAt)
      .setShowWhen(true)
      .setAutoCancel(true)
      .setContentIntent(openIntent(reminder))
      .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
      .setPublicVersion(
        NotificationCompat.Builder(context, NotificationChannels.REMINDERS).setSmallIcon(R.drawable.ic_notification).setContentTitle(publicTitle).build(),
      )
      .addAction(R.drawable.ic_notification, context.getString(R.string.reminder_snooze), broadcast(reminder.id, ACTION_SNOOZE))
      .addAction(R.drawable.ic_notification, context.getString(R.string.reminder_dismiss), broadcast(reminder.id, ACTION_DISMISS))
    return try {
      manager.notify(tag(reminder.id), REMINDER_ID, builder.build())
      true
    } catch (denied: SecurityException) {
      Log.w(TAG, "reminder not posted: permission missing")
      false
    }
  }

  private fun openIntent(reminder: Reminder): PendingIntent {
    val intent = Intent(context, MainActivity::class.java)
      .setAction(ACTION_OPEN)
      .setData(dataOf(reminder.id, ACTION_OPEN))
      .putExtra(MainActivity.EXTRA_LAUNCH_TOKEN, LaunchToken.of(context))
      .putExtra(EXTRA_ID, reminder.id)
      .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
    return PendingIntent.getActivity(context, (reminder.id + ACTION_OPEN).hashCode(), intent, FLAGS)
  }

  private fun broadcast(id: String, action: String): PendingIntent {
    val intent = Intent(context, OwnReminderReceiver::class.java).setAction(action).setData(dataOf(id, action)).putExtra(EXTRA_ID, id)
    return PendingIntent.getBroadcast(context, (id + action).hashCode(), intent, FLAGS)
  }

  private fun alarmIntent(): PendingIntent =
    PendingIntent.getBroadcast(context, 0, Intent(context, OwnReminderReceiver::class.java).setAction(ACTION_ALARM), FLAGS)

  private fun postedReminders(): Map<String, Long> =
    prefs.getStringSet(KEY_POSTED, emptySet()).orEmpty().mapNotNull { line ->
      val at = line.lastIndexOf('|')
      line.substring(at + 1).toLongOrNull()?.takeIf { at > 0 }?.let { line.substring(0, at) to it }
    }.toMap()

  private fun savePosted(posted: Map<String, Long>) {
    prefs.edit().putStringSet(KEY_POSTED, posted.map { (id, at) -> "$id|$at" }.toSet()).apply()
  }

  private fun isOnline(): Boolean = context.getSystemService(ConnectivityManager::class.java)?.activeNetwork != null

  private fun canPost(): Boolean =
    Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
      ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED

  companion object {
    const val ACTION_ALARM = "de.zeitgleich.teamcraft.REMINDER_ALARM"
    const val ACTION_OPEN = "de.zeitgleich.teamcraft.REMINDER_OPEN"
    const val ACTION_SNOOZE = "de.zeitgleich.teamcraft.REMINDER_SNOOZE"
    const val ACTION_DISMISS = "de.zeitgleich.teamcraft.REMINDER_DISMISS"
    const val EXTRA_ID = "reminder_id"
    private const val SNOOZE_MS = 15 * 60_000L
    private const val REMINDER_ID = 11
    private const val DEBOUNCE_MS = 500L
    /** Together with opening the core within [WakeUpWork.RECEIVER_BUDGET_MS]. */
    private const val OTHERS_GRACE_MS = 2_500L
    private const val CATCH_UP_MS = 2_500L
    /** Longer than the broadcast lasts: the process often lives on, and the work is only the fallback. */
    private const val SEND_MS = 20_000L
    private const val PREFS = "own_reminders"
    private const val KEY_POSTED = "posted"
    private const val TAG = "TeamCraftNotify"
    private const val FLAGS = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE

    private fun tag(id: String): String = "reminder:$id"

    private fun dataOf(id: String, action: String): Uri = Uri.fromParts("teamcraft-reminder", "$id/$action", null)

    /** What a reminder is about in one text: the user's words, the message, or why it isn't there. */
    fun subjectText(context: Context, subject: ReminderSubject): String = when {
      subject.isNote -> subject.text
      subject.standing == ReminderSubject.STANDING_AVAILABLE -> subject.body.ifBlank { context.getString(R.string.reminder_attachment) }
      subject.standing == ReminderSubject.STANDING_DELETED -> context.getString(R.string.reminder_message_deleted)
      subject.standing == ReminderSubject.STANDING_NO_ACCESS -> context.getString(R.string.reminder_message_no_access)
      else -> context.getString(R.string.reminder_message_not_loaded)
    }

    /** The conversation as the lists call it; `null` for a note and without access. */
    fun conversationLabel(context: Context, subject: ReminderSubject): String? =
      if (subject.isNotesToSelf) context.getString(R.string.notes_title) else subject.conversationName.ifBlank { null }
  }
}

/** What a run does with the reminders, given the time each notification on screen is for. */
data class OwnReminderPlan(
  /** Due, and no device showed it for this time yet. */
  val due: List<Reminder>,
  /** On screen and still open at the same time. */
  val kept: Map<String, Long>,
  /** On screen but dismissed, snoozed or moved, here or on another device. */
  val withdrawn: Set<String>,
  /** When the next one is due, on this phone's clock. */
  val maybeNextAtMs: Long?,
) {
  companion object {
    fun of(open: List<Reminder>, posted: Map<String, Long>, nowMs: Long): OwnReminderPlan {
      val dueAt = open.associate { it.id to it.dueAt }
      val kept = posted.filter { (id, at) -> dueAt[id] == at }
      return OwnReminderPlan(
        due = open.filter { it.firesAt <= nowMs && !it.wasShown && it.id !in kept },
        kept = kept,
        withdrawn = posted.keys - kept.keys,
        maybeNextAtMs = open.filter { it.firesAt > nowMs }.minOfOrNull { it.firesAt },
      )
    }
  }
}

/**
 * The alarm, boot, app update, time and zone changes, and Snooze and Done on a notification. Runs on
 * the process's scope within the broadcast's budget ([WakeUpWork.RECEIVER_BUDGET_MS]).
 */
class OwnReminderReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val graph = TeamCraftApplication.graph(context)
    val pending = goAsync()
    val work = graph.scope.launch { act(graph.ownReminders, intent) }
    graph.scope.launch {
      try {
        withTimeoutOrNull(WakeUpWork.RECEIVER_BUDGET_MS) { work.join() }
      } finally {
        pending.finish()
      }
    }
  }

  private suspend fun act(reminders: OwnReminders, intent: Intent) {
    val maybeId = intent.getStringExtra(OwnReminders.EXTRA_ID)
    try {
      when (intent.action) {
        OwnReminders.ACTION_ALARM -> {
          reminders.alarm()
          reminders.send()
        }
        Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED,
        Intent.ACTION_TIME_CHANGED, Intent.ACTION_TIMEZONE_CHANGED, AlarmManager.ACTION_SCHEDULE_EXACT_ALARM_PERMISSION_STATE_CHANGED,
        -> reminders.run()
        OwnReminders.ACTION_SNOOZE -> maybeId?.let {
          reminders.snooze(it)
          reminders.send()
        }
        OwnReminders.ACTION_DISMISS -> maybeId?.let {
          reminders.dismiss(it)
          reminders.send()
        }
      }
    } catch (failure: Exception) {
      if (failure is CancellationException) throw failure
      Log.w("TeamCraftNotify", "reminder action failed: ${failure.javaClass.simpleName}")
    }
  }
}

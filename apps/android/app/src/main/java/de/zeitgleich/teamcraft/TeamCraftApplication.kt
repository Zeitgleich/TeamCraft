package de.zeitgleich.teamcraft

import de.zeitgleich.teamcraft.ui.StartWarmup
import de.zeitgleich.teamcraft.settings.SettingsSync
import de.zeitgleich.teamcraft.ui.CoreRetryRounds
import de.zeitgleich.teamcraft.ui.CustomEmoji
import de.zeitgleich.teamcraft.ui.PictureRetries
import de.zeitgleich.teamcraft.ui.ShareReceiver
import de.zeitgleich.teamcraft.ui.StartCacheStore
import de.zeitgleich.teamcraft.ui.Stickers
import de.zeitgleich.teamcraft.ui.media.MediaDraftStore
import de.zeitgleich.teamcraft.ui.MAX_IMPORT_BYTES
import android.app.ActivityManager
import android.app.Application
import android.content.Context
import android.os.StrictMode
import android.util.Log
import java.io.File
import kotlin.concurrent.thread
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import androidx.work.Configuration
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import de.zeitgleich.teamcraft.auth.AuthRepository
import de.zeitgleich.teamcraft.calls.CallController
import de.zeitgleich.teamcraft.crash.CrashReports
import de.zeitgleich.teamcraft.crash.CrashSdks
import de.zeitgleich.teamcraft.crash.Perf
import de.zeitgleich.teamcraft.core.ActivityReports
import de.zeitgleich.teamcraft.core.Attention
import de.zeitgleich.teamcraft.core.CoreRepository
import de.zeitgleich.teamcraft.core.NetworkTrust
import de.zeitgleich.teamcraft.core.OutboxWork
import de.zeitgleich.teamcraft.core.QueuedSinceForeground
import de.zeitgleich.teamcraft.notifications.AvatarCache
import de.zeitgleich.teamcraft.ui.VersionedPictureCache
import de.zeitgleich.teamcraft.notifications.JoinRequestNotifier
import de.zeitgleich.teamcraft.notifications.JoinRequestWatcher
import de.zeitgleich.teamcraft.notifications.LinkArrivalNotifier
import de.zeitgleich.teamcraft.notifications.CalendarReminders
import de.zeitgleich.teamcraft.notifications.OwnReminders
import de.zeitgleich.teamcraft.notifications.MeetingWatch
import de.zeitgleich.teamcraft.notifications.MentionPrefs
import de.zeitgleich.teamcraft.notifications.ConversationShortcuts
import de.zeitgleich.teamcraft.notifications.MessageNotifier
import de.zeitgleich.teamcraft.notifications.NotificationContentPrefs
import de.zeitgleich.teamcraft.notifications.NotificationLimits
import de.zeitgleich.teamcraft.widget.HomeWidgets
import de.zeitgleich.teamcraft.widget.WidgetSnapshotStore
import de.zeitgleich.teamcraft.notifications.NotificationActions
import de.zeitgleich.teamcraft.notifications.CoreNotificationActions
import de.zeitgleich.teamcraft.notifications.CarProjection
import de.zeitgleich.teamcraft.notifications.PlaceholderWatcher
import de.zeitgleich.teamcraft.notifications.PushHandler
import de.zeitgleich.teamcraft.notifications.PushStats
import de.zeitgleich.teamcraft.notifications.ReadWatcher
import de.zeitgleich.teamcraft.notifications.SourcePictureIcons
import de.zeitgleich.teamcraft.push.PushManager
import de.zeitgleich.teamcraft.search.SegmentPrefetch
import de.zeitgleich.teamcraft.server.ManagedConfig
import de.zeitgleich.teamcraft.server.ServerStore
import de.zeitgleich.teamcraft.ui.ConnectionGrace
import de.zeitgleich.teamcraft.ui.NetworkWatcher
import de.zeitgleich.teamcraft.ui.Pictures
import uniffi.teamcraft_ffi.ConnectionState
import uniffi.teamcraft_ffi.AccountState
import uniffi.teamcraft_ffi.setDeletedUserName

/** Process-wide objects, shared by the activity, receivers and services. */
class AppGraph(context: Context) {
  val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

  /** Crash reports to the instance's backend, when it has them on (docs/crash-reports.md). */
  val crashReports = CrashReports(context, CrashSdks.platform())

  /** What other apps shared, until it has a conversation (issue #208). */
  val shares = ShareReceiver(File(context.noBackupFilesDir, "share-inbox"), MAX_IMPORT_BYTES, scope)
  val servers = ServerStore(context)
  val network = NetworkWatcher(context) { core.networkChanged() }
  /** One pause for every picture that failed during an outage, in place of a timer per picture (#1616). */
  val pictureRetries = PictureRetries(scope, network.isOnline, CoreRetryRounds())
  val managedConfig = ManagedConfig(context)
  /** Profile pictures for screens and notifications; they belong to the signed-in account. `core` is only used when called. */
  val avatars = AvatarCache(context, { core.core() }, pictureRetries)
  /** Pictures of spaces on screen, kept by version (issue #284). */
  val spacePictures = VersionedPictureCache.spaces(context, { core.core() }, pictureRetries)
  /** Integration sources' pictures in notifications, from the encrypted store (#1956). */
  val sourcePictures = SourcePictureIcons { core.core() }
  /** Pictures of channels, for the lists and the notifications, kept by version (#1956). */
  val channelPictures = VersionedPictureCache.channels(context, { core.core() }, pictureRetries)
  /** The chat list shown last, for the next start's first frame (e2ee.md §9.2). */
  val startCache = StartCacheStore(context.filesDir)
  val auth: AuthRepository = AuthRepository(context, servers, onSignedOut = {
    avatars.clear()
    spacePictures.clear()
    channelPictures.clear()
    // On every end of a session, also an expired refresh token: what the account showed last and
    // an unsent media flow don't stay for whoever signs in next (e2ee.md §9.2).
    startCache.delete()
    MediaDraftStore.deleteAll(context)
    homeWidgets.clear()
    // Off the main thread: the system's shortcut service may be busy, and a sign-out can come there.
    scope.launch(Dispatchers.IO) { shortcuts.clear() }
    notificationContent.forgetWorkspace()
  })
  // Decrypted pictures leave memory with the account they belong to.
  val core: CoreRepository = CoreRepository(context, auth, scope, onAccountClosed = {
    Pictures.clear()
    CustomEmoji.clear()
    Stickers.clear()
    avatars.clear()
    spacePictures.clear()
    channelPictures.clear()
  })
  val notificationContent = NotificationContentPrefs(context)
  val carProjection = CarProjection(context)
  /** The conversations the launcher and the share sheet know by name (#829, #208). */
  val shortcuts = ConversationShortcuts(context, notificationContent, avatars, channelPictures, { core.core().conversationItems(it) }, scope)
  val notifier = MessageNotifier(context, notificationContent, avatars, channelPictures, sourcePictures, shortcuts, isInCar = carProjection::isActive)
  /** What is in the shade follows a policy that gets stricter (#2823). */
  val notificationLimits = NotificationLimits(context, core, notificationContent, notifier, scope)
  /** Reply, mark as read and mute from a notification, with their state on it (#1972). */
  val notificationActions = NotificationActions(
    core = { CoreNotificationActions(core.core()) },
    status = notifier,
    enqueueOutbox = { OutboxWork.enqueue(context) },
  )
  val mentionPrefs = MentionPrefs(context)
  /** Settings that follow the account to the user's other devices (#945). */
  val settingsSync = SettingsSync(context, core, mentionPrefs, scope)
  val calls = CallController(context, core, notificationContent, scope)
  val pushStats = PushStats(context)
  val pushHandler = PushHandler(context, notifier, calls, pushStats)
  val push = PushManager(context, core, pushHandler, mentionPrefs, notificationContent, carProjection, managedConfig, network.isOnline, scope)
  val placeholderWatcher = PlaceholderWatcher(core, notifier, pushHandler, scope, endDueHolds = { push.endHolds() })
  val segmentPrefetch = SegmentPrefetch(context)
  /** The core's badge totals and rows (docs/unread-model.md §4.5): tab bar, widget, read watcher. */
  val attention = Attention(core, scope)
  val readWatcher = ReadWatcher(attention, notifier, scope)
  /** Admins asking to join a channel the user owns: notified while the app runs (#799). */
  val joinRequestNotifier = JoinRequestNotifier(context, notificationContent)
  val joinRequestWatcher = JoinRequestWatcher(core, joinRequestNotifier, notificationContent, scope)
  /** Somebody let into a meeting by this device without a click, with "Remove" (#2258). */
  val linkArrivalNotifier = LinkArrivalNotifier(context, notificationContent)
  /** The meetings while the app runs: the organizer's upkeep and link arrivals let in (#2258). */
  val meetingWatch = MeetingWatch(core, linkArrivalNotifier, notificationContent, calls.callState, scope)

  /** Calendar reminders scheduled with AlarmManager (docs/calendar.md §8). */
  val calendarReminders = CalendarReminders(context, core, notificationContent, scope)

  /** The reminders the user set for messages and with `/remind` (docs/reminders.md). */
  val ownReminders = OwnReminders(context, core, notificationContent, scope)
  /** The home screen widget's unread conversations, sealed (#2076). */
  val widgetSnapshots = WidgetSnapshotStore(context.filesDir)
  val homeWidgets = HomeWidgets(context, core, attention, notificationContent, widgetSnapshots, scope)
  /** The sync loop should run but couldn't be started; the banner says so (issue #1142). */
  val isSyncStartFailing = MutableStateFlow(false)
  /** The connection banner's grace period, shared by every screen (issue #700). */
  val connectionGrace = ConnectionGrace(scope, core.connectionState, network.isOnline, isSyncStartFailing)
}

class TeamCraftApplication : Application(), Configuration.Provider {
  lateinit var graph: AppGraph
    private set

  /**
   * The earliest point of the process's own code (#2628): before the content providers start and
   * before [onCreate], the core's native library starts loading on its own thread.
   */
  override fun attachBaseContext(base: Context) {
    super.attachBaseContext(base)
    loadCoreLibrary(base)
  }

  override fun onCreate() {
    super.onCreate()
    if (BuildConfig.DEBUG) watchMainThread()
    graph = AppGraph(this)
    // First, so a crash during the rest of the start is reported (the last known setting).
    graph.crashReports.install()
    // Performance data of the app's own operations, through the same SDK (issue #1521).
    Perf.install(CrashSdks.platform())
    graph.scope.launch {
      var maybePrevious: ConnectionState? = null
      graph.core.connectionState.collect { current ->
        Perf.connectionChanged(maybePrevious, current)
        maybePrevious = current
      }
    }
    // The signed-in server's current setting, after every sign-in (and at start, signed in).
    graph.scope.launch {
      graph.auth.isSignedIn.collect { isSignedIn -> if (isSignedIn) refreshCrashReports(graph) }
    }
    // The core waits for these before it opens (issue #157).
    NetworkTrust.startInstalling(this, graph.scope, graph.network::currentLinkProperties)
    // A start for the app's screen reads the last chat list for the first frame; its key is unsealed
    // by the Keystore, here off the main thread. Not for a push or a widget update: nothing shows it.
    if (isStartedForScreen()) {
      graph.scope.launch(Dispatchers.IO) { graph.startCache.prefetch() }
      // The first frame finds its text caches and settings ready (#2627).
      StartWarmup.start(this)
    }
    // The first use starts WorkManager (its database), which needn't hold up the first frame.
    graph.scope.launch(Dispatchers.IO) { graph.segmentPrefetch.schedule() }
    graph.carProjection.start { graph.scope.launch { graph.push.endHolds(isForced = true) } }
    graph.attention.start(pushes = graph.pushHandler.handledCount)
    graph.readWatcher.start()
    graph.notificationLimits.start()
    graph.shortcuts.start(changes = graph.core.storeChanges.any, pushes = graph.pushHandler.handledCount)
    graph.settingsSync.start()
    graph.placeholderWatcher.start()
    graph.joinRequestWatcher.start()
    graph.meetingWatch.start()
    graph.calendarReminders.start()
    graph.ownReminders.start()
    graph.homeWidgets.start()
    graph.network.start()
    // Older versions staged uploads in the cache, never deleted; the core's staging folder replaced it.
    graph.scope.launch(Dispatchers.IO) { File(cacheDir, "outgoing").deleteRecursively() }
    ProcessLifecycleOwner.get().lifecycle.addObserver(ForegroundSync(this, graph))
    ProcessLifecycleOwner.get().lifecycle.addObserver(ActivityReports(graph.core))
  }

  /**
   * DM titles, members and notifications name deleted accounts in the user's language (#1066).
   * Off the main thread: this first call loads the core's native library (~60 ms on a mid-range
   * phone), which the first frame's theme needs; the main thread then finds it loaded instead of
   * waiting for it. The core sets the name again before it opens (CoreRepository.core). Runs before
   * the crash SDK is installed: a library that doesn't load must not end the process here,
   * unreported. The next call into the core fails again, after the install.
   */
  private fun loadCoreLibrary(context: Context) {
    val deletedName = context.getString(R.string.user_deleted_name)
    thread(name = "core-library") {
      runCatching { setDeletedUserName(deletedName) }
        .onFailure { Log.w(TAG, "core library not loaded at start: ${it.javaClass.simpleName}") }
    }
  }

  /**
   * Debug builds (#2184): the main thread never waits. Network on it ends the app at once; disk
   * reads and writes and custom slow calls go to the log with a stack trace (`StrictMode` in
   * logcat), since small preference reads at start are still there; `UiThreadGuard` fails loudly
   * on the app's own blocking calls.
   */
  private fun watchMainThread() {
    StrictMode.setThreadPolicy(
      StrictMode.ThreadPolicy.Builder()
        .detectNetwork()
        .detectDiskReads()
        .detectDiskWrites()
        .detectCustomSlowCalls()
        .penaltyLog()
        .penaltyDeathOnNetwork()
        .build(),
    )
  }

  /** Whether the system started this process to show an activity (it is in the foreground already). */
  private fun isStartedForScreen(): Boolean {
    val state = ActivityManager.RunningAppProcessInfo().also(ActivityManager::getMyMemoryState)
    return state.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND
  }

  /** WorkManager starts on first use instead of at process start (AndroidManifest.xml). */
  override val workManagerConfiguration: Configuration
    get() = Configuration.Builder().build()

  /**
   * Syncs live (gateway) while the app is visible; in the background the push service wakes it.
   * Offline-first (issue #700): screens show the core's local store at once, whatever the
   * connection does; coming back only restarts the sync, and the banner's grace period with it.
   * Stopping waits [STOP_DELAY_MS], so a quick look at the camera or another app keeps the
   * connection instead of tearing it down and reconnecting. What still has to reach the server
   * then (a send just before leaving, a file going up) is handed to [OutboxWork] (issue #158), also
   * right away in case the process is killed within the delay.
   */
  private class ForegroundSync(private val context: Context, private val graph: AppGraph) : DefaultLifecycleObserver {
    private var maybeStopping: Job? = null
    private var maybeStarting: Job? = null
    /** Start and stop one after the other: a stop already under way finishes before the start. */
    private val order = Mutex()

    override fun onStart(owner: LifecycleOwner) {
      maybeStopping?.cancel()
      maybeStopping = null
      graph.connectionGrace.appReturned()
      graph.meetingWatch.appForeground()
      graph.calendarReminders.request()
      graph.ownReminders.request()
      graph.scope.launch { refreshCrashReports(graph) }
      maybeStarting?.cancel()
      // An access token that ran out is renewed while the core opens, so the connection doesn't
      // start with waiting for it.
      graph.scope.launch(Dispatchers.IO) { runCatching { graph.auth.accessToken() } }
      maybeStarting = graph.scope.launch { keepStarting() }
    }

    override fun onStop(owner: LifecycleOwner) {
      maybeStarting?.cancel()
      graph.isSyncStartFailing.value = false
      // Before anything that can wait: a swipe from the recent apps may kill the process right
      // after this (#2358). Signed out meanwhile, the run finds nothing to send.
      if (QueuedSinceForeground.shared.take()) OutboxWork.enqueue(context)
      maybeStopping?.cancel()
      maybeStopping = graph.scope.launch {
        if (graph.auth.isSignedIn.value) scheduleOutbox()
        delay(STOP_DELAY_MS)
        order.withLock {
          // A run of OutboxWork under way keeps the sync going until it is done; the core stops it then.
          if (graph.auth.isSignedIn.value) runCatching { graph.core.core().stop() }
        }
      }
    }

    /** Hands what is still pending to WorkManager; one run sends it all, now or once a network is back. */
    private suspend fun scheduleOutbox() {
      val isPending = runCatching { !graph.core.core().pendingWork().isEmpty }.getOrDefault(false)
      if (isPending) OutboxWork.enqueue(context)
    }

    /**
     * Starts the sync and tries again while the app stays in the foreground: a failure must neither
     * vanish nor take a restart to get out of (issue #1142).
     */
    private suspend fun keepStarting() {
      var waitMs = START_RETRY_MIN_MS
      while (graph.auth.isSignedIn.value) {
        val maybeFailure = order.withLock { startSync() }
        graph.isSyncStartFailing.value = maybeFailure != null
        if (maybeFailure == null) return
        Log.w(TAG, "sync not started, next try in $waitMs ms: ${maybeFailure.javaClass.simpleName}")
        delay(waitMs)
        waitMs = (waitMs * 2).coerceAtMost(START_RETRY_MAX_MS)
      }
      graph.isSyncStartFailing.value = false
    }

    /** What kept the sync from starting, if anything. */
    private suspend fun startSync(): Throwable? =
      runCatching {
        val core = graph.core.core()
        if (core.accountState() is AccountState.Ready) {
          core.start()
          // Still running (back within the delay) or just started: check the connection now
          // instead of after a backoff that ran while the app was away.
          graph.core.networkChanged()
          graph.calls.start()
          graph.push.refresh()
        }
      }.exceptionOrNull().also { if (it is CancellationException) throw it }
  }

  companion object {
    private const val TAG = "TeamCraft"
    private const val START_RETRY_MIN_MS = 2_000L
    private const val START_RETRY_MAX_MS = 60_000L

    /** How long the sync keeps running after the app left the foreground. */
    private const val STOP_DELAY_MS = 10_000L

    fun graph(context: Context): AppGraph = (context.applicationContext as TeamCraftApplication).graph

    /** The signed-in server's crash reports setting; nothing while signed out. */
    private suspend fun refreshCrashReports(graph: AppGraph) {
      if (!graph.auth.isSignedIn.value) return
      val server = withContext(Dispatchers.IO) { graph.servers.active() } ?: return
      graph.crashReports.refresh(server)
    }
  }
}

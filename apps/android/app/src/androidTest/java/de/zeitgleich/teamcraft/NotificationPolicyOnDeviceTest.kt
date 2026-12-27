package de.zeitgleich.teamcraft

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.os.Build
import android.os.SystemClock
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import de.zeitgleich.teamcraft.calls.IncomingCallNotifier
import de.zeitgleich.teamcraft.calls.IncomingRing
import de.zeitgleich.teamcraft.notifications.JoinRequestNotifier
import de.zeitgleich.teamcraft.notifications.LinkArrivalNotifier
import de.zeitgleich.teamcraft.notifications.NotificationContentPrefs
import de.zeitgleich.teamcraft.notifications.NotificationLimits
import de.zeitgleich.teamcraft.notifications.NotificationChannels
import de.zeitgleich.teamcraft.ui.MainActivity
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.teamcraft_ffi.JoinRequestItem
import uniffi.teamcraft_ffi.JoinRequestStanding
import uniffi.teamcraft_ffi.LinkArrival
import uniffi.teamcraft_ffi.NotificationContent

/**
 * The workspace policy on the notifications the system really shows (#2823): with every value and
 * with a policy that was never read, for the kinds the core doesn't word itself.
 */
@RunWith(AndroidJUnit4::class)
class NotificationPolicyOnDeviceTest {
  private val context = InstrumentationRegistry.getInstrumentation().targetContext
  private val system = context.getSystemService(NotificationManager::class.java)
  private val contentPrefs = NotificationContentPrefs(context)

  @Before
  fun allowNotifications() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      InstrumentationRegistry.getInstrumentation().uiAutomation
        .grantRuntimePermission(context.packageName, Manifest.permission.POST_NOTIFICATIONS)
    }
    NotificationChannels.create(context)
    contentPrefs.update(NotificationContent.CONTENT)
    system.cancelAll()
  }

  @After
  fun forget() {
    system.cancelAll()
    contentPrefs.forgetWorkspace()
  }

  @Test
  fun aJoinRequestNamesWhoAsksOnlyWhereThePolicyAllows() = forEveryPolicy {
    JoinRequestNotifier(context, contentPrefs).show(
      JoinRequestItem(
        conversationId = "1000",
        conversationName = TITLE,
        userId = "77",
        userName = NAME,
        maybeUsername = "alice",
        userLabel = "$NAME (@alice)",
        requestedAtMs = System.currentTimeMillis(),
        expiresAtMs = System.currentTimeMillis() + 60_000,
        standing = JoinRequestStanding.APPROVABLE,
        notificationTag = "join-request-test",
      ),
    )
  }

  @Test
  fun aLinkArrivalNamesWhoJoinedOnlyWhereThePolicyAllows() = forEveryPolicy {
    LinkArrivalNotifier(context, contentPrefs).show(LinkArrival("5", TITLE, "1000", "77", NAME))
  }

  @Test
  fun aRingNamesTheCallerOnlyWhereThePolicyAllows() = forEveryPolicy {
    IncomingCallNotifier(context).show(
      IncomingRing("1000", maybeCallId = "7", displayName = TITLE, maybeCallerName = NAME, isVerified = true),
      contentPrefs.privacy(),
    )
  }

  @Test
  fun aQuietCallAndTheLobbyReminderAreNamedOnlyWhereThePolicyAllows() {
    val notifier = testNotifier(context, contentPrefs)
    forEveryPolicy { notifier.showQuietCall(NAME) }
    val open = PendingIntent.getActivity(context, 0, Intent(context, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
    forEveryPolicy { notifier.showLobbyLeftWaiting("1000", TITLE, waiting = 2, handOver = open) }
  }

  /** Shows it under each policy and looks for a name anywhere in what the system holds. */
  private fun forEveryPolicy(show: () -> Unit) {
    for (maybePolicy in listOf(null) + NotificationContent.entries) {
      system.cancelAll()
      // The system drops updates of an app that posts over about 5 a second.
      SystemClock.sleep(RATE_LIMIT_REST_MS)
      if (maybePolicy == null) contentPrefs.forgetWorkspace() else contentPrefs.updateWorkspace(maybePolicy)
      show()
      val shown = posted()
      val isNamed = maybePolicy != null && maybePolicy != NotificationContent.NOTHING
      assertEquals("policy $maybePolicy", isNamed, NAME in words(shown) || TITLE in words(shown))
      val rank = shown.extras.getInt(NotificationLimits.EXTRA_SHOWN, -1)
      assertEquals("policy $maybePolicy", (maybePolicy ?: NotificationContent.NOTHING).ordinal, rank)
    }
  }

  private fun posted(): Notification {
    val deadline = SystemClock.uptimeMillis() + 5_000
    while (system.activeNotifications.isEmpty() && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(50)
    assertTrue("nothing was posted", system.activeNotifications.isNotEmpty())
    return system.activeNotifications.first().notification
  }

  /** Every text of the notification, its actions and the caller. */
  private fun words(notification: Notification): String {
    val extras = notification.extras
    @Suppress("DEPRECATION")
    val texts = extras.keySet().map { key ->
      when (val value = extras.get(key)) {
        is android.app.Person -> value.name
        else -> value
      }
    }
    return (texts + notification.actions.orEmpty().map { it.title } + notification.tickerText).joinToString("\n")
  }

  private companion object {
    const val NAME = "Alice Example"
    const val TITLE = "Project A planning"
    const val RATE_LIMIT_REST_MS = 1_200L
  }
}

package de.zeitgleich.teamcraft.macrobenchmark

import androidx.benchmark.macro.MacrobenchmarkScope
import androidx.benchmark.macro.junit4.BaselineProfileRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.uiautomator.By
import androidx.test.uiautomator.Direction
import androidx.test.uiautomator.UiObject2
import androidx.test.uiautomator.Until
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Writes the app's baseline and startup profile (docs/performance.md, "Baseline profile"). The device
 * must already be signed in to the `benchmark` package with at least two conversations: a signed-out
 * run would leave the chat list and the conversations out, so it fails instead.
 */
@RunWith(AndroidJUnit4::class)
class BaselineProfileGenerator {
  @get:Rule val rule = BaselineProfileRule()

  /** The cold start until the chat list shows; also the startup profile, which orders the dex. */
  @Test
  fun start() = rule.collect(packageName = PACKAGE, includeInStartupProfile = true) {
    pressHome()
    startActivityAndWait()
    chatRows()
  }

  /** Scrolling the chat list, opening a conversation and switching to another. */
  @Test
  fun channelSwitch() = rule.collect(packageName = PACKAGE) {
    pressHome()
    startActivityAndWait()
    chatRows()
    for (index in 0 until SWITCHED_CONVERSATIONS) {
      openConversation(index)
    }
    device.findObject(By.scrollable(true))?.let { list ->
      list.setGestureMargin(device.displayWidth / GESTURE_MARGIN_DIVISOR)
      list.fling(Direction.DOWN)
      list.fling(Direction.UP)
    }
  }

  private fun MacrobenchmarkScope.openConversation(index: Int) {
    val rows = chatRows()
    check(rows.size > index) { "The chat list needs at least $SWITCHED_CONVERSATIONS conversations." }
    rows[index].click()
    check(device.wait(Until.hasObject(By.res(MESSAGE_FEED)), TIMEOUT_MS)) { "The conversation did not open." }
    device.findObject(By.res(MESSAGE_FEED))?.let { feed ->
      feed.setGestureMargin(device.displayWidth / GESTURE_MARGIN_DIVISOR)
      feed.fling(Direction.UP)
      feed.fling(Direction.DOWN)
    }
    device.pressBack()
    chatRows()
  }

  private fun MacrobenchmarkScope.chatRows(): List<UiObject2> {
    check(device.wait(Until.hasObject(By.res(CHAT_ROW)), TIMEOUT_MS)) {
      "No chat list: sign in to $PACKAGE on the device first."
    }
    device.waitForIdle()
    return device.findObjects(By.res(CHAT_ROW))
  }

  private companion object {
    const val PACKAGE = "de.zeitgleich.teamcraft.benchmark"

    // The app's test tags (ChatList.kt, MessageFeed.kt), shown to UiAutomator as resource IDs.
    const val CHAT_ROW = "chat_row"
    const val MESSAGE_FEED = "message_feed"
    const val SWITCHED_CONVERSATIONS = 2
    const val TIMEOUT_MS = 15_000L

    /** Keeps flings clear of the screen's edges, where the back gesture starts. */
    const val GESTURE_MARGIN_DIVISOR = 5
  }
}

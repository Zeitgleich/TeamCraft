package de.zeitgleich.teamcraft.push

import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import de.zeitgleich.teamcraft.core.NotSignedInException
import de.zeitgleich.teamcraft.notifications.PushDecisionTest
import de.zeitgleich.teamcraft.notifications.PushPath
import de.zeitgleich.teamcraft.notifications.PushRetry
import uniffi.teamcraft_ffi.NotificationGap
import uniffi.teamcraft_ffi.PushNotification
import uniffi.teamcraft_ffi.PushNotificationKind

/** Everything after a wake-up could not be read at once, with a fake core and fake jobs. */
class WakeUpRetriesTest {
  private val world = World()
  private val placeholder = PushDecisionTest.push(PushNotificationKind.MESSAGE).copy(maybeGap = NotificationGap.NOT_DECRYPTED, maybeText = null)
  private val text = PushDecisionTest.push(PushNotificationKind.MESSAGE)

  @Test
  fun theChainGoesOnAfterAFailedRetry() = runBlocking {
    world.isPlaceholderShown = true
    world.openAgain = { throw IllegalArgumentException("busy store") }

    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.PLACEHOLDER, NOW)

    assertEquals(listOf(2), world.enqueued)
  }

  /** A closed core's error is an IllegalStateException too, and passes when the core opens again. */
  @Test
  fun aClosedCoreDoesNotEndTheChain() = runBlocking {
    world.isPlaceholderShown = true
    world.openAgain = { throw IllegalStateException("the object was destroyed") }

    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.PLACEHOLDER, NOW)

    assertEquals(listOf(2), world.enqueued)
  }

  @Test
  fun beingSignedOutEndsTheChain() = runBlocking {
    world.isPlaceholderShown = true
    world.openAgain = { throw NotSignedInException("not signed in") }

    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.PLACEHOLDER, NOW)

    assertTrue(world.enqueued.isEmpty())
  }

  @Test
  fun aCancelledRetryIsNotAFailedOne() {
    world.isPlaceholderShown = true
    world.openAgain = { throw CancellationException("the job was stopped") }

    var wasCancelled = false
    try {
      runBlocking { world.retries.retry(PAYLOAD, attempt = 1, RetryOf.PLACEHOLDER, NOW) }
    } catch (expected: CancellationException) {
      wasCancelled = true
    }

    assertTrue(wasCancelled)
    assertTrue(world.enqueued.isEmpty())
  }

  @Test
  fun theNextRetryTakesOverFromATimedOutOne() {
    world.isPlaceholderShown = true

    world.retries.onTimedOut(PAYLOAD, attempt = 2, RetryOf.PLACEHOLDER, NOW)

    assertEquals(listOf(3), world.enqueued)
  }

  @Test
  fun theLastFailedTryGivesUp() = runBlocking {
    world.isPlaceholderShown = true
    world.openAgain = { throw IllegalArgumentException("busy store") }

    world.retries.retry(PAYLOAD, attempt = PushRetry.MAX_ATTEMPTS, RetryOf.PLACEHOLDER, NOW)

    assertTrue(world.enqueued.isEmpty())
    assertEquals(1, world.gaveUp)
  }

  @Test
  fun aStillUnreadableRetryKeepsTryingUntilTheLastTry() = runBlocking {
    world.isPlaceholderShown = true
    world.openAgain = { placeholder }

    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.PLACEHOLDER, NOW)
    assertEquals(listOf(2), world.enqueued)
    assertEquals(0, world.gaveUp)

    world.retries.retry(PAYLOAD, attempt = PushRetry.MAX_ATTEMPTS, RetryOf.PLACEHOLDER, NOW)
    assertEquals(listOf(2), world.enqueued)
    assertEquals(1, world.gaveUp)
  }

  /** The radio wakes a moment after the push: the message is read before anything is posted. */
  @Test
  fun theWaitReadsTheTextOnceTheNetworkIsBack() = runBlocking {
    var tries = 0
    world.openAgain = {
      tries += 1
      if (tries < 3) placeholder else text
    }

    val settled = world.retries.settle(PAYLOAD, placeholder)

    assertEquals(text, settled)
    assertEquals(3, world.openedSoon)
    assertEquals(0, world.opened)
    assertTrue(world.now - NOW < PushRetry.SETTLE_BOUND_MS)
  }

  /** Should the process die during the wait, a quiet later look shows the message; after it, that look goes. */
  @Test
  fun theWaitKeepsALookInCaseTheProcessDies() = runBlocking {
    world.openAgain = { text }

    world.retries.settle(PAYLOAD, placeholder)

    // Its first attempt waits longer than the wait itself, so the two never overlap.
    assertEquals(listOf(3), world.enqueued)
    assertTrue(PushRetry.delayMs(3) > PushRetry.SETTLE_BOUND_MS)
    assertEquals(listOf(RetryOf.UNOPENED_QUIET), world.enqueuedFor)
    assertEquals(listOf(3), world.cancelled)
  }

  @Test
  fun withoutANetworkTheWaitEndsAtItsBoundWithoutTrying() = runBlocking {
    world.isOnline = false
    world.openAgain = { error("no fetch without a network") }

    val settled = world.retries.settle(PAYLOAD, placeholder)

    assertEquals(placeholder, settled)
    assertEquals(0, world.openedSoon)
    assertTrue(world.now - NOW <= PushRetry.SETTLE_BOUND_MS)
  }

  /** Every try fails at once (as on the phone, 16 ms apart): the tries are spread over the wait, not spent at once. */
  @Test
  fun failingTriesAreSpreadOverTheWaitAndEndAtItsBound() = runBlocking {
    world.openAgain = { throw IllegalArgumentException("network unreachable") }

    val settled = world.retries.settle(PAYLOAD, placeholder)

    assertEquals(placeholder, settled)
    assertTrue(world.openedSoon in 20..40)
    assertTrue(world.pauses.zipWithNext().all { (before, after) -> after >= before })
    assertTrue(world.now - NOW <= PushRetry.SETTLE_BOUND_MS)
  }

  @Test
  fun aTextOnTheFirstTryNeedsNoWait() = runBlocking {
    world.openAgain = { error("no second try expected") }

    val settled = world.retries.settle(PAYLOAD, text)

    assertEquals(text, settled)
    assertTrue(world.pauses.isEmpty())
  }

  @Test
  fun aPlaceholderThatWentOutGetsItsRetries() {
    world.retries.afterPlaceholder(PAYLOAD)

    assertEquals(listOf(1), world.enqueued)
    assertEquals(listOf(RetryOf.PLACEHOLDER), world.enqueuedFor)
  }

  @Test
  fun aLaterTryAsksHowFarTheUserHasRead() = runBlocking {
    world.isPlaceholderShown = true
    world.openAgain = { text }

    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.PLACEHOLDER, NOW)

    assertEquals(1, world.opened)
    assertEquals(0, world.openedSoon)
  }

  @Test
  fun aPlaceholderThatWentCostsNoFetch() = runBlocking {
    world.openAgain = { error("no fetch expected") }

    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.PLACEHOLDER, NOW)

    assertEquals(0, world.opened)
    assertTrue(world.enqueued.isEmpty())
  }

  @Test
  fun aFullQueueStartsNoNewChainButFinishesRunningOnes() = runBlocking {
    world.pending = world.maxChains
    world.retries.afterNotOpened(PAYLOAD, wasAnnounced = true)
    assertTrue(world.enqueued.isEmpty())
    assertEquals(1, world.capped)

    world.isPlaceholderShown = true
    world.openAgain = { placeholder }
    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.PLACEHOLDER, NOW)
    assertEquals(listOf(2), world.enqueued)
  }

  @Test
  fun aRefusedQuietWakeUpStillGetsTheGenericNote() = runBlocking {
    world.pending = world.maxChains
    world.retries.afterNotOpened(PAYLOAD, wasAnnounced = false)
    assertTrue(world.enqueued.isEmpty())
    assertEquals(1, world.capped)
    assertEquals(1, world.announcedUnopened)
  }

  @Test
  fun aRefusedAnnouncedWakeUpIsNotAnnouncedTwice() = runBlocking {
    world.pending = world.maxChains
    world.retries.afterNotOpened(PAYLOAD, wasAnnounced = true)
    assertEquals(0, world.announcedUnopened)
  }

  @Test
  fun aQuietWakeUpWithARetryStaysSilent() = runBlocking {
    world.retries.afterNotOpened(PAYLOAD, wasAnnounced = false)
    assertEquals(listOf(1), world.enqueued)
    assertEquals(0, world.announcedUnopened)
  }

  @Test
  fun theSafetyChainOfAWaitingWakeUpIsNotAnnouncedWhenRefused() = runBlocking {
    world.pending = world.maxChains
    world.openAgain = { text }
    world.retries.settle(PAYLOAD, placeholder)
    assertEquals(0, world.announcedUnopened)
  }

  @Test
  fun aWakeUpThatDidNotOpenSaysWhetherAnythingWentOut() = runBlocking {
    world.openAgain = { text }
    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.UNOPENED_QUIET, NOW)
    world.retries.retry(PAYLOAD, attempt = 1, RetryOf.UNOPENED_ANNOUNCED, NOW)
    assertEquals(listOf(false, true), world.openedLate)
  }

  private class World {
    var openAgain: suspend () -> PushNotification = { error("not set") }
    val enqueued = mutableListOf<Int>()
    val enqueuedFor = mutableListOf<RetryOf>()
    val pauses = mutableListOf<Long>()
    var isOnline = true
    val cancelled = mutableListOf<Int>()
    val openedLate = mutableListOf<Boolean>()
    var now = NOW
    var pending = 0
    val maxChains = 3
    var opened = 0
    var openedSoon = 0
    var gaveUp = 0
    var capped = 0
    var announcedUnopened = 0

    /** A placeholder of [PAYLOAD] shows. */
    var isPlaceholderShown = false

    val retries = WakeUpRetries(
      opener = object : WakeUpOpener {
        override suspend fun openSoon(payload: ByteArray): PushNotification {
          openedSoon += 1
          return openAgain()
        }

        override suspend fun openLate(payload: ByteArray): PushNotification {
          opened += 1
          return openAgain()
        }
      },
      target = object : RetryTarget {
        override fun handleRetry(notification: PushNotification, path: PushPath) {
          if (notification.maybeGap == null) isPlaceholderShown = false
        }

        override fun handleOpenedLate(notification: PushNotification, payload: ByteArray, wasAnnounced: Boolean, arrivedAtMs: Long) {
          openedLate += wasAnnounced
        }

        override fun isPlaceholderShowing(notification: PushNotification) = isPlaceholderShown

        override fun hasPlaceholderFor(payload: ByteArray) = isPlaceholderShown

        override fun recordGaveUp() {
          gaveUp += 1
        }

        override fun recordCapped() {
          capped += 1
        }

        override fun announceUnopened() {
          announcedUnopened += 1
        }
      },
      scheduler = object : RetryScheduler {
        override fun enqueueRetry(payload: ByteArray, attempt: Int, retryOf: RetryOf, arrivedAtMs: Long) {
          enqueued += attempt
          enqueuedFor += retryOf
        }

        override fun cancelRetry(payload: ByteArray, attempt: Int) {
          cancelled += attempt
        }

        override fun pendingChains() = pending

        override fun maxChains() = maxChains
      },
      isSigningOut = { false },
      elapsedNow = { now },
      awaitNetwork = { timeoutMs ->
        if (!isOnline) now += timeoutMs
        isOnline
      },
      log = {},
      pause = { pauseMs ->
        pauses += pauseMs
        now += pauseMs
      },
    )
  }

  private companion object {
    const val NOW = 1_000_000L
    val PAYLOAD = byteArrayOf(1, 2, 3)
  }
}

package de.zeitgleich.teamcraft.core

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The store's changes reach a reader only when what it reads moved, with one look per change (issue #2533). */
@OptIn(ExperimentalCoroutinesApi::class)
class StoreChangesTest {
  @Test
  fun aBusyChannelElsewhereDoesNotReachTheOpenConversation() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val seen = count(changes.conversation(OPEN))
    repeat(1_000) {
      core.write(BUSY)
      changes.noteChanged()
      runCurrent()
    }
    // Once when collected, then never: the busy channel moved only its own version.
    assertEquals(1, seen())
  }

  @Test
  fun oneLookPerChangeHoweverManyFollow() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    repeat(10) { count(changes.conversation(OPEN)) }
    count(changes.shared)
    val looksBefore = core.looks
    repeat(30) {
      core.write(BUSY)
      changes.noteChanged()
      runCurrent()
    }
    assertEquals(30, core.looks - looksBefore)
  }

  @Test
  fun aWriteOfTheOpenConversationReachesIt() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val seen = count(changes.conversation(OPEN))
    core.write(OPEN)
    changes.noteChanged()
    runCurrent()
    // A change that wrote nothing it reads (a call, a typing note) lets nothing through.
    changes.noteChanged()
    runCurrent()
    assertEquals(2, seen())
  }

  /** Both writes land before the ledger looks once: the cumulative versions keep the first one. */
  @Test
  fun twoMovesInOneLookReachBothConversations() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val open = count(changes.conversation(OPEN))
    val busy = count(changes.conversation(BUSY))
    core.write(OPEN)
    changes.noteChanged()
    core.write(BUSY)
    changes.noteChanged()
    runCurrent()
    assertEquals(listOf(2, 2), listOf(open(), busy()))
  }

  @Test
  fun aSharedWriteReachesEveryConversationAndTheSharedReaders() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val open = count(changes.conversation(OPEN))
    val busy = count(changes.conversation(BUSY))
    val shared = count(changes.shared)
    core.writeShared()
    changes.noteChanged()
    runCurrent()
    assertEquals(listOf(2, 2, 2), listOf(open(), busy(), shared()))
  }

  @Test
  fun aConversationsWriteDoesNotReachTheSharedReaders() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val shared = count(changes.shared)
    core.write(BUSY)
    changes.noteChanged()
    runCurrent()
    assertEquals(1, shared())
  }

  /** An active workspace's statuses: what shows them reads, the conversations and shared readers don't. */
  @Test
  fun presenceReachesOnlyItsReaders() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val open = count(changes.conversation(OPEN))
    val shared = count(changes.shared)
    val presence = count(changes.presence)
    repeat(5) {
      core.writePresence()
      changes.noteChanged()
      runCurrent()
    }
    assertEquals(listOf(1, 1, 6), listOf(open(), shared(), presence()))
  }

  @Test
  fun aSharedWriteCoversPresence() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val presence = count(changes.presence)
    core.writeShared()
    changes.noteChanged()
    runCurrent()
    assertEquals(2, presence())
  }

  @Test
  fun aLookTheCoreCannotAnswerReachesEveryReader() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val seen = count(changes.conversation(OPEN))
    // The engine is opened again: the core can't tell what moved.
    core.isOpen = false
    repeat(3) {
      changes.noteChanged()
      runCurrent()
    }
    // Open again: what moved meanwhile it tells, and nothing did.
    core.isOpen = true
    changes.noteChanged()
    runCurrent()
    assertEquals(4, seen())
  }

  @Test
  fun everythingMovedReachesEveryReader() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val open = count(changes.conversation(OPEN))
    val shared = count(changes.shared)
    val presence = count(changes.presence)
    // A poll closes, or another account's core opened: nothing the core reports was written.
    changes.noteEverythingMoved()
    runCurrent()
    assertEquals(listOf(2, 2, 2), listOf(open(), shared(), presence()))
  }

  @Test
  fun theVersionMovesWithTheConversationOnly() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val before = changes.conversationVersion(OPEN)
    core.write(BUSY)
    changes.noteChanged()
    runCurrent()
    assertEquals(before, changes.conversationVersion(OPEN))
    core.write(OPEN)
    changes.noteChanged()
    runCurrent()
    assertNotEquals(before, changes.conversationVersion(OPEN))
  }

  @Test
  fun pacedLetsTheFirstChangeThroughAndTheNewestAfterThePause() = runTest {
    val core = FakeCore()
    val changes = core.changes(this)
    val values = mutableListOf<Long>()
    backgroundScope.launch { changes.paced.collect { values += it } }
    runCurrent()
    repeat(30) {
      changes.noteChanged()
      advanceTimeBy(PACED_SPACING_MS / 10)
      runCurrent()
    }
    advanceTimeBy(PACED_SPACING_MS * 2)
    runCurrent()
    // Thirty changes in three pauses: a handful of values, the last one the newest.
    assertEquals(30L, values.last())
    assertTrue("${values.size} values", values.size in 2..6)
  }

  @Test
  fun aFailedReadKeepsNothing() {
    val memo = RevisionMemo<Int>()
    memo.settle(checkNotNull(memo.readAt(1)), isRead = false)
    assertNotNull(memo.readAt(1))
    memo.settle(checkNotNull(memo.readAt(1)), isRead = true)
    assertNull(memo.readAt(1))
    assertNotNull(memo.readAt(2))
    assertNotNull(memo.readAt(null))
  }

  @Test
  fun aReadForgottenWhileItRanIsNotKept() {
    val memo = RevisionMemo<Int>()
    val reading = checkNotNull(memo.readAt(1))
    memo.forget()
    memo.settle(reading, isRead = true)
    assertNotNull(memo.readAt(1))
  }

  /** Collects [flow] for the rest of the test; the count of its emissions so far. */
  private fun TestScope.count(flow: Flow<*>): () -> Int {
    var count = 0
    backgroundScope.launch { flow.collect { count += 1 } }
    runCurrent()
    return { count }
  }

  /** The core's ledger as Rust keeps it: numbers unique in the process, moved by each write. */
  private class FakeCore {
    var isOpen = true
    var looks = 0
    private val conversations = mutableMapOf<String, ULong>()
    private var shared = 1uL
    private var presence = 0uL
    private var last = 1uL

    /** The layer over this core, its first look done (it says everything moved: nothing came before). */
    fun changes(test: TestScope): StoreChanges {
      val changes = StoreChanges(::movesSince, test.backgroundScope)
      test.runCurrent()
      return changes
    }

    fun write(conversationId: String) {
      last += 1uL
      conversations[conversationId] = last
    }

    fun writeShared() {
      last += 1uL
      shared = last
    }

    fun writePresence() {
      last += 1uL
      presence = last
    }

    private fun movesSince(since: ULong): ViewMoves? {
      looks += 1
      if (!isOpen) return null
      return ViewMoves(
        at = last,
        isShared = shared > since,
        isPresence = presence > since,
        conversationIds = conversations.filterValues { it > since }.keys.toList(),
      )
    }
  }

  private companion object {
    const val OPEN = "1001"
    const val BUSY = "1002"
  }
}

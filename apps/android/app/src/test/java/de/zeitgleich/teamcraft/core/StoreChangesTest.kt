package de.zeitgleich.teamcraft.core

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.teamcraft_ffi.ConversationRevision

/** The store's changes reach a reader only when what it reads moved (issue #2533). */
@OptIn(ExperimentalCoroutinesApi::class)
class StoreChangesTest {
  @Test
  fun aBusyChannelElsewhereDoesNotReachTheOpenConversation() = runTest {
    val core = FakeCore()
    val changes = core.changes()
    val seen = count(changes.conversation(OPEN))
    repeat(1_000) {
      core.write(BUSY)
      changes.noteChanged()
      runCurrent()
    }
    // Once when collected, then never: the busy channel moved only its own number.
    assertEquals(1, seen())
  }

  @Test
  fun aWriteOfTheOpenConversationReachesIt() = runTest {
    val core = FakeCore()
    val changes = core.changes()
    val seen = count(changes.conversation(OPEN))
    core.write(OPEN)
    changes.noteChanged()
    runCurrent()
    // A change that wrote nothing it reads (a call, a typing note) lets nothing through.
    changes.noteChanged()
    runCurrent()
    assertEquals(2, seen())
  }

  @Test
  fun aSharedWriteReachesEveryConversationAndTheSharedReaders() = runTest {
    val core = FakeCore()
    val changes = core.changes()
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
    val changes = core.changes()
    val shared = count(changes.shared)
    core.write(BUSY)
    changes.noteChanged()
    runCurrent()
    assertEquals(1, shared())
  }

  @Test
  fun anUnknownRevisionLetsEveryChangeThrough() = runTest {
    val core = FakeCore()
    val changes = core.changes()
    val seen = count(changes.conversation(OPEN))
    // The engine is opened again: the core can't tell where anything stands.
    core.isOpen = false
    repeat(3) {
      changes.noteChanged()
      runCurrent()
    }
    // Open again with the same numbers: they differ from the unknown read last, so once more.
    core.isOpen = true
    changes.noteChanged()
    runCurrent()
    changes.noteChanged()
    runCurrent()
    assertEquals(5, seen())
  }

  @Test
  fun aTimePassingReachesEveryReader() = runTest {
    val core = FakeCore()
    val changes = core.changes()
    val open = count(changes.conversation(OPEN))
    val shared = count(changes.shared)
    // A poll closes: nothing is written, but what the screens show changed.
    changes.noteTimePassed()
    runCurrent()
    assertEquals(listOf(2, 2), listOf(open(), shared()))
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
  private fun TestScope.count(flow: Flow<Unit>): () -> Int {
    var count = 0
    backgroundScope.launch { flow.collect { count += 1 } }
    runCurrent()
    return { count }
  }

  /** The core's numbers as the Rust ledger hands them out: unique, moved by each write. */
  private class FakeCore {
    var isOpen = true
    private val conversations = mutableMapOf<String, ULong>()
    private var shared = 1uL
    private var last = 1uL

    fun changes() = StoreChanges(::conversationRevision, ::sharedRevision)

    fun write(conversationId: String) {
      last += 1uL
      conversations[conversationId] = last
    }

    fun writeShared() {
      last += 1uL
      shared = last
    }

    private fun conversationRevision(conversationId: String): ConversationRevision? =
      ConversationRevision(conversations[conversationId] ?: 0uL, shared).takeIf { isOpen }

    private fun sharedRevision(): ULong? = shared.takeIf { isOpen }
  }

  private companion object {
    const val OPEN = "1001"
    const val BUSY = "1002"
  }
}

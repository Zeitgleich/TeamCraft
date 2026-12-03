package de.zeitgleich.teamcraft.ui

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/** The open conversation reads again only when a change concerns it (issue #2533). */
@OptIn(ExperimentalCoroutinesApi::class)
class ConversationPassesTest {
  @Test
  fun aBusyChannelElsewhereDoesNotMakeTheOpenConversationReadAgain() = runBlocking {
    var full = 0
    var quick = 0
    // A thousand changes of another conversation: the open one's revision never moves.
    runConversationPasses(
      changes = (1..1_000).asFlow(),
      revisionOf = { Revision(conversation = 7, shared = 3) },
      fullPass = {
        full += 1
        true
      },
      quickPass = { quick += 1 },
    )
    assertEquals(1, full)
    assertEquals(999, quick)
  }

  @Test
  fun aChangeOfTheConversationOrOfWhatEveryScreenReadsReadsAgain() = runBlocking {
    val revisions = listOf(Revision(1, 1), Revision(1, 1), Revision(2, 1), Revision(2, 1), Revision(2, 2)).iterator()
    var full = 0
    runConversationPasses(
      changes = (1..5).asFlow(),
      revisionOf = { revisions.next() },
      fullPass = {
        full += 1
        true
      },
    )
    assertEquals(3, full)
  }

  @Test
  fun anUnknownRevisionOrAFailedReadReadsAgainOnTheNextChange() = runBlocking {
    val revisions = listOf(null, null, Revision(1, 1), Revision(1, 1), Revision(1, 1)).iterator()
    val outcomes = listOf(true, true, false, true).iterator()
    var full = 0
    runConversationPasses(
      changes = (1..5).asFlow(),
      revisionOf = { revisions.next() },
      fullPass = {
        full += 1
        outcomes.next()
      },
    )
    // Twice unknown, then a failed read of (1, 1), then one that kept it: the last change is skipped.
    assertEquals(4, full)
  }

  @Test
  fun theRevisionIsTakenBeforeTheReads() = runBlocking {
    var revision = Revision(1, 1)
    var full = 0
    runConversationPasses(
      changes = (1..3).asFlow(),
      revisionOf = { revision },
      fullPass = {
        full += 1
        // A write lands while the first pass reads: the next change reads what it wrote.
        if (full == 1) revision = Revision(2, 1)
        true
      },
    )
    assertEquals(2, full)
  }

  /** The reader came back to the newest messages: a full pass although nothing was written. */
  @Test
  fun aRereadReadsInFullThoughTheRevisionStayed() = runTest {
    val changes = MutableStateFlow(0)
    val rereads = MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    var full = 0
    var quick = 0
    backgroundScope.launch {
      runConversationPasses(
        changes = changes,
        revisionOf = { Revision(1, 1) },
        rereads = rereads,
        quickPass = { quick += 1 },
        fullPass = {
          full += 1
          true
        },
      )
    }
    runCurrent()
    assertEquals(1, rereads.subscriptionCount.value)
    changes.value = 1
    runCurrent()
    rereads.emit(Unit)
    runCurrent()
    changes.value = 2
    runCurrent()
    assertEquals(listOf(2, 2), listOf(full, quick))
  }

  /** Presence alone moved: the names are read, not everything; a full pass covers them. */
  @Test
  fun aPresenceMoveReadsOnlyTheNames() = runBlocking {
    val revisions = listOf(1, 1, 1, 2, 2).iterator()
    val presences = listOf(1, 2, 3, 4, 4).iterator()
    var full = 0
    var names = 0
    var quick = 0
    runConversationPasses(
      changes = (1..5).asFlow(),
      revisionOf = { revisions.next() },
      names = NamesPass({ presences.next() }) {
        names += 1
        true
      },
      quickPass = { quick += 1 },
      fullPass = {
        full += 1
        true
      },
    )
    // Full at 1, names at presence 2 and 3, full at revision 2 (with presence 4), quick at the last.
    assertEquals(listOf(2, 2, 3), listOf(full, names, quick))
  }

  @Test
  fun aFailedNamesPassReadsTheNamesAgain() = runBlocking {
    val presences = listOf(1, 2, 2, 2).iterator()
    val outcomes = listOf(false, true).iterator()
    var names = 0
    runConversationPasses(
      changes = (1..4).asFlow(),
      revisionOf = { 1 },
      names = NamesPass({ presences.next() }) {
        names += 1
        outcomes.next()
      },
      fullPass = { true },
    )
    // Read in full at presence 1; at 2 a names read fails, the next one keeps it, the last skips.
    assertEquals(2, names)
  }

  /** Asked while a pass runs, a reread isn't swallowed by that pass keeping its revision. */
  @Test
  fun aRereadAskedDuringAPassReadsAgainAfterIt() = runTest {
    val changes = MutableStateFlow(0)
    val rereads = MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    val gate = CompletableDeferred<Unit>()
    var full = 0
    backgroundScope.launch {
      runConversationPasses(changes = changes, revisionOf = { Revision(1, 1) }, rereads = rereads) {
        full += 1
        if (full == 1) gate.await()
        true
      }
    }
    runCurrent()
    assertEquals(1, rereads.subscriptionCount.value)
    rereads.emit(Unit)
    runCurrent()
    gate.complete(Unit)
    runCurrent()
    assertEquals(2, full)
  }

  private data class Revision(val conversation: Long, val shared: Long)
}

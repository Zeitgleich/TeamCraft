package de.zeitgleich.teamcraft.ui

import kotlinx.coroutines.flow.asFlow
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

/** The open conversation reads again only when a change concerns it (issue #2533). */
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

  private data class Revision(val conversation: Long, val shared: Long)
}

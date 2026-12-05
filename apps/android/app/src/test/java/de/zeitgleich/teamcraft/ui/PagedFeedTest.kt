package de.zeitgleich.teamcraft.ui

import de.zeitgleich.teamcraft.core.HistoryGap
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.MessageTail
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class PagedFeedTest {
  @Test
  fun theServerIsOnlyAskedOnceTheStoreHasNoMoreRows() {
    assertEquals(
      OlderState(hasOlder = true, isLoading = false, isFailed = false),
      olderState(hasLocalOlder = true, isReading = false, serverHistory = ServerHistory.FAILED),
    )
    assertEquals(
      OlderState(hasOlder = true, isLoading = false, isFailed = false),
      olderState(hasLocalOlder = false, isReading = false, serverHistory = ServerHistory.AVAILABLE),
    )
    assertEquals(
      OlderState(hasOlder = true, isLoading = true, isFailed = false),
      olderState(hasLocalOlder = false, isReading = false, serverHistory = ServerHistory.LOADING),
    )
  }

  @Test
  fun aFailureShowsAndTheBeginningEndsThePaging() {
    assertEquals(
      OlderState(hasOlder = false, isLoading = false, isFailed = true),
      olderState(hasLocalOlder = false, isReading = false, serverHistory = ServerHistory.FAILED),
    )
    assertEquals(
      OlderState(hasOlder = false, isLoading = false, isFailed = false),
      olderState(hasLocalOlder = false, isReading = false, serverHistory = ServerHistory.COMPLETE),
    )
  }

  @Test
  fun theFirstReadAsksForTheNewestPage() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      tail(message("5"))
    }
    feed.reread()
    assertEquals(listOf(null to 200), reads)
  }

  @Test
  fun rereadsAwayFromTheNewestKeepTheOldestRowShown() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      tail(message("5"), message("6"))
    }
    feed.reread()
    feed.isAtNewest = false
    feed.reread()
    assertEquals(listOf(null to 200, "5" to 0), reads)
  }

  /** A busy channel left open: each reread at the newest messages stays one page long (#2533). */
  @Test
  fun rereadsAtTheNewestStayOnePage() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      tail(message("5"), message("6"))
    }
    repeat(3) { feed.reread() }
    assertEquals(listOf(null to 200, null to 200, null to 200), reads)
  }

  @Test
  fun backAtTheNewestThePagedBackRowsGo() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      tail(message("5"))
    }
    feed.reread()
    feed.isAtNewest = false
    feed.older()
    feed.reread()
    feed.isAtNewest = true
    feed.reread()
    assertEquals(listOf(null to 200, "5" to 100, "5" to 0, null to 200), reads)
  }

  @Test
  fun pagingBackStartsFromTheOldestRowAndMovesIt() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    var oldest = "5"
    val feed = PagedFeed(firstPage = 200, pageBack = 100) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      tail(message(oldest)).also { oldest = "1" }
    }
    feed.reread()
    feed.older()
    feed.reread()
    assertEquals(listOf(null to 200, "5" to 100, "1" to 0), reads)
  }

  @Test
  fun aFailedReadKeepsTheAnchor() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    var fails = false
    val feed = PagedFeed(firstPage = 200, pageBack = 100) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      if (fails) null else tail(message("5"))
    }
    feed.reread()
    fails = true
    feed.older()
    fails = false
    feed.reread()
    assertEquals(listOf(null to 200, "5" to 100, "5" to 0), reads)
  }

  /** A search hit or link older than the first page: the first read reaches it, later ones keep it. */
  @Test
  fun aFeedOpenedAtAMessageReachesItAndKeepsItsRows() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val reaches = mutableListOf<Pair<String, Int>>()
    val reached = MessageTail(conversation = "c", messages = (1L..300L).map { message(it.toString()) }, hasOlder = true)
    val feed = PagedFeed(
      firstPage = 200,
      pageBack = 100,
      maybeFocus = "42",
      reach = { message, older ->
        reaches += message to older
        reached
      },
    ) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      tail(message("1"))
    }
    assertEquals(reached, feed.reread())
    feed.reread()
    assertEquals(listOf("42" to 100), reaches)
    assertEquals("anchored at the reached tail's oldest row, away from the newest", listOf("1" to 0), reads)
  }

  /** A message that is no row of the feed (a thread reply, not on this device) opens at the end. */
  @Test
  fun aFocusThatIsNoRowOpensAtTheNewestPage() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maybeFocus = "42", reach = { _, _ -> null }) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      tail(message("5"))
    }
    feed.reread()
    feed.reread()
    assertEquals(listOf(null to 200, null to 200), reads)
  }

  /** The message is among the newest: the feed stays at the newest, a reread is one page again. */
  @Test
  fun aFocusInTheFirstPageStaysAtTheNewest() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maybeFocus = "6", reach = { _, _ -> tail(message("5"), message("6")) }) { maybeOldest, older ->
      reads += maybeOldest?.id to older
      tail(message("5"))
    }
    feed.reread()
    feed.reread()
    assertEquals(listOf(null to 200), reads)
  }

  @Test
  fun aHoleNearTheScreenIsReadFromTheReadersSide() {
    // Rows counted from the newest: rows 10 to 20 are on screen.
    val below = HistoryGap(after = "3", index = 4, status = ServerHistory.AVAILABLE)
    assertEquals(GapRequest(below, GapEdge.OLDER), gapToFill(listOf(5 to below), bottomVisible = 10, topVisible = 20, ahead = 40))
    val above = below.copy(after = "7")
    assertEquals(GapRequest(above, GapEdge.NEWER), gapToFill(listOf(55 to above), bottomVisible = 10, topVisible = 20, ahead = 40))
    assertEquals("at the top of the screen", GapRequest(above, GapEdge.NEWER), gapToFill(listOf(20 to above), bottomVisible = 10, topVisible = 20, ahead = 40))
    assertEquals("too far", null, gapToFill(listOf(61 to above), bottomVisible = 10, topVisible = 20, ahead = 40))
  }

  @Test
  fun theOldestHoleNearByGoesFirstAndNoneWhileARequestIsOnItsWayOrFailed() {
    val older = HistoryGap(after = "3", index = 4, status = ServerHistory.AVAILABLE)
    val newer = older.copy(after = "9")
    assertEquals(GapRequest(older, GapEdge.NEWER), gapToFill(listOf(12 to newer, 30 to older), bottomVisible = 10, topVisible = 20, ahead = 40))
    for (status in listOf(ServerHistory.LOADING, ServerHistory.FAILED)) {
      assertEquals(null, gapToFill(listOf(15 to older.copy(status = status)), bottomVisible = 10, topVisible = 20, ahead = 40))
    }
  }

  private fun tail(vararg messages: Message) = MessageTail(conversation = "c", messages = messages.toList(), hasOlder = true)

  private fun message(id: String) = Message(id = id, conversation = "c", author = "a", sentAt = id.toLong(), body = "text $id")
}

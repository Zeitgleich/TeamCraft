package de.zeitgleich.teamcraft.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ShownSendsTest {
  @Test
  fun pendingIdMatchesTheCore() {
    // teamcraft-client-api `pending_message_id`: the first eight bytes, top bit cleared, bit 62 set.
    assertEquals(((0x0123456789abcdefL) or Message.PENDING_ID_BIT).toString(), ShownSends.pendingId("0123456789abcdef0011223344556677"))
    assertEquals(((0x7fffffffffffffffL) or Message.PENDING_ID_BIT).toString(), ShownSends.pendingId("ffffffffffffffff0000000000000000"))
    assertTrue(message(ShownSends.pendingId("ffffffffffffffff0000000000000000")).isPending)
  }

  @Test
  fun aShownRowFollowsTheTailUntilTheCoreListsIt() {
    val sends = ShownSends(now = { 1_000 })
    val shown = row(ShownSends.pendingId(CLIENT_ID))
    sends.show(shown)
    val tail = listOf(message("1"), message("2"))
    assertEquals(tail + shown.message, ShownSends.merged(tail, sends.all.value[HERE]))

    sends.settle(HERE, tail, extrasOf(tail), sends.read())
    assertEquals(listOf(shown), sends.all.value[HERE])
    // The core's row, under the same ID, replaces it in place.
    val fromCore = shown.message.copy(body = "from the core")
    sends.settle(HERE, tail + fromCore, extrasOf(tail + fromCore), sends.read())
    assertNull(sends.all.value[HERE])
    assertEquals(tail + fromCore, ShownSends.merged(tail + fromCore, listOf(shown)))
  }

  /** #2744: the server's row names the ID it was shown under; the feed must not list both (duplicate key). */
  @Test
  fun aRowTheServerTookIsCoveredByTheOneItWasShownUnder() {
    val sends = ShownSends(now = { 1_000 })
    val pending = ShownSends.pendingId(CLIENT_ID)
    val shown = row(pending)
    sends.show(shown)
    val fromServer = message("500").copy(maybePendingId = pending)
    val tail = listOf(message("1"), fromServer)

    assertEquals(tail, ShownSends.merged(tail, sends.all.value[HERE]))
    // The core's extras for the server's ID are not there yet: the shown ones are drawn for it.
    assertEquals(mapOf("500" to shown.extras), ShownSends.withShown(emptyMap(), listOf(shown), tail))

    sends.settle(HERE, tail, extrasOf(tail), sends.read())
    assertNull(sends.all.value[HERE])
  }

  @Test
  fun aReadAfterTheCoreTookItDropsTheRowUnderEitherId() {
    val sends = ShownSends(now = { 1_000 })
    val shown = row(ShownSends.pendingId(CLIENT_ID))
    sends.show(shown)
    // A read that began before the core had it keeps the row: its list may lack the message.
    val before = sends.read()
    sends.confirm(HERE, shown.message.id)
    sends.settle(HERE, emptyList(), emptyMap(), before)
    assertEquals(listOf(shown), sends.all.value[HERE])
    // The server took it before the next read: the core lists it under the server's ID.
    val fromServer = listOf(message("99"))
    sends.settle(HERE, fromServer, extrasOf(fromServer), sends.read())
    assertNull(sends.all.value[HERE])
  }

  @Test
  fun aListedRowStaysUntilTheCoreHasItsExtras() {
    // The server took the message between the core's two reads: the tail lists the pending ID,
    // the extras name the server's. The row's own quote and markers are drawn meanwhile.
    val sends = ShownSends(now = { 1_000 })
    val id = ShownSends.pendingId(CLIENT_ID)
    val shown = row(id, extras = MessageExtras(message = id, priority = "urgent"))
    sends.show(shown)
    sends.confirm(HERE, id)
    val tail = listOf(shown.message)
    sends.settle(HERE, tail, emptyMap(), sends.read())
    assertEquals(listOf(shown), sends.all.value[HERE])
    assertEquals("urgent", ShownSends.withShown(emptyMap(), sends.all.value[HERE])[id]?.priority)
    // The next read lists it under the server's ID, with its extras.
    val fromServer = listOf(message("99"))
    sends.settle(HERE, fromServer, extrasOf(fromServer), sends.read())
    assertNull(sends.all.value[HERE])
  }

  @Test
  fun aRefusedSendTakesItsRowBack() {
    val sends = ShownSends(now = { 1_000 })
    val shown = row(ShownSends.pendingId(CLIENT_ID))
    sends.show(shown)
    sends.withdraw(HERE, shown.message.id)
    assertNull(sends.all.value[HERE])
  }

  @Test
  fun aRowTheCoreNeverListsGoesAfterAWhile() {
    var now = 1_000L
    val sends = ShownSends(now = { now })
    sends.show(row(ShownSends.pendingId(CLIENT_ID)))
    now += ShownSends.MAX_SHOWN_MS + 1
    sends.settle(HERE, emptyList(), emptyMap(), sends.read())
    assertNull(sends.all.value[HERE])
  }

  @Test
  fun aThreadReplyShowsInItsThreadOnly() {
    val sends = ShownSends(now = { 1_000 })
    val thread = ShownSends.Place(CONVERSATION, THREAD)
    val reply = row(ShownSends.pendingId(CLIENT_ID), maybeThread = THREAD)
    sends.show(reply)
    assertEquals(thread, reply.place)
    assertNull(sends.all.value[HERE])
    // A read of the conversation doesn't list thread replies: it leaves the thread's row alone.
    sends.settle(HERE, emptyList(), emptyMap(), sends.read())
    assertEquals(listOf(reply), sends.all.value[thread])
    val fromCore = listOf(reply.message.copy(body = "from the core"))
    sends.settle(thread, fromCore, extrasOf(fromCore), sends.read())
    assertNull(sends.all.value[thread])
  }

  @Test
  fun aShownRowsExtrasHoldUntilTheCoresArrive() {
    val id = ShownSends.pendingId(CLIENT_ID)
    val quote = ReplyPreview(maybeMessage = "1", author = "8", excerpt = "the question")
    val shown = row(id, extras = MessageExtras(message = id, maybeReply = quote, priority = "urgent", wantsAcknowledgement = true))
    val older = mapOf("1" to MessageExtras(message = "1"))
    assertEquals(older + (id to shown.extras), ShownSends.withShown(older, listOf(shown)))
    // The core's extras for the same ID win at once.
    val fromCore = older + (id to MessageExtras(message = id, maybeReply = quote, priority = "urgent", sendState = "sent"))
    assertEquals(fromCore, ShownSends.withShown(fromCore, listOf(shown)))
    assertEquals(older, ShownSends.withShown(older, null))
  }

  @Test
  fun filesShowFromTheDraftWithTheirThumbnails() {
    val picture = draftItem("a", "image/jpeg", thumbnail = true)
    val document = draftItem("b", "application/pdf")
    val picked = PickedFile("a.jpg", "image/jpeg", "/staged/a", maybeDraft = DraftCopy("a", "/core/a"))
    val items = ShownSends.draftItemsOf(listOf(picked), listOf(document), listOf(picture, document))
    assertEquals(listOf(picture, document), items)
    val file = ShownSends.fileOf(CONVERSATION, "5", picture)
    assertEquals("uploading", file.transfer.state)
    assertEquals(picture.maybeThumbnail, file.maybeThumbnail)
    assertEquals("5", file.message)
  }

  @Test
  fun filesTheRowCantDrawYetWaitForTheCore() {
    val picked = PickedFile("a.jpg", "image/jpeg", "/staged/a", maybeDraft = DraftCopy("a", "/core/a"))
    // Not in the draft yet, or not attached to it yet.
    assertNull(ShownSends.draftItemsOf(listOf(picked), emptyList(), emptyList()))
    assertNull(ShownSends.draftItemsOf(listOf(picked.copy(maybeDraft = null)), emptyList(), emptyList()))
    // A picture or video without its thumbnail: the core's row draws a tile.
    assertNull(ShownSends.draftItemsOf(listOf(picked), emptyList(), listOf(draftItem("a", "image/jpeg"))))
    assertNull(ShownSends.draftItemsOf(emptyList(), listOf(draftItem("v", "video/mp4")), emptyList()))
    // A Live Photo's motion comes with the core's row only.
    val live = picked.copy(maybeMotion = PickedMotion("/staged/m", "video/mp4", 1_000))
    assertNull(ShownSends.draftItemsOf(listOf(live), emptyList(), listOf(draftItem("a", "image/jpeg", thumbnail = true))))
    // No files at all: nothing to wait for.
    assertEquals(emptyList<DraftFileItem>(), ShownSends.draftItemsOf(emptyList(), emptyList(), emptyList()))
  }

  private fun message(id: String, maybeThread: String? = null) =
    Message(id = id, conversation = CONVERSATION, author = "7", sentAt = 1_000, body = "hello", maybeThread = maybeThread)

  private fun extrasOf(tail: List<Message>) = tail.associate { it.id to MessageExtras(message = it.id) }

  private fun row(id: String, maybeThread: String? = null, extras: MessageExtras = MessageExtras(message = id)) =
    ShownSends.Row(message(id, maybeThread), extras)

  private fun draftItem(id: String, mediaType: String, thumbnail: Boolean = false) = DraftFileItem(
    id = id,
    fileName = "$id.file",
    mediaType = mediaType,
    sizeBytes = 1_234,
    maybeThumbnail = if (thumbnail) ImageBytes(byteArrayOf(1, 2, 3)) else null,
  )

  private companion object {
    const val CONVERSATION = "42"
    const val CLIENT_ID = "0123456789abcdef0011223344556677"
    const val THREAD = "17"
    val HERE = ShownSends.Place(CONVERSATION)
  }
}

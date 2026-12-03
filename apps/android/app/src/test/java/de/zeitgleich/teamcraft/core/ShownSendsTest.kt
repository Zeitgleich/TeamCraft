package de.zeitgleich.teamcraft.core

import org.junit.Assert.assertEquals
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
    val shown = message(ShownSends.pendingId(CLIENT_ID))
    sends.show(shown)
    val tail = listOf(message("1"), message("2"))
    assertEquals(tail + shown, ShownSends.merged(tail, sends.all.value[CONVERSATION]))

    sends.settle(CONVERSATION, tail, sends.read())
    assertEquals(listOf(shown), sends.all.value[CONVERSATION])
    // The core's row, under the same ID, replaces it in place.
    val fromCore = shown.copy(body = "from the core")
    sends.settle(CONVERSATION, tail + fromCore, sends.read())
    assertEquals(null, sends.all.value[CONVERSATION])
    assertEquals(tail + fromCore, ShownSends.merged(tail + fromCore, listOf(shown)))
  }

  @Test
  fun aReadAfterTheCoreTookItDropsTheRowUnderEitherId() {
    val sends = ShownSends(now = { 1_000 })
    val shown = message(ShownSends.pendingId(CLIENT_ID))
    sends.show(shown)
    // A read that began before the core had it keeps the row: its list may lack the message.
    val before = sends.read()
    sends.confirm(CONVERSATION, shown.id)
    sends.settle(CONVERSATION, emptyList(), before)
    assertEquals(listOf(shown), sends.all.value[CONVERSATION])
    // The server took it before the next read: the core lists it under the server's ID.
    sends.settle(CONVERSATION, listOf(message("99")), sends.read())
    assertEquals(null, sends.all.value[CONVERSATION])
  }

  @Test
  fun aRefusedSendTakesItsRowBack() {
    val sends = ShownSends(now = { 1_000 })
    val shown = message(ShownSends.pendingId(CLIENT_ID))
    sends.show(shown)
    sends.withdraw(CONVERSATION, shown.id)
    assertEquals(null, sends.all.value[CONVERSATION])
  }

  @Test
  fun aRowTheCoreNeverListsGoesAfterAWhile() {
    var now = 1_000L
    val sends = ShownSends(now = { now })
    sends.show(message(ShownSends.pendingId(CLIENT_ID)))
    now += ShownSends.MAX_SHOWN_MS + 1
    sends.settle(CONVERSATION, emptyList(), sends.read())
    assertEquals(null, sends.all.value[CONVERSATION])
  }

  private fun message(id: String) = Message(id = id, conversation = CONVERSATION, author = "7", sentAt = 1_000, body = "hello")

  private companion object {
    const val CONVERSATION = "42"
    const val CLIENT_ID = "0123456789abcdef0011223344556677"
  }
}

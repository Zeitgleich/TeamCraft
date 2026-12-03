package de.zeitgleich.teamcraft.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SendStateTest {
  @Test
  fun everyStateOfTheCoreMapsToItsIcon() {
    for ((wire, state) in listOf(
      "queued" to SendState.Queued,
      "sent" to SendState.Sent,
      "delivered" to SendState.Delivered,
      "read" to SendState.Read,
      "failed" to SendState.Failed,
    )) {
      assertEquals(state, SendState.shown(message(SERVER_ID), extras(SERVER_ID, wire)))
    }
  }

  @Test
  fun aStateOfANewerCoreShowsAsSent() {
    assertEquals(SendState.Sent, SendState.shown(message(SERVER_ID), extras(SERVER_ID, "bounced")))
  }

  @Test
  fun withoutExtrasThePendingBitDecides() {
    assertEquals(SendState.Queued, SendState.shown(message(PENDING_ID), null))
    assertEquals(SendState.Sent, SendState.shown(message(SERVER_ID), null))
  }

  @Test
  fun extrasOfAnotherMessageAreIgnored() {
    // The pending row's extras while the sent row already shows under its server ID.
    assertEquals(SendState.Sent, SendState.shown(message(SERVER_ID), extras(PENDING_ID, "queued")))
  }

  @Test
  fun theWireFieldsDecode() {
    val extras = WireJson.decodeFromString(
      MessageExtras.serializer(),
      """{"message":"9","send_state":"queued","send_wait":{"reason":"rate_limited","retry_at_ms":1000}}""",
    )
    assertEquals("queued", extras.sendState)
    assertEquals(SendWait(reason = "rate_limited", retryAtMs = 1000), extras.sendWait)
  }

  @Test
  fun onlyThePlainTickIsNotWorthALine() {
    assertFalse(SendState.Sent.isWorthALine)
    assertTrue(SendState.Queued.isWorthALine)
    assertTrue(SendState.Delivered.hasDoubleTick && SendState.Read.hasDoubleTick)
    assertFalse(SendState.Sent.hasDoubleTick)
  }

  private fun message(id: String) = Message(id = id, conversation = "42", author = "7", sentAt = 1_000, body = "hello")

  private fun extras(id: String, state: String) = MessageExtras(message = id, sendState = state)

  private companion object {
    const val SERVER_ID = "9"
    val PENDING_ID = (9L or Message.PENDING_ID_BIT).toString()
  }
}

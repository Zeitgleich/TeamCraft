package de.zeitgleich.teamcraft.calls

import de.zeitgleich.teamcraft.notifications.NotificationPrivacy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.teamcraft_ffi.NotificationContent

class IncomingRingTest {
  @Test
  fun aDismissOfThisCallEndsTheRing() {
    assertTrue(ring(maybeCallId = "7").isEndedBy("7"))
  }

  @Test
  fun aLateDismissOfAnotherCallDoesNotSilenceANewRing() {
    assertFalse(ring(maybeCallId = "8").isEndedBy("7"))
  }

  @Test
  fun aGatewayRingIsNotEndedByAPushDismiss() {
    assertFalse(ring(maybeCallId = null).isEndedBy("7"))
  }

  @Test
  fun aPushForTheRingingConversationAddsTheCallId() {
    assertEquals("7", ring(maybeCallId = null).merged(ring(maybeCallId = "7"))?.maybeCallId)
  }

  @Test
  fun aRingOfAnotherConversationDoesNotMerge() {
    assertNull(ring(maybeCallId = null).merged(ring(maybeCallId = "7", conversationId = "2")))
  }

  @Test
  fun aVerifiedReportOfTheSameRingVerifiesIt() {
    val unverified = ring(maybeCallId = "7", isVerified = false)
    assertTrue(unverified.merged(ring(maybeCallId = null))?.isVerified == true)
    assertFalse(unverified.merged(ring(maybeCallId = "7", isVerified = false))?.isVerified == true)
  }

  @Test
  fun withoutNamesTheAppStandsForTheCaller() {
    for (allowed in NotificationContent.entries) {
      for (isAppLockOn in listOf(false, true)) {
        val shown = ring(maybeCallId = "7").limitedTo(NotificationPrivacy.of(allowed, isAppLockOn, isVerified = true), "TeamCraft")
        val isNamed = allowed != NotificationContent.NOTHING
        assertEquals(if (isNamed) "planning" else "TeamCraft", shown.displayName)
        assertEquals(if (isNamed) "Alice" else null, shown.maybeCallerName)
        assertEquals("7", shown.maybeCallId)
      }
    }
  }

  private fun ring(maybeCallId: String?, conversationId: String = "1", isVerified: Boolean = true) =
    IncomingRing(conversationId, maybeCallId, displayName = "planning", maybeCallerName = "Alice", isVerified = isVerified)
}

package de.zeitgleich.teamcraft.notifications

import de.zeitgleich.teamcraft.core.AttentionChange
import de.zeitgleich.teamcraft.core.RowChange
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.teamcraft_ffi.AttentionRow
import uniffi.teamcraft_ffi.RowBadge
import uniffi.teamcraft_ffi.RowBadgeTone

class ReadTransitionsTest {
  @Test
  fun aShownConversationThatWasUnreadAndIsReadNowGoes() {
    assertEquals(setOf("1"), ReadTransitions.becameRead(listOf(RowChange(row("1", 2), row("1", 0))), shown = setOf("1")))
  }

  @Test
  fun aConversationNeverSeenUnreadStays() {
    // The store may not have the pushed message yet.
    assertEquals(emptySet<String>(), ReadTransitions.becameRead(listOf(RowChange(null, row("1", 0))), shown = setOf("1")))
    assertEquals(emptySet<String>(), ReadTransitions.becameRead(listOf(RowChange(row("1", 0), row("1", 0))), shown = setOf("1")))
  }

  @Test
  fun stillUnreadOrNotShownStays() {
    val changes = listOf(RowChange(row("1", 2), row("1", 1)), RowChange(row("2", 1), row("2", 0)))
    assertEquals(emptySet<String>(), ReadTransitions.becameRead(changes, shown = setOf("1")))
  }

  @Test
  fun everythingReadEndsTheUnopenedNote() {
    assertTrue(ReadTransitions.isAllRead(AttentionChange(emptyList(), wasAnyUnread = true, isAnyUnread = false)))
    // Nothing was unread before (a fresh start), or something still is.
    assertFalse(ReadTransitions.isAllRead(AttentionChange(emptyList(), wasAnyUnread = false, isAnyUnread = false)))
    assertFalse(ReadTransitions.isAllRead(AttentionChange(emptyList(), wasAnyUnread = true, isAnyUnread = true)))
  }

  private fun row(id: String, unread: Int): AttentionRow = AttentionRow(
    conversationId = id,
    maybeBadge = if (unread > 0) RowBadge(count = unread.toUInt(), label = unread.toString(), tone = RowBadgeTone.QUIET) else null,
    isUnread = unread > 0,
    isMuted = false,
  )
}

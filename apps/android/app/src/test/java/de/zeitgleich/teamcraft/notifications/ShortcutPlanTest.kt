package de.zeitgleich.teamcraft.notifications

import org.junit.Assert.assertEquals
import org.junit.Test

class ShortcutPlanTest {
  @Test
  fun nothingChangesWhileNamesAreAllowedAndTheConversationsAreThere() {
    assertEquals(ShortcutPlan(), shortcutPlan(listOf(offered("1"), pinned("2")), isAllowed = true, maybeListed = setOf("1", "2")))
  }

  @Test
  fun hiddenNamesTakeEveryShortcut() {
    val plan = shortcutPlan(listOf(offered("1"), pinned("2")), isAllowed = false, maybeListed = setOf("1", "2"))
    assertEquals(ShortcutPlan(remove = listOf("1", "2"), disable = listOf("2")), plan)
  }

  @Test
  fun aConversationThatWasLeftGoesAndTheOthersStay() {
    val plan = shortcutPlan(listOf(offered("1"), offered("2"), pinned("3")), isAllowed = true, maybeListed = setOf("1"))
    assertEquals(ShortcutPlan(remove = listOf("2", "3"), disable = listOf("3")), plan)
  }

  @Test
  fun aClosedCoreTakesNothingAwayButTheRulesStillDo() {
    val shown = listOf(offered("1"), switchedOff("2"))
    assertEquals(ShortcutPlan(), shortcutPlan(shown, isAllowed = true, maybeListed = null))
    assertEquals(ShortcutPlan(remove = listOf("1")), shortcutPlan(shown, isAllowed = false, maybeListed = null))
  }

  @Test
  fun aPinnedShortcutComesBackOnlyForAConversationThatIsThere() {
    val shown = listOf(switchedOff("1"), switchedOff("2"))
    assertEquals(ShortcutPlan(restore = listOf("1")), shortcutPlan(shown, isAllowed = true, maybeListed = setOf("1")))
  }

  @Test
  fun aPinnedShortcutIsSwitchedOffOnce() {
    assertEquals(ShortcutPlan(), shortcutPlan(listOf(switchedOff("1")), isAllowed = false, maybeListed = null))
  }

  private fun offered(id: String) = ShownShortcut(id, isPinned = false)

  private fun pinned(id: String) = ShownShortcut(id, isPinned = true)

  private fun switchedOff(id: String) = ShownShortcut(id, isPinned = true, isEnabled = false)
}

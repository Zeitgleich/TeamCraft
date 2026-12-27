package de.zeitgleich.teamcraft.notifications

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.teamcraft_ffi.NotificationContent

class NotificationPrivacyTest {
  @Test
  fun theAppLockShowsTheSenderOnlyWithoutActionsOrShortcut() {
    val locked = NotificationPrivacy.of(NotificationContent.CONTENT, isAppLockOn = true, isVerified = true)
    assertEquals(NotificationContent.SENDER_ONLY, locked.content)
    assertTrue(locked.showsNames)
    assertFalse(locked.showsContent)
    assertFalse(locked.offersActions)
    assertFalse(locked.pushesShortcut)
    // The app lock never shows more than the setting.
    val nothing = NotificationPrivacy.of(NotificationContent.NOTHING, isAppLockOn = true, isVerified = true)
    assertEquals(NotificationContent.NOTHING, nothing.content)
  }

  @Test
  fun byDefaultTheNotificationShowsEverythingAndActsWhenVerified() {
    val verified = NotificationPrivacy.of(NotificationContent.CONTENT, isAppLockOn = false, isVerified = true)
    assertTrue(verified.showsContent && verified.offersActions && verified.pushesShortcut)
    val unverified = NotificationPrivacy.of(NotificationContent.CONTENT, isAppLockOn = false, isVerified = false)
    assertTrue(unverified.showsContent)
    assertFalse(unverified.offersActions)
  }

  @Test
  fun senderOnlyKeepsActionsAndNothingDropsThem() {
    val sender = NotificationPrivacy.of(NotificationContent.SENDER_ONLY, isAppLockOn = false, isVerified = true)
    assertFalse(sender.showsContent)
    assertTrue(sender.showsNames && sender.offersActions && sender.pushesShortcut)
    val nothing = NotificationPrivacy.of(NotificationContent.NOTHING, isAppLockOn = false, isVerified = true)
    assertFalse(nothing.showsNames || nothing.offersActions || nothing.pushesShortcut)
  }

  @Test
  fun aNotificationShowsNoMoreThanTheDeviceAndTheWorkspaceAllow() {
    val content = NotificationContent.CONTENT
    val sender = NotificationContent.SENDER_ONLY
    val nothing = NotificationContent.NOTHING
    fun shown(device: NotificationContent, maybeWorkspace: NotificationContent?, isAppLockOn: Boolean = false) =
      NotificationPrivacy.of(NotificationPrivacy.allowed(device, maybeWorkspace), isAppLockOn, isVerified = true).content
    for (device in listOf(content, sender, nothing)) {
      assertEquals(device, shown(device, content))
      assertEquals(if (device == nothing) nothing else sender, shown(device, sender))
      assertEquals(nothing, shown(device, nothing))
      // The policy can't be read: the strictest.
      assertEquals(nothing, shown(device, null))
    }
    assertEquals(sender, shown(content, content, isAppLockOn = true))
    assertEquals(nothing, shown(content, nothing, isAppLockOn = true))
  }

  @Test
  fun onlyWhatShowsMoreThanIsAllowedNowIsTakenDown() {
    for (shown in NotificationContent.entries) {
      for (allowed in NotificationContent.entries) {
        assertEquals("$shown under $allowed", shown < allowed, NotificationLimits.showsMore(shown.ordinal, allowed))
      }
    }
  }

  @Test
  fun theStoredSettingDefaultsToContentAndFailsClosed() {
    assertEquals(NotificationContent.CONTENT, NotificationContentPrefs.parse(null))
    assertEquals(NotificationContent.SENDER_ONLY, NotificationContentPrefs.parse("SENDER_ONLY"))
    assertEquals(NotificationContent.NOTHING, NotificationContentPrefs.parse("SOMETHING_NEWER"))
  }

  @Test
  fun theSummaryListsNamesOnlyWhenNamesShow() {
    val conversations = listOf(
      ConversationNotification(conversationId = "1", maybeTitle = "Project A", lines = listOf(line("Alice"))),
      ConversationNotification(conversationId = "2", lines = listOf(line("Bob"))),
    )
    val locked = NotificationPrivacy.of(NotificationContent.CONTENT, isAppLockOn = true, isVerified = false)
    assertEquals(listOf("Project A", "Bob"), NotificationPrivacy.summaryLines(locked, conversations))
    val nothing = NotificationPrivacy.of(NotificationContent.NOTHING, isAppLockOn = false, isVerified = false)
    assertEquals(emptyList<String>(), NotificationPrivacy.summaryLines(nothing, conversations))
  }

  private fun line(sender: String) = NotificationLine(
    maybeMessageId = "100",
    maybeSenderKey = "user-$sender",
    senderName = sender,
    text = "secret text",
    sentAtMs = 1,
  )
}

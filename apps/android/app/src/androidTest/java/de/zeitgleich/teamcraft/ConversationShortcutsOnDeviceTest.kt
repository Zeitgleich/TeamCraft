package de.zeitgleich.teamcraft

import android.content.Context
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import de.zeitgleich.teamcraft.notifications.AvatarCache
import de.zeitgleich.teamcraft.notifications.ConversationShortcut
import de.zeitgleich.teamcraft.notifications.ConversationShortcuts
import de.zeitgleich.teamcraft.notifications.NotificationContentPrefs
import de.zeitgleich.teamcraft.security.AppLockPrefs
import de.zeitgleich.teamcraft.ui.CoreRetryRounds
import de.zeitgleich.teamcraft.ui.PictureRetries
import de.zeitgleich.teamcraft.ui.ShareShortcuts
import de.zeitgleich.teamcraft.ui.VersionedPictureCache
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.teamcraft_ffi.ConversationItem
import uniffi.teamcraft_ffi.ConversationKind
import uniffi.teamcraft_ffi.NotificationContent
import uniffi.teamcraft_ffi.TeamCraft

/** What the system's shortcut service really has, as the rules and the conversations change (#208). */
@RunWith(AndroidJUnit4::class)
class ConversationShortcutsOnDeviceTest {
  private val context: Context = InstrumentationRegistry.getInstrumentation().targetContext
  private val contentPrefs = NotificationContentPrefs(context)
  private var listed = listOf(item("101", "planning"), item("102", "release"))
  private val shortcuts = shortcuts()

  @Before
  fun allowNames() {
    AppLockPrefs.prefs(context).setEnabled(false)
    contentPrefs.update(NotificationContent.CONTENT)
    contentPrefs.updateWorkspace(NotificationContent.CONTENT)
    shortcuts.clear()
  }

  @After
  fun forget() {
    AppLockPrefs.prefs(context).setEnabled(false)
    contentPrefs.update(NotificationContent.CONTENT)
    contentPrefs.forgetWorkspace()
    shortcuts.clear()
  }

  @Test
  fun offeredConversationsAreShareTargetsAndCarryOnlyTheirNames() = runBlocking {
    offer()
    val shown = shown()
    assertEquals(setOf("planning", "release"), shown.map { it.shortLabel.toString() }.toSet())
    assertTrue(shown.all { it.categories?.contains(ShareShortcuts.CATEGORY) == true && it.longLabel == null })
  }

  @Test
  fun theAppLockTakesTheNamesAwayAndGivesThemBack() = runBlocking {
    offer()
    AppLockPrefs.prefs(context).setEnabled(true)
    shortcuts.refresh()
    assertEquals(emptyList<String>(), shownIds())
    offer()
    assertEquals(emptyList<String>(), shownIds())
    AppLockPrefs.prefs(context).setEnabled(false)
    shortcuts.refresh()
    assertEquals(listOf("101", "102"), shownIds())
  }

  @Test
  fun aPolicyThatHidesNamesTakesThemAway() = runBlocking {
    offer()
    contentPrefs.updateWorkspace(NotificationContent.NOTHING)
    shortcuts.refresh()
    assertEquals(emptyList<String>(), shownIds())
    // Nor does a notification bring one back.
    shortcuts.push(ConversationShortcut("101", "planning"))
    assertEquals(emptyList<String>(), shownIds())
  }

  @Test
  fun aConversationThatWasLeftGoes() = runBlocking {
    offer()
    listed = listed.drop(1)
    shortcuts.refresh()
    assertEquals(listOf("102"), shownIds())
  }

  @Test
  fun signingOutTakesAll() = runBlocking {
    offer()
    shortcuts.clear()
    assertEquals(emptyList<String>(), shownIds())
    // What was offered before doesn't come back for the next account.
    shortcuts.refresh()
    assertEquals(emptyList<String>(), shownIds())
  }

  private suspend fun offer() = shortcuts.offer(listed.map { ConversationShortcut.of(it, notesTitle = "Notes") })

  private fun shownIds(): List<String> = shown().map { it.id }.sorted()

  private fun shown(): List<ShortcutInfoCompat> =
    ShortcutManagerCompat.getShortcuts(context, ShortcutManagerCompat.FLAG_MATCH_DYNAMIC or ShortcutManagerCompat.FLAG_MATCH_CACHED)
      .filter { shortcut -> shortcut.id.all(Char::isDigit) }

  private fun shortcuts(): ConversationShortcuts {
    val scope = CoroutineScope(Dispatchers.Default)
    val retries = PictureRetries(scope, MutableStateFlow(true), CoreRetryRounds())
    val noCore: suspend () -> TeamCraft = { error("no core in this test") }
    return ConversationShortcuts(
      context,
      contentPrefs,
      AvatarCache(context, noCore, retries),
      VersionedPictureCache.channels(context, noCore, retries),
      listedItems = { ids -> listed.filter { it.id in ids } },
      scope = scope,
    )
  }

  private fun item(id: String, name: String) = ConversationItem(
    id = id,
    maybeSpaceId = null,
    maybeSpaceName = null,
    kind = ConversationKind.PRIVATE,
    name = name,
    topic = "",
    unreadCount = 0u,
    mentionCount = 0u,
    isFavorite = false,
    isMuted = false,
    canPost = true,
  )
}

package de.zeitgleich.teamcraft.notifications

import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.core.app.Person
import androidx.core.content.LocusIdCompat
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.ui.MainActivity
import de.zeitgleich.teamcraft.ui.ShareShortcuts
import de.zeitgleich.teamcraft.ui.VersionedPictureCache
import de.zeitgleich.teamcraft.ui.listName
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.teamcraft_ffi.ConversationItem

/**
 * The conversations the system knows by name: a shortcut each, for the share sheet's direct targets
 * and the app icon's menu ([ShareShortcuts], #829, #2061) and for the notifications Android shows as
 * conversations ([MessageNotifier]). A shortcut's ID is the conversation's, so both write the same one.
 *
 * What the system gets is the conversation's name and its picture, never a message; it shows them
 * outside the app, on the launcher and in every app's share sheet. So the names follow the rules of
 * the notifications ([NotificationPrivacy.pushesShortcut]): none while the app lock is on, or while
 * the device's setting or the workspace policy hides names. When a rule changes, and when a
 * conversation is gone from this device, the shortcuts go too ([shortcutPlan]); at the end of the
 * session all of them do. A shortcut the user pinned to the home screen can't be taken away by an
 * app: it loses its name and picture and is switched off, and comes back once the rules allow it.
 */
class ConversationShortcuts(
  private val context: Context,
  private val contentPrefs: NotificationContentPrefs,
  private val avatars: AvatarCache,
  /** The channels' own pictures, the same as the chat list shows (#1956). */
  private val channelPictures: VersionedPictureCache,
  /** The entries of the conversations this device lists among the IDs asked for. */
  private val listedItems: suspend (List<String>) -> List<ConversationItem>,
  private val scope: CoroutineScope,
) {
  /** What was offered last, for when the rules allow names again; guarded by [lock]. */
  private var offered = emptyList<ConversationShortcut>()

  /** Whether the rules kept [offered] from the system; guarded by [lock]. */
  private var isHeldBack = false

  /** One change of the system's shortcuts at a time: none is pushed while they are being removed. */
  private val lock = Any()

  /**
   * Follows the rules at once, and the conversations while the app is in the foreground (`changes`
   * of the store) and after each push (`pushes`, the count of handled wake-ups), at most every
   * [LISTED_SPACING_MS]: a check reads only the few conversations that have a shortcut.
   */
  fun start(changes: Flow<Long>, pushes: Flow<Long>) {
    // The first value counts: a rule may have changed while the process was gone.
    scope.launch { contentPrefs.allowed.collect { refresh() } }
    scope.launch { pushes.drop(1).conflate().collect { refreshSpaced() } }
    scope.launch(Dispatchers.Main) {
      ProcessLifecycleOwner.get().lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
        changes.conflate().collect { refreshSpaced() }
      }
    }
  }

  /** Offers [targets] in the share sheet, in this order; nothing while the rules hide names. */
  suspend fun offer(targets: List<ConversationShortcut>): Unit = withContext(Dispatchers.IO) {
    synchronized(lock) {
      offered = targets
      pushOffered()
    }
  }

  /** Pushes the shortcut of a notification; the caller is off the main thread. */
  fun push(shortcut: ConversationShortcut, maybePerson: Person? = null) {
    synchronized(lock) {
      if (contentPrefs.privacy().pushesShortcut) pushNow(shortcut, maybePerson)
    }
  }

  /** The app lock was switched, or something else the rules read without a flow of its own. */
  suspend fun refresh(): Unit = withContext(Dispatchers.IO) {
    val shown = shown()
    val isAllowed = contentPrefs.privacy().pushesShortcut
    val maybeListed = if (isAllowed && shown.isNotEmpty()) listed(shown.map { it.id }) else null
    synchronized(lock) {
      // Asked again: a rule may have changed while the core was read.
      val plan = shortcutPlan(shown, contentPrefs.privacy().pushesShortcut, maybeListed?.keys)
      take(plan)
      plan.restore.mapNotNull { maybeListed?.get(it) }.forEach(::restore)
      if (isHeldBack) pushOffered()
    }
  }

  /** The session ended: the system forgets every conversation. Off the main thread. */
  fun clear() {
    synchronized(lock) {
      offered = emptyList()
      isHeldBack = false
      take(shortcutPlan(shown(), isAllowed = false, maybeListed = null))
      // The app's own shortcuts too: signed out, they lead nowhere.
      guarded("removed") { ShortcutManagerCompat.removeAllDynamicShortcuts(context) }
    }
  }

  private suspend fun refreshSpaced() {
    refresh()
    delay(LISTED_SPACING_MS)
  }

  private fun pushOffered() {
    isHeldBack = !contentPrefs.privacy().pushesShortcut
    if (isHeldBack) return
    offered.filter { it.label.isNotBlank() }.take(ShareShortcuts.MAX_TARGETS).forEachIndexed { index, target ->
      pushNow(target, maybeRank = ShareShortcuts.FIRST_CONVERSATION_RANK + index)
    }
  }

  private fun pushNow(shortcut: ConversationShortcut, maybePerson: Person? = null, maybeRank: Int? = null) {
    val info = builder(shortcut.id, shortcut.label.ifBlank { context.getString(R.string.app_name) }, icon(shortcut))
      .apply { maybePerson?.let(::setPerson) }
      .apply { maybeRank?.let(::setRank) }
      .build()
    // Rate-limited or refused: the picker still offers the conversation, a notification still shows.
    guarded("pushed") { ShortcutManagerCompat.pushDynamicShortcut(context, info) }
  }

  private fun take(plan: ShortcutPlan) {
    if (plan.remove.isNotEmpty()) guarded("removed") { ShortcutManagerCompat.removeLongLivedShortcuts(context, plan.remove) }
    if (plan.disable.isEmpty()) return
    val nameless = plan.disable.map { id ->
      builder(id, context.getString(R.string.app_name), IconCompat.createWithResource(context, R.mipmap.ic_launcher)).build()
    }
    guarded("renamed") { ShortcutManagerCompat.updateShortcuts(context, nameless) }
    guarded("disabled") {
      ShortcutManagerCompat.disableShortcuts(context, plan.disable, context.getString(R.string.shortcut_conversation_unavailable))
    }
  }

  /** A pinned shortcut that was switched off gets its name and picture back. */
  private fun restore(item: ConversationItem) {
    val shortcut = ConversationShortcut.of(item, context.getString(R.string.notes_title))
    val info = builder(shortcut.id, shortcut.label.ifBlank { return }, icon(shortcut)).build()
    guarded("enabled") { ShortcutManagerCompat.enableShortcuts(context, listOf(info)) }
    guarded("renamed") { ShortcutManagerCompat.updateShortcuts(context, listOf(info)) }
  }

  private fun builder(id: String, label: String, icon: IconCompat) = ShortcutInfoCompat.Builder(context, id)
    .setShortLabel(label)
    .setLongLived(true)
    .setLocusId(LocusIdCompat(id))
    .setCategories(setOf(ShareShortcuts.CATEGORY))
    .setIcon(icon)
    .setIntent(
      Intent(context, MainActivity::class.java)
        .setAction(Intent.ACTION_VIEW)
        .putExtra(MainActivity.EXTRA_CONVERSATION_ID, id)
        .putExtra(MainActivity.EXTRA_LAUNCH_TOKEN, LaunchToken.of(context)),
    )

  /**
   * A person's picture for a one-to-one chat, the channel's own picture for a channel (#1956), else
   * the generated avatar. Only what this device already has: nothing is fetched for it.
   */
  private fun icon(shortcut: ConversationShortcut): IconCompat {
    val maybeChannel = shortcut.maybeImageVersion
      ?.let { version -> channelPictures.maybeBitmap(shortcut.id, version) }
      ?.let { IconCompat.createWithBitmap(AvatarCache.circle(it)) }
    return shortcut.maybePersonKey?.let(avatars::maybeIcon)
      ?: maybeChannel
      ?: PersonIcons.of(shortcut.maybePersonKey ?: shortcut.id, shortcut.label)
  }

  /** The conversation shortcuts the system has: offered, kept for a notification or pinned. */
  private fun shown(): List<ShownShortcut> = runCatching {
    ShortcutManagerCompat.getShortcuts(context, SHOWN_FLAGS)
      .filter { LaunchToken.isConversationId(it.id) }
      .map { ShownShortcut(it.id, isPinned = it.isPinned, isEnabled = it.isEnabled) }
  }.getOrDefault(emptyList())

  /** Which of [ids] this device still lists; `null` when the core can't say (it is closed). */
  private suspend fun listed(ids: List<String>): Map<String, ConversationItem>? =
    runCatching { listedItems(ids) }.getOrNull()?.associateBy { it.id }

  private inline fun guarded(what: String, change: () -> Unit) {
    try {
      change()
    } catch (failure: Exception) {
      // The type only: a name never goes to the log.
      Log.w(TAG, "conversation shortcuts not $what: ${failure.javaClass.simpleName}")
    }
  }

  private companion object {
    const val TAG = "Shortcuts"
    const val LISTED_SPACING_MS = 5_000L
    const val SHOWN_FLAGS =
      ShortcutManagerCompat.FLAG_MATCH_DYNAMIC or ShortcutManagerCompat.FLAG_MATCH_CACHED or ShortcutManagerCompat.FLAG_MATCH_PINNED
  }
}

/** A conversation as the system shows it: the name and what its picture is found by. */
data class ConversationShortcut(
  val id: String,
  val label: String,
  /** The other person of a one-to-one chat. */
  val maybePersonKey: String? = null,
  /** The version of the channel's own picture. */
  val maybeImageVersion: String? = null,
) {
  companion object {
    fun of(item: ConversationItem, notesTitle: String) =
      ConversationShortcut(item.id, item.listName(notesTitle), item.maybePeerId, item.maybeImageVersion)
  }
}

/** A conversation shortcut the system has now. */
data class ShownShortcut(val id: String, val isPinned: Boolean, val isEnabled: Boolean = true)

/** What has to change about the shortcuts the system has, by conversation ID. */
data class ShortcutPlan(
  /** Taken from the share sheet, the app icon's menu and the notifications' cache. */
  val remove: List<String> = emptyList(),
  /** Pinned by the user, so they can only lose their name and be switched off. */
  val disable: List<String> = emptyList(),
  /** Pinned and switched off before, allowed again. */
  val restore: List<String> = emptyList(),
)

/**
 * Which of the [shown] shortcuts may stay: none unless the rules allow names ([isAllowed]), else
 * those of the conversations this device lists. [maybeListed] is `null` while the core can't say:
 * then only the rules decide.
 */
fun shortcutPlan(shown: List<ShownShortcut>, isAllowed: Boolean, maybeListed: Set<String>?): ShortcutPlan {
  val (staying, going) = shown.partition { isAllowed && (maybeListed == null || it.id in maybeListed) }
  return ShortcutPlan(
    remove = going.filter { it.isEnabled }.map { it.id },
    disable = going.filter { it.isPinned && it.isEnabled }.map { it.id },
    // Only a conversation that is known to be there: its name is read from the core.
    restore = staying.filter { it.isPinned && !it.isEnabled && maybeListed != null }.map { it.id },
  )
}

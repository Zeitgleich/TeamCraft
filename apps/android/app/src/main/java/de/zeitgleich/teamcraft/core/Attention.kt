package de.zeitgleich.teamcraft.core

import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.teamcraft_ffi.AttentionRow
import uniffi.teamcraft_ffi.AttentionTotals

/**
 * What the core says needs the user's attention (docs/unread-model.md §4.5): the totals of the tab
 * bar and the app badge, and each conversation's row. The core keeps both per changed conversation,
 * so a read costs what changed; the app counts nothing itself.
 *
 * Read while the app is in the foreground, at the store's paced changes. In the background nothing
 * is read on a change (no pass while nobody looks, robustness.md "Performance and resources"): a
 * push sets the badge from the core itself, and each handled push is read once, for the widget.
 */
class Attention(
  private val core: CoreRepository,
  private val scope: CoroutineScope,
) {
  private val totalsState = MutableStateFlow<AttentionTotals?>(null)
  private val rowsState = MutableStateFlow<Map<String, AttentionRow>>(emptyMap())
  private val changes = MutableSharedFlow<AttentionChange>(extraBufferCapacity = 8, onBufferOverflow = BufferOverflow.DROP_OLDEST)
  private val readLock = Mutex()

  /** The account the rows were read for ([CoreRepository.accountGeneration]) and where they stand. */
  private var readAccount = -1L
  private var revision = 0uL

  /** How many rows show a number, kept per changed row. */
  private var badged = 0

  /** The totals as last read; `null` before the first read and after an account change. */
  val totals: StateFlow<AttentionTotals?> = totalsState

  /** Every conversation's row as last read, by conversation ID. */
  val rows: StateFlow<Map<String, AttentionRow>> = rowsState

  /** The rows each read found changed, with what they were before. */
  val changed: SharedFlow<AttentionChange> = changes

  /**
   * Follows the store while the process is in the foreground (any activity started), and reads
   * once after each push `pushes` counts (the push handler's count of handled wake-ups).
   */
  fun start(pushes: Flow<Long>) {
    scope.launch { pushes.drop(1).collect { read() } }
    scope.launch(Dispatchers.Main) {
      ProcessLifecycleOwner.get().lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
        // The first value is the store as it stands on coming to the foreground: read it at once.
        core.storeChanges.paced.collect { withContext(Dispatchers.Default) { read() } }
      }
    }
  }

  private suspend fun read() = readLock.withLock {
    val account = core.accountGeneration.value
    // Signed out or the store not readable: what was read stays until the next change.
    val open = runCatching { core.core() }.getOrNull() ?: return@withLock
    if (account != readAccount) {
      readAccount = account
      revision = 0uL
      badged = 0
      rowsState.value = emptyMap()
      totalsState.value = null
    }
    val totals = runCatching { open.attentionTotals() }.getOrNull() ?: return@withLock
    val since = runCatching { open.summariesSince(revision) }.getOrNull() ?: return@withLock
    revision = since.revision
    val before = rowsState.value
    val wasAnyUnread = badged > 0
    val rowChanges = since.rows.map { RowChange(maybeBefore = before[it.conversationId], after = it) }
    for (change in rowChanges) {
      if (change.maybeBefore?.maybeBadge != null) badged--
      if (change.after.maybeBadge != null) badged++
    }
    rowsState.value = before + since.rows.associateBy { it.conversationId }
    totalsState.value = totals
    if (rowChanges.isNotEmpty()) {
      changes.tryEmit(AttentionChange(rowChanges, wasAnyUnread = wasAnyUnread, isAnyUnread = badged > 0))
    }
  }
}

/** What one read of [Attention] found changed. */
data class AttentionChange(
  val rows: List<RowChange>,
  /** Some row showed a number before the read. */
  val wasAnyUnread: Boolean,
  /** Some row shows a number after it. */
  val isAnyUnread: Boolean,
)

/** A conversation's row before (`null`: not read yet) and after a read. */
data class RowChange(val maybeBefore: AttentionRow?, val after: AttentionRow)

package de.zeitgleich.teamcraft.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import uniffi.teamcraft_ffi.StoreMoveListener

/**
 * The one-time move of the local store to SQLCipher (store plan S3, docs/unread-model.md §9): the
 * core tells how far it got while it opens the store, the loading screen shows it. Called on the
 * core's opening thread; only notes the value.
 */
object StoreMoves : StoreMoveListener {
  private val state = MutableStateFlow<Int?>(null)

  /** Percent done while a move runs, `null` otherwise. */
  val percent: StateFlow<Int?> = state

  override fun onStoreMove(maybePercent: UByte?) {
    state.value = maybePercent?.toInt()
  }
}

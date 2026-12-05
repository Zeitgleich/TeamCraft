package de.zeitgleich.teamcraft.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import uniffi.teamcraft_ffi.StoreMoveListener
import uniffi.teamcraft_ffi.StoreMoveState

/**
 * The one-time move of the local store to SQLCipher (store plan S3, docs/unread-model.md §9): the
 * core tells how far it got while it opens the store, or that the device lacks the room for it; the
 * app shows it over whatever screen is up. Called on the core's opening thread; only notes the value.
 */
object StoreMoves : StoreMoveListener {
  private val state = MutableStateFlow<StoreMoveState?>(null)

  /** The move's state while there is something to show (running, or waiting for room), `null` otherwise. */
  val shown: StateFlow<StoreMoveState?> = state

  override fun onStoreMove(state: StoreMoveState) {
    this.state.value = state.takeUnless { it is StoreMoveState.Done }
  }
}

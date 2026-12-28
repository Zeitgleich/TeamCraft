package de.zeitgleich.teamcraft.ui

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import uniffi.teamcraft_ffi.ConnectionDownSince
import uniffi.teamcraft_ffi.ConnectionState
import uniffi.teamcraft_ffi.connectionAppReturned
import uniffi.teamcraft_ffi.connectionObserved

/**
 * The process-wide grace period of the connection notice, so it survives moving between screens and
 * starts again when the app returns to the foreground ([appReturned], from the process lifecycle).
 * The strip and the banner read it; the rule is the core's (`connectionNotice`).
 */
class ConnectionGrace(
  scope: CoroutineScope,
  connection: StateFlow<ConnectionState?>,
  isOnline: StateFlow<Boolean>,
  isSyncStartFailing: StateFlow<Boolean>,
) {
  private val current = MutableStateFlow(ConnectionDownSince())

  val downSince: StateFlow<ConnectionDownSince> = current

  init {
    scope.launch {
      combine(connection, isOnline, isSyncStartFailing, ::Triple).collect { (maybeConnection, online, isFailing) ->
        current.update { connectionObserved(it, online, maybeConnection, isFailing, System.currentTimeMillis()) }
      }
    }
  }

  fun appReturned() = current.update { connectionAppReturned(it, System.currentTimeMillis()) }
}

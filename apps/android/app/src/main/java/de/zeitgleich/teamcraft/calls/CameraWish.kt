package de.zeitgleich.teamcraft.calls

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/** Whether the user wants to be seen: the call screen captures while they do, and pictures start the track. */
internal class CameraWish {
  private val wanted = MutableStateFlow(false)

  // The states come on the engine's and the call's threads.
  @Volatile private var hasEndedByItself = false

  val isWanted: StateFlow<Boolean> = wanted

  fun set(isWanted: Boolean) {
    wanted.value = isWanted
  }

  /**
   * From each state of the call: a camera that ended by itself is off until the user turns it on
   * again, or an encoder that fails each time would publish and unpublish it in a loop. True once
   * per end, to tell the user.
   */
  fun onCallState(hasEndedByItself: Boolean): Boolean {
    val isNew = hasEndedByItself && !this.hasEndedByItself
    this.hasEndedByItself = hasEndedByItself
    if (isNew) wanted.value = false
    return isNew
  }

  /** Whether a picture may start the track; a late one after the camera went off may not. */
  fun mayStart(isOn: Boolean): Boolean = wanted.value && !isOn
}

package de.zeitgleich.teamcraft.calls

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CameraWishTest {
  private val wish = CameraWish()

  @Test
  fun aCameraThatEndedByItselfShowsOffAndIsNotRestarted() {
    wish.set(true)
    assertTrue(wish.mayStart(isOn = false))
    assertFalse(wish.onCallState(hasEndedByItself = false))

    assertTrue("the user is told", wish.onCallState(hasEndedByItself = true))
    assertFalse(wish.isWanted.value)
    assertFalse("the next picture starts nothing", wish.mayStart(isOn = false))
    assertFalse("told once", wish.onCallState(hasEndedByItself = true))
  }

  @Test
  fun theUserCanTurnItOnAgain() {
    wish.set(true)
    wish.onCallState(hasEndedByItself = true)

    wish.set(true)
    // The state still says so until the new track runs.
    assertFalse(wish.onCallState(hasEndedByItself = true))
    assertTrue(wish.isWanted.value)
    assertTrue(wish.mayStart(isOn = false))

    wish.onCallState(hasEndedByItself = false)
    assertTrue("a second end is told too", wish.onCallState(hasEndedByItself = true))
  }

  @Test
  fun aPictureStartsNoSecondTrackAndNoneAfterTheCameraWentOff() {
    wish.set(true)
    assertFalse(wish.mayStart(isOn = true))
    wish.set(false)
    assertFalse(wish.mayStart(isOn = false))
  }
}

package de.zeitgleich.teamcraft.ui.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class CameraRatioTest {
  @Test
  fun photosDefaultToFourToThreeAndVideosToSixteenToNine() {
    assertEquals(CameraRatio.Standard, CameraRatio.of(null, CameraRatio.PHOTO))
    assertEquals(CameraRatio.Standard, CameraRatio.of("Square", CameraRatio.PHOTO))
    assertEquals(CameraRatio.Full, CameraRatio.of("Full", CameraRatio.PHOTO))
    assertEquals(CameraRatio.Wide, CameraRatio.of(null, CameraRatio.VIDEO))
    // Full screen is for photos only: a video falls back to its default.
    assertEquals(CameraRatio.Wide, CameraRatio.of("Full", CameraRatio.VIDEO))
    assertEquals(CameraRatio.Standard, CameraRatio.of("Standard", CameraRatio.VIDEO))
  }

  @Test
  fun aTapGoesThroughTheChoicesAndBack() {
    assertEquals(CameraRatio.Wide, CameraRatio.Standard.next(CameraRatio.PHOTO))
    assertEquals(CameraRatio.Full, CameraRatio.Wide.next(CameraRatio.PHOTO))
    assertEquals(CameraRatio.Standard, CameraRatio.Full.next(CameraRatio.PHOTO))
    assertEquals(CameraRatio.Standard, CameraRatio.Wide.next(CameraRatio.VIDEO))
    assertEquals(CameraRatio.Wide, CameraRatio.Standard.next(CameraRatio.VIDEO))
  }

  @Test
  fun fullScreenHasNoFixedShape() {
    assertEquals(4f / 3f, CameraRatio.Standard.portraitHeightPerWidth)
    assertEquals(16f / 9f, CameraRatio.Wide.portraitHeightPerWidth)
    assertNull(CameraRatio.Full.portraitHeightPerWidth)
  }
}

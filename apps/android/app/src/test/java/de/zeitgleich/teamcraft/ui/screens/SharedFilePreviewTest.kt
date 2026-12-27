package de.zeitgleich.teamcraft.ui.screens

import org.junit.Assert.assertEquals
import org.junit.Test

class SharedFilePreviewTest {
  @Test
  fun picturesAndVideosAreDrawnOtherFilesNamed() {
    assertEquals(SharedFilePreview.Picture, SharedFilePreview.of("image/jpeg"))
    assertEquals(SharedFilePreview.Video, SharedFilePreview.of("video/mp4"))
    for (mediaType in listOf("image/svg+xml", "application/pdf", "text/plain", "", "*/*")) {
      assertEquals(mediaType, SharedFilePreview.Name, SharedFilePreview.of(mediaType))
    }
  }
}

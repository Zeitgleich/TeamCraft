package de.zeitgleich.teamcraft.ui.media

import de.zeitgleich.teamcraft.R

/**
 * The in-app camera's aspect ratio (#2527): what the preview shows is what the photo or video
 * holds. Photos default to 4:3, the sensor's own shape, as the system cameras do; full screen fills
 * the display and the photo is cut to it. Videos default to 16:9 and can be 4:3.
 */
enum class CameraRatio(
  /** Short label on the camera's ratio button. */
  val shortLabel: Int,
  /** Spoken label, for TalkBack. */
  val label: Int,
) {
  Standard(R.string.media_ratio_standard, R.string.media_ratio_standard),
  Wide(R.string.media_ratio_wide, R.string.media_ratio_wide),
  Full(R.string.media_ratio_full_short, R.string.media_ratio_full),
  ;

  /** The next ratio of [choices] (the first one is the default) a tap on the button switches to. */
  fun next(choices: List<CameraRatio>): CameraRatio = choices[(choices.indexOf(this) + 1) % choices.size]

  /**
   * Height over width of the preview in portrait, `null` for full screen (the preview fills the
   * screen and the photo is cut to it).
   */
  val portraitHeightPerWidth: Float?
    get() = when (this) {
      Standard -> 4f / 3f
      Wide -> 16f / 9f
      Full -> null
    }

  companion object {
    /** The ratios a photo can have, the default first. */
    val PHOTO = listOf(Standard, Wide, Full)

    /** The ratios a video can have, the default first. */
    val VIDEO = listOf(Wide, Standard)

    /** The stored choice among [choices]; nothing stored, or one not offered, is the default. */
    fun of(maybeStored: String?, choices: List<CameraRatio>): CameraRatio = choices.firstOrNull { it.name == maybeStored } ?: choices.first()
  }
}

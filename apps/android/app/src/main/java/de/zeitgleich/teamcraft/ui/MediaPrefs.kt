package de.zeitgleich.teamcraft.ui

import android.content.Context
import android.net.ConnectivityManager
import de.zeitgleich.teamcraft.settings.LocalSettingChanges
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import de.zeitgleich.teamcraft.ui.media.CameraRatio
import de.zeitgleich.teamcraft.ui.media.FlashChoice
import de.zeitgleich.teamcraft.ui.media.MediaQuality
import uniffi.teamcraft_ffi.OriginalDownload
import uniffi.teamcraft_ffi.fetchesOriginalAutomatically

/**
 * When the image viewer fetches a picture's original by itself (Settings → Chats, #240). Kept on
 * this device: the data plan is the phone's, not the account's. The thumbnail shows at once either
 * way, and "Load original" fetches it on demand.
 */
class MediaPrefs private constructor(private val context: Context) {
  private val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
  private val animatedImagesFlow = sharedAnimatedImages ?: MutableStateFlow(
    animatedImagesOf(prefs.getString(KEY_ANIMATED_IMAGES, null)),
  ).also { sharedAnimatedImages = it }

  /** When animated images move. Follows the account (#945). */
  val animatedImages: StateFlow<AnimatedImagesMode> get() = animatedImagesFlow

  fun setAnimatedImages(choice: AnimatedImagesMode) {
    prefs.edit().putString(KEY_ANIMATED_IMAGES, choice.name).apply()
    animatedImagesFlow.value = choice
    LocalSettingChanges.changed()
  }

  val originalDownload: OriginalDownload get() = originalDownloadOf(prefs.getString(KEY_ORIGINAL_DOWNLOAD, null))

  fun setOriginalDownload(choice: OriginalDownload) {
    prefs.edit().putString(KEY_ORIGINAL_DOWNLOAD, choice.name).apply()
  }

  /** Whether opening a picture fetches its original now: the setting on the current network. */
  fun fetchesOriginalNow(): Boolean {
    // No answer counts as metered: better to wait for a tap than to spend mobile data.
    val isMetered = context.getSystemService(ConnectivityManager::class.java)?.isActiveNetworkMetered ?: true
    return fetchesOriginalAutomatically(originalDownload, isMetered)
  }

  /**
   * The quality photos and videos are sent at unless changed while sending (#1358), Standard until
   * set. Kept on this device, like the data plan it is about.
   */
  val sendQuality: MediaQuality get() = MediaQuality.entries.firstOrNull { it.name == prefs.getString(KEY_SEND_QUALITY, null) } ?: MediaQuality.Standard

  fun setSendQuality(choice: MediaQuality) {
    prefs.edit().putString(KEY_SEND_QUALITY, choice.name).apply()
  }

  /**
   * Whether Motion Photos go out with their motion (#2181), on until turned off; off sends the
   * still picture only (less data). Kept on this device, like the send quality.
   */
  val isSendingMotion: Boolean get() = prefs.getBoolean(KEY_SEND_MOTION, true)

  fun setSendingMotion(isOn: Boolean) {
    prefs.edit().putBoolean(KEY_SEND_MOTION, isOn).apply()
  }

  /**
   * The in-app camera's aspect ratio for photos (#2527), 4:3 until changed in the camera. Kept on
   * this device.
   */
  val photoRatio: CameraRatio get() = CameraRatio.of(prefs.getString(KEY_PHOTO_RATIO, null), CameraRatio.PHOTO)

  fun setPhotoRatio(choice: CameraRatio) {
    prefs.edit().putString(KEY_PHOTO_RATIO, choice.name).apply()
  }

  /** The camera's flash as last set, off until changed. */
  val cameraFlash: FlashChoice get() = FlashChoice.entries.firstOrNull { it.name == prefs.getString(KEY_CAMERA_FLASH, null) } ?: FlashChoice.Off

  fun setCameraFlash(choice: FlashChoice) {
    prefs.edit().putString(KEY_CAMERA_FLASH, choice.name).apply()
  }

  /** Whether the camera opens on the front camera (it was switched to last), else the back one. */
  val isFrontCamera: Boolean get() = prefs.getBoolean(KEY_FRONT_CAMERA, false)

  fun setFrontCamera(isFront: Boolean) {
    prefs.edit().putBoolean(KEY_FRONT_CAMERA, isFront).apply()
  }

  /** The in-app camera's aspect ratio for videos (#2527), 16:9 until changed. */
  val videoRatio: CameraRatio get() = CameraRatio.of(prefs.getString(KEY_VIDEO_RATIO, null), CameraRatio.VIDEO)

  fun setVideoRatio(choice: CameraRatio) {
    prefs.edit().putString(KEY_VIDEO_RATIO, choice.name).apply()
  }

  companion object {
    private const val FILE = "media_prefs"
    private const val KEY_PHOTO_RATIO = "camera_photo_ratio"
    private const val KEY_VIDEO_RATIO = "camera_video_ratio"
    private const val KEY_CAMERA_FLASH = "camera_flash"
    private const val KEY_FRONT_CAMERA = "camera_front"
    private const val KEY_SEND_MOTION = "send_motion"
    private const val KEY_SEND_QUALITY = "send_quality"
    private const val KEY_ORIGINAL_DOWNLOAD = "original_download"
    private const val KEY_ANIMATED_IMAGES = "animated_images"

    /** One value for the whole process, so an open conversation follows a change in Settings. */
    private var sharedAnimatedImages: MutableStateFlow<AnimatedImagesMode>? = null

    fun prefs(context: Context) = MediaPrefs(context.applicationContext)
  }
}

/**
 * The stored choice. Nothing stored (or something unknown) is the default, Wi-Fi only: opening
 * pictures never spends mobile data unasked. An explicit choice is kept as it is.
 */
internal fun originalDownloadOf(maybeStored: String?): OriginalDownload =
  OriginalDownload.entries.firstOrNull { it.name == maybeStored } ?: OriginalDownload.UNMETERED_ONLY

/** The stored choice; nothing (or something unknown) plays automatically. */
internal fun animatedImagesOf(maybeStored: String?): AnimatedImagesMode =
  AnimatedImagesMode.entries.firstOrNull { it.name == maybeStored } ?: AnimatedImagesMode.AUTOPLAY

package de.zeitgleich.teamcraft.ui

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import androidx.annotation.OptIn
import androidx.core.graphics.drawable.toBitmap
import androidx.media3.common.MediaMetadata
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.session.DefaultMediaNotificationProvider
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.notifications.NotificationChannels
import java.io.ByteArrayOutputStream

/** Side of the picture beside the controls: the app's icon. */
private const val ARTWORK_PX = 192

/**
 * Keeps a voice message playing while the app is in the background or the screen is locked (#204),
 * with the system's media controls. [VoicePlayer] owns the player and the session; this service only
 * holds the session in the foreground. Not exported: other apps can't connect to it, the system's
 * controls, headsets and watches use the platform's session.
 */
@OptIn(UnstableApi::class)
class VoicePlaybackService : MediaSessionService() {
  override fun onCreate() {
    super.onCreate()
    setMediaNotificationProvider(
      DefaultMediaNotificationProvider.Builder(this)
        .setChannelId(NotificationChannels.VOICE_PLAYBACK)
        .setChannelName(R.string.notification_channel_voice_playback)
        .build()
        .apply { setSmallIcon(R.drawable.ic_notification) },
    )
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    super.onStartCommand(intent, flags, startId)
    // Started again after the process went: nothing plays any more.
    maybeSession?.let(::addSession) ?: stopSelf()
    return START_NOT_STICKY
  }

  override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaSession? = maybeSession

  /** The app was swiped away: so is what it plays. */
  override fun onTaskRemoved(rootIntent: Intent?) = pauseAllPlayersAndStopSelf()

  companion object {
    /** The session of the app's one voice player, on the main thread. */
    private var maybeSession: MediaSession? = null

    /** Shows [player] in the system's media controls and keeps it playing in the background. */
    fun start(context: Context, player: Player) {
      if (maybeSession == null) {
        val open = PendingIntent.getActivity(
          context,
          0,
          Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
          PendingIntent.FLAG_IMMUTABLE,
        )
        maybeSession = MediaSession.Builder(context, player).setSessionActivity(open).build()
      }
      // Refused in the background (Android 12+), where the service runs already.
      runCatching { context.startService(Intent(context, VoicePlaybackService::class.java)) }
    }

    fun stop(context: Context) {
      maybeSession?.release() ?: return
      maybeSession = null
      context.stopService(Intent(context, VoicePlaybackService::class.java))
    }
  }
}

/**
 * What the lock screen, the notification shade, headsets and cars show of a voice message: that one
 * plays, and the app. Neither who sent it nor where: the controls show on a locked screen whatever
 * the notification settings say. Every field is set, so none comes from tags in the sender's file.
 */
fun voiceMetadata(context: Context): MediaMetadata {
  val icon = ByteArrayOutputStream().use { bytes ->
    context.packageManager.getApplicationIcon(context.applicationInfo).toBitmap(ARTWORK_PX, ARTWORK_PX)
      .compress(Bitmap.CompressFormat.PNG, 100, bytes)
    bytes.toByteArray()
  }
  val appName = context.getString(R.string.app_name)
  return MediaMetadata.Builder()
    .setTitle(context.getString(R.string.voice_message))
    .setDisplayTitle(context.getString(R.string.voice_message))
    .setArtist(appName)
    .setAlbumArtist(appName)
    .setAlbumTitle(appName)
    .setSubtitle(appName)
    .setDescription(appName)
    .setArtworkData(icon, MediaMetadata.PICTURE_TYPE_FRONT_COVER)
    .build()
}

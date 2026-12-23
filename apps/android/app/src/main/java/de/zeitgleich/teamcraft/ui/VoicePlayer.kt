package de.zeitgleich.teamcraft.ui

import android.content.Context
import android.net.Uri
import android.util.Log
import androidx.annotation.OptIn
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.PlaybackParameters
import androidx.media3.common.Player
import androidx.media3.common.util.Log as MediaLog
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.FileDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import de.zeitgleich.teamcraft.security.AppLockPrefs
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import de.zeitgleich.teamcraft.core.FileInfo

private const val TAG = "VoicePlayer"

/** How often the position is read while playing, for the waveform's progress. */
private const val POSITION_MS = 100L

private val SPEAKER_ATTRIBUTES =
  AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_SPEECH).build()
private val EARPIECE_ATTRIBUTES =
  AudioAttributes.Builder().setUsage(C.USAGE_VOICE_COMMUNICATION).setContentType(C.AUDIO_CONTENT_TYPE_SPEECH).build()

/** What the voice player holds: which message, where it stands. */
data class VoicePlayback(
  val key: String,
  val isPlaying: Boolean,
  val positionMs: Long,
  val durationMs: Long,
  val hasFailed: Boolean = false,
)

/**
 * The app's one player for voice messages (#204): one plays at a time. ExoPlayer reads the
 * decrypted file in the app's private downloads through a file data source only; it handles audio
 * focus, so a call, a video or another app's sound pauses it, and headphones coming out pause it.
 * A call in the app stops it and gives the audio focus back.
 *
 * It plays on in the background and on the lock screen ([VoicePlaybackService]), unless app lock is
 * on. After a message ends
 * the next one plays by itself ([nextVoice]), from the messages the feeds last handed over
 * ([setQueue]): nothing is composed in the background. The user's own recording ([toggleTake])
 * plays only while the app is in front.
 */
@OptIn(UnstableApi::class)
class VoicePlayer(
  private val context: Context,
  private val scope: CoroutineScope,
  /** The user started a message: it is played on all their devices. */
  private val onStarted: (FileInfo) -> Unit,
  /** The decrypted file of a voice message on this device, downloaded first if needed; `null` if that fails. */
  private val fetch: suspend (FileInfo) -> String?,
) {
  private val state = MutableStateFlow<VoicePlayback?>(null)
  private var maybePlayer: ExoPlayer? = null
  private var maybeTicker: Job? = null
  private val proximity = VoiceProximity(context) { onEarpiece -> routeTo(onEarpiece) }

  val playback: StateFlow<VoicePlayback?> = state

  /** The messages each feed on screen shows, oldest first. */
  private val queues = HashMap<Any, List<VoiceEntry>>()
  private var maybeNext: Job? = null
  private var isInForeground = true
  private val metadata by lazy { voiceMetadata(context) }

  /** Plays [message] from [path] from [fromFraction] of its length, or pauses and resumes the one held. */
  fun toggle(message: FileInfo, path: String, fromFraction: Float? = null) {
    val key = voiceKey(message)
    if (!toggleHeld(key, fromFraction)) {
      start(key, File(path), message.maybeDurationMs ?: 0, VoicePrefs.prefs(context).speed, fromFraction)
      VoicePlaybackService.start(context, player())
      onStarted(message)
      // Here already when this one ends.
      nextAfter(key)?.let { next -> scope.launch { fetch(next) } }
    }
  }

  /** Plays, pauses and resumes the user's own recording at [path] before it is sent. */
  fun toggleTake(path: String, durationMs: Long, fromFraction: Float? = null) {
    if (!toggleHeld(path, fromFraction)) start(path, File(path), durationMs, VoiceSpeed.NORMAL, fromFraction)
  }

  /**
   * The messages the feed [owner] shows now, for playing on. What plays stops when its message left
   * the feed (deleted).
   */
  fun setQueue(owner: Any, entries: List<VoiceEntry>) {
    val before = queues.put(owner, entries)
    if (before?.holdsCurrent() == true && !entries.holdsCurrent()) stop()
  }

  /** The feed [owner] is gone (the conversation was left): what plays of it stops. */
  fun clearQueue(owner: Any) {
    if (queues.remove(owner)?.holdsCurrent() == true) stop()
  }

  /** The app came to the front or left it. The ear is followed only in front, not in a pocket. */
  fun setInForeground(isInFront: Boolean) {
    isInForeground = isInFront
    val now = state.value ?: return
    if (!isInFront) {
      proximity.stop()
      // With app lock on nobody may play messages without unlocking the app.
      if (isTake(now.key) || AppLockPrefs.prefs(context).isEnabled) yieldSound()
    } else if (now.isPlaying) {
      proximity.start()
    }
  }

  /** A call starts, or the app may lock: the sound and the system's controls go; the place is kept. */
  fun yieldSound() {
    maybeNext?.cancel()
    maybePlayer?.pause()
    // Idle gives the audio focus back; paused would keep it.
    maybePlayer?.stop()
    VoicePlaybackService.stop(context)
  }

  private fun List<VoiceEntry>.holdsCurrent(): Boolean {
    val key = state.value?.key ?: return false
    return any { it.key == key }
  }

  private fun nextAfter(key: String): FileInfo? =
    queues.values.firstOrNull { queue -> queue.any { it.key == key } }?.let { nextVoice(it, key) }

  /** Whether [key] was held: then it is paused, resumed or moved. */
  private fun toggleHeld(key: String, fromFraction: Float?): Boolean {
    maybeNext?.cancel()
    val now = state.value
    if (now?.key != key || now.hasFailed) return false
    val player = player()
    fromFraction?.let { seekTo(it) }
    if (player.isPlaying && fromFraction == null) {
      player.pause()
    } else {
      // Idle after a call, or after the controls were swiped away.
      if (player.playbackState == Player.STATE_IDLE) player.prepare()
      if (!isTake(key)) VoicePlaybackService.start(context, player)
      player.play()
    }
    return true
  }

  private fun start(key: String, file: File, durationHintMs: Long, speed: VoiceSpeed, fromFraction: Float?) {
    val player = player()
    if (isTake(key)) VoicePlaybackService.stop(context)
    // Opening counts as use: the downloads are trimmed least recently used first.
    file.setLastModified(System.currentTimeMillis())
    val item = MediaItem.Builder().setUri(Uri.fromFile(file)).setMediaMetadata(metadata).build()
    val source = ProgressiveMediaSource.Factory(FileDataSource.Factory()).createMediaSource(item)
    player.setMediaSource(source, ((fromFraction ?: 0f) * durationHintMs).toLong())
    player.playbackParameters = PlaybackParameters(speed.rate)
    player.prepare()
    player.play()
    state.value = VoicePlayback(key, isPlaying = true, positionMs = 0, durationMs = durationHintMs)
  }

  /** Played to its end: the next one plays, or the player lets go of everything. */
  private fun onEnded() {
    val key = state.value?.key
    val maybeMessage = key?.let(::nextAfter)
    if (maybeMessage == null) {
      stop()
      return
    }
    maybePlayer?.pause()
    state.value = state.value?.copy(isPlaying = false, positionMs = 0)
    maybeNext = scope.launch {
      val maybePath = fetch(maybeMessage)
      // `toggle` cancels what waits to play next, which is this.
      maybeNext = null
      if (maybePath != null) toggle(maybeMessage, maybePath) else stop()
    }
  }

  /** Moves the held message to [fraction] of its length. */
  fun seekTo(fraction: Float) {
    val player = maybePlayer ?: return
    val now = state.value ?: return
    val target = (fraction.coerceIn(0f, 1f) * now.durationMs).toLong()
    player.seekTo(target)
    state.value = now.copy(positionMs = target)
  }

  fun setSpeed(speed: VoiceSpeed) {
    maybePlayer?.playbackParameters = PlaybackParameters(speed.rate)
  }

  fun pause() {
    maybeNext?.cancel()
    maybePlayer?.pause()
  }

  /** Lets go of the message, the audio focus and the system's controls. */
  fun stop() {
    maybeNext?.cancel()
    VoicePlaybackService.stop(context)
    maybePlayer?.stop()
    maybePlayer?.clearMediaItems()
    state.value = null
  }

  fun release() {
    maybeNext?.cancel()
    VoicePlaybackService.stop(context)
    proximity.stop()
    maybeTicker?.cancel()
    maybePlayer?.release()
    maybePlayer = null
    state.value = null
  }

  /** Near the ear: voice-call attributes send the sound to the earpiece (#2068); otherwise media to the speaker. */
  private fun routeTo(isEarpiece: Boolean) {
    val player = maybePlayer ?: return
    val attributes = if (isEarpiece) EARPIECE_ATTRIBUTES else SPEAKER_ATTRIBUTES
    if (player.audioAttributes == attributes) return
    player.setAudioAttributes(attributes, true)
  }

  private fun player(): ExoPlayer = maybePlayer ?: newPlayer()

  private fun newPlayer(): ExoPlayer {
    // Media3's messages can name the file's path; errors are logged by code below.
    MediaLog.setLogLevel(MediaLog.LOG_LEVEL_OFF)
    return ExoPlayer.Builder(context)
      .setAudioAttributes(
        SPEAKER_ATTRIBUTES,
        // handleAudioFocus
        true,
      )
      .setHandleAudioBecomingNoisy(true)
      .build()
      .also { player ->
        player.addListener(object : Player.Listener {
          override fun onIsPlayingChanged(isPlaying: Boolean) {
            state.value = state.value?.copy(isPlaying = isPlaying, positionMs = player.currentPosition)
            maybeTicker?.cancel()
            if (isPlaying) maybeTicker = scope.launch { follow(player) }
            if (isPlaying && isInForeground) proximity.start() else proximity.stop()
          }

          override fun onPlaybackStateChanged(playbackState: Int) {
            val duration = player.duration
            if (playbackState == Player.STATE_READY && duration != C.TIME_UNSET) {
              state.value = state.value?.copy(durationMs = duration)
            }
            if (playbackState == Player.STATE_ENDED) onEnded()
          }

          override fun onPlayerError(error: PlaybackException) {
            // The code says enough; the file's name and content stay out of the logs.
            Log.i(TAG, "a voice message can't be played: ${error.errorCodeName}")
            state.value = state.value?.copy(isPlaying = false, hasFailed = true)
          }
        })
        maybePlayer = player
      }
  }

  private suspend fun follow(player: ExoPlayer) {
    while (player.isPlaying) {
      state.value = state.value?.copy(positionMs = player.currentPosition)
      delay(POSITION_MS)
    }
  }
}

/** The key of a voice message in the player. */
fun voiceKey(file: FileInfo): String = "${file.message}/${file.fileId}"

/** A recording's key is its path in the app's private folder. */
private fun isTake(key: String): Boolean = key.startsWith("/")

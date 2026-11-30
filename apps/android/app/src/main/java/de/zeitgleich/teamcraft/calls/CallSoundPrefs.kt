package de.zeitgleich.teamcraft.calls

import android.content.Context
import de.zeitgleich.teamcraft.settings.LocalSettingChanges
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import uniffi.teamcraft_ffi.CallPresenceSounds
import uniffi.teamcraft_ffi.CallStatusSounds

/**
 * The call settings of this device. Which call status sounds play: a soft repeating tone while the
 * connection is lost, short tones when it is back or the call ended, and a quieter one when someone
 * else drops; all of them by default. Whether a 1:1 call may connect directly to the other device
 * (#127); on by default. Both follow the account (#945). The caller's ringback tone while the other
 * side rings (#2492): on at full volume by default, kept on this device. The sounds of people
 * answering, joining and leaving, and of somebody waiting in the lobby (#2493): each on by default,
 * their volume, and up to how many people joins and leaves sound; kept on this device.
 */
class CallSoundPrefs private constructor(context: Context) {
  private val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)

  val statusSounds: CallStatusSounds
    get() = when (prefs.getString(KEY_STATUS_SOUNDS, null)) {
      VALUE_OWN_ONLY -> CallStatusSounds.OWN_ONLY
      VALUE_OFF -> CallStatusSounds.OFF
      else -> CallStatusSounds.ALL
    }

  fun setStatusSounds(sounds: CallStatusSounds) {
    val value = when (sounds) {
      CallStatusSounds.ALL -> VALUE_ALL
      CallStatusSounds.OWN_ONLY -> VALUE_OWN_ONLY
      CallStatusSounds.OFF -> VALUE_OFF
    }
    prefs.edit().putString(KEY_STATUS_SOUNDS, value).apply()
    LocalSettingChanges.changed()
  }

  /** The presence sounds' settings, as the call takes them at every join. */
  val presenceSounds: CallPresenceSounds
    get() = CallPresenceSounds(
      answered = prefs.getBoolean(KEY_PRESENCE_ANSWERED, true),
      joined = prefs.getBoolean(KEY_PRESENCE_JOINED, true),
      left = prefs.getBoolean(KEY_PRESENCE_LEFT, true),
      lobby = prefs.getBoolean(KEY_PRESENCE_LOBBY, true),
      volumePercent = prefs.getInt(KEY_PRESENCE_VOLUME, DEFAULT_PRESENCE_VOLUME).coerceIn(0, 100).toUByte(),
      maxParticipants = prefs.getInt(KEY_PRESENCE_LIMIT, DEFAULT_PRESENCE_LIMIT).coerceIn(2, 500).toUShort(),
    )

  fun setPresenceSounds(sounds: CallPresenceSounds) {
    prefs.edit()
      .putBoolean(KEY_PRESENCE_ANSWERED, sounds.answered)
      .putBoolean(KEY_PRESENCE_JOINED, sounds.joined)
      .putBoolean(KEY_PRESENCE_LEFT, sounds.left)
      .putBoolean(KEY_PRESENCE_LOBBY, sounds.lobby)
      .putInt(KEY_PRESENCE_VOLUME, sounds.volumePercent.toInt())
      .putInt(KEY_PRESENCE_LIMIT, sounds.maxParticipants.toInt())
      .apply()
    presenceChanges.value = sounds
  }

  /** The ringback tone plays while the other side rings. */
  val isRingbackOn: Boolean
    get() = prefs.getBoolean(KEY_RINGBACK, true)

  fun setRingbackOn(isOn: Boolean) {
    prefs.edit().putBoolean(KEY_RINGBACK, isOn).apply()
    ringbackChanges.value = isOn
  }

  /** How loud the ringback tone is, in percent of its full level (one of [RINGBACK_VOLUMES]). */
  val ringbackVolumePercent: Int
    get() = prefs.getInt(KEY_RINGBACK_VOLUME, FULL_VOLUME_PERCENT).coerceIn(0, FULL_VOLUME_PERCENT)

  fun setRingbackVolumePercent(percent: Int) {
    prefs.edit().putInt(KEY_RINGBACK_VOLUME, percent.coerceIn(0, FULL_VOLUME_PERCENT)).apply()
  }

  /** "Connect directly in calls": the call engine reads it at every join and follows a change. */
  val isDirectAllowed: Boolean
    get() = prefs.getBoolean(KEY_DIRECT_CONNECTIONS, true)

  fun setDirectAllowed(isAllowed: Boolean) {
    prefs.edit().putBoolean(KEY_DIRECT_CONNECTIONS, isAllowed).apply()
    directChanges.value = isAllowed
    LocalSettingChanges.changed()
  }

  companion object {
    private const val FILE = "call_prefs"
    private const val KEY_STATUS_SOUNDS = "status_sounds"
    private const val VALUE_ALL = "all"
    private const val VALUE_OWN_ONLY = "own_only"
    private const val VALUE_OFF = "off"
    private const val KEY_DIRECT_CONNECTIONS = "direct_connections"
    private const val KEY_PRESENCE_ANSWERED = "presence_answered"
    private const val KEY_PRESENCE_JOINED = "presence_joined"
    private const val KEY_PRESENCE_LEFT = "presence_left"
    private const val KEY_PRESENCE_LOBBY = "presence_lobby"
    private const val KEY_PRESENCE_VOLUME = "presence_volume"
    private const val KEY_PRESENCE_LIMIT = "presence_limit"
    const val DEFAULT_PRESENCE_VOLUME = 80
    const val DEFAULT_PRESENCE_LIMIT = 15
    private val presenceChanges = MutableStateFlow<CallPresenceSounds?>(null)
    private const val KEY_RINGBACK = "ringback"
    private const val KEY_RINGBACK_VOLUME = "ringback_volume_percent"
    const val FULL_VOLUME_PERCENT = 100

    /** The ringback volumes the settings offer, in percent. */
    val RINGBACK_VOLUMES = listOf(25, 50, 75, FULL_VOLUME_PERCENT)
    private val directChanges = MutableStateFlow<Boolean?>(null)
    private val ringbackChanges = MutableStateFlow<Boolean?>(null)

    fun prefs(context: Context) = CallSoundPrefs(context.applicationContext)

    /** Each change of [isDirectAllowed] in this process, for a call that runs; `null` before one. */
    val directAllowedChanges: StateFlow<Boolean?> = directChanges

    /** Each change of [presenceSounds] in this process, for a call that runs; `null` before one. */
    val presenceSoundsChanges: StateFlow<CallPresenceSounds?> = presenceChanges
    /** Each change of [isRingbackOn] in this process, for the settings rows; `null` before one. */
    val ringbackOnChanges: StateFlow<Boolean?> = ringbackChanges
  }
}

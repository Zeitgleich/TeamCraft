package de.zeitgleich.teamcraft.core

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

/** The user's own reminders (docs/reminders.md, teamcraft-client-api `reminders`), soonest first. */
@Serializable
data class ReminderOverview(
  val reminders: List<Reminder> = emptyList(),
  /** How far the server's clock is ahead of this phone's. */
  @SerialName("server_offset_ms") val serverOffsetMs: Long = 0,
)

@Serializable
data class Reminder(
  val id: String,
  /** Server time: what the screens show and a new time is compared with. */
  @SerialName("due_at") val dueAt: Long,
  /** The same moment on this phone's clock: what the alarm is set for. */
  @SerialName("fires_at") val firesAt: Long,
  /** A device showed it for this time: no other one alerts again. */
  @SerialName("was_shown") val wasShown: Boolean = false,
  val subject: ReminderSubject,
)

/** The user's own words ([KIND_NOTE]), or a message as this phone knows it now ([KIND_MESSAGE]). */
@Serializable
data class ReminderSubject(
  val kind: String = "",
  val text: String = "",
  val conversation: String = "",
  val message: String = "",
  @SerialName("maybe_thread") val maybeThread: String? = null,
  val standing: String = "",
  @SerialName("conversation_name") val conversationName: String = "",
  @SerialName("is_notes_to_self") val isNotesToSelf: Boolean = false,
  @SerialName("author_name") val authorName: String = "",
  val body: String = "",
) {
  val isNote: Boolean get() = kind == KIND_NOTE

  /** Whether a tap can lead to the message, or at least to where it was. */
  val canOpen: Boolean get() = kind == KIND_MESSAGE && standing != STANDING_NO_ACCESS

  companion object {
    const val KIND_NOTE = "note"
    const val KIND_MESSAGE = "message"
    const val STANDING_AVAILABLE = "available"
    const val STANDING_DELETED = "deleted"
    const val STANDING_NO_ACCESS = "no_access"
  }
}

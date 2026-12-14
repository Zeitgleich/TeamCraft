package de.zeitgleich.teamcraft.notifications

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

/**
 * What a conversation's notification shows, kept across process restarts so a new message adds to
 * the conversation instead of replacing it. Only what the notification itself shows is kept.
 */
@Serializable
data class ConversationNotification(
  @SerialName("conversation_id") val conversationId: String,
  /** The conversation's name for channels and group DMs; `null` for one-to-one DMs. */
  @SerialName("title") val maybeTitle: String? = null,
  /** Offer reply and mark read (the core verified the conversation of the newest message). */
  @SerialName("is_verified") val isVerified: Boolean = false,
  /** The newest message was a mention or urgent: it goes to the mentions channel. */
  @SerialName("is_mention") val isMention: Boolean = false,
  /** A one-to-one or group DM: its messages go to the direct messages channel. */
  @SerialName("is_direct") val isDirect: Boolean = false,
  /** Version of the channel's own picture (#1956); `null` for DMs and channels without one. */
  @SerialName("channel_image_version") val maybeChannelImageVersion: String? = null,
  val lines: List<NotificationLine> = emptyList(),
  /** The newest wake-up mentioned the user in the channel's notes (#2361): opening goes there. */
  @SerialName("notes") val maybeNotes: NotesTarget? = null,
)

/** A page of a channel's notes a notification opens: a further page, or the first (`null`). */
@Serializable
data class NotesTarget(
  @SerialName("page_id") val maybePageId: String? = null,
)

/** One message (or the user's own reply) in a conversation's notification. */
@Serializable
data class NotificationLine(
  /** `null` for the user's own replies from the notification. */
  @SerialName("message_id") val maybeMessageId: String? = null,
  @SerialName("thread_id") val maybeThreadId: String? = null,
  /** `null` for the user's own replies. */
  @SerialName("sender_key") val maybeSenderKey: String? = null,
  @SerialName("sender_name") val senderName: String = "",
  /** The picture of the integration source that sent it (SHA-256, hex), shown for the bot (#1956). */
  @SerialName("source_picture") val maybeSourcePicture: String? = null,
  val text: String,
  @SerialName("sent_at_ms") val sentAtMs: Long,
  /** Shows "New message" for a message that has more: never mirrored to bridges (see the spec). */
  @SerialName("is_placeholder") val isPlaceholder: Boolean = false,
  /** The sealed wake-up (Base64) of a placeholder, to read the message later, also after a restart. */
  @SerialName("payload") val maybePayload: String? = null,
  /** A placeholder that hasn't alerted yet: it does so when the text comes or the hold ends. */
  @SerialName("is_alert_held") val isAlertHeld: Boolean = false,
  /** When a placeholder's wake-up came, on `elapsedRealtime`: a wrong clock doesn't move it. */
  @SerialName("arrived_at_ms") val maybeArrivedAtMs: Long? = null,
  /** The photo or video's picture, kept by [NotificationPictures]; [text] is then the caption or its label. */
  @SerialName("picture") val maybePicture: LinePicture? = null,
  /** "Added you": a system line, not a message (docs/unread-model.md §4.2), so no count includes it. */
  @SerialName("is_added_you") val isAddedYou: Boolean = false,
) {
  val isOwn: Boolean get() = maybeSenderKey == null

  /** Whether the line is a message the user's unread count includes. */
  val isCounted: Boolean get() = !isOwn && !isAddedYou
}

/** A message's picture as [NotificationPictures] kept it, with what it says without the picture ("Photo"). */
@Serializable
data class LinePicture(
  @SerialName("file") val fileName: String,
  @SerialName("mime_type") val mimeType: String,
  val label: String,
)

/**
 * Merging and removing notification lines. Pure, so ordering, duplicates and the matching of
 * "read elsewhere" dismissals are unit-tested.
 */
object NotificationLines {
  /** Lines a conversation's notification keeps (MessagingStyle shows the newest few anyway). */
  const val MAX_LINES = 8

  /** Custom epoch of the server's Snowflake IDs (teamcraft-proto `SNOWFLAKE_EPOCH_MS`). */
  private const val SNOWFLAKE_EPOCH_MS = 1_767_225_600_000L
  /** Worker and sequence bits below the timestamp of a Snowflake ID. */
  private const val SNOWFLAKE_LOW_BITS = 22

  /** By send time; same millisecond by ID (Snowflakes sort by time), own replies after. */
  private val LINE_ORDER = compareBy<NotificationLine>({ it.sentAtMs }, { it.maybeMessageId?.toLongOrNull() ?: Long.MAX_VALUE })

  /**
   * Adds `line`, replacing a line of the same message (an urgent repeat or an edit), ordered by the
   * time the message was sent, not by arrival; keeps the newest [MAX_LINES].
   */
  fun merge(lines: List<NotificationLine>, line: NotificationLine): List<NotificationLine> {
    val others = line.maybeMessageId?.let { id -> lines.filterNot { it.maybeMessageId == id } } ?: lines
    return (others + line).sortedWith(LINE_ORDER).takeLast(MAX_LINES)
  }

  /**
   * The lines after a wake-up's `line`. A second wake-up for a message already shown keeps what is
   * shown (it may carry less), unless it reads a message that was shown as a placeholder.
   */
  fun withWakeUp(lines: List<NotificationLine>, line: NotificationLine, isDuplicate: Boolean): List<NotificationLine> {
    val maybeShown = line.maybeMessageId?.let { id -> lines.firstOrNull { it.maybeMessageId == id } }
    val keepsShown = isDuplicate && maybeShown != null && !(maybeShown.isPlaceholder && !line.isPlaceholder)
    return if (keepsShown) lines else merge(lines, line)
  }

  /** A repeat of a wake-up whose line is gone (read, swiped away): it stays gone. */
  fun isGone(lines: List<NotificationLine>, line: NotificationLine, isDuplicate: Boolean): Boolean =
    isDuplicate && line.maybeMessageId != null && lines.none { it.maybeMessageId == line.maybeMessageId }

  /**
   * The lines after a retry read the message of a placeholder line; `null` when there is nothing
   * to update: the line is gone (read, swiped away), already filled in, or still not readable.
   * A retry never brings a notification back.
   */
  fun filledIn(lines: List<NotificationLine>, line: NotificationLine): List<NotificationLine>? {
    if (line.isPlaceholder) return null
    val id = line.maybeMessageId ?: return null
    val shown = lines.firstOrNull { it.maybeMessageId == id } ?: return null
    if (!shown.isPlaceholder) return null
    return merge(lines, line)
  }

  /**
   * The lines left after a placeholder turned out to be no message (a reaction, an edit): the
   * line goes; a line with text stays. The user's own replies go once nothing else is left.
   */
  fun withoutPlaceholder(lines: List<NotificationLine>, id: String): List<NotificationLine> {
    val left = lines.filterNot { it.maybeMessageId == id && it.isPlaceholder }
    return if (left.any { !it.isOwn }) left else emptyList()
  }

  /**
   * The lines left after the conversation was read on another device up to `maybeUpToMessageId`
   * (everything when `null`). A thread read removes only that thread's lines; reading the
   * conversation removes its lines outside threads. The user's own replies go once no message of
   * somebody else is left.
   */
  fun afterRead(
    lines: List<NotificationLine>,
    maybeThreadId: String?,
    maybeUpToMessageId: String?,
  ): List<NotificationLine> {
    val upTo = maybeUpToMessageId?.toLongOrNull()
    val left = lines.filterNot { line ->
      !line.isOwn && line.maybeThreadId == maybeThreadId && isUpTo(line, upTo)
    }
    return if (left.any { !it.isOwn }) left else emptyList()
  }

  /** When a message was sent, from its Snowflake ID; `null` if `id` is not one. */
  fun sentAtMs(id: String): Long? {
    val raw = id.toLongOrNull()?.takeIf { it > 0 } ?: return null
    return (raw ushr SNOWFLAKE_LOW_BITS) + SNOWFLAKE_EPOCH_MS
  }

  private fun isUpTo(line: NotificationLine, maybeUpTo: Long?): Boolean {
    val upTo = maybeUpTo ?: return true
    // A line without a usable ID can't be newer than what was read as far as we know.
    val id = line.maybeMessageId?.toLongOrNull() ?: return true
    return id <= upTo
  }
}

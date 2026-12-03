package de.zeitgleich.teamcraft.core

import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Messages the composer sent that the list shows before the core answered (#2530), as desktop and
 * web do (#778): in the same frame as the tap, with the clock of a message waiting to go out. The
 * row has the ID the core's outbox message shows under (the same client message ID,
 * `pending_message_id` in Rust), so the core's row replaces it in place, and its ticks follow.
 *
 * Only plain text in the conversation: a reply's quote, files, urgency or a thread come with the
 * core's row, so those wait for it as before. A send the core refused takes its row back
 * ([withdraw]); the composer gets the text back with the reason.
 *
 * Once the core has the message ([confirm]), every read of its list that began afterwards has its
 * row: under the pending ID, or already under the server's when the server took it before the read.
 * So such a read ([read], [settle]) drops the shown row either way.
 */
class ShownSends(private val now: () -> Long = System::currentTimeMillis) {
  private var rows: Map<String, List<Shown>> = emptyMap()
  private val messages = MutableStateFlow<Map<String, List<Message>>>(emptyMap())
  private val reads = AtomicLong(0)

  /** The rows shown ahead of the core, by conversation. */
  val all: StateFlow<Map<String, List<Message>>> = messages

  fun show(message: Message) = change { shown ->
    shown + (message.conversation to (shown[message.conversation].orEmpty().filterNot { it.message.id == message.id } + Shown(message)))
  }

  /** The core has the message of the row [id]: the next read of its list shows it. */
  fun confirm(conversation: String, id: String) {
    val after = reads.get()
    change { shown ->
      val before = shown[conversation] ?: return@change shown
      shown + (conversation to before.map { if (it.message.id == id) it.copy(maybeConfirmedAfter = after) else it })
    }
  }

  /** The core refused the send: its row goes. */
  fun withdraw(conversation: String, id: String) = keep(conversation) { it.message.id != id }

  /** A read of the core's list begins: what [settle] gets with its result. */
  fun read(): Long = reads.incrementAndGet()

  /**
   * The core's [tail] of [conversation], read as [read] said: rows it lists, and rows the core had
   * before the read began, are its own now. A row the core never listed goes after [MAX_SHOWN_MS].
   */
  fun settle(conversation: String, tail: List<Message>, read: Long) {
    val listed = tail.mapTo(HashSet()) { it.id }
    val oldest = now() - MAX_SHOWN_MS
    keep(conversation) { row ->
      val isRead = row.maybeConfirmedAfter?.let { it < read } == true
      row.message.id !in listed && !isRead && row.message.sentAt >= oldest
    }
  }

  private fun keep(conversation: String, predicate: (Shown) -> Boolean) = change { shown ->
    val before = shown[conversation] ?: return@change shown
    val left = before.filter(predicate)
    when {
      left.size == before.size -> shown
      left.isEmpty() -> shown - conversation
      else -> shown + (conversation to left)
    }
  }

  private fun change(transform: (Map<String, List<Shown>>) -> Map<String, List<Shown>>) = synchronized(this) {
    val next = transform(rows)
    if (next == rows) return@synchronized
    rows = next
    messages.value = next.mapValues { (_, list) -> list.map { it.message } }
  }

  /** A shown row; [maybeConfirmedAfter]: the core had it once the reads up to this one began. */
  private data class Shown(val message: Message, val maybeConfirmedAfter: Long? = null)

  companion object {
    /** How long a row the core never listed is shown. */
    const val MAX_SHOWN_MS = 60_000L

    /**
     * The ID the core's outbox message shows under: the client ID's first eight bytes with the
     * pending bit set (`pending_message_id`, teamcraft-client-api).
     */
    fun pendingId(clientMessageId: String): String {
      val high = java.lang.Long.parseUnsignedLong(clientMessageId.substring(0, 16), 16)
      return ((high and (Message.PENDING_ID_BIT - 1)) or Message.PENDING_ID_BIT).toString()
    }

    /** The core's [tail] with the [shown] rows it doesn't list yet, newest last. */
    fun merged(tail: List<Message>, shown: List<Message>?): List<Message> {
      if (shown.isNullOrEmpty()) return tail
      val listed = tail.mapTo(HashSet()) { it.id }
      val ahead = shown.filter { it.id !in listed }
      return if (ahead.isEmpty()) tail else tail + ahead
    }
  }
}

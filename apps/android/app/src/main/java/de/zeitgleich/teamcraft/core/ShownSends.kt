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
 * A row carries the extras the composer knows (#2729): the quote of a reply, the priority and
 * acknowledgement flags, and the files with the draft's thumbnails. The feed draws them from the
 * row until the core's extras for the same ID arrive ([withShown]), so a reply doesn't first draw
 * without its quote. Rows belong to a [Place]: the conversation, or one of its threads.
 *
 * A send the core refused takes its row back ([withdraw]); the composer gets the text, the quote
 * and the files back with the reason.
 *
 * Once the core has the message ([confirm]), every read of its list that began afterwards has its
 * row: under the pending ID, or already under the server's when the server took it before the read.
 * So such a read ([read], [settle]) drops the shown row either way.
 */
class ShownSends(private val now: () -> Long = System::currentTimeMillis) {
  private var rows: Map<Place, List<Entry>> = emptyMap()
  private val shown = MutableStateFlow<Map<Place, List<Row>>>(emptyMap())
  private val reads = AtomicLong(0)

  /** The rows shown ahead of the core, by place. */
  val all: StateFlow<Map<Place, List<Row>>> = shown

  fun show(row: Row) = change { before ->
    val place = row.place
    before + (place to (before[place].orEmpty().filterNot { it.row.message.id == row.message.id } + Entry(row)))
  }

  /** The core has the message of the row [id]: the next read of its list shows it. */
  fun confirm(place: Place, id: String) {
    val after = reads.get()
    change { before ->
      val list = before[place] ?: return@change before
      before + (place to list.map { if (it.row.message.id == id) it.copy(maybeConfirmedAfter = after) else it })
    }
  }

  /** The core refused the send: its row goes. */
  fun withdraw(place: Place, id: String) = keep(place) { it.row.message.id != id }

  /** A read of the core's list begins: what [settle] gets with its result. */
  fun read(): Long = reads.incrementAndGet()

  /**
   * The core's [tail] of [place] and its [extras], read as [read] said: rows it lists with their
   * extras, and rows the core had before the read began, are its own now. A row the tail lists
   * without extras stays, so its quote and markers are drawn from it ([withShown]): the server may
   * take the message between the two reads, and the core then names the extras by the server's ID.
   * A row the core never listed goes after [MAX_SHOWN_MS].
   */
  fun settle(place: Place, tail: List<Message>, extras: Map<String, MessageExtras>, read: Long) {
    val listed = listedAs(tail)
    val oldest = now() - MAX_SHOWN_MS
    keep(place) { entry ->
      val id = entry.row.message.id
      val isOld = entry.row.message.sentAt < oldest
      val isRead = entry.maybeConfirmedAfter?.let { it < read } == true
      when {
        isOld -> false
        id in listed -> listed.getValue(id) !in extras
        else -> !isRead
      }
    }
  }

  private fun keep(place: Place, predicate: (Entry) -> Boolean) = change { before ->
    val list = before[place] ?: return@change before
    val left = list.filter(predicate)
    when {
      left.size == list.size -> before
      left.isEmpty() -> before - place
      else -> before + (place to left)
    }
  }

  private fun change(transform: (Map<Place, List<Entry>>) -> Map<Place, List<Entry>>) = synchronized(this) {
    val next = transform(rows)
    if (next == rows) return@synchronized
    rows = next
    shown.value = next.mapValues { (_, list) -> list.map { it.row } }
  }

  /** Where rows show: a conversation's list, or the list of one of its threads. */
  data class Place(val conversation: String, val maybeThread: String? = null)

  /**
   * A shown message and what the feed draws with it besides the text: [extras] as the core's
   * `query_message_extras` will answer for it, as far as the composer knows.
   */
  data class Row(val message: Message, val extras: MessageExtras) {
    val place: Place get() = Place(message.conversation, message.maybeThread)
  }

  /** A shown row; [maybeConfirmedAfter]: the core had it once the reads up to this one began. */
  private data class Entry(val row: Row, val maybeConfirmedAfter: Long? = null)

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
    fun merged(tail: List<Message>, shown: List<Row>?): List<Message> {
      if (shown.isNullOrEmpty()) return tail
      val listed = listedAs(tail)
      val ahead = shown.filter { it.message.id !in listed }.map { it.message }
      return if (ahead.isEmpty()) tail else tail + ahead
    }

    /**
     * The core's [extras] with the [shown] rows' own for the IDs it has none for yet: the core's
     * win as soon as they arrive.
     */
    fun withShown(extras: Map<String, MessageExtras>, shown: List<Row>?, tail: List<Message> = emptyList()): Map<String, MessageExtras> {
      if (shown.isNullOrEmpty()) return extras
      val listed = listedAs(tail)
      val missing = shown.filter { (listed[it.message.id] ?: it.message.id) !in extras }
      if (missing.isEmpty()) return extras
      return extras + missing.associate { (listed[it.message.id] ?: it.message.id) to it.extras }
    }

    /**
     * The tail's rows by the ID they were first shown under ([Message.rowKey]) to their ID now: an
     * own message the server took is listed under the server's ID, and still covers its shown row
     * (#2744).
     */
    private fun listedAs(tail: List<Message>): Map<String, String> = tail.associate { it.rowKey to it.id }

    /**
     * The draft's entries of the files a send takes, [picked] ones first, as the shown row draws
     * them; null when one of them can't be drawn as the core's row will: a picked file the draft
     * doesn't list yet, the motion of a Live Photo, or a picture or video without its thumbnail
     * (the core's row draws a tile, the shown one would draw a card). That send waits for the core.
     */
    fun draftItemsOf(picked: List<PickedFile>, fromDraft: List<DraftFileItem>, draft: List<DraftFileItem>): List<DraftFileItem>? {
      val byId = draft.associateBy { it.id }
      val pickedItems = picked.map { file -> file.maybeDraft?.id?.let(byId::get)?.takeIf { file.maybeMotion == null } ?: return null }
      return (pickedItems + fromDraft).takeIf { items -> items.all(::canDraw) }
    }

    /** A draft file as the shown row [message] carries it: going up from here, as the core's row starts. */
    fun fileOf(conversation: String, message: String, item: DraftFileItem): FileInfo = FileInfo(
      conversation = conversation,
      message = message,
      fileId = item.id,
      fileName = item.fileName,
      mediaType = item.mediaType,
      sizeBytes = item.sizeBytes,
      maybeThumbnail = item.maybeThumbnail,
      transfer = FileTransfer(state = "uploading", totalBytes = item.sizeBytes),
    )

    private fun canDraw(item: DraftFileItem): Boolean {
      val isVisual = item.mediaType.startsWith("image/") || item.mediaType.startsWith("video/")
      return !isVisual || item.maybeThumbnail != null
    }
  }
}

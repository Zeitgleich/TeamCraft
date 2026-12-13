import Foundation

/// Messages the composer sent that the list shows before the core answered (#2532), as Android
/// (`core/ShownSends.kt`), desktop and web (#778) do: in the same frame as the tap, with the clock
/// of a message waiting to go out. The row has the ID the core's outbox message shows under (the
/// same client message ID, `pending_message_id` in Rust), so the core's row replaces it in place,
/// and its ticks follow.
///
/// A row carries the extras the composer knows (#2729): the quote of a reply, the link preview and
/// the files with the draft's thumbnails. The feed draws them from the row until the core's extras
/// for the same ID arrive (`extras`), so a reply doesn't first draw without its quote. Rows
/// belong to a `Place`: the conversation, or one of its threads.
///
/// A send the core refused takes its row back (`withdraw`); the composer gets the text, the quote
/// and the files back.
///
/// Once the core has the message (`confirm`), every read of its list that began afterwards has its
/// row: under the pending ID, or already under the server's when the server took it before the
/// read. So such a read (`read`, `settle`) drops the shown row either way.
@MainActor
@Observable
final class ShownSends {
  /// How long a row the core never listed is shown.
  nonisolated static let maxShownMs: Int64 = 60_000
  /// The core's `PENDING_ID_BIT`: outbox messages carry it in their ID (`Message.isPending`).
  nonisolated static let pendingIdBit: UInt64 = 1 << 62

  /// The rows shown ahead of the core, by place.
  private(set) var all: [Place: [Row]] = [:]
  @ObservationIgnored private var entries: [Place: [Entry]] = [:]
  @ObservationIgnored private var reads: Int64 = 0
  @ObservationIgnored private let now: () -> Int64

  init(now: @escaping () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) }) {
    self.now = now
  }

  func show(_ row: Row) {
    change { before in
      var next = before
      next[row.place] = (before[row.place] ?? []).filter { $0.row.message.id != row.message.id } + [Entry(row: row)]
      return next
    }
  }

  /// The core has the message of the row `id`: the next read of its list shows it.
  func confirm(place: Place, id: String) {
    let after = reads
    change { before in
      guard let list = before[place] else { return before }
      var next = before
      next[place] = list.map { entry in
        var entry = entry
        if entry.row.message.id == id { entry.maybeConfirmedAfter = after }
        return entry
      }
      return next
    }
  }

  /// The core refused the send: its row goes.
  func withdraw(place: Place, id: String) {
    keep(place) { $0.row.message.id != id }
  }

  /// A read of the core's list begins: what `settle` gets with its result.
  func read() -> Int64 {
    reads += 1
    return reads
  }

  /// The core's `tail` of `place` and its `extras`, read as `read` said: rows it lists with their
  /// extras, and rows the core had before the read began, are its own now. A row the tail lists
  /// without extras stays, so its quote is drawn from it (`extras`): the server may take the
  /// message between the two reads, and the core then names the extras by the server's ID. A row
  /// the core never listed goes after `maxShownMs`.
  func settle(place: Place, tail: [Message], extras: [String: MessageExtras], read: Int64) {
    let listed = Set(tail.map(\.id))
    let oldest = now() - Self.maxShownMs
    keep(place) { entry in
      let id = entry.row.message.id
      if entry.row.message.sentAtMs < oldest { return false }
      if listed.contains(id) { return extras[id] == nil }
      return !(entry.maybeConfirmedAfter.map { $0 < read } ?? false)
    }
  }

  /// The ID the core's outbox message shows under: the client ID's first eight bytes with the
  /// pending bit set (`pending_message_id`, teamcraft-client-api). `nil` for an ID that isn't 32
  /// hex digits.
  nonisolated static func pendingId(_ clientMessageId: String) -> String? {
    guard clientMessageId.count == 32, let high = UInt64(clientMessageId.prefix(16), radix: 16) else { return nil }
    return String((high & (pendingIdBit - 1)) | pendingIdBit)
  }

  /// The core's `tail` with the `shown` rows it doesn't list yet, newest last.
  nonisolated static func merged(_ tail: [Message], _ maybeShown: [Row]?) -> [Message] {
    guard let shown = maybeShown, !shown.isEmpty else { return tail }
    let listed = Set(tail.map(\.id))
    let ahead = shown.filter { !listed.contains($0.message.id) }.map(\.message)
    return ahead.isEmpty ? tail : tail + ahead
  }

  /// What the feed draws besides the text of message `id`: the core's extras, or while the core
  /// has none for it yet, those of its shown row. The core's win as soon as they arrive.
  nonisolated static func extras(
    _ id: String, core: [String: MessageExtras], shown maybeShown: [Row]?
  ) -> MessageExtras? {
    core[id] ?? maybeShown?.first(where: { $0.message.id == id })?.extras
  }

  /// The draft's entries of the files a send takes, `picked` ones first, as the shown row draws
  /// them; nil when one of them can't be drawn as the core's row will: a picked file the draft
  /// doesn't list yet, the motion of a Live Photo, or a picture or video without its thumbnail
  /// (the core's row draws a tile, the shown one would draw a card). That send waits for the core.
  nonisolated static func draftItems(
    picked: [PickedFile], fromDraft: [DraftFileItem], draft: [DraftFileItem]
  ) -> [DraftFileItem]? {
    let byId = Dictionary(draft.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
    var items: [DraftFileItem] = []
    for file in picked {
      guard file.maybeMotion == nil, let id = file.maybeDraftId, let item = byId[id] else { return nil }
      items.append(item)
    }
    items += fromDraft
    return items.allSatisfy(canDraw) ? items : nil
  }

  /// A draft file as the shown row `messageId` carries it: going up from here, as the core's row
  /// starts.
  nonisolated static func file(conversationId: String, messageId: String, item: DraftFileItem) -> FileInfo {
    FileInfo(
      conversation: conversationId, message: messageId, fileId: item.id, fileName: item.fileName,
      mediaType: item.mediaType, sizeBytes: item.sizeBytes ?? 0, maybeThumbnailPng: item.thumbnail,
      transfer: FileTransfer(
        state: "uploading", doneBytes: 0, totalBytes: item.sizeBytes, failedAttempts: nil, path: nil, reason: nil))
  }

  /// The quote a reply's row shows, as the core will name it; nil when the composer doesn't know
  /// the quoted message's author (that send waits for the core).
  nonisolated static func quote(of reply: ComposerReply) -> ReplyPreview? {
    guard let author = reply.maybeAuthorId else { return nil }
    var maybeAttachment: ReplyAttachmentPreview?
    if let fileId = reply.maybeAttachmentId {
      let thumbnail = reply.maybeFile?.maybeThumbnailPng ?? reply.maybeThumbnailData.map { [UInt8]($0) }
      maybeAttachment = ReplyAttachmentPreview(
        fileId: fileId, fileName: reply.maybeFile?.fileName ?? reply.excerpt, thumbnailPng: thumbnail, canOpen: true)
    }
    return ReplyPreview(maybeMessage: reply.messageId, author: author, excerpt: reply.excerpt, attachment: maybeAttachment)
  }

  private nonisolated static func canDraw(_ item: DraftFileItem) -> Bool {
    let isVisual = item.mediaType.hasPrefix("image/") || item.mediaType.hasPrefix("video/")
    return !isVisual || item.thumbnail != nil
  }

  private func keep(_ place: Place, _ isKept: (Entry) -> Bool) {
    change { before in
      guard let list = before[place] else { return before }
      let left = list.filter(isKept)
      guard left.count != list.count else { return before }
      var next = before
      next[place] = left.isEmpty ? nil : left
      return next
    }
  }

  private func change(_ transform: ([Place: [Entry]]) -> [Place: [Entry]]) {
    let next = transform(entries)
    guard next != entries else { return }
    entries = next
    all = next.mapValues { $0.map(\.row) }
  }

  /// Where rows show: a conversation's list, or the list of one of its threads.
  struct Place: Hashable, Sendable {
    let conversationId: String
    var maybeThreadId: String?
  }

  /// A shown message and what the feed draws with it besides the text: `extras` as the core's
  /// message extras will answer for it, as far as the composer knows.
  struct Row: Equatable, Sendable {
    let message: Message
    let extras: MessageExtras

    var place: Place { Place(conversationId: message.conversationId, maybeThreadId: message.maybeThreadId) }
  }

  /// A shown row; `maybeConfirmedAfter`: the core had it once the reads up to this one began.
  private struct Entry: Equatable {
    let row: Row
    var maybeConfirmedAfter: Int64?
  }
}

extension MessageExtras {
  /// The extras of a row shown ahead of the core (`ShownSends.Row`): waiting to go out, with what
  /// the composer knows.
  init(
    shownFor messageId: String, files: [FileInfo]? = nil, maybeLinkPreview: LinkPreview? = nil,
    maybeReply: ReplyPreview? = nil, sendState: String? = "queued"
  ) {
    self.init(
      message: messageId, files: files, maybeLinkPreview: maybeLinkPreview, isSendFailed: nil, maybeReply: maybeReply,
      isPinned: nil, isSaved: nil, edits: nil, isDeleted: nil, maybeForwarded: nil, isRead: nil, isDelivered: nil,
      sendState: sendState, sendWait: nil, maybeWorkspaceEvent: nil)
  }
}

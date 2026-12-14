import Foundation

/// What the composer's message replies to: a message, or one picture of an album (#241). Chosen in
/// the feed, or read back from the core after the app was killed (#1115): the core keeps only the
/// IDs, on this device, so a target read back names its author and picture from the store.
struct ComposerReply: Equatable {
  let messageId: String
  /// The one picture of an album the reply answers.
  let maybeAttachmentId: String?
  /// As the feed shows it; a target read back has only `maybeAuthorId`.
  let maybeAuthorName: String?
  /// The quoted message's author: what a reply shown ahead of the core names (#2729).
  let maybeAuthorId: String?
  let excerpt: String
  /// The picture chosen in the feed, for its cached thumbnail.
  let maybeFile: FileInfo?
  /// A target read back: the thumbnail of the quote, by reference (#2674).
  let maybeQuotedThumbnail: ThumbnailRef?

  /// `quoting`: the part of the message the reply quotes (issue #2050); the whole body by default.
  init(message: Message, quoting maybeQuote: String? = nil) {
    messageId = message.id
    maybeAttachmentId = nil
    maybeAuthorName = message.shownAuthorName
    maybeAuthorId = message.authorId
    excerpt = oneLine(maybeQuote ?? message.body)
    maybeFile = nil
    maybeQuotedThumbnail = nil
  }

  init(image file: FileInfo) {
    messageId = file.message
    maybeAttachmentId = file.fileId
    maybeAuthorName = nil
    maybeAuthorId = file.maybeSender
    excerpt = file.fileName
    maybeFile = file
    maybeQuotedThumbnail = nil
  }

  /// `nil` when the quote doesn't name its message any more.
  init?(stored: ReplyPreview) {
    guard let messageId = stored.maybeMessage else { return nil }
    self.messageId = messageId
    maybeAttachmentId = stored.attachment?.fileId
    maybeAuthorName = nil
    maybeAuthorId = stored.author
    excerpt = stored.attachment?.fileName ?? oneLine(stored.excerpt)
    maybeFile = nil
    maybeQuotedThumbnail = stored.attachment?.thumbnail
  }

  func authorName(from displayNames: [String: String]) -> String {
    maybeAuthorName ?? maybeAuthorId.flatMap { displayNames[$0] } ?? ""
  }

  /// The thumbnail the bar shows beside the excerpt, if the reply answers a picture: the chosen
  /// file's, or the quote's read back.
  var maybeThumbnailRef: ThumbnailRef? { maybeFile?.thumbnail ?? maybeQuotedThumbnail }
}

import Foundation
import os

/// The core's JSON view models as they arrive over the bridge (`ChatAnswer` of teamcraft-client-api,
/// the server's meeting responses). Plain data: every decision about what it means stays in the core.
/// Only the fields the app shows are declared; unknown fields are ignored. Keys are snake_case on
/// the wire, ids are decimal strings.
enum Wire {
  static func decode<T: Decodable>(_ type: T.Type, from json: String) -> T? {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    do {
      return try decoder.decode(type, from: Data(json.utf8))
    } catch {
      logUnreadable(type)
      return nil
    }
  }

  /// A payload of the core this build can't read: the type's name only, never the payload or the
  /// error, which quote content.
  static func logUnreadable<T>(_ type: T.Type) {
    os.Logger(subsystem: "de.zeitgleich.teamcraft", category: "wire").error(
      "undecodable payload: \(String(describing: type), privacy: .public)")
  }
}

/// A thumbnail named by its content (#2674): `key` is the SHA-256 of its bytes in lowercase hex. The
/// core's answers carry the reference, not the bytes (an album's thumbnails were megabytes in every
/// read of its message); `ThumbnailCache` reads the bytes once by `key` (`TeamCraft.thumbnail(key:)`).
struct ThumbnailRef: Codable, Hashable, Sendable {
  let key: String
  /// Width and height in pixels, from the picture's header: its space is laid out before the bytes
  /// are here. Absent for a format whose header the core doesn't read.
  let size: PixelSize?
}

/// A size in pixels.
struct PixelSize: Codable, Hashable, Sendable {
  let width: Int
  let height: Int
}

/// The motion part of a picture (#2181): a file of the message of its own, downloaded and saved by
/// its `fileId` like any other.
struct MotionInfo: Decodable, Equatable, Sendable {
  let fileId: String
  let mediaType: String
  let sizeBytes: Int64
  var durationMs: Int64?
  let transfer: FileTransfer

  /// The decrypted clip, once downloaded.
  var localPath: String? { transfer.state == "local" ? transfer.path : nil }
}

/// Where a file stands: `remote`, `uploading`, `downloading`, `local`, `failed`, or for an own file
/// that stopped going up `upload_stalled` (retried on "Try again") and `upload_failed` (for good).
struct FileTransfer: Decodable, Equatable, Sendable {
  let state: String
  let doneBytes: Int64?
  let totalBytes: Int64?
  /// Failed attempts of an upload that is retried by itself.
  let failedAttempts: Int?
  /// Where the decrypted file is, once `local`.
  let path: String?
  let reason: String?
  /// The largest file allowed, for an upload that failed because it is over it.
  var limitBytes: Int64?

  var isInProgress: Bool { state == "uploading" || state == "downloading" }

  /// An own file still on its way up, or stopped: it can be cancelled.
  var isCancellable: Bool { state == "uploading" || state == "upload_stalled" }

  /// An upload whose attempts failed so far and that the core retries by itself (#742).
  var isRetrying: Bool { state == "uploading" && (doneBytes ?? 0) == 0 && (failedAttempts ?? 0) > 0 }

  /// It stopped because the file storage (or the server) is down, not this device's network.
  var isStorageUnavailable: Bool { reason == "storage_unavailable" }

  /// 0...1 while uploading or downloading.
  var maybeProgress: Double? {
    guard isInProgress, let total = totalBytes, total > 0 else { return nil }
    return min(1, Double(doneBytes ?? 0) / Double(total))
  }
}

struct FileInfo: Decodable, Equatable, Identifiable, Sendable {
  let conversation: String
  let message: String
  let fileId: String
  let fileName: String
  let mediaType: String
  let sizeBytes: Int64
  /// The thumbnail the sender's core made (images and videos), by reference (#2674).
  let thumbnail: ThumbnailRef?
  let transfer: FileTransfer
  /// Who wrote the message and when (Unix milliseconds), for the image viewer: the original author
  /// and time of an imported message (e2ee.md §4.10).
  var maybeSender: String?
  var maybeSentAt: Int64?
  /// Who wrote an imported message when that is nobody with an account here.
  var importedAuthor: ImportedAuthor?
  /// How long a video or voice message plays, from the sender.
  var maybeDurationMs: Int64?
  /// A voice message's waveform from the sender (#204), one loudness byte per bar; checked by the
  /// core, so present only on voice messages.
  var maybeWaveform: [UInt8]?
  /// The motion of a Live Photo or Motion Photo (#2181): played on request, downloaded only then.
  var motion: MotionInfo?

  var id: String { fileId }
  /// A picture with motion to play (#2181).
  var isLive: Bool { isImage && motion != nil }
  var isImage: Bool { mediaType.hasPrefix("image/") }
  var isVideo: Bool { mediaType.hasPrefix("video/") }
  /// A video that opens in the player: on the server or here, not one still going up.
  var opensInVideoPlayer: Bool { isVideo && ["local", "remote", "downloading", "failed"].contains(transfer.state) }
  /// An audio file with a waveform: shown as a voice message with its own player (#204).
  var isVoiceMessage: Bool { mediaType.hasPrefix("audio/") && !(maybeWaveform ?? []).isEmpty }
}

/// A page of a files list (#2512): the files read so far, newest first and without their
/// thumbnails, and whether older ones exist.
struct FilePage: Equatable, Sendable {
  var files: [FileInfo]
  var hasMore: Bool

  /// The page a `files_page` answer carries; nil for an answer without files.
  init?(answer: ChatAnswer) {
    guard let files = answer.files else { return nil }
    self.files = files
    hasMore = answer.hasMore ?? false
  }

  init(files: [FileInfo], hasMore: Bool) {
    self.files = files
    self.hasMore = hasMore
  }
}

/// Who wrote an imported message: `person` (the file's sender), `deleted` or `named` (a bot).
struct ImportedAuthor: Decodable, Equatable, Sendable {
  let kind: String
  let name: String?

  /// The name shown instead of an account: a bot's old name or "Deleted user"; nil for a person.
  var standInName: String? {
    switch kind {
    case "named": return name
    case "deleted": return deletedUserName
    default: return nil
    }
  }
}

/// A link preview generated by the sender's core (the receiving device never fetches the URL).
struct LinkPreview: Decodable, Equatable, Sendable {
  let url: String
  let maybeTitle: String?
  let maybeDescription: String?
  let maybeSiteName: String?
  /// Its picture, by reference (#2674).
  let maybeImage: ThumbnailRef?

  /// Only web links are opened from a preview; the URL comes from another user's message.
  var maybeOpenableURL: URL? {
    guard let url = URL(string: url), let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https"
    else { return nil }
    return url
  }
}

/// The link preview under the composer's draft (#2073), tagged by `state`: `loading` (with `url`),
/// `ready` (with `preview`) or `none`. A state this version doesn't know shows nothing.
struct ComposerLinkPreview: Decodable, Equatable, Sendable {
  var state: String
  var url: String?
  var preview: LinkPreview?

  static let none = ComposerLinkPreview(state: "none")

  var isLoading: Bool { state == "loading" && url != nil }
  var maybeReady: LinkPreview? { state == "ready" ? preview : nil }
  var isShown: Bool { isLoading || maybeReady != nil }
}

/// Why the outbox waits (teamcraft-client-api `send_state::SendWait`).
struct SendWait: Decodable, Equatable, Sendable {
  /// `rate_limited`, `server_unavailable`, `unreachable`, `sign_in_required`; newer cores may add more.
  let reason: String
  /// When the core tries again (Unix milliseconds); unknown while offline.
  let retryAtMs: Int64?
}

/// Where an own message stands (#2536): the clock while queued, one tick once the server has it,
/// two grey ticks once a device of every other member has it, two blue ticks once read, "not sent"
/// when refused. The core decides it (teamcraft-client-api `send_state`); the app only maps it to
/// an icon, so the order of the checks is the same as on desktop, web and Android.
enum SendState: Equatable, Sendable {
  case queued, sent, delivered, read, failed

  /// The state of `message`, an own message: the core's answer in `maybeExtras`, or, while those
  /// are on their way, what the pending bit of its ID says. A state of a newer core shows as sent.
  static func shown(_ message: Message, _ maybeExtras: MessageExtras?) -> SendState {
    guard let extras = maybeExtras, extras.message == message.id, let wire = extras.sendState else {
      return message.isPending ? .queued : .sent
    }
    switch wire {
    case "queued": return .queued
    case "delivered": return .delivered
    case "read": return .read
    case "failed": return .failed
    default: return .sent
    }
  }

  /// Whether the list's footer has something to say beyond the plain "sent" tick.
  var isWorthALine: Bool { self != .sent }
}

/// What a message has beyond its text (`MessageExtras`).
struct MessageExtras: Decodable, Equatable, Sendable {
  let message: String
  let files: [FileInfo]?
  let maybeLinkPreview: LinkPreview?
  /// The server rejected this own message; it waits for "retry" or "delete".
  let isSendFailed: Bool?
  let maybeReply: ReplyPreview?
  let isPinned: Bool?
  let isSaved: Bool?
  /// Earlier versions, oldest first (empty if never edited).
  let edits: [MessageEdit]?
  /// Deleted for everyone: a placeholder instead of the body.
  let isDeleted: Bool?
  let maybeForwarded: ForwardedFrom?
  /// An own message the other member of a DM read: two ticks instead of one (#769).
  let isRead: Bool?
  /// An own message that reached a device of every other member: two grey ticks (#598).
  let isDelivered: Bool?
  /// An own message's state as the core decided it (#2536); read through `SendState.shown`.
  let sendState: String?
  /// Why an own message still waits in the outbox, once that is more than a blip (#2535).
  let sendWait: SendWait?
  /// A membership or channel change someone made, shown as a line instead of a bubble.
  let maybeWorkspaceEvent: WorkspaceEvent?
  /// Somebody else's voice message the user hasn't played yet, on any device (#204).
  let isVoiceUnplayed: Bool?
}

/// A membership or channel change and who made it (`WorkspaceEvent`, tagged by `event`). Read
/// leniently: a field missing or an event this version doesn't know never fails the extras.
enum WorkspaceEvent: Decodable, Equatable, Sendable {
  case memberAdded(user: String, by: String, sharesHistory: Bool)
  case memberRemoved(user: String, by: String)
  // Changes the server reports of the channel (issue #818): `maybeBy` names who made one only when
  // that member's own announcement matched it; `nil` words the line as the server's statement.
  case archived(maybeBy: String?)
  case unarchived(maybeBy: String?)
  case madePrivate(maybeBy: String?)
  case madePublic(maybeBy: String?)
  /// To the space named `space`; empty if this device doesn't know its name.
  case moved(maybeBy: String?, space: String)
  case pinned(by: String)
  /// A workspace admin joined the private channel (admin.md §2.4): by themselves, or let in by the
  /// channel owner `maybeApprovedBy` who answered their request.
  case adminJoined(user: String, maybeApprovedBy: String?)
  /// A workspace admin joined the private channel because `by` added them without an approval to
  /// ask for (admin.md §2.4.2).
  case adminAdded(user: String, by: String)
  /// `by` moved the conversation's call into the meeting room `room` (issue #1290). `roomName` is
  /// empty if the user isn't in the room: the line links to it only when it is set.
  case callMoved(by: String, room: String, roomName: String)
  /// Strict channels (docs/e2ee.md §4.6.2): `user` is new in the group, or gone from it, since this
  /// device's last tree. Read as `.unknown` if `change` is neither "joined" nor "gone".
  case joinedWhileAway(user: String)
  case goneWhileAway(user: String)
  case unknown

  private enum CodingKeys: String, CodingKey {
    case event, user, by, history, space, approvedBy, addedBy, room, roomName, change
  }

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    let text = { (key: CodingKeys) -> String? in try? container.decodeIfPresent(String.self, forKey: key) }
    let by = text(.by) ?? ""
    let maybeBy = by.isEmpty ? nil : by
    switch text(.event) {
    case "member_added": self = .memberAdded(user: text(.user) ?? "", by: by, sharesHistory: text(.history) == "full")
    case "member_removed": self = .memberRemoved(user: text(.user) ?? "", by: by)
    case "archived": self = .archived(maybeBy: maybeBy)
    case "unarchived": self = .unarchived(maybeBy: maybeBy)
    case "made_private": self = .madePrivate(maybeBy: maybeBy)
    case "made_public": self = .madePublic(maybeBy: maybeBy)
    case "moved": self = .moved(maybeBy: maybeBy, space: text(.space) ?? "")
    case "pinned": self = .pinned(by: by)
    case "admin_joined":
      if let addedBy = text(.addedBy), !addedBy.isEmpty {
        self = .adminAdded(user: text(.user) ?? "", by: addedBy)
      } else {
        self = .adminJoined(user: text(.user) ?? "", maybeApprovedBy: text(.approvedBy).flatMap { $0.isEmpty ? nil : $0 })
      }
    case "call_moved": self = .callMoved(by: by, room: text(.room) ?? "", roomName: text(.roomName) ?? "")
    case "changed_while_away":
      switch text(.change) {
      case "joined": self = .joinedWhileAway(user: text(.user) ?? "")
      case "gone": self = .goneWhileAway(user: text(.user) ?? "")
      default: self = .unknown
      }
    default: self = .unknown
    }
  }
}

/// Where a forwarded message came from.
struct ForwardedFrom: Decodable, Equatable, Sendable {
  let authorName: String
}

/// The quoted message of a reply, as much as the reader can see of it.
struct ReplyPreview: Decodable, Equatable, Sendable {
  /// The quoted message, if this device has it.
  let maybeMessage: String?
  let author: String
  let excerpt: String
  /// The one picture of an album the reply answers (#241); it still shows when the picture is gone.
  let attachment: ReplyAttachmentPreview?
}

/// The picture a reply quotes.
struct ReplyAttachmentPreview: Decodable, Equatable, Sendable {
  let fileId: String
  let fileName: String
  /// The quote's own copy of the picture, by reference (#2674).
  let thumbnail: ThumbnailRef?
  /// The picture is still in the quoted message: the quote can open it.
  let canOpen: Bool?
}

/// An earlier version of an edited message.
struct MessageEdit: Decodable, Equatable, Sendable {
  let body: String
  /// Unix milliseconds.
  let replacedAt: Int64
}

/// Where a message link points (`teamcraft:/c/…/m/…[/t/…]`).
struct PermalinkTarget: Decodable, Equatable, Sendable {
  let conversation: String
  let message: String
  let maybeThread: String?
}

/// Others typing in one place right now (#882): a conversation itself, or with `maybeThread` a reply in
/// one of its threads.
struct TypingPlace: Decodable, Equatable, Sendable {
  let conversation: String
  let maybeThread: String?
  let users: [String]
}

/// The tagged answer of a `ChatQuery`; read the field that belongs to its `answer`.
struct ChatAnswer: Decodable, Sendable {
  let answer: String
  let extras: [MessageExtras]?
  let files: [FileInfo]?
  /// A page of files (`conversationFilesPage`, `spaceFilesPage`): older ones exist.
  var hasMore: Bool?
  /// `ChatQuery.conversationFile`: the one file, with its thumbnail; absent when this device has no
  /// such file.
  var file: FileInfo?
  let maybeBytes: Int64?
  let maybeTarget: PermalinkTarget?
  let users: [String]?
  /// `ChatQuery.typingNow`: everyone typing anywhere.
  let typing: [TypingPlace]?
  let maybeLink: String?
  let channels: [BrowsableChannel]?
  let guests: [ExpiringGuest]?
  let unseen: UnseenReactions?
  let maybeBody: String?
  /// `ChatQuery.firstUnread`: the oldest message not read yet.
  let maybeMessage: String?
  /// `ChatQuery.draftReply`: what the composer replies to.
  let maybeReply: ReplyPreview?
  /// `ChatQuery.composerLinkPreview`: the link preview under the composer's draft (#2073).
  var preview: ComposerLinkPreview?
  let olderHistory: OlderHistory?
  var calls: [CallHistoryItem]?
  var items: [SavedItem]?
  var overview: ScheduledOverview?
  /// `ChatQuery.reminders`.
  var reminders: ReminderOverview?
  var drafts: [DraftItem]?
  var sent: [SentItem]?
  /// `ChatQuery.joinableSpaces`: open spaces the user isn't in (#1526).
  var spaces: [JoinableSpace]?
  /// `ChatQuery.thread`: root and replies, oldest first, their authors not named yet.
  var messages: [Message]?
}

/// An open space the user may join, as "Browse spaces" lists it (#1526).
struct JoinableSpace: Decodable, Identifiable, Equatable, Sendable {
  let id: String
  let name: String
  var maybeDescription: String?
  var maybeImageVersion: String?
  var memberCount: Int?
}

/// How far a conversation's history reaches beyond what this device holds.
enum OlderHistory: String, Decodable, Sendable {
  /// More may be on the server: a reader near the oldest row asks for it.
  case available
  case loading
  /// The last request failed; the user can ask again, and the next connection does.
  case failed
  case complete
}

/// Others' reactions to the user's own messages in a conversation that the user hasn't seen: the
/// heart button over the feed (notifications.md, "Reactions to my messages").
struct UnseenReactions: Decodable, Equatable, Sendable {
  var count: Int = 0
  /// The messages they react to, oldest first.
  var messages: [String] = []
}

/// The key backup part of the core's chat snapshot (issue #410): facts the settings put into words.
struct BackupSnapshot: Decodable, Sendable {
  struct Security: Decodable, Sendable {
    let backup: KeyBackup?
  }

  struct KeyBackup: Decodable, Equatable, Sendable {
    /// The encrypted key bag is on the server.
    let isStored: Bool
    /// `passphrase`, `passkey`, `organization`; unknown values are ignored.
    let recovery: [String]?
    /// When the recovery passphrase was last set (epoch milliseconds), if a device recorded it.
    let passphraseSetAt: Int64?

    var hasPassphrase: Bool { recovery?.contains("passphrase") == true }
    var hasOrganization: Bool { recovery?.contains("organization") == true }
    var passphraseSetDate: Date? {
      passphraseSetAt.map { Date(timeIntervalSince1970: TimeInterval($0) / 1000) }
    }
  }

  let security: Security?
}

/// The people whose identity key the server now shows differently, from the core's chat snapshot: the
/// old key stays in use until the user compared the new one (docs/e2ee.md §3).
struct ContactKeysSnapshot: Decodable, Sendable {
  struct Security: Decodable, Sendable {
    let contacts: [Contact]?
  }

  struct Contact: Decodable, Sendable {
    let user: String
    let maybeNewFingerprint: String?
  }

  let security: Security?

  /// The changed keys with the names of `people`, in the core's order.
  func changes(namedBy people: PeopleSnapshot) -> [KeyChange] {
    let names = people.namesById
    return (security?.contacts ?? []).compactMap { contact in
      contact.maybeNewFingerprint.map {
        KeyChange(userId: contact.user, name: names[contact.user] ?? "", fingerprint: $0)
      }
    }
  }
}

/// One person's changed security code, as the settings show it.
struct KeyChange: Equatable, Identifiable, Sendable {
  let userId: String
  let name: String
  let fingerprint: String

  var id: String { userId }
}

/// What the verified roster says about this user, from the core's chat snapshot (issue #1880).
struct OwnRosterSnapshot: Decodable, Sendable {
  struct Security: Decodable, Sendable {
    let owners: Owners?
    /// After an admin reset this user's encryption: the code to read to them (#2803).
    let resetCode: String?
  }

  struct Owners: Decodable, Sendable {
    /// The owners noted another identity provider account for this user than the one they sign in
    /// with (issue #1378): colleagues' apps can't confirm their key until an owner corrects it.
    let isOwnAccountMismatched: Bool?
  }

  let security: Security?

  var isOwnAccountMismatched: Bool { security?.owners?.isOwnAccountMismatched == true }
}

/// The voice message part of the core's chat snapshot (#204): the workspace's verified policy.
struct VoicePolicySnapshot: Decodable, Sendable {
  struct Security: Decodable, Sendable {
    let voiceMessagePolicy: VoiceMessagePolicy?
  }

  let security: Security?
}

/// Whether voice messages may be recorded, and how long (`VoiceMessagePolicy` of the core). Absent
/// before a policy was verified: on, up to 10 minutes.
struct VoiceMessagePolicy: Decodable, Equatable, Sendable {
  static let fallback = VoiceMessagePolicy(enabled: true, maxMinutes: 10)
  /// The longest a workspace may allow, in minutes.
  static let maxAllowedMinutes = 60

  let enabled: Bool
  let maxMinutes: Int

  /// The longest recording in seconds, a stored value outside 1...60 minutes clamped into it.
  var maxSeconds: UInt32 { UInt32(min(max(maxMinutes, 1), Self.maxAllowedMinutes) * 60) }
}

/// The people part of the core's chat snapshot: who can be mentioned, and the former accounts that
/// only name their old messages.
struct PeopleSnapshot: Decodable, Sendable {
  struct Person: Decodable, Identifiable, Sendable {
    let id: String
    let username: String
    let displayName: String
    /// Deleted (issue #630): a tombstone the app names by its own "Deleted user" (issue #751).
    let isDeleted: Bool?
    /// An integration's account: never offered after `@`.
    let isBot: Bool?
    /// The core's name of the presence (`Online`, `DoNotDisturb`, …), for the profile (#2002).
    var presence: String?
    var maybeCustomStatus: Status?

    struct Status: Decodable, Sendable {
      let emoji: String
      let text: String
    }

    /// The name to show: the app's own "Deleted user" for a deleted account, as on desktop and web.
    var shownName: String { isDeleted == true ? deletedUserName : displayName }
  }

  let me: Person
  /// The people to offer in lists, pickers and mentions.
  let users: [Person]?
  /// Deactivated and deleted accounts: offered nowhere, they only name their old messages.
  let formerUsers: [Person]?
  /// Who is in which conversation, for the people the composer offers after `@`.
  let conversations: [Conversation]?

  struct Conversation: Decodable, Sendable {
    let id: String
    let memberIds: [String]?
  }

  /// Names by user ID for reply quotes and calls: everyone this device knows, former accounts
  /// included.
  var namesById: [String: String] { authorsById.mapValues { $0.isDeleted == true ? deletedUserName : $0.displayName } }

  /// Everyone this device knows, former accounts included, to name the authors of messages.
  var authorsById: [String: MessageAuthor] {
    let everyone = (users ?? []) + [me] + (formerUsers ?? [])
    return Dictionary(
      everyone.map { ($0.id, MessageAuthor(id: $0.id, displayName: $0.displayName, isDeleted: $0.isDeleted)) },
      uniquingKeysWith: { first, _ in first })
  }
}

/// The app's own name for a deleted account in the user's language, instead of the server's
/// placeholder (issue #751).
private var deletedUserName: String { String(localized: "user_deleted_name") }

/// A message as the core reads it (`Message` of teamcraft-client-api, issue #1623), the one
/// representation the feed, threads and chat list show: a field the core's model gains reaches the
/// app by declaring it here. The wire names the author by ID only; `authorName` and
/// `isAuthorDeleted` are filled by `named(_:)` with the names the read came with.
struct Message: Decodable, Equatable, Identifiable, Sendable {
  /// Why a message shows as a placeholder (issue #888); a state of a newer core shows as
  /// `notAvailable`.
  enum Placeholder: String, Decodable, Equatable, Sendable {
    /// "Waiting for this message": its key may still come.
    case waiting
    /// "Not available on this device": no key is expected here.
    case notAvailable = "not_available"
    /// "This message couldn't be decrypted".
    case failed
    /// "Message without content": its files failed, sent by a version that didn't keep it back (#2820).
    case empty

    init(from decoder: Decoder) throws {
      self = Placeholder(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .notAvailable
    }
  }

  /// What a system message reports (issue #769); the message's author is who joined, left, renamed
  /// or changed the topic.
  enum SystemEvent: Equatable, Sendable {
    case joined
    case left
    case renamed(name: String)
    case topicChanged(topic: String)
  }

  /// An integration source a bot's message shows instead of the bot (docs/bridge.md, "Source
  /// identity").
  struct Source: Decodable, Equatable, Sendable {
    let name: String
    var picture: String?

    private enum CodingKeys: String, CodingKey {
      case name
      case picture = "pictureSha256"
    }
  }

  /// Where an imported message came from (e2ee.md §4.10); only its author matters to the app.
  struct Imported: Decodable, Equatable, Sendable {
    let author: ImportedAuthor
  }

  let id: String
  let conversationId: String
  let authorId: String
  let sentAtMs: Int64
  let body: String
  var isEdited = false
  var replyCount: UInt32 = 0
  /// Set on replies: the thread (root message ID) they belong to.
  var maybeThreadId: String?
  var reactions: [Reaction] = []
  /// `nil` for messages people wrote and for changes that come with the extras.
  var maybeSystemEvent: SystemEvent?
  /// A call in the conversation, shown as a tile at its start (docs/notifications.md, "Calls in
  /// the timeline"); `authorId` is who started it.
  var maybeCall: CallTile?
  /// Drawn as a line or tile of its own, without a name above it: a join, a change, a call.
  var isLine = false
  /// Set while this device can't read the message: the bubble shows the placeholder's text
  /// instead of `body` (empty then). It fills in place once readable.
  var maybePlaceholder: Placeholder?
  var maybeSource: Source?
  var maybeImported: Imported?
  /// Handles of the user groups the sender's device expanded (issue #206): those `@words` show as
  /// group mentions.
  var groupMentions: [String] = []
  /// The workspace emoji the text names by `:shortcode:` (issue #207), from the ciphertext.
  var customEmoji: [CustomEmojiRef] = []
  /// The sender named this user among the people to notify.
  var mentionsMe = false
  /// A poll (#205), counted by the core from the encrypted votes: shown instead of `body`.
  var maybePoll: Poll?
  /// A workspace sticker (issue #2132): its picture shows instead of `body`, which is the fallback
  /// text ("[Sticker: …]") while this device lacks the picture.
  var maybeSticker: StickerRef?
  /// As the app shows the author: a source's or an imported bot's name, else the account's, with
  /// the app's own "Deleted user" for a deleted one (issue #751). Not on the wire.
  var authorName = ""
  var isAuthorDeleted = false

  /// Written here, not yet accepted by the server: outbox messages carry the core's pending bit
  /// (`PENDING_ID_BIT`) in their ID.
  var isPending: Bool { (Int64(id) ?? 0) & (1 << 62) != 0 }
  /// `authorName` is an integration source's: the bubble shows the bot badge with it.
  var isAuthorSource: Bool { maybeSource != nil }
  var maybeSourcePictureSha256: String? { maybeSource?.picture }

  /// The author's name as the app shows it: an integration source's always says it's a bot.
  var shownAuthorName: String {
    isAuthorSource ? String(localized: "source_sender \(authorName)") : authorName
  }

  init(
    id: String, conversationId: String, authorId: String, sentAtMs: Int64, body: String, authorName: String = "",
    isEdited: Bool = false, replyCount: UInt32 = 0, maybeThreadId: String? = nil, reactions: [Reaction] = [],
    maybeSystemEvent: SystemEvent? = nil, maybePlaceholder: Placeholder? = nil, maybeSource: Source? = nil,
    groupMentions: [String] = [], customEmoji: [CustomEmojiRef] = [], mentionsMe: Bool = false,
    isAuthorDeleted: Bool = false, maybeSticker: StickerRef? = nil
  ) {
    self.id = id
    self.conversationId = conversationId
    self.authorId = authorId
    self.sentAtMs = sentAtMs
    self.body = body
    self.authorName = authorName
    self.isEdited = isEdited
    self.replyCount = replyCount
    self.maybeThreadId = maybeThreadId
    self.reactions = reactions
    self.maybeSystemEvent = maybeSystemEvent
    self.isLine = maybeSystemEvent != nil
    self.maybePlaceholder = maybePlaceholder
    self.maybeSource = maybeSource
    self.groupMentions = groupMentions
    self.customEmoji = customEmoji
    self.mentionsMe = mentionsMe
    self.isAuthorDeleted = isAuthorDeleted
    self.maybeSticker = maybeSticker
  }

  /// The message with its author named from `authors` (by user ID), as the core's typed records
  /// did: a source's or an imported bot's own name first; a deleted account, and somebody imported
  /// without an account here, as the app's own "Deleted user" (issue #751).
  func named(_ authors: [String: MessageAuthor]) -> Message {
    var named = self
    let maybeAuthor = authors[authorId]
    named.isAuthorDeleted = maybeAuthor?.isDeleted == true || maybeImported?.author.kind == "deleted"
    if let source = maybeSource {
      named.authorName = source.name
    } else if maybeImported?.author.kind == "named" {
      named.authorName = maybeImported?.author.name ?? ""
    } else {
      named.authorName = maybeAuthor?.displayName ?? ""
    }
    if named.isAuthorDeleted { named.authorName = deletedUserName }
    named.reactions = reactions.map { $0.named(authors) }
    return named
  }

  private enum CodingKeys: String, CodingKey {
    case id, body, reactions, groupMentions, customEmoji, mentionsMe, kind, isEdited, replyCount
    case conversationId = "conversation"
    case authorId = "author"
    case sentAtMs = "sentAt"
    case maybeThreadId = "maybeThread"
    case maybePlaceholder = "placeholder"
    case maybeSource = "source"
    case maybeImported = "imported"
    case maybePoll = "poll"
    case maybeSticker = "sticker"
  }

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    id = try container.decode(String.self, forKey: .id)
    conversationId = try container.decode(String.self, forKey: .conversationId)
    authorId = try container.decode(String.self, forKey: .authorId)
    sentAtMs = try container.decode(Int64.self, forKey: .sentAtMs)
    body = try container.decodeIfPresent(String.self, forKey: .body) ?? ""
    isEdited = try container.decodeIfPresent(Bool.self, forKey: .isEdited) ?? false
    replyCount = try container.decodeIfPresent(UInt32.self, forKey: .replyCount) ?? 0
    maybeThreadId = try container.decodeIfPresent(String.self, forKey: .maybeThreadId)
    reactions = try container.decodeIfPresent([Reaction].self, forKey: .reactions) ?? []
    // A kind this version doesn't know is no system event; the message still shows.
    let maybeKind = try? container.decodeIfPresent(MessageKind.self, forKey: .kind)
    maybeSystemEvent = maybeKind?.maybeSystemEvent
    maybeCall = maybeKind?.maybeCall
    isLine = maybeKind?.isLine ?? false
    maybePlaceholder = try container.decodeIfPresent(Placeholder.self, forKey: .maybePlaceholder)
    maybeSource = try? container.decodeIfPresent(Source.self, forKey: .maybeSource)
    maybeImported = try? container.decodeIfPresent(Imported.self, forKey: .maybeImported)
    groupMentions = try container.decodeIfPresent([String].self, forKey: .groupMentions) ?? []
    customEmoji = (try? container.decodeIfPresent([CustomEmojiRef].self, forKey: .customEmoji)) ?? []
    mentionsMe = try container.decodeIfPresent(Bool.self, forKey: .mentionsMe) ?? false
    // A poll this version can't read shows its text, which older versions show too.
    maybePoll = try? container.decodeIfPresent(Poll.self, forKey: .maybePoll)
    // Absent from older cores; one this version can't read shows its fallback text.
    maybeSticker = try? container.decodeIfPresent(StickerRef.self, forKey: .maybeSticker)
  }
}

/// A reaction under a message: the emoji (or a custom emoji's `:shortcode:`), how many, and whether
/// the user is among them.
struct Reaction: Decodable, Equatable, Sendable {
  let emoji: String
  let count: UInt32
  var reactedByMe = false
  /// Who reacted: the viewer first, then oldest first, capped by the core; `count` is the total.
  var reactors: [String] = []
  /// The names of the others among `reactors` this device knows (the viewer and unknown people
  /// left out), set by `Message.named`. An unknown person only counts; no ID is ever shown.
  var otherNames: [String] = []
  /// A workspace emoji's picture, when the reaction named one (issue #207).
  var maybeCustom: CustomEmojiRef?

  init(
    emoji: String, count: UInt32, reactedByMe: Bool = false, reactors: [String] = [],
    otherNames: [String] = [], maybeCustom: CustomEmojiRef? = nil
  ) {
    self.emoji = emoji
    self.count = count
    self.reactedByMe = reactedByMe
    self.reactors = reactors
    self.otherNames = otherNames
    self.maybeCustom = maybeCustom
  }

  /// People behind the count that have no name to show (departed, unknown to this device).
  var unnamedCount: Int { max(0, Int(count) - otherNames.count - (reactedByMe ? 1 : 0)) }

  /// This reaction with the others named from `authors` (by user ID).
  func named(_ authors: [String: MessageAuthor]) -> Reaction {
    var named = self
    named.otherNames = reactors.dropFirst(reactedByMe ? 1 : 0).compactMap { id in
      authors[id].map { $0.isDeleted == true ? deletedUserName : $0.displayName }
    }
    return named
  }

  private enum CodingKeys: String, CodingKey {
    case emoji, count, reactedByMe, reactors
    case maybeCustom = "custom"
  }

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    emoji = try container.decode(String.self, forKey: .emoji)
    count = try container.decode(UInt32.self, forKey: .count)
    reactedByMe = try container.decodeIfPresent(Bool.self, forKey: .reactedByMe) ?? false
    reactors = (try? container.decodeIfPresent([String].self, forKey: .reactors)) ?? []
    maybeCustom = try? container.decodeIfPresent(CustomEmojiRef.self, forKey: .maybeCustom)
  }
}

/// A workspace emoji a message or reaction uses: the name it had and the hash of its picture
/// (issue #207). Without the picture on this device it shows as `:shortcode:`.
struct CustomEmojiRef: Decodable, Equatable, Hashable, Sendable {
  let shortcode: String
  let sha256: String
}

/// A sent workspace sticker (issue #2132): the pack (32 hex) and name it had when sent, its alt
/// text and the hash (64 hex) of its picture. Without the picture the message's text shows.
struct StickerRef: Decodable, Equatable, Hashable, Sendable {
  let pack: String
  let name: String
  let alt: String
  let sha256: String
}

/// A call's tile in the timeline: the core's `CallTile`.
struct CallTile: Decodable, Equatable, Sendable {
  enum State: Equatable, Sendable {
    case ongoing
    /// `nil`: the server lost the end, so there is no duration.
    case ended(maybeDurationMs: Int64?)
  }

  let call: String
  let state: State
  /// The call rang the user and they never joined.
  var isMissed = false

  init(call: String, state: State, isMissed: Bool = false) {
    self.call = call
    self.state = state
    self.isMissed = isMissed
  }

  private enum CodingKeys: String, CodingKey { case call, state, isMissed }
  private enum StateKeys: String, CodingKey { case state, durationMs }

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    call = try container.decode(String.self, forKey: .call)
    isMissed = try container.decodeIfPresent(Bool.self, forKey: .isMissed) ?? false
    let fields = try container.nestedContainer(keyedBy: StateKeys.self, forKey: .state)
    let name = try fields.decode(String.self, forKey: .state)
    let maybeDurationMs = try fields.decodeIfPresent(Int64.self, forKey: .durationMs)
    // An unknown state of a newer core reads as over, without a duration.
    state = name == "ongoing" ? .ongoing : .ended(maybeDurationMs: maybeDurationMs)
  }
}

/// `MessageKind` of the core, externally tagged: `"User"`, `"Change"`, `{"System": event}`,
/// `{"Call": tile}` or `{"Log": level}`. Only the system events and calls matter to the app.
private struct MessageKind: Decodable {
  var maybeSystemEvent: Message.SystemEvent?
  var maybeCall: CallTile?
  var isLine = false

  private struct Key: CodingKey {
    let stringValue: String
    var intValue: Int? { nil }
    init(_ stringValue: String) { self.stringValue = stringValue }
    init(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { nil }
  }

  init(from decoder: Decoder) throws {
    // "User" and "Change" are plain strings; "Log" carries a level.
    if let container = try? decoder.container(keyedBy: Key.self), container.contains(Key("Call")) {
      maybeCall = try? container.decode(CallTile.self, forKey: Key("Call"))
      isLine = true
      return
    }
    guard let container = try? decoder.container(keyedBy: Key.self), container.contains(Key("System")) else {
      isLine = (try? decoder.singleValueContainer().decode(String.self)) == "Change"
      return
    }
    isLine = true
    if let unit = try? container.decode(String.self, forKey: Key("System")) {
      maybeSystemEvent =
        switch unit {
        case "Joined": .joined
        case "Left": .left
        default: nil
        }
      return
    }
    let event = try container.nestedContainer(keyedBy: Key.self, forKey: Key("System"))
    if event.contains(Key("Renamed")) {
      let fields = try event.nestedContainer(keyedBy: Key.self, forKey: Key("Renamed"))
      maybeSystemEvent = .renamed(name: try fields.decode(String.self, forKey: Key("name")))
    } else if event.contains(Key("TopicChanged")) {
      let fields = try event.nestedContainer(keyedBy: Key.self, forKey: Key("TopicChanged"))
      maybeSystemEvent = .topicChanged(topic: try fields.decode(String.self, forKey: Key("topic")))
    } else {
      maybeSystemEvent = nil
    }
  }
}

/// Who wrote a message, as a read names them (`User` of the core).
struct MessageAuthor: Decodable, Equatable, Sendable {
  let id: String
  let displayName: String
  /// Deleted (issue #630): named by the app's own "Deleted user" (issue #751).
  var isDeleted: Bool?
}

/// What a feed that pages back shows of a conversation (issue #1058): the messages from the oldest
/// one it shows to the newest, oldest first, with their authors named.
struct MessagePage: Equatable, Sendable {
  var messages: [Message]
  /// Older messages exist: the list can page further back.
  var hasOlder: Bool
  /// History this device never read between these messages, oldest first (#1156).
  var gaps: [HistoryGap] = []
  /// Newer messages exist (issue #2618): a window away from the newest messages, which pages
  /// forward and offers the jump to the newest; new messages don't show in it meanwhile.
  var hasNewer = false
  /// How many messages the whole feed has: a window counts those that arrive meanwhile.
  var total = 0
}

/// `MessageTail` of the core: a page of the feed with the authors this device knows, so it shows
/// named without reading the snapshot.
struct MessageTail: Decodable, Sendable {
  let messages: [Message]
  let hasOlder: Bool
  let hasNewer: Bool?
  let total: Int?
  let gaps: [HistoryGap]?
  let maybeMe: MessageAuthor?
  let authors: [MessageAuthor]?

  /// The page with every author named.
  var page: MessagePage {
    let byId = authorsById((authors ?? []) + (maybeMe.map { [$0] } ?? []))
    return MessagePage(
      messages: messages.map { $0.named(byId) }, hasOlder: hasOlder, gaps: gaps ?? [], hasNewer: hasNewer ?? false,
      total: total ?? 0)
  }
}

/// `authors` by user ID, the first of each.
func authorsById(_ authors: [MessageAuthor]) -> [String: MessageAuthor] {
  Dictionary(authors.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
}

/// `ChatPreviews` of the core (#1876): the line under each conversation of the chat list, at most
/// one message per conversation, with only their authors (never the whole snapshot).
struct ChatPreviews: Decodable, Sendable {
  let messages: [Message]
  let authors: [MessageAuthor]?

  /// The messages with their authors named.
  var named: [Message] {
    let byId = authorsById(authors ?? [])
    return messages.map { $0.named(byId) }
  }
}

/// A message the search found (`SearchHit` of the core) and where it is.
struct SearchHit: Decodable, Sendable {
  var message: Message
  let conversationName: String
  /// In the user's notes to themself: `conversationName` is empty, the app names it (issue #1041).
  var isNotesToSelf: Bool?
  let maybeSpaceName: String?

  /// The conversation name the hit's row shows (same rule as `ConversationItem.listName`).
  var listName: String { conversationListName(conversationName, isNotesToSelf: isNotesToSelf == true) }
}

/// `NamedSearchResults` of the core (#1876): the hits with the authors this device knows, so a
/// keystroke doesn't decode the whole snapshot.
struct NamedSearchResults: Decodable, Sendable {
  let hits: [SearchHit]
  let authors: [MessageAuthor]?

  /// The hits with their authors named.
  var named: [SearchHit] {
    let byId = authorsById(authors ?? [])
    return hits.map { hit in
      var named = hit
      named.message = hit.message.named(byId)
      return named
    }
  }
}

/// A hole in the history among a page's messages (#1156, `HistoryGap` of the core): the list shows
/// it where it is and asks for it once the reader comes near (`fill_history_gap`).
struct HistoryGap: Decodable, Equatable, Sendable {
  /// The newest message before it: what a request names it by.
  let after: String
  /// How many of the page's messages come before it (0: above the first).
  let index: Int
  /// How the conversation's last request for a hole stands.
  let status: OlderHistory

  /// Nothing asked yet, or the last request was answered: a reader near it asks.
  var isAskable: Bool { status == .available || status == .complete }
}

/// A meeting as the server lists it (`GET /meetings`).
struct Meeting: Decodable, Equatable, Identifiable, Sendable {
  let id: String
  let title: String
  /// Unix milliseconds.
  let startsAt: Int64
  let endsAt: Int64
  /// `scheduled`, `cancelled` or `ended`.
  let status: String
  let conversationId: String
  /// The space it was scheduled in; its chat stays outside spaces.
  var spaceId: String?
  let attendees: [MeetingAttendee]?
  /// Who scheduled it: only they edit and cancel it (#1841). Absent in older test data.
  var organizerUserId: String?
  /// The repeat rule of a series (each occurrence is listed); the core reads it, the list only
  /// asks whether there is one.
  var recurrence: MeetingRecurrenceMark?
  /// Of a series: only this occurrence is cancelled (its organizer can restore just it, #1905).
  var isOccurrenceCancelled: Bool?
  /// Of a series that skips public holidays: this occurrence is left out as one.
  var isOccurrenceHoliday: Bool?
  /// Whom the organizer made co-hosts (#1720): they invite guests and decide in the lobby too.
  var coHostUserIds: [String]?

  var isRepeating: Bool { recurrence != nil }

  /// The addresses of the people invited by e-mail (no account), for "Send by e-mail".
  var emailInvitees: [String] {
    (attendees ?? []).filter { $0.userId == nil }.compactMap(\.email)
  }

  var startDate: Date { Date(timeIntervalSince1970: TimeInterval(startsAt) / 1000) }
  /// One occurrence of a repeating meeting: the series' ID and its start.
  var occurrenceKey: String { "\(id)-\(startsAt)" }
  var endDate: Date { Date(timeIntervalSince1970: TimeInterval(endsAt) / 1000) }

  /// The user's own answer to the invitation, if they are an invitee.
  func rsvp(of userId: String) -> RsvpAnswer? {
    attendees?.first { $0.userId == userId }.map { RsvpAnswer(rawValue: $0.rsvp) ?? .needsAction }
  }
}

/// That a meeting repeats; what its rule says is the core's to read.
struct MeetingRecurrenceMark: Decodable, Equatable, Sendable {}

struct MeetingAttendee: Decodable, Equatable, Sendable {
  let userId: String?
  let rsvp: String
  /// The address of somebody invited by e-mail (no account).
  var email: String? = nil
  var name: String? = nil
  /// The organizer mails this invitee from their own mail program; the server doesn't.
  var sentByOrganizer: Bool? = nil
}

struct MeetingList: Decodable, Sendable {
  let meetings: [Meeting]
}

/// An invitee's answer (`RsvpStatus` of the server).
enum RsvpAnswer: String, CaseIterable, Identifiable, Sendable {
  case needsAction = "needs_action"
  case accepted
  case declined
  case tentative

  var id: String { rawValue }
}

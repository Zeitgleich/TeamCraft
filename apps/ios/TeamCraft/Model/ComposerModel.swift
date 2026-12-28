import Foundation
import Observation

/// What the composer needs from the app around it: `AppModel`, or a fake in tests. Each call gets
/// it, so a composer never works without one.
@MainActor
protocol ComposerHost: AnyObject {
  var shownSends: ShownSends { get }
  func perform(_ action: ChatAction) async
  func performChecked(_ action: ChatAction) async -> Bool
  func performReporting(_ action: ChatAction) async -> AppFailure?
  func draft(conversationId: String, threadId: String?) async -> String
  func draftReply(conversationId: String) async -> ComposerReply?
  func draftFiles(conversationId: String, threadId: String?) async -> [DraftFileItem]?
}

extension AppModel: ComposerHost {}

/// The composer of one conversation, or of one of its threads: the text, the picked files and the
/// reply, and what happens to them when they are sent, scheduled or stored as the draft (#2845),
/// as Android's `ComposerState`. `ChatPane` draws it and asks before a send that notifies many.
@MainActor
@Observable
final class ComposerModel {
  let conversationId: String
  let maybeThreadId: String?
  /// The user's own ID: who wrote a message shown ahead of the core.
  let myId: String

  var draft = ""
  private(set) var maybeEditing: Message?
  /// What the next message replies to; kept in the core with the draft (#1115).
  var maybeReply: ComposerReply?
  private(set) var attachments: [PickedFile] = []
  /// The draft's files as the core has them (#1220): those not picked here show beside the picks.
  private(set) var draftFileItems: [DraftFileItem] = []
  /// The draft's link preview (#2073), made by the core; read again on each change.
  var linkPreview = ComposerLinkPreview.none
  var attachmentError: AttachmentError?
  var isSendFailed = false
  var isScheduleTooLarge = false
  /// The stored draft was read; saving before that would overwrite it with the empty field.
  private(set) var isDraftLoaded = false
  /// The stored reply target was read; saving before that would forget it.
  private(set) var isReplyLoaded = false
  /// Draft files removed or sent here, hidden while the core catches up.
  private var goneDraftIds: Set<String> = []
  /// Whether an edit still waits for the typing pause (#1391).
  @ObservationIgnored private var draftSave = DraftSave()
  /// This text's message ID until the server took it, so a retry after a lost answer holds one message.
  @ObservationIgnored private var maybeScheduleAttempt: (body: String, id: String)?

  init(conversationId: String, maybeThreadId: String?, myId: String) {
    self.conversationId = conversationId
    self.maybeThreadId = maybeThreadId
    self.myId = myId
  }

  /// Where the list shows the rows sent ahead of the core: the conversation or the thread.
  var shownPlace: ShownSends.Place {
    ShownSends.Place(conversationId: conversationId, maybeThreadId: maybeThreadId)
  }

  /// The draft's files not picked here, and those of them that go out with the next send.
  var otherFiles: [DraftFileItem] { otherDraftFiles(draftFileItems, local: attachments, gone: goneDraftIds) }
  var sendableOtherFiles: [DraftFileItem] { otherFiles.filter(\.isSendable) }

  /// Neither text nor files, and no edit: what the next message would be made of.
  var isEmpty: Bool { maybeEditing == nil && trimmedDraft.isEmpty && !hasFiles }

  var canSubmit: Bool { !trimmedDraft.isEmpty || (maybeEditing == nil && hasFiles) }

  /// Whether the composer holds what can wait: text, without files.
  var canSchedule: Bool { !trimmedDraft.isEmpty && maybeEditing == nil && !hasFiles }

  // MARK: Text

  /// The text changed to `text`, typed or set.
  func draftChanged(to text: String) {
    if isDraftLoaded && maybeEditing == nil {
      draftSave.edit(text, conversationId: conversationId, threadId: maybeThreadId)
    }
    // Another text is another message, also if the same words come back later.
    if let attempt = maybeScheduleAttempt, attempt.body != text { maybeScheduleAttempt = nil }
  }

  func startEditing(_ message: Message) {
    maybeEditing = message
    draft = message.body
  }

  func cancelEditing() {
    maybeEditing = nil
    draft = ""
  }

  /// Text another app shared, below what is typed already (#208).
  func append(sharedText: String, through host: some ComposerHost) async {
    draft = draft.isEmpty ? sharedText : draft + "\n" + sharedText
    await updateLink(for: draft, through: host)
  }

  // MARK: The draft in the core

  /// Reads the draft the core keeps (issue #158), also from the user's other devices.
  func loadDraft(through host: some ComposerHost) async {
    // Text typed in the place just left is stored there first, not lost with the pause (#1391).
    await saveDraft(through: host)
    isDraftLoaded = false
    let stored = await host.draft(conversationId: conversationId, threadId: maybeThreadId)
    draftSave.loaded(stored)
    if draft.isEmpty { draft = stored }
    isDraftLoaded = true
    await reloadDraftFiles(through: host)
    // A preview lost to a restart, or of a draft from another device, is made now.
    if !draft.isEmpty { await updateLink(for: draft, through: host) }
  }

  /// What the user was answering when the app was killed comes back with the text (#1115). A
  /// thread's composer replies to nothing.
  func loadReply(through host: some ComposerHost) async {
    guard maybeThreadId == nil else { return }
    if maybeReply == nil { maybeReply = await host.draftReply(conversationId: conversationId) }
    isReplyLoaded = true
  }

  func reloadDraftFiles(through host: some ComposerHost) async {
    guard let files = await host.draftFiles(conversationId: conversationId, threadId: maybeThreadId) else { return }
    if files != draftFileItems { draftFileItems = files }
  }

  /// Keeps the composer text in the core; an edit of a sent message is no draft.
  /// With `typed`, only if that text still waits (the pause is over); else whatever waits.
  func saveDraft(ifStill typed: String? = nil, through host: some ComposerHost) async {
    guard maybeEditing == nil else { return }
    let maybeDue = typed.map { draftSave.takeDue(for: $0) } ?? draftSave.takePending()
    guard let due = maybeDue else { return }
    await host.perform(.setDraft(conversationId: due.conversationId, maybeThreadId: due.maybeThreadId, body: due.text))
    // The pause in typing is the link preview's debounce too (#2073).
    await host.perform(
      .updateComposerLink(conversationId: due.conversationId, maybeThreadId: due.maybeThreadId, body: due.text))
  }

  // MARK: Files

  /// Picked files join the composer and go up with its draft at once (#1220): the draft keeps them
  /// after the app was killed, and the user's other devices show and send them.
  func attach(_ files: [PickedFile], through host: some ComposerHost) async {
    let inDraft = files.map(Self.withNewDraftId)
    attachments.append(contentsOf: inDraft)
    await attachToDraft(inDraft, through: host)
  }

  /// The edited picture replaces the picked one, also in the draft (#1220).
  @discardableResult
  func replace(_ file: PickedFile, with edited: PickedFile, through host: some ComposerHost) -> Task<Void, Never> {
    let replacement = Self.withNewDraftId(edited)
    attachments = attachments.map { $0.id == file.id ? replacement : $0 }
    if let id = file.maybeDraftId { removeDraftFile(id, through: host) }
    return Task { await attachToDraft([replacement], through: host) }
  }

  /// A picked file taken out of the composer leaves the draft too.
  func removeAttachment(_ file: PickedFile, through host: some ComposerHost) {
    attachments.removeAll { $0.id == file.id }
    if let id = file.maybeDraftId { removeDraftFile(id, through: host) }
  }

  /// Takes a file out of the draft on every device of the user; it doesn't show again meanwhile.
  @discardableResult
  func removeDraftFile(_ id: String, through host: some ComposerHost) -> Task<Void, Never> {
    goneDraftIds.insert(id)
    return Task {
      await host.perform(.removeDraftFile(conversationId: conversationId, maybeThreadId: maybeThreadId, id: id))
    }
  }

  // MARK: Sending

  /// Sends the composer's message, or the edit it holds; `onLeave` runs as it leaves the composer.
  /// `false`: nothing went to the core, so there is nothing new to read.
  func send(through host: some ComposerHost, onLeave: () -> Void) async -> Bool {
    // `:)` and `:tada:` become emoji, as on desktop and Android.
    let body = emojiConvert(text: trimmedDraft)
    if let editing = maybeEditing {
      guard !body.isEmpty else { return false }
      draft = ""
      onLeave()
      maybeEditing = nil
      await host.perform(.editMessage(conversationId: conversationId, messageId: editing.id, body: body))
      return true
    }
    if otherFiles.contains(where: { $0.fileState == .expired }) {
      // A file the server held too long is gone: the user decides, nothing goes out without it unsaid.
      attachmentError = .draftFilesExpired
      return false
    }
    guard !body.isEmpty || hasFiles else { return false }
    await sendMessage(body, through: host, onLeave: onLeave)
    return true
  }

  /// A recorded voice message goes out with the reply it answers; the text stays.
  func sendVoice(_ file: PickedFile, through host: some ComposerHost) async {
    let replying = maybeReply
    maybeReply = nil
    let request = SendRequest(
      conversationId: conversationId, maybeThreadId: maybeThreadId, body: "", files: [file],
      maybeReplyToId: replying?.messageId, maybeReplyAttachmentId: replying?.maybeAttachmentId)
    if !(await host.performChecked(.sendMessage(request))) {
      maybeReply = replying
      attachmentError = .sendFailed
    }
  }

  /// Hands the composer's text to the server to hold, to go out at `dueAtMs`.
  func schedule(dueAtMs: Int64, through host: some ComposerHost) async {
    let body = emojiConvert(text: trimmedDraft)
    let replying = maybeReply
    draft = ""
    maybeReply = nil
    let id = maybeScheduleAttempt.flatMap { $0.body == body ? $0.id : nil } ?? Self.newClientMessageId()
    maybeScheduleAttempt = nil
    // The core compares the text with the one its preview is for (#2073).
    await updateLink(for: body, through: host)
    let request = SendRequest(
      conversationId: conversationId, maybeThreadId: maybeThreadId, body: body,
      maybeReplyToId: replying?.messageId, maybeReplyAttachmentId: replying?.maybeAttachmentId,
      maybeClientMessageId: id, linkPreview: .asShown)
    if let failure = await host.performReporting(.scheduleMessage(request, dueAtMs: dueAtMs)) {
      draft = body
      maybeScheduleAttempt = (body, id)
      maybeReply = replying
      if failure == .tooLarge { isScheduleTooLarge = true } else { isSendFailed = true }
      await storeReturned(body, reply: replying, through: host)
    }
  }

  private func sendMessage(_ body: String, through host: some ComposerHost, onLeave: () -> Void) async {
    let files = attachments
    let fromDraft = sendableOtherFiles
    let replying = maybeReply
    // The draft's files go with the message; they don't show again while the core catches up.
    let sentIds = Set(files.compactMap(\.maybeDraftId) + fromDraft.map(\.id))
    let clientMessageId = Self.newClientMessageId()
    // The message shows in the list in this frame, as on Android and desktop (#2532), with its
    // quote and files when the row can draw them as the core's will (#2729); otherwise it comes
    // with the core's row.
    let maybeShown = ShownSends.draftItems(picked: files, fromDraft: fromDraft, draft: draftFileItems)
      .flatMap { shownAhead(clientMessageId: clientMessageId, body: body, reply: replying, items: $0) }
    if let shown = maybeShown { host.shownSends.show(shown) }
    draft = ""
    onLeave()
    attachments = []
    goneDraftIds.formUnion(sentIds)
    maybeReply = nil
    // With the preview the composer showed (#2073): the core compares the text with the one its
    // preview is for, so a link changed in the last pause goes out without one.
    await updateLink(for: body, through: host)
    let request = SendRequest(
      conversationId: conversationId, maybeThreadId: maybeThreadId, body: body, files: files, draftFiles: fromDraft,
      maybeReplyToId: replying?.messageId, maybeReplyAttachmentId: replying?.maybeAttachmentId,
      maybeClientMessageId: clientMessageId, linkPreview: .asShown)
    let hasFiles = !files.isEmpty || !fromDraft.isEmpty
    if await host.performChecked(.sendMessage(request)) {
      // Only a plain message of the conversation is measured.
      if maybeThreadId == nil && !hasFiles && replying == nil { Perf.begin(.messageSend, key: conversationId) }
      // The core has it: the next read of the list has its row, under either ID.
      if let shown = maybeShown { host.shownSends.confirm(place: shown.place, id: shown.message.id) }
      return
    }
    // Nothing was sent: its row goes, and the text, the quote and the files come back for another
    // try (the text and quote unless the user started the next message meanwhile).
    if let shown = maybeShown { host.shownSends.withdraw(place: shown.place, id: shown.message.id) }
    if draft.isEmpty { draft = body }
    attachments = files + attachments
    goneDraftIds.subtract(sentIds)
    if maybeReply == nil { maybeReply = replying }
    if hasFiles { attachmentError = .sendFailed } else { isSendFailed = true }
    if draft == body { await storeReturned(body, reply: replying, through: host) }
  }

  /// A refused message is the draft again, also when the user left meanwhile: nothing tells this
  /// composer's changes any more then, and leaving stored the emptied field (#2888). A newer draft
  /// in the core stays.
  private func storeReturned(_ body: String, reply maybeReplying: ComposerReply?, through host: some ComposerHost) async {
    guard !body.isEmpty else { return }
    // Before anything waits: whatever still stores this composer's text stores this one.
    draftSave.edit(body, conversationId: conversationId, threadId: maybeThreadId)
    guard await host.draft(conversationId: conversationId, threadId: maybeThreadId).isEmpty else { return }
    await saveDraft(through: host)
    guard let reply = maybeReplying, maybeThreadId == nil else { return }
    if await host.draftReply(conversationId: conversationId) == nil {
      await host.perform(.setDraftReply(conversationId: conversationId, reply: reply))
    }
  }

  /// The row a send shows before the core has it (#2532, #2729), under the ID of the core's outbox
  /// message, so the core's row replaces it in place; with the quote of `reply`, the draft's files
  /// `items` and the composer's link preview. `nil` when the quoted author isn't known: that send
  /// comes with the core's row.
  private func shownAhead(
    clientMessageId: String, body: String, reply maybeReply: ComposerReply?, items: [DraftFileItem]
  ) -> ShownSends.Row? {
    guard let id = ShownSends.pendingId(clientMessageId) else { return nil }
    var maybeQuote: ReplyPreview?
    if let reply = maybeReply {
      guard let quote = ShownSends.quote(of: reply) else { return nil }
      maybeQuote = quote
    }
    let files: [FileInfo] = items.map { ShownSends.file(conversationId: conversationId, messageId: id, item: $0) }
    let maybeFiles: [FileInfo]? = files.isEmpty ? nil : files
    let message = Message(
      id: id, conversationId: conversationId, authorId: myId,
      sentAtMs: Int64(Date().timeIntervalSince1970 * 1000), body: body, maybeThreadId: maybeThreadId)
    let extras = MessageExtras(
      shownFor: id, files: maybeFiles, maybeLinkPreview: linkPreview.maybeReady, maybeReply: maybeQuote)
    return ShownSends.Row(message: message, extras: extras)
  }

  private func attachToDraft(_ files: [PickedFile], through host: some ComposerHost) async {
    guard !files.isEmpty else { return }
    await host.perform(.attachDraftFiles(conversationId: conversationId, maybeThreadId: maybeThreadId, files: files))
  }

  private func updateLink(for text: String, through host: some ComposerHost) async {
    await host.perform(.updateComposerLink(conversationId: conversationId, maybeThreadId: maybeThreadId, body: text))
  }

  private var trimmedDraft: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }
  private var hasFiles: Bool { !attachments.isEmpty || !sendableOtherFiles.isEmpty }

  private nonisolated static func withNewDraftId(_ file: PickedFile) -> PickedFile {
    var file = file
    file.maybeDraftId = PickedFile.newDraftId()
    return file
  }

  /// A client message ID as the core reads it: 32 lowercase hex digits.
  private nonisolated static func newClientMessageId() -> String {
    UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
  }
}

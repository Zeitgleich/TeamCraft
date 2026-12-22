import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// A conversation, or one thread of it (`threadId`): messages, reactions and the composer.
struct ChatPane: View {
  @Environment(AppModel.self) private var model
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.scenePhase) private var scenePhase
  let conversation: ConversationItem
  let threadId: String?
  let account: Account

  @State private var messages: [Message] = []
  /// Whether this conversation caught up with the server once open (#1521).
  @State private var maybeCatchUp: CatchUpMeasure?
  /// The picked picture being edited before it is sent (issue #1354).
  @State private var maybeEditingPicture: PickedFile?
  @State private var draft = ""
  /// The stored draft was read; saving before that would overwrite it with the empty field.
  @State private var isDraftLoaded = false
  /// Whether an edit still waits for the typing pause (#1391).
  @State private var draftSave = DraftSave()
  @State private var maybeEditing: Message?
  @State private var maybeThread: ThreadTarget?
  @State private var extras: [String: MessageExtras] = [:]
  @State private var attachments: [PickedFile] = []
  /// The draft's files as the core has them (#1220): those not picked here show beside the picks.
  @State private var draftFileItems: [DraftFileItem] = []
  /// The draft's link preview (#2073), made by the core; read again on each change.
  @State private var linkPreview = ComposerLinkPreview.none
  /// Draft files removed or sent here, hidden while the core catches up.
  @State private var goneDraftIds: Set<String> = []
  @State private var attachmentError: AttachmentError?
  @State private var isPickingPhoto = false
  /// Files are being dragged over the conversation (#2074).
  @State private var isDropTargeted = false
  @State private var isPickingDocument = false
  @AppStorage(AttachKind.storageKey) private var lastAttachRaw = AttachKind.photo.rawValue
  @State private var isSchedulingSend = false
  @State private var isMakingPoll = false
  /// The sticker sheet is open (issue #2132).
  @State private var isPickingSticker = false
  /// The core holds a verified sticker pack: the composer offers the sheet.
  @State private var hasStickers = false
  /// This text's message ID until the server took it, so a retry after a lost answer holds one message.
  @State private var maybeScheduleAttempt: (body: String, id: String)?
  @State private var isTakingPhoto = false
  @State private var photoSelection: [PhotosPickerItem] = []
  @State private var isShowingFiles = false
  @State private var isShowingFilters = false
  /// A channel's members with their roles (#1262); DMs and group DMs have no roles.
  @State private var isShowingMembers = false
  /// The conversation's shared notes (#1456), edited on the phone too (#2361).
  @State private var isShowingNotes = false
  /// The notes were opened from a mention in them (#2361): on its page, at the mention.
  @State private var maybeNotesRequest: OpenedNotes?
  /// What the next message replies to; kept in the core with the draft (#1115).
  @State private var maybeReply: ComposerReply?
  @State private var maybeSelectingText: Message?
  /// The number or address the user is adding to the contacts (#2047).
  @State private var maybeNewContact: NewContactTarget?
  /// The stored reply target was read; saving before that would forget it.
  @State private var isReplyLoaded = false
  @State private var maybeForwardingImage: FileInfo?
  @State private var isPictureGone = false
  @State private var maybeDeleting: Message?
  /// Several messages picked at once (#2070), with their delete confirmation and forward sheet.
  @State private var selection = MessageSelection()
  @State private var isConfirmingSelectionDelete = false
  @State private var forwardingSelection: [String] = []
  @State private var isAtBottom = true
  /// The first read of the messages came back (#2008): until then placeholders stand in for them.
  @State private var hasLoadedMessages = false
  /// A copy just happened: the "Copied" pill shows for a moment (#2014).
  @State private var isCopiedShown = false
  /// The oldest unread message when the conversation was opened, with the divider above it (#2013).
  @State private var maybeFirstUnreadId: String?
  /// The opening read looked for unread messages already.
  @State private var hasLookedForUnread = false
  /// The pictures of the chat and the viewer zooming out of them (#2012).
  @Namespace private var pictureZoom
  @State private var newBelowCount = 0
  @State private var isSendFailed = false
  @State private var isScheduleTooLarge = false
  @State private var mentionNames: (usernames: Set<String>, me: String) = ([], "")
  /// The groups the composer offers after `@` here (issue #206), and who the text's reach.
  @State private var mentionableGroups: [MentionableGroupItem] = []
  @State private var groupReach = GroupMentionReachItem(notifiedCount: 0, outsideCount: 0)
  /// The people the composer offers after `@` (issue #1619), and how many members there are.
  @State private var mentionPeople: [PeopleSnapshot.Person] = []
  @State private var memberCount = 0
  /// A send waiting for the user's yes to a mention that notifies many; `nil` due time: send now.
  @State private var maybePendingMention: PendingMention?
  @State private var maybeHighlighted: String?
  @State private var isPermalinkMissing = false
  @State private var displayNames: [String: String] = [:]
  /// Who wrote the thread's messages (a thread read names no authors), read again only when
  /// somebody not asked about yet writes.
  @State private var threadAuthors: [String: MessageAuthor] = [:]
  @State private var askedThreadAuthors: Set<String> = []
  @State private var maybeForwarding: MessageTarget?
  @State private var maybeReminding: MessageTarget?
  @State private var maybeViewing: PictureTarget?
  @State private var maybeVideo: FileInfo?
  @State private var maybeShowingEdits: MessageTarget?
  @State private var maybeLastTypingNotified: Date?
  @State private var maybeFeed: (conversationId: String, feed: PagedFeed)?
  @State private var hasOlder = false
  @State private var isLoadingOlder = false
  /// The feed holds a window away from the newest messages (issue #2618): it pages forward, and new
  /// messages are counted for the jump down instead of shown.
  @State private var hasNewer = false
  /// Messages that arrived while the window is away from the newest.
  @State private var arrivals = 0
  @State private var isLoadingNewer = false
  /// Holes in the history among the messages (issue #1438): a catch-up read the newest ones first.
  @State private var gaps: [HistoryGap] = []
  /// What the notification that opened it showed, until the store has it (#1065, #2374).
  @State private var maybeNotified: NotifiedConversation?
  /// A page of a hole was asked for; the next read says how it stands.
  @State private var isFillingGap = false
  /// Older history the store doesn't hold: asked for when the feed reaches the store's end.
  @State private var serverHistory = OlderHistory.complete
  @State private var maybeKeyCatchUp: KeyCatchUpItem?
  /// Others' reactions to the user's messages not seen yet: the heart button (issue #1009).
  @State private var unseenReactions = UnseenReactions()
  /// The rows on screen and the reactions reported seen: changed by scrolling, shown by nothing.
  @State private var onScreen = ListScrollState()
  /// The messages laid out for the list, built when they change (#2180).
  @State private var feed = MessageFeed()
  @State private var listController = MessageListController()
  @State private var isRefreshFailed = false
  /// The message the heart button goes to, until its row is loaded.
  @State private var maybeReactionTarget: String?
  /// The linked message last read toward: reached once, not on every change.
  @State private var maybeReachedFocus: String?
  /// The person whose profile an @mention or an avatar opened (#2002).
  @State private var maybeProfile: PeopleSnapshot.Person?
  /// A reply's quote was tapped (#2001): its original, handed to the same jump as the heart button.
  @State private var maybeQuoteTarget: String?
  /// Counts up to read the conversation again without a change of the store (#2206).
  @State private var readAgain = 0
  /// The jump under way came from a quote, so a missing original is told.
  @State private var isQuoteJump = false
  /// A call about to be joined whose running call has the notetaker in it: the user confirms
  /// after the notice (`true`: with video).
  @State private var maybePreJoin: PreJoinNotice?
  /// Whether voice messages may be recorded here and how long (#204).
  @State private var voicePolicy = VoiceMessagePolicy.fallback
  /// The legal hold on this conversation under the verified policy (#211): its banner.
  @State private var maybeLegalHold: LegalHold?
  /// What the channel shows of its anchor (e2ee.md §4.6.5, #1842): "Name not confirmed" in the header.
  @State private var maybeAnchorMarks: ChannelAnchorMarksItem?
  @AppStorage("share_typing") private var isSharingTyping = true
  /// Bubbles or the desktop's list (#1488), a setting of this device.
  @AppStorage(MessageLayout.key) private var messageLayoutRaw = MessageLayout.bubbles.rawValue
  @State private var isComposerFocused = false
  /// The formatting toolbar above the field (#1051), a setting of this device.
  @AppStorage("composer_format_bar") private var isFormatBarShown = false
  @StateObject private var formatController = ComposerFormatController()

  private static let quickReactions = ["👍", "❤️", "😂", "🎉", "😮", "🙏"]
  /// How long typing pauses before the draft is saved.
  private static let draftSaveDelay = Duration.milliseconds(800)
  /// Room above the composer where its scrim begins, still clear (#1966).
  private static let scrimLead: CGFloat = 24
  /// The scrim's opacity down its height: clear at the top, denser toward the bottom edge, never
  /// solid. Messages stay legible as a fading hint behind the composer and the home indicator.
  private static let scrimStops: [(location: CGFloat, opacity: Double)] = [(0, 0), (0.3, 0.25), (0.65, 0.6), (1, 0.9)]
  /// The reaction a double tap toggles, as in most chat apps.
  private static let quickReaction = "👍"

  // The view is cut into type-erased parts (`AnyView`: `lifecycle`, `screenWithDialogs`, `screen`,
  // `messageList`, `floatingComposer`, `composerRow`, `messageField`; #2392). As one type its
  // metadata nested so deep that SwiftUI's instantiation of it overflowed the main thread's stack
  // (iOS 1.0.44). `scripts/check-swiftui-chains.py` keeps each part's modifier chain short.
  var body: some View {
    lifecycle
    .fullScreenCover(item: $maybeEditingPicture) { file in
      PictureEditorView(file: file) { edited in
        guard edited.path != file.path else { return }
        // The edited picture replaces the one in the draft (#1220).
        var replacement = edited
        replacement.maybeDraftId = PickedFile.newDraftId()
        attachments = attachments.map { $0.id == file.id ? replacement : $0 }
        if let id = file.maybeDraftId { removeDraftFile(id) }
        Task { await attachToDraft([replacement]) }
        // The unedited copy in the staging folder goes, as on Android: it is no longer sent.
        try? FileManager.default.removeItem(atPath: file.path)
      }
    }
    .sheet(isPresented: $isShowingMembers) { ChannelMembersView(conversationId: conversation.id) }
    .sheet(isPresented: $isShowingNotes, onDismiss: { maybeNotesRequest = nil }) {
      ChannelNotesView(
        conversationId: conversation.id, maybeStartPageId: maybeNotesRequest?.maybePageId,
        seeksMention: maybeNotesRequest != nil)
    }
    .onChange(of: model.openedNotes, initial: true) { _, opened in
      guard let opened, opened.conversationId == conversation.id else { return }
      model.openedNotes = nil
      maybeNotesRequest = opened
      isShowingNotes = true
    }
    .sheet(item: $maybeReminding) { target in
      RemindMeSheet(conversationId: conversation.id, messageId: target.message.id)
    }
    .sheet(item: $maybeForwarding) { target in
      ForwardSheet(fromConversationId: conversation.id, messageId: target.message.id)
    }
    .sheet(isPresented: forwardingSelectionBinding) {
      ForwardSheet(
        fromConversationId: conversation.id, messageId: forwardingSelection.first ?? "", batchIds: forwardingSelection,
        onForwarded: { selection.clear() })
    }
    .sheet(item: $maybeForwardingImage) { file in
      ForwardSheet(fromConversationId: file.conversation, messageId: file.message, maybeAttachmentId: file.fileId)
    }
    .alert("file_gone", isPresented: $isPictureGone) { Button("done", role: .cancel) {} }
    .fullScreenCover(item: $maybeViewing) { target in
      PictureViewer(target: target, maybeOnReply: canReply ? startImageReply : nil)
        .pictureZoomTransition(id: target.id, in: pictureZoom, reduceMotion: reduceMotion)
    }
    .fullScreenCover(item: $maybeVideo) { video in VideoViewer(opened: video) }
    .sheet(item: $maybeShowingEdits) { target in
      EditHistorySheet(edits: extras[target.message.id]?.edits ?? [], current: target.message.body)
    }
    // Receipts sent while this device was offline never arrive as events: they are read when the
    // conversation opens and whenever the connection comes back (#769). Channels have none, so the
    // core doesn't ask for theirs.
    .task(id: model.connection?.isConnected == true) {
      guard threadId == nil, model.connection?.isConnected == true else { return }
      await model.perform(.refreshReadReceipts(conversationId: conversation.id))
    }
    .onAppear { model.visibleConversationId = conversation.id }
    // After a voice message the next unplayed one of the conversation starts (#2054).
    .onChange(of: voiceFiles, initial: true) { _, files in VoicePlayer.shared.setQueue(files, owner: draftKey) }
    .onDisappear {
      if model.visibleConversationId == conversation.id { model.visibleConversationId = nil }
      selection.clear()
      // A recording stops when the user leaves; the take waits here for their return (#204).
      VoiceRecorder.shared.interrupt(.left, owner: draftKey)
      VoicePlayer.shared.clearQueue(owner: draftKey)
      // Text typed less than the pause ago is stored now; the pause's task goes with the view.
      Task { await saveDraft() }
    }
  }

  /// The banners above the screen and the tasks that keep it current.
  private var lifecycle: AnyView { AnyView(lifecycleContent) }

  private var lifecycleContent: some View {
    screenWithDialogs
    .safeAreaInset(edge: .top, spacing: 0) {
      VStack(spacing: 0) {
        if runningCallCount > 0 && threadId == nil { runningCallBanner }
        if threadId == nil, let notice = conversation.maybeInactivityNotice {
          InactivityNoticeBanner(conversationId: conversation.id, notice: notice)
        }
        if threadId == nil, let hold = maybeLegalHold { LegalHoldBanner(hold: hold) }
      }
    }
    .onAppear {
      guard threadId == nil else { return }
      Perf.begin(.channelSwitch, key: conversation.id)
      maybeCatchUp = CatchUpMeasure(conversationId: conversation.id)
    }
    .onDisappear {
      Perf.cancel(.channelSwitch, key: conversation.id)
      Perf.cancel(.olderHistoryPage, key: conversation.id)
      maybeCatchUp?.dispose()
    }
    .onReceive(NotificationCenter.default.publisher(for: UIApplication.willEnterForegroundNotification)) { _ in
      maybeCatchUp?.resumed()
    }
    .task(id: conversation.id) {
      // The channel's anchor is verified again as it opens (at most every 5 minutes, the core paces it).
      if isChannel { await model.refreshChannelAnchor(conversation.id) }
    }
    // Read as it opens, after each change of the store that concerns this conversation (#2533), and
    // when the app comes back to it (the foreground, or a notification of it tapped): a change may
    // have been missed meanwhile (#2206). The passes keep the view they started with, so the list's
    // catch-up mark, which the catch-up measure reads, starts them again (`observePerf`).
    .task(id: passKey) {
      await model.storeChanges.runPasses(
        .conversation(conversation.id), quickPass: { await quickPass() },
        presencePass: {
          await readMentionMembers()
          return true
        }
      ) {
        await fullPass()
      }
    }
    // While a file moves, its progress is read every second (the core reports changes in the store,
    // not every chunk).
    .task(id: isTransferring) { await followTransfers() }
    // What is shown is read: once the first messages show, and whenever the list says something
    // here is unread or a new message shows. Not in the passes, which keep the unread count they
    // started with.
    .task(id: readMarkKey) {
      guard hasLoadedMessages, conversation.unreadCount > 0 else { return }
      await model.markRead(conversationId: conversation.id)
    }
    .task(id: draft) {
      groupReach = draft.contains("@")
        ? await model.groupMentionReach(conversation.id, body: draft)
        : GroupMentionReachItem(notifiedCount: 0, outsideCount: 0)
    }
    .task {
      mentionNames = await model.mentionNames()
      voicePolicy = await model.voiceMessagePolicy()
    }
    // The workspace's emoji for the reaction menus (issue #207): what the core holds now, then again
    // once it asked the server.
    .task {
      guard let core = try? await model.core() else { return }
      await CustomEmojiPictures.refreshWorkspace(core: core)
      await CustomEmojiPictures.want(core: core)
      await CustomEmojiPictures.refreshWorkspace(core: core)
    }
    // The workspace's stickers (issue #2132): the composer's button shows once the core holds a
    // pack, read again on each change as the packs arrive after the core asked the server.
    .task {
      guard let core = try? await model.core() else { return }
      await StickerPictures.want(core: core)
    }
    .task(id: model.storeChanges.sharedCount) {
      guard let core = try? await model.core() else { return }
      hasStickers = !(await StickerPictures.packs(core: core)).isEmpty
    }
    // The composer lives in the core's drafts, so text typed before the app was killed is back
    // (issue #158), also from the user's other devices.
    .task(id: draftKey) {
      // Text typed in the place just left is stored there first, not lost with the pause (#1391).
      await saveDraft()
      isDraftLoaded = false
      let stored = await model.draft(conversationId: conversation.id, threadId: threadId)
      draftSave.loaded(stored)
      if draft.isEmpty { draft = stored }
      isDraftLoaded = true
      await reloadDraftFiles()
      // A preview lost to a restart, or of a draft from another device, is made now.
      if !draft.isEmpty {
        await model.perform(.updateComposerLink(conversationId: conversation.id, maybeThreadId: threadId, body: draft))
      }
      await reloadLinkPreview()
      if threadId == nil {
        // What the user was answering when the app was killed comes back with the text (#1115).
        if maybeReply == nil { maybeReply = await model.draftReply(conversationId: conversation.id) }
        isReplyLoaded = true
      }
      takeOpenedPlace()
    }
    // What another app shared, once the stored draft is in the composer: the user sends it (#208).
    .task(id: "\(model.shareHandover?.share.id ?? "")/\(isDraftLoaded)") {
      guard isDraftLoaded, threadId == nil, let shared = await model.takeShare(for: conversation.id) else { return }
      if !shared.text.isEmpty {
        draft = draft.isEmpty ? shared.text : draft + "\n" + shared.text
        await model.perform(.updateComposerLink(conversationId: conversation.id, maybeThreadId: threadId, body: draft))
      }
      await attach(shared.files)
    }
    .onChange(of: draft) { _, text in
      if isDraftLoaded && maybeEditing == nil { draftSave.edit(text, conversationId: conversation.id, threadId: threadId) }
    }
    .onChange(of: maybeReply) { _, reply in
      // At once: nothing is typed for it, and the app may be killed any time. Only a conversation's
      // own composer replies; a thread's has nothing of this to store.
      guard isReplyLoaded, threadId == nil else { return }
      Task { await model.perform(.setDraftReply(conversationId: conversation.id, reply: reply)) }
    }
    .task(id: draft) {
      // Saved after a pause in typing; a new keystroke cancels the wait.
      let typed = draft
      guard (try? await Task.sleep(for: Self.draftSaveDelay)) != nil else { return }
      await saveDraft(ifStill: typed)
    }
    .onChange(of: scenePhase) { _, phase in
      // Leaving the app saves at once: it may be suspended and killed before the pause is over.
      if phase == .background { Task { await saveDraft() } }
      if phase == .active { readAgain &+= 1 }
    }
    .onChange(of: model.reopenedConversation) { _, reopened in
      if reopened?.id == conversation.id { readAgain &+= 1 }
    }
  }

  /// The messages and the composer, with navigation and pickers.
  private var screen: AnyView { AnyView(screenContent) }

  private var screenContent: some View {
    VStack(spacing: 0) {
      OfflineBanner()
      // Only this conversation's own mark (issue #1457); a thread's pane follows its channel's.
      SyncingLine(isCatchingUp: conversation.isCatchingUp)
      if isChannel { ChannelUnreachableBanner(conversationId: conversation.id) }
      if isChannel { StrictChannelNotice(conversationId: conversation.id) }
      // Admins asking to join this channel, when the user owns it (admin.md §2.4.1).
      if threadId == nil { JoinRequestBanner(conversationId: conversation.id) }
      // Messages here wait for their keys (a newly linked device, issue #888): they show as
      // placeholders in the list; this says how far the waiting conversations have caught up.
      if let progress = maybeKeyCatchUp, messages.contains(where: { $0.maybePlaceholder == .waiting }) {
        Label {
          Text("key_catch_up \(Int64(progress.caughtUp)) \(Int64(progress.total))")
        } icon: {
          Image(systemName: "key")
        }
        .font(.app(.footnote))
        .foregroundStyle(Theme.textMuted)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal)
        .padding(.vertical, 6)
      }
      if selection.isActive && selection.count > 0 && !canDeleteSelection {
        Text("selection_delete_refused")
          .font(.app(.footnote))
          .foregroundStyle(Theme.textMuted)
          .frame(maxWidth: .infinity, alignment: .leading)
          .padding(.horizontal)
          .padding(.vertical, 6)
          .accessibilityIdentifier("selection_delete_hint")
      }
      messageList
        .overlay(alignment: .top) {
          if isCopiedShown {
            CopiedPill()
              .padding(.top, 8)
              .transition(Motion.slide(from: .top, reduceMotion))
          }
        }
        .environment(\.openPicture, OpenPictureAction { file in maybeViewing = PictureTarget(file: file) })
        .environment(\.pictureZoomNamespace, pictureZoom)
        .environment(\.areAnimationsCovered, maybeViewing != nil || maybeVideo != nil)
        .environment(\.openVideo, OpenPictureAction { file in maybeVideo = file })
        .environment(\.openQuotedPicture, OpenQuotedPictureAction(run: openQuotedPicture))
        .environment(\.openProfile, OpenProfileAction { id in Task { maybeProfile = await model.person(userId: id) } })
        .environment(\.openQuotedMessage, OpenQuotedMessageAction { id in maybeQuoteTarget = id })
        .environment(
          \.imageActions,
          ImageActions(
            maybeReply: canReply ? startImageReply : nil,
            forward: { file in maybeForwardingImage = file }))
        // The composer floats over the end of the list (#1966): the messages scroll on behind it
        // and fade out under its scrim, and the list's inset follows its height.
        .safeAreaInset(edge: .bottom, spacing: 0) { floatingComposer }
    }
    .background(Theme.background)
    .navigationTitle(
      selection.isActive
        ? String(localized: "selection_count \(selection.count)")
        : (threadId == nil ? conversation.listName : String(localized: "thread_title"))
    )
    .navigationBarTitleDisplayMode(.inline)
    .navigationBarBackButtonHidden(selection.isActive)
    .toolbar {
      if selection.isActive {
        selectionToolbar
      } else if threadId == nil {
        toolbarItems
      }
    }
    // Leaving the conversation ends selection mode with it.
    .onChange(of: conversation.id) { _, _ in selection.clear() }
    .fullScreenCover(isPresented: $isTakingPhoto) {
      CameraPicker { image in Task { await attach(photo: image) } }
        .ignoresSafeArea()
    }
    .onChange(of: model.openedPlace) { _, _ in takeOpenedPlace() }
    .navigationDestination(item: $maybeThread) { target in
      ChatPane(conversation: conversation, threadId: target.threadId, account: account)
    }
    .navigationDestination(isPresented: $isShowingFiles) { FilesGalleryView(conversation: conversation) }
    .sheet(isPresented: $isShowingFilters) { ConversationFiltersView(conversationId: conversation.id) }
    .sheet(item: $maybeNewContact) { target in
      UnknownContactView(contact: target.contact).ignoresSafeArea()
    }
    .sheet(item: $maybeSelectingText) { message in
      SelectTextSheet(text: message.body) { quoted in
        maybeReply = ComposerReply(message: message, quoting: quoted)
        isComposerFocused = true
      }
    }
    .photosPicker(
      isPresented: $isPickingPhoto, selection: $photoSelection, maxSelectionCount: 10,
      matching: .any(of: [.images, .videos])
    )
    .onChange(of: photoSelection) { _, items in
      if !items.isEmpty { Task { await attach(photos: items) } }
    }
    .fileImporter(isPresented: $isPickingDocument, allowedContentTypes: [.item], allowsMultipleSelection: true) {
      result in
      Task { await attach(documents: result) }
    }
    // Files dragged in from another app, in split view or on the iPad (#2074): the same path as a picked file.
    .dropDestination(for: URL.self) { urls, _ in
      guard conversation.canPost, !urls.isEmpty else { return false }
      Task { await attach(documents: .success(urls)) }
      return true
    } isTargeted: { isDropTargeted = $0 && conversation.canPost }
    .overlay { if isDropTargeted { dropHighlight } }
  }

  /// The frame and label shown while files are dragged over the conversation.
  private var dropHighlight: some View {
    RoundedRectangle(cornerRadius: 20, style: .continuous)
      .fill(Theme.accent.opacity(0.12))
      .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(Theme.accent, lineWidth: 2))
      .overlay { Text("drop_files_here").font(.app(.headline)).foregroundStyle(Theme.accent) }
      .padding(8)
      .allowsHitTesting(false)
      .transition(.opacity)
  }

  /// `screen` with its confirmations, alerts and the in-app handling of message links.
  private var screenWithDialogs: AnyView { AnyView(screenWithDialogsContent) }

  private var screenWithDialogsContent: some View {
    screen
    .confirmationDialog("delete_confirm_title", isPresented: deletingBinding, titleVisibility: .visible, presenting: maybeDeleting) {
      message in
      Button("delete", role: .destructive) {
        Task { await model.perform(.deleteMessage(conversationId: conversation.id, messageId: message.id)) }
      }
    } message: { _ in
      Text("delete_confirm_text")
    }
    .confirmationDialog(
      Text("selection_delete_confirm \(selection.count)"), isPresented: $isConfirmingSelectionDelete,
      titleVisibility: .visible
    ) {
      Button("delete", role: .destructive) { deleteSelection() }
    }
    .sheet(isPresented: $isSchedulingSend) {
      SendLaterSheet { dueAtMs in Task { await confirmThenSend(dueAtMs: dueAtMs) } }
    }
    .sheet(isPresented: $isMakingPoll) {
      PollSheet(conversationId: conversation.id)
    }
    .sheet(isPresented: $isPickingSticker) {
      StickerSheet(conversationId: conversation.id, maybeThreadId: threadId) {
        feelSend()
        Task { await reload() }
      }
      .presentationDetents([.medium, .large])
    }
    .modifier(MentionConfirmationAlert(pending: $maybePendingMention, onSend: sendConfirmed))
    .alert("call_start", isPresented: preJoinBinding, presenting: maybePreJoin) { notice in
      Button("call_prejoin_join") { startCall(withVideo: notice.withVideo) }
      if let moved = notice.maybeMoved {
        // The call moved into a room that runs now: latecomers go there (issue #1321).
        Button("event_call_moved_open") { model.openConversationId = moved.roomId }
      }
      Button("cancel", role: .cancel) {}
    } message: { notice in
      Text(verbatim: notice.message)
    }
    .alert("send_failed", isPresented: $isSendFailed) {
      Button("done", role: .cancel) {}
    }
    .alert("error_too_large", isPresented: $isScheduleTooLarge) {
      Button("done", role: .cancel) {}
    }
    .sheet(item: $maybeProfile) { person in
      ProfileSheet(person: person) { conversationId in model.openConversationId = conversationId }
    }
    .alert("permalink_unavailable", isPresented: $isPermalinkMissing) {
      Button("done", role: .cancel) {}
    }
    .environment(\.openURL, messageLinkAction)
    .alert("attachment_error_title", isPresented: attachmentErrorBinding, presenting: attachmentError) { _ in
      Button("done", role: .cancel) {}
    } message: { error in
      switch error {
      case .tooLarge(let limit): Text("attachment_too_large \(FileSizeText.format(limit))")
      case .unreadable: Text("attachment_unreadable")
      case .sendFailed: Text("attachment_send_failed")
      case .draftFilesExpired: Text("composer_draft_files_expired")
      case .unsupportedBundle: Text("attachment_unsupported_bundle")
      }
    }
  }

  /// Message links open in the app; web links go to the browser as usual.
  private var messageLinkAction: OpenURLAction {
    OpenURLAction { url in
      guard url.scheme == "teamcraft" else { return .systemAction }
      if url.absoluteString.hasPrefix(profilePrefix) {
        let username = String(url.absoluteString.dropFirst(profilePrefix.count)).removingPercentEncoding
        Task { maybeProfile = await model.person(username: username) }
        return .handled
      }
      Task { await openPermalink(url.absoluteString) }
      return .handled
    }
  }

  /// The messages on a recycling collection view (issue #2180, `MessageListView`). It extends
  /// under the floating composer and the keyboard (they are its bottom inset), so messages scroll
  /// on behind them.
  private var messageList: AnyView { AnyView(messageListFollowingShownSends) }

  private var messageListContent: some View {
    GeometryReader { geometry in
      let listWidth = max(geometry.size.width - MessageListView.listPadding * 2, 0)
      let look = BubbleLook(
        listWidth: listWidth, showsSenders: showsSenders(conversation.kind), names: names,
        layout: MessageLayout(rawValue: messageLayoutRaw) ?? .bubbles)
      ZStack(alignment: .bottomTrailing) {
        MessageListView(
          placeId: draftKey, feed: feed, top: listTop,
          marks: MessageRowMarks(
            extras: extras, maybeHighlighted: maybeHighlighted, picked: selection.ids,
            maybeFirstUnread: maybeFirstUnreadId),
          look: MessageListView.RowsLook(
            bubble: look, isSelecting: selection.isActive, canReact: conversation.canReact,
            canPost: conversation.canPost, displayNames: displayNames,
            areAnimationsCovered: maybeViewing != nil || maybeVideo != nil),
          bottomInset: geometry.safeAreaInsets.bottom, isLoaded: hasLoadedMessages,
          maybeOpenAt: model.focusMessageId == nil ? maybeFirstUnreadId : nil, reduceMotion: reduceMotion,
          controller: listController,
          row: { item in listRow(item, look: look, listWidth: listWidth) },
          dayHeader: { day in AnyView(DayPill(date: day)) },
          onVisibleRows: rowsOnScreenChanged, onAtBottom: atBottomChanged, onShown: listShown,
          onRefresh: { isRefreshFailed = !(await model.refreshConnection()) })
          // Only the list runs on under the composer and the keyboard: the reader keeps the safe
          // area, so `geometry.safeAreaInsets.bottom` is their height (it is 0 once the reader
          // itself ignores the safe area).
          .ignoresSafeArea(edges: .bottom)
        jumpButtons
          .padding()
      }
    }
    .alert("refresh_failed", isPresented: $isRefreshFailed) { Button("done", role: .cancel) {} }
    // A message link opened this conversation, or points into it: show the message.
    .onChange(of: feed.revision) { _, _ in
      focusLinkedMessage()
      focusReactionTarget()
    }
    .onChange(of: model.focusMessageId) { _, _ in focusLinkedMessage() }
    // Opens at the first unread message when it is loaded; otherwise at the end (#2013). Known
    // before the first rows show, the list opens there itself; this is for a later answer.
    .onChange(of: maybeFirstUnreadId) { _, id in
      guard let id, model.focusMessageId == nil, feed.positions[id] != nil else { return }
      listController.scrollTo(id, place: .top, animated: false)
    }
    .onChange(of: maybeQuoteTarget) { _, target in
      guard let target else { return }
      maybeQuoteTarget = nil
      maybeReactionTarget = target
      isQuoteJump = true
      focusReactionTarget()
    }
    .onChange(of: messages.last?.id) { _, last in
      // A window's last row moves by paging, not by new messages (issue #2618).
      guard last != nil, model.focusMessageId == nil, maybeHighlighted == nil, !onScreen.isWindowChange else { return }
      // Own messages always come into view; others' only while reading at the bottom (the list
      // follows those by itself).
      if isAtBottom || messages.last?.authorId == account.userId {
        listController.scrollToBottom(animated: !reduceMotion)
      } else {
        newBelowCount += 1
      }
    }
  }

  /// The list with the rows sent from the composer that the core hasn't listed yet (#2532,
  /// #2729): shown at once, and in view. Apart from `messageListContent`, whose chain of modifiers
  /// is at the type checker's limit.
  private var messageListFollowingShownSends: some View {
    messageListContent.onChange(of: shownRowIds) { before, shown in
      followShownSends(before: before, shown: shown)
    }
  }

  /// The IDs of the rows this pane shows ahead of the core, oldest first.
  private var shownRowIds: [String] {
    (model.shownSends.all[shownPlace] ?? []).map(\.message.id)
  }

  private func followShownSends(before: [String], shown: [String]) {
    rebuildFeed()
    guard let last = shown.last, last != before.last, model.focusMessageId == nil else { return }
    // The message sent goes below the newest ones: a window away from them makes way (#2618).
    if hasNewer {
      Task { await jumpToNewest() }
      return
    }
    listController.scrollToBottom(animated: !reduceMotion)
  }

  /// The heart to the oldest unseen reaction and the way down, over the end of the list.
  private var jumpButtons: some View {
    VStack(alignment: .trailing, spacing: 12) {
      if threadId == nil, unseenReactions.count > 0, !unseenReactions.messages.isEmpty {
        ReactionJumpButton(count: unseenReactions.count) { jumpToReaction() }
          .transition(Motion.enter(reduceMotion))
      }
      if !isAtBottom || hasNewer {
        JumpDownButton(count: newBelowCount + arrivals) {
          if hasNewer {
            // The newest messages aren't loaded: read them, then go to the end (issue #2618).
            Task { await jumpToNewest() }
          } else {
            // One tap lands at the bottom: the list lays out what it passes (#2180).
            listController.scrollToBottom(animated: !reduceMotion, isMeasured: true)
          }
        }
      }
    }
    .animation(Motion.base(reduceMotion), value: unseenReactions.count > 0)
  }

  /// The rows above the oldest message: the skeleton before the first read, older history on its
  /// way or failed.
  private var listTop: MessageListTop {
    let older: MessageListTop.OlderRow =
      if (hasOlder && isLoadingOlder) || (!hasOlder && serverHistory == .loading) {
        .loading
      } else if !hasOlder && serverHistory == .failed {
        .failed
      } else {
        .none
      }
    return MessageListTop(showsSkeleton: threadId == nil && !hasLoadedMessages && messages.isEmpty, older: older)
  }

  /// One row of the list, in the environment the conversation gives its rows (a cell's hosting
  /// configuration doesn't inherit it).
  private func listRow(_ item: MessageListItem, look: BubbleLook, listWidth: CGFloat) -> AnyView {
    AnyView(
      listRowContent(item, look: look, listWidth: listWidth)
        .environment(model)
        .environment(\.openURL, messageLinkAction)
        .environment(\.openPicture, OpenPictureAction { file in maybeViewing = PictureTarget(file: file) })
        .environment(\.pictureZoomNamespace, pictureZoom)
        .environment(\.areAnimationsCovered, maybeViewing != nil || maybeVideo != nil)
        .environment(\.openVideo, OpenPictureAction { file in maybeVideo = file })
        .environment(\.openQuotedPicture, OpenQuotedPictureAction(run: openQuotedPicture))
        .environment(\.openProfile, OpenProfileAction { id in Task { maybeProfile = await model.person(userId: id) } })
        .environment(\.openQuotedMessage, OpenQuotedMessageAction { id in maybeQuoteTarget = id })
        .environment(
          \.imageActions,
          ImageActions(
            maybeReply: canReply ? startImageReply : nil,
            forward: { file in maybeForwardingImage = file })))
  }

  @ViewBuilder
  private func listRowContent(_ item: MessageListItem, look: BubbleLook, listWidth: CGFloat) -> some View {
    switch item {
    case .skeleton:
      ListSkeleton()
    case .olderLoading:
      // Above the oldest row: seen only when the reader is faster than the core.
      ProgressView()
        .frame(maxWidth: .infinity)
        .padding(.vertical, 12)
        .accessibilityLabel(Text("loading_older_messages"))
    case .olderFailed:
      HStack {
        Text("older_history_failed")
          .font(.app(.footnote))
          .foregroundStyle(.secondary)
        Button("older_history_retry") { Task { await loadOlder() } }
          .font(.app(.footnote))
      }
      .frame(maxWidth: .infinity)
      .padding(.vertical, 8)
    case .gap(let after):
      if let gap = feed.gaps[after] { gapRow(gap) }
    case .message(let id):
      if let entry = feed.entries[id] {
        VStack(alignment: .leading, spacing: 0) {
          if id == maybeFirstUnreadId { UnreadDivider() }
          entryRow(entry, look: look, listWidth: listWidth)
        }
      }
    }
  }

  /// The rows on screen changed: page back, fill a hole or see reactions as the reader nears them.
  /// Kept out of the view's state: scrolling re-renders nothing (#2180).
  private func rowsOnScreenChanged(_ rows: VisibleRows) {
    onScreen.rows = rows
    pageBackIfNearOldest()
    pageForwardIfNearNewest()
    reportSeenReactions()
    fillGapIfNear()
  }

  private func atBottomChanged(_ atBottom: Bool) {
    isAtBottom = atBottom
    if atBottom { newBelowCount = 0 }
    // At the newest messages a reread doesn't grow with every new one (#2533).
    if let current = maybeFeed, current.conversationId == conversation.id {
      let feed = current.feed
      feed.isAtNewest = atBottom
    }
  }

  /// The list shows the conversation's rows where they belong: the switch is done (#1521).
  private func listShown() {
    Perf.end(.channelSwitch, key: conversation.id)
  }

  /// Rows below the oldest loaded one whose appearance loads the next older page: a few screens
  /// ahead, so a reader scrolling back doesn't meet the end of what is loaded (issue #1058).
  private static let olderAheadRows = 20

  private var canPageBack: Bool { hasOlder || serverHistory == .available }

  /// A reader within `olderAheadRows` of the oldest row asks for the next page: as the rows on
  /// screen change, and when rows arrive or a request ended (no row on screen changes then).
  private func pageBackIfNearOldest() {
    guard threadId == nil, canPageBack, !isLoadingOlder, onScreen.rows.isNearOldest(in: feed, ahead: Self.olderAheadRows)
    else { return }
    Task { await loadOlder() }
  }

  /// A reader within `olderAheadRows` of the newest row of a window away from the newest messages
  /// asks for the next newer page (issue #2618).
  private func pageForwardIfNearNewest() {
    guard threadId == nil, hasNewer, !isLoadingNewer, let visible = onScreen.rows.range(in: feed),
      visible.upperBound >= feed.messageCount - 1 - Self.olderAheadRows
    else { return }
    Task { await loadNewer() }
  }

  /// Asks for a page of a hole in the history once it comes within `olderAheadRows` of the rows on
  /// screen (`gapToFill`, as web and desktop do). Not at the bottom of a list that scrolls, so
  /// opening a conversation costs no extra request: the catch-up reads the hole by itself.
  private func fillGapIfNear() {
    guard threadId == nil, !isFillingGap, !gaps.isEmpty,
      let visible = onScreen.rows.range(in: feed),
      !isAtBottom || visible.lowerBound == 0,
      let request = gapToFill(
        gaps, firstVisible: visible.lowerBound, lastVisible: visible.upperBound, ahead: Self.olderAheadRows)
    else { return }
    fillGap(request.gap, from: request.edge)
  }

  private func fillGap(_ gap: HistoryGap, from edge: GapEdge) {
    isFillingGap = true
    Task { await model.perform(.fillHistoryGap(conversationId: conversation.id, after: gap.after, edge: edge)) }
  }

  /// Where history this device hasn't read yet lies (issue #1438): a quiet loading line while the
  /// catch-up or a request reads it, the failure with "Try again" when the last request failed.
  @ViewBuilder
  private func gapRow(_ gap: HistoryGap) -> some View {
    if gap.status == .failed {
      HStack {
        Text("history_gap_failed")
          .font(.app(.footnote))
          .foregroundStyle(.secondary)
        Button("older_history_retry") {
          // From the side the reader is on now.
          let firstVisible = onScreen.rows.range(in: feed)?.lowerBound ?? 0
          fillGap(gap, from: gapEdge(gap, firstVisible: firstVisible))
        }
        .font(.app(.footnote))
      }
      .frame(maxWidth: .infinity)
      .padding(.vertical, 8)
    } else {
      HStack(spacing: 8) {
        ProgressView()
          .controlSize(.small)
        Text("history_gap_loading")
          .font(.app(.footnote))
          .foregroundStyle(.secondary)
      }
      .accessibilityElement(children: .combine)
      .frame(maxWidth: .infinity)
      .padding(.vertical, 12)
    }
  }

  private var names: MentionNames {
    MentionNames(usernames: mentionNames.usernames, myUsername: mentionNames.me)
  }

  /// One message with its gestures: double tap reacts, long press opens the menu. Each only where
  /// the user's rights allow it (issue #758). A placeholder of a message not readable yet (issue
  /// #888) has none: there is nothing to reply to or act on until it is.
  @ViewBuilder
  private func entryRow(_ entry: FeedEntry, look: BubbleLook, listWidth: CGFloat) -> some View {
    let message = entry.message
    let maybeExtras = drawnExtras(of: message.id)
    let row = MessageRow(
      entry: entry, maybeExtras: maybeExtras, isMine: message.authorId == account.userId, look: look,
      listWidth: listWidth, showsThreadLink: threadId == nil,
      onOpenThread: { maybeThread = ThreadTarget(threadId: message.maybeThreadId ?? message.id) },
      displayNames: displayNames,
      canReact: conversation.canReact,
      onOpenConversation: { model.openConversationId = $0 },
      quickReactions: Self.quickReactions,
      maybeOnReact: conversation.canReact && message.maybePlaceholder == nil ? { react(message, $0) } : nil,
      onJoinCall: {
        model.calls.startCall(conversationId: message.conversationId, displayName: conversation.name)
      },
      isChannel: !conversation.isDirect
    )
    // A call's tile (docs/notifications.md, "Calls in the timeline") is no message to reply to or act on.
    if message.maybePlaceholder != nil || message.maybeCall != nil {
      row
        .padding(.top, entry.isContinuation ? 2 : 8)
        .background(maybeHighlighted == message.id ? Theme.accentSoft : .clear)
        .id(message.id)
    } else {
      actionableRow(row, entry: entry)
    }
  }

  private func actionableRow(_ row: MessageRow, entry: FeedEntry) -> some View {
    let message = entry.message
    let highlight: Color = maybeHighlighted == message.id ? Theme.accentSoft : .clear
    let isPicked = selection.isSelected(message.id)
    return SwipeToReply(isEnabled: threadId == nil && !message.isPending && conversation.canPost && !selection.isActive) {
      startReply(to: message)
    } content: {
      row
    }
      .padding(.top, entry.isContinuation ? 2 : 8)
      .background(highlight)
      .background(isPicked ? Theme.accentSoft : .clear)
      .contentShape(Rectangle())
      // Without the right to react, a tap doesn't wait to tell a double tap apart either.
      .gesture(
        TapGesture(count: 2).onEnded { react(message, Self.quickReaction) },
        including: conversation.canReact && !selection.isActive ? .all : .subviews
      )
      // Picking: a tap anywhere on the row toggles it, over links and pictures too; the mark
      // sits at the trailing edge. The overlay is only there in selection mode.
      .overlay {
        if selection.isActive && MessageSelection.isSelectable(message) {
          Color.clear
            .contentShape(Rectangle())
            .onTapGesture { toggleSelection(message) }
            .overlay(alignment: .trailing) { selectionMark(isPicked: isPicked) }
            .accessibilityHidden(true)
        }
      }
      .accessibilityAddTraits(selection.isActive && isPicked ? .isSelected : [])
      .contextMenu {
        // An empty menu doesn't open: while picking, a long press does nothing more.
        if !selection.isActive { menu(for: message) }
      } preview: {
        MessageMenuPreview(name: message.shownAuthorName, text: message.body)
      }
      .accessibilityActions {
        if selection.isActive {
          if MessageSelection.isSelectable(message) {
            Button(LocalizedStringKey(isPicked ? "deselect" : "select")) { toggleSelection(message) }
          }
        } else if threadId == nil && MessageSelection.isSelectable(message) {
          Button("select") { startSelecting(message) }
        }
        if conversation.canPost {
          Button("reply") {
            startReply(to: message)
          }
        }
        if conversation.canReact {
          Button("react_quick \(Self.quickReaction)") { react(message, Self.quickReaction) }
        }
        // The long-press menu's main actions, also in the actions rotor (#217): Switch Control
        // and Full Keyboard Access users don't reach a context menu as easily.
        if !selection.isActive {
          if threadId == nil && conversation.canPost {
            Button("reply_in_thread") { maybeThread = ThreadTarget(threadId: message.maybeThreadId ?? message.id) }
          }
          Button("copy") {
            UIPasteboard.general.string = message.body
            confirmCopy()
          }
          if message.authorId == account.userId && !message.isPending && conversation.canPost {
            if message.maybePoll == nil {
              Button("edit") {
                maybeEditing = message
                draft = message.body
              }
            }
            Button("delete") { maybeDeleting = message }
          }
        }
      }
      .id(message.id)
  }

  /// The ring at the row's trailing edge: filled with a check once picked, as in Photos and Mail.
  private func selectionMark(isPicked: Bool) -> some View {
    Image(systemName: isPicked ? "checkmark.circle.fill" : "circle")
      .font(.system(size: 22))
      .foregroundStyle(isPicked ? Theme.accent : Theme.textMuted)
      .padding(.trailing, 12)
      .animation(Motion.fast, value: isPicked)
      .allowsHitTesting(false)
  }

  /// The conversation's voice messages, oldest first.
  private var voiceFiles: [FileInfo] {
    messages.flatMap { message in (extras[message.id]?.files ?? []).filter(\.isVoiceMessage) }
  }

  /// The typing line and the composer over a scrim from the background colour: one gradient from
  /// clear at the top to nearly opaque at the screen's bottom edge, so the messages behind fade out
  /// down to the home indicator without a solid band. Drawn once per size, not per scroll.
  private var floatingComposer: AnyView { AnyView(floatingComposerContent) }

  private var floatingComposerContent: some View {
    VStack(spacing: 0) {
      if let line = typingText(typingNames(in: model.typingNow, conversation: conversation.id, thread: threadId)) {
        Text(line)
          .font(.app(.caption).italic())
          .foregroundStyle(Theme.textMuted)
          .lineLimit(1)
          .frame(maxWidth: .infinity, alignment: .leading)
          .padding(.horizontal)
          .padding(.vertical, 2)
      }
      composer
    }
    .padding(.top, Self.scrimLead)
    .background {
      LinearGradient(
        stops: Self.scrimStops.map { .init(color: Theme.background.opacity($0.opacity), location: $0.location) },
        startPoint: .top, endPoint: .bottom)
      // Under the home indicator too; the keyboard covers the rest.
      .ignoresSafeArea(.container, edges: .bottom)
      .allowsHitTesting(false)
    }
  }

  /// The message field as in the common messengers (#713): a rounded field with attach on the
  /// leading side and the camera on the trailing side inside it, and a round send button beside
  /// it, filled while there is something to send.
  @ViewBuilder
  private var composer: some View {
    if conversation.canPost {
      VStack(alignment: .leading, spacing: 6) {
        if linkPreview.isShown && maybeEditing == nil {
          ComposerLinkPreviewCard(preview: linkPreview) {
            Task {
              await model.perform(.removeComposerLinkPreview(conversationId: conversation.id, maybeThreadId: threadId))
              await reloadLinkPreview()
            }
          }
          .transition(.opacity)
        }
        if let reply = maybeReply { replyBar(reply) }
        EmojiSuggestionBar(text: draft, caret: formatController.caret) { emoji in
          let done = completingEmoji(in: draft, with: emoji, caret: formatController.caret)
          formatController.place(caret: done.caret)
          draft = done.text
        }
        MentionSuggestionBar(
          text: draft, caret: formatController.caret, people: mentionPeople, groups: mentionableGroups,
          priority: mentionPriority(
            messages: Array(messages.suffix(200)), myId: account.userId, people: mentionPeople,
            recentlyMentioned: MentionHistory.recent)
        ) { handle in
          let done = completingMention(in: draft, handle: handle, caret: formatController.caret)
          MentionHistory.note(handle)
          formatController.place(caret: done.caret)
          draft = done.text
        }
        if groupReach.outsideCount > 0 {
          Text("group_mention_outside \(Int(groupReach.outsideCount))")
            .font(.app(.caption))
            .foregroundStyle(Theme.textMuted)
        }
        if !attachments.isEmpty || !otherFiles.isEmpty { attachmentChips }
        if isFormatBarShown && !VoiceRecorder.shared.showsBar(for: draftKey) {
          ComposerFormatBar(controller: formatController)
        }
        if VoiceRecorder.shared.showsBar(for: draftKey) {
          VoiceRecorderBar(owner: draftKey) { Task { await sendVoice() } }
        } else {
          composerRow
        }
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 8)
    } else {
      Text(LocalizedStringKey(conversation.isArchived ? "read_only_archived" : "read_only_channel")).font(.app(.footnote)).foregroundStyle(Theme.textMuted).padding()
    }
  }

  /// The field and the send button; while there is nothing to send and voice messages are on, the
  /// record button takes the send button's place (#204). A held recording shows in place of the
  /// field, so the button the finger holds stays where it is.
  private var composerRow: AnyView { AnyView(composerRowContent) }

  private var composerRowContent: some View {
    HStack(alignment: .bottom, spacing: 8) {
      if VoiceRecorder.shared.isHeld(by: draftKey) {
        VoiceHoldHint(owner: draftKey)
      } else {
        messageField
      }
      if showsRecordButton {
        VoiceRecordButton(
          owner: draftKey, maxSeconds: voicePolicy.maxSeconds,
          isDisabled: VoiceRecorder.shared.isBusy(elsewhereThan: draftKey) || model.calls.activeCall != nil
        ) {
          Task { await sendVoice() }
        }
      } else {
        Button { Task { await confirmThenSend(dueAtMs: nil) } } label: {
          Image(systemName: maybeEditing == nil ? "arrow.up" : "checkmark")
            .font(.app(.body).weight(.semibold))
            .foregroundStyle(canSubmit ? Theme.onAccent : Theme.textMuted)
            .frame(width: 44, height: 44)
            .background(canSubmit ? Theme.accent : Theme.surface, in: Circle())
            .overlay(Circle().stroke(canSubmit ? Color.clear : Theme.border))
        }
        .buttonStyle(.plain)
        .disabled(!canSubmit)
        .accessibilityLabel(Text("send"))
      }
    }
  }

  /// One entry of the attach menu; choosing it also becomes the entry listed first next time (#2062).
  @ViewBuilder
  private func attachButton(_ kind: AttachKind) -> some View {
    switch kind {
    case .photo:
      Button("attach_photo", systemImage: "photo.on.rectangle") {
        lastAttachRaw = kind.rawValue
        isPickingPhoto = true
      }
    case .camera:
      if CameraPicker.isAvailable {
        Button("attach_camera", systemImage: "camera") {
          lastAttachRaw = kind.rawValue
          isTakingPhoto = true
        }
      }
    case .file:
      Button("attach_file", systemImage: "doc") {
        lastAttachRaw = kind.rawValue
        isPickingDocument = true
      }
    }
  }

  /// The rounded field with attach on the leading side and the camera on the trailing side.
  private var messageField: AnyView { AnyView(messageFieldContent) }

  private var messageFieldContent: some View {
    HStack(alignment: .bottom, spacing: 0) {
      if maybeEditing != nil {
        Button { cancelEditing() } label: { composerIcon("xmark") }
          .accessibilityLabel(Text("cancel"))
      } else {
        Menu {
          ForEach(AttachKind.ordered(last: AttachKind.parse(lastAttachRaw)), id: \.self) { kind in
            attachButton(kind)
          }
          // A poll goes to the conversation, not into a thread (#205).
          if threadId == nil && conversation.canCreatePoll {
            Button("poll_new_title", systemImage: "chart.bar") { isMakingPoll = true }
          }
          if model.isSchedulingEnabled {
            Divider()
            // Text waits in the account data; with files or nothing to send there is nothing it can keep.
            Button("schedule_heading", systemImage: "clock") { isSchedulingSend = true }
              .disabled(!canSchedule)
          }
        } label: {
          composerIcon("paperclip")
        }
        .accessibilityLabel(Text("attach"))
      }
      // A `UITextView` that styles the Markdown as it will render (#1051); the placeholder is ours.
      ZStack(alignment: .topLeading) {
        if draft.isEmpty {
          Text("composer_hint")
            .font(.app(.body))
            .foregroundStyle(Theme.textMuted)
            .padding(.vertical, 10)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        }
        ComposerTextView(
          text: $draft, isFocused: $isComposerFocused, controller: formatController,
          accessibilityLabel: String(localized: "composer_hint"),
          onPasteImages: { images in Task { await attach(pasted: images) } },
          onSend: { if canSubmit { Task { await confirmThenSend(dueAtMs: nil) } } },
          onEditLast: editLastMessage)
      }
      .frame(maxWidth: .infinity)
      .onChange(of: draft) { _, text in
        announceTyping(text)
        // Another text is another message, also if the same words come back later.
        if let attempt = maybeScheduleAttempt, attempt.body != text { maybeScheduleAttempt = nil }
      }
      Button { isFormatBarShown.toggle() } label: { composerIcon("textformat") }
        .accessibilityLabel(Text(isFormatBarShown ? "composer_format_hide" : "composer_format_show"))
        .accessibilityAddTraits(isFormatBarShown ? .isSelected : [])
      // While typing the field needs the room; the camera comes back when it is empty.
      // Stickers (issue #2132) go out on their own, so only from the empty composer.
      if draft.isEmpty && maybeEditing == nil && hasStickers && conversation.canPost {
        Button { isPickingSticker = true } label: { composerIcon("rectangle.stack") }
          .accessibilityLabel(Text("sticker_open"))
      }
      if draft.isEmpty && maybeEditing == nil && CameraPicker.isAvailable {
        Button { isTakingPhoto = true } label: { composerIcon("camera") }
          .accessibilityLabel(Text("attach_camera"))
      }
    }
    .padding(.horizontal, 4)
    .background(Theme.surface, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
    .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).stroke(Theme.border))
  }

  /// Nothing typed or attached, no edit, and the workspace allows voice messages. Stays while a
  /// held recording runs (the field is empty then).
  private var showsRecordButton: Bool {
    voicePolicy.enabled && maybeEditing == nil && attachments.isEmpty && sendableOtherFiles.isEmpty
      && draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  /// An icon button inside the composer field: 44 pt to tap, in the muted colour.
  private func composerIcon(_ systemName: String) -> some View {
    Image(systemName: systemName)
      .font(.app(.body))
      .foregroundStyle(Theme.textMuted)
      .frame(width: 40, height: 44)
      .contentShape(Rectangle())
  }

  private var canReply: Bool { threadId == nil && conversation.canPost }

  private func startReply(to message: Message) {
    maybeReply = ComposerReply(message: message)
    isComposerFocused = true
  }

  private func startImageReply(_ file: FileInfo) {
    maybeReply = ComposerReply(image: file)
    isComposerFocused = true
  }

  /// A quote's picture opens in the viewer while it is there; the quoted message may not be loaded.
  private func openQuotedPicture(messageId: String, fileId: String) {
    Task {
      let extras = await model.extras(conversationId: conversation.id, messageIds: [messageId])
      if let file = extras[messageId]?.files?.first(where: { $0.fileId == fileId }) {
        maybeViewing = PictureTarget(file: file)
      } else {
        isPictureGone = true
      }
    }
  }

  /// What's being answered, with a way out; a picture of an album shows beside the excerpt.
  private func replyBar(_ reply: ComposerReply) -> some View {
    HStack {
      Rectangle().fill(Theme.accent).frame(width: 3)
      if let ref = reply.maybeThumbnailRef {
        ThumbnailRefImage(ref: ref) { Theme.accentSoft }
          .frame(width: 32, height: 32)
          .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
      }
      VStack(alignment: .leading, spacing: 2) {
        Text("replying_to \(reply.authorName(from: displayNames))")
          .font(.app(.caption).weight(.semibold)).foregroundStyle(Theme.accent)
        Text(verbatim: reply.excerpt).font(.app(.caption)).foregroundStyle(Theme.textMuted).lineLimit(1)
      }
      Spacer()
      Button { maybeReply = nil } label: { Image(systemName: "xmark.circle.fill") }
        .foregroundStyle(Theme.textMuted)
        .accessibilityLabel(Text("cancel"))
    }
    .frame(maxHeight: 40)
  }

  /// The picked files waiting to be sent, each removable.
  private var attachmentChips: some View {
    ScrollView(.horizontal, showsIndicators: false) {
      HStack(spacing: 6) {
        ForEach(attachments) { file in
          if PictureEdits.isEditable(file.mediaType) {
            pictureChip(file)
          } else {
            fileChip(file)
          }
        }
        ForEach(otherFiles) { item in draftFileChip(item) }
      }
    }
  }

  /// A picked picture as itself: a tap opens the editor (crop and rotate), the corner removes it.
  private func pictureChip(_ file: PickedFile) -> some View {
    Button { maybeEditingPicture = file } label: {
      PickedPictureThumbnail(path: file.path)
      .frame(width: 56, height: 56)
      .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
      .overlay(alignment: .bottomLeading) {
        Image(systemName: "crop.rotate").font(.app(.caption2)).padding(4)
          .foregroundStyle(.white).background(.black.opacity(0.5), in: Circle()).padding(3)
      }
    }
    .buttonStyle(.plain)
    .accessibilityLabel(Text("composer_edit_picture \(file.fileName)"))
    .overlay(alignment: .topTrailing) {
      Button { removeAttachment(file) } label: {
        Image(systemName: "xmark.circle.fill").symbolRenderingMode(.palette)
          .foregroundStyle(.white, .black.opacity(0.6))
      }
      .buttonStyle(.plain)
      .offset(x: 6, y: -6)
      .accessibilityLabel(Text("composer_remove_file \(file.fileName)"))
    }
  }

  private func fileChip(_ file: PickedFile) -> some View {
    Button { removeAttachment(file) } label: {
      Label(file.fileName, systemImage: "xmark.circle.fill")
        .labelStyle(.titleAndIcon).font(.app(.caption)).lineLimit(1)
        .padding(.horizontal, 10).padding(.vertical, 6)
        .background(Theme.accentSoft).clipShape(Capsule())
    }
    .buttonStyle(.plain)
    .accessibilityLabel(Text(file.fileName))
  }

  /// A file of the draft not picked here (#1220): from another device, or from before the composer
  /// last opened. The cross removes it; one that won't go out says why.
  private func draftFileChip(_ item: DraftFileItem) -> some View {
    let maybeStatus = item.fileState.maybeStatusKey
    return Button { removeDraftFile(item.id) } label: {
      HStack(spacing: 6) {
        if let ref = item.thumbnail {
          ThumbnailRefImage(ref: ref) { Theme.accentSoft }
            .frame(width: 24, height: 24)
            .clipShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
        }
        VStack(alignment: .leading, spacing: 0) {
          Text(verbatim: item.fileName).lineLimit(1)
          if let status = maybeStatus {
            Text(LocalizedStringKey(status)).foregroundStyle(Theme.danger)
          }
        }
        Image(systemName: "xmark.circle.fill")
      }
      .font(.app(.caption))
      .padding(.horizontal, 10).padding(.vertical, 6)
      .background(Theme.accentSoft).clipShape(Capsule())
      .overlay(Capsule().stroke(maybeStatus == nil ? Color.clear : Theme.danger))
    }
    .buttonStyle(.plain)
    .accessibilityLabel(Text("composer_remove_file \(item.fileName)"))
  }

  /// The draft's files not picked here, and those of them that go out with the next send.
  private var otherFiles: [DraftFileItem] { otherDraftFiles(draftFileItems, local: attachments, gone: goneDraftIds) }
  private var sendableOtherFiles: [DraftFileItem] { otherFiles.filter(\.isSendable) }

  private var canSubmit: Bool {
    !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
      || (maybeEditing == nil && (!attachments.isEmpty || !sendableOtherFiles.isEmpty))
  }

  private var preJoinBinding: Binding<Bool> {
    Binding(get: { maybePreJoin != nil }, set: { if !$0 { maybePreJoin = nil } })
  }

  /// The call buttons: where the running call has the notetaker in it, or the conversation's call
  /// moved into a room that runs now, the notice comes first, as on the pre-join screens of
  /// desktop, web and Android (e2ee.md §8.2, issue #1321); otherwise the call starts.
  private func prepareCall(withVideo: Bool) async {
    // Measured while the call is prepared (#1969).
    model.measureLink()
    let isNotetakerIn = await model.isNotetakerInRunningCall(conversationId: conversation.id)
    let maybeMoved = await model.movedCallHint(conversationId: conversation.id)
    if isNotetakerIn || maybeMoved != nil {
      maybePreJoin = PreJoinNotice(withVideo: withVideo, isNotetakerIn: isNotetakerIn, maybeMoved: maybeMoved)
    } else {
      startCall(withVideo: withVideo)
    }
  }

  /// A call runs in this conversation: who is in it, and Join (as the call button, notetaker notice
  /// first where it is in the call).
  private var runningCallBanner: some View {
    HStack(spacing: 8) {
      Image(systemName: "phone.fill").foregroundStyle(.green)
      Text("call_participants \(runningCallCount)").font(.app(.subheadline))
      Spacer()
      Button("call_prejoin_join") { Task { await prepareCall(withVideo: false) } }
        .buttonStyle(.borderedProminent)
        .controlSize(.small)
    }
    .padding(.horizontal, 16)
    .padding(.vertical, 6)
    .background(.bar)
    // A call runs here: joining it is likely, so the link is measured ahead (#1969).
    .task { model.measureLink() }
  }

  private func startCall(withVideo: Bool) {
    model.calls.startCall(conversationId: conversation.id, displayName: conversation.name, withVideo: withVideo)
  }

  private var isChannel: Bool {
    conversation.kind == .public || conversation.kind == .private
  }

  private var deletingBinding: Binding<Bool> {
    Binding(get: { maybeDeleting != nil }, set: { if !$0 { maybeDeleting = nil } })
  }

  private var forwardingSelectionBinding: Binding<Bool> {
    Binding(get: { !forwardingSelection.isEmpty }, set: { if !$0 { forwardingSelection = [] } })
  }

  private var attachmentErrorBinding: Binding<Bool> {
    Binding(get: { attachmentError != nil }, set: { if !$0 { attachmentError = nil } })
  }

  /// The picked messages, oldest first.
  private var selectedMessages: [Message] { selection.ordered(in: messages) }

  /// Delete is offered only when every picked message may be deleted by this user (#2070).
  private var canDeleteSelection: Bool {
    MessageSelection.canDeleteAll(selectedMessages, me: account.userId, canPost: conversation.canPost)
  }

  /// Selection mode's top bar: Cancel, then Forward, Copy and Delete. The count is the title.
  @ToolbarContentBuilder
  private var selectionToolbar: some ToolbarContent {
    ToolbarItem(placement: .topBarLeading) {
      Button("cancel") { selection.clear() }
    }
    ToolbarItemGroup(placement: .topBarTrailing) {
      Button {
        forwardingSelection = selectedMessages.map(\.id)
      } label: {
        Image(systemName: "arrowshape.turn.up.right")
      }
      .disabled(selection.count == 0)
      .accessibilityLabel(Text("forward"))
      Button {
        copySelection()
      } label: {
        Image(systemName: "doc.on.doc")
      }
      .disabled(selection.count == 0)
      .accessibilityLabel(Text("copy"))
      Button(role: .destructive) {
        isConfirmingSelectionDelete = true
      } label: {
        Image(systemName: "trash")
      }
      .disabled(!canDeleteSelection)
      .accessibilityLabel(Text("delete"))
    }
  }

  private func copySelection() {
    let text = MessageSelection.copyText(selectedMessages) {
      Date(timeIntervalSince1970: TimeInterval($0) / 1000).formatted(date: .abbreviated, time: .shortened)
    }
    UIPasteboard.general.string = text
    selection.clear()
    confirmCopy()
  }

  /// Deletes the picked messages through the single-message delete, one after the other. The
  /// right to delete is checked again here: the button was only enabled for what was picked then.
  private func deleteSelection() {
    let picked = selectedMessages
    guard MessageSelection.canDeleteAll(picked, me: account.userId, canPost: conversation.canPost) else { return }
    let conversationId = conversation.id
    selection.clear()
    Task {
      for message in picked {
        await model.perform(.deleteMessage(conversationId: conversationId, messageId: message.id))
      }
    }
  }

  /// Messages deleted meanwhile (by their author, here or elsewhere) leave the selection.
  private func dropGoneFromSelection() {
    guard selection.isActive else { return }
    let present = Set(messages.map(\.id))
    selection.forget { id in !present.contains(id) || extras[id]?.isDeleted == true }
  }

  /// A calm header: the conversation's avatar (with the person's presence in a direct message),
  /// the name and one status line; calls and a menu with the rest.
  @ToolbarContentBuilder
  private var toolbarItems: some ToolbarContent {
    ToolbarItem(placement: .principal) {
      ConversationHeader(
        conversation: conversation,
        typingNames: typingNames(in: model.typingNow, conversation: conversation.id, thread: nil),
        isNameStale: maybeAnchorMarks?.isNameStale == true)
    }
    ToolbarItemGroup(placement: .topBarTrailing) {
      if conversation.kind != .integration {
        Button {
          Task { await prepareCall(withVideo: false) }
        } label: {
          Image(systemName: "phone")
        }
        .accessibilityLabel(Text("call_start"))
        Button {
          Task { await prepareCall(withVideo: true) }
        } label: {
          Image(systemName: "video")
        }
        .accessibilityLabel(Text("call_start_video"))
      }
      Menu {
        Button(
          LocalizedStringKey(conversation.isFavorite ? "favorite_remove" : "favorite_add"),
          systemImage: conversation.isFavorite ? "star.slash" : "star"
        ) {
          Task { await model.setFavorite(conversationId: conversation.id, isFavorite: !conversation.isFavorite) }
        }
        ConversationMuteMenu(conversationId: conversation.id)
        Button("notify_filters_title", systemImage: "bell.badge") { isShowingFilters = true }
        Button("files_title", systemImage: "folder") { isShowingFiles = true }
        // Shared notes (#1456): channels, DMs, group DMs and meeting chats (#2361); not a log channel
        // or the notes to self.
        if conversation.kind != .integration && !conversation.isNotesToSelf {
          Button("channel_notes_title", systemImage: "doc.text") { isShowingNotes = true }
        }
        if conversation.kind == .public || conversation.kind == .private {
          Button("members_title", systemImage: "person.2") { isShowingMembers = true }
        }
      } label: {
        Image(systemName: "ellipsis.circle")
      }
      .accessibilityLabel(Text("more"))
    }
  }

  /// The long-press menu: only what the user's rights allow (issue #758). Replying, editing and
  /// deleting are messages too, so they need posting.
  @ViewBuilder
  private func menu(for message: Message) -> some View {
    if conversation.canReact {
      // One row of reactions at the top of the menu instead of a nested menu (#2015).
      ControlGroup {
        ForEach(Self.quickReactions, id: \.self) { emoji in
          Button(emoji) { react(message, emoji) }
        }
      }
      WorkspaceEmojiButtons { react(message, $0) }
    }
    if threadId == nil && conversation.canPost {
      Button("reply", systemImage: "arrowshape.turn.up.left") {
        startReply(to: message)
      }
      Button("reply_in_thread", systemImage: "bubble.left.and.bubble.right") {
        maybeThread = ThreadTarget(threadId: message.maybeThreadId ?? message.id)
      }
    }
    Button("copy", systemImage: "doc.on.doc") {
      UIPasteboard.general.string = message.body
      confirmCopy()
    }
    // A sticker's text is only its fallback (issue #2132): nothing to select in it.
    if !message.body.isEmpty && message.maybePlaceholder == nil && message.maybeSticker == nil {
      Button("select_text", systemImage: "text.cursor") { maybeSelectingText = message }
      detectedActions(for: message)
    }
    if !message.body.isEmpty && message.maybePlaceholder == nil {
      ShareLink(item: message.body) { Label("message_share", systemImage: "square.and.arrow.up") }
    }
    if !message.isPending { sharedMessageActions(for: message) }
    if threadId == nil && MessageSelection.isSelectable(message) && !selection.isActive {
      Button("select", systemImage: "checkmark.circle") { startSelecting(message) }
    }
    if message.authorId == account.userId && !message.isPending && conversation.canPost {
      // A poll's or a sticker's text is only what older versions show, so it isn't edited (#205,
      // #2132).
      if message.maybePoll == nil && message.maybeSticker == nil {
        Button("edit", systemImage: "pencil") {
          maybeEditing = message
          draft = message.body
        }
      }
      Button("delete", systemImage: "trash", role: .destructive) { maybeDeleting = message }
    }
  }

  private func startSelecting(_ message: Message) {
    UISelectionFeedbackGenerator().selectionChanged()
    selection.start(with: message.id)
  }

  private func toggleSelection(_ message: Message) {
    UISelectionFeedbackGenerator().selectionChanged()
    selection.toggle(message.id)
  }

  /// Up in the empty composer: the user's newest message that can still be edited (#2075).
  private func editLastMessage() {
    guard maybeEditing == nil, conversation.canPost,
      let message = messages.last(where: {
        $0.authorId == account.userId && !$0.isPending && !$0.body.isEmpty && $0.maybePlaceholder == nil
          && $0.maybeSticker == nil
      })
    else { return }
    maybeEditing = message
    draft = message.body
  }

  /// A menu for each link, phone number, e-mail and address of the message (#2047, #2048): open,
  /// copy and, for a link, share. At most three, one for each value.
  @ViewBuilder
  private func detectedActions(for message: Message) -> some View {
    let items = uniqueDetected(findActionable(message.body))
    ForEach(Array(items.enumerated()), id: \.offset) { _, item in
      Menu {
        if let url = item.url {
          Button(action: { UIApplication.shared.open(url) }) {
            Label(detectedOpenTitle(item.kind), systemImage: detectedSymbol(item.kind))
          }
        }
        Button("copy", systemImage: "doc.on.doc") {
          UIPasteboard.general.string = item.value
          confirmCopy()
        }
        if item.kind == .web { ShareLink(item: item.value) { Label("message_share", systemImage: "square.and.arrow.up") } }
        if let contact = unknownContact(for: item) {
          Button("detected_add_contact", systemImage: "person.crop.circle.badge.plus") {
            maybeNewContact = NewContactTarget(contact: contact)
          }
        }
      } label: {
        Label {
          Text(verbatim: shortenedValue(item.value))
        } icon: {
          Image(systemName: detectedSymbol(item.kind))
        }
      }
    }
  }

  /// Tells the others that the user types, at most every few seconds and only if they share it.
  private func announceTyping(_ text: String) {
    guard isSharingTyping, maybeEditing == nil, shouldNotifyTyping(text, now: .now, lastNotified: maybeLastTypingNotified)
    else { return }
    maybeLastTypingNotified = .now
    Task { await model.perform(.typing(conversationId: conversation.id, maybeThreadId: threadId)) }
  }

  /// Goes where "Drafts & sent" asked (#1220): into the thread, whose own pane then takes the rest,
  /// or to this composer.
  private func takeOpenedPlace() {
    guard let place = model.openedPlace, place.conversationId == conversation.id else { return }
    if place.maybeThreadId == threadId {
      model.openedPlace = nil
      if place.isWriting { isComposerFocused = true }
    } else if threadId == nil, let thread = place.maybeThreadId {
      maybeThread = ThreadTarget(threadId: thread)
    }
  }

  /// Opens a message link: its thread here, or its conversation (the list switches to it).
  private func openPermalink(_ link: String) async {
    guard let target = await model.resolvePermalink(link) else {
      isPermalinkMissing = true
      return
    }
    model.focusMessageId = target.message
    if target.conversation != conversation.id {
      model.openConversationId = target.conversation
    } else if let thread = target.maybeThread, thread != threadId {
      maybeThread = ThreadTarget(threadId: thread)
    }
  }

  /// Scrolls to the message a link pointed at, once it is loaded, and highlights it for a moment.
  /// With Reduce Motion it jumps.
  private func focusLinkedMessage() {
    guard let focus = model.focusMessageId else { return }
    guard feed.positions[focus] != nil else {
      reachLinkedMessage(focus)
      return
    }
    model.focusMessageId = nil
    maybeHighlighted = focus
    listController.scrollTo(focus, place: .center, animated: !reduceMotion)
    Task {
      try? await Task.sleep(for: .seconds(2.5))
      withAnimation(Motion.slow(reduceMotion)) { maybeHighlighted = nil }
    }
  }

  /// A linked message older than the loaded rows: one read reaches it by the feed index, however
  /// far back it is, and the next feed revision focuses it. Only the loaded rows were searched for
  /// it before, and the conversation opened at its end.
  private func reachLinkedMessage(_ focus: String) {
    guard threadId == nil, maybeReachedFocus != focus else { return }
    maybeReachedFocus = focus
    Task {
      guard let page = await pagedFeed().reach(focus) else { return }
      await show(page)
    }
  }

  /// The heart button: the oldest message with an unseen reaction, seen from now on, loaded if it
  /// isn't yet and then shown like a linked message.
  private func jumpToReaction() {
    guard let oldest = unseenReactions.messages.first else { return }
    if onScreen.reactionMarks.jumped(to: oldest) {
      Task { await model.perform(.markReactionsSeen(conversationId: conversation.id, messageIds: [oldest])) }
    }
    maybeReactionTarget = oldest
    focusReactionTarget()
  }

  private func focusReactionTarget() {
    guard let target = maybeReactionTarget else { return }
    guard feed.positions[target] != nil else {
      // Not loaded: the window around it, however far away (issue #2618), which focuses it then.
      if threadId == nil {
        Task {
          if let page = await pagedFeed().reach(target) {
            await show(page)
            focusReactionTarget()
          } else {
            maybeReactionTarget = nil
            if isQuoteJump { isPermalinkMissing = true }
            isQuoteJump = false
          }
        }
      } else if hasOlder {
        Task { await loadOlder() }
      } else {
        maybeReactionTarget = nil
        if isQuoteJump { isPermalinkMissing = true }
        isQuoteJump = false
      }
      return
    }
    maybeReactionTarget = nil
    isQuoteJump = false
    maybeHighlighted = target
    listController.scrollTo(target, place: .center, animated: !reduceMotion)
    Task {
      try? await Task.sleep(for: .seconds(2.5))
      if maybeHighlighted == target { withAnimation(Motion.slow(reduceMotion)) { maybeHighlighted = nil } }
    }
  }

  /// Rows on screen whose reactions wait unseen are seen now.
  private func reportSeenReactions() {
    let seen = onScreen.reactionMarks.seen(onScreen: onScreen.rows.ids, unseen: unseenReactions)
    guard !seen.isEmpty else { return }
    Task { await model.perform(.markReactionsSeen(conversationId: conversation.id, messageIds: seen)) }
  }

  /// Forward, pin, save, link, unread from here and the edit history: what Android offers too.
  @ViewBuilder
  private func sharedMessageActions(for message: Message) -> some View {
    let maybeExtras = extras[message.id]
    let isPinned = maybeExtras?.isPinned == true
    let isSaved = maybeExtras?.isSaved == true
    Button("forward", systemImage: "arrowshape.turn.up.right") { maybeForwarding = MessageTarget(message: message) }
    if conversation.canManageBookmarks {
      Button(LocalizedStringKey(isPinned ? "unpin" : "pin"), systemImage: isPinned ? "pin.slash" : "pin") {
        Task {
          await model.perform(.setPinned(conversationId: conversation.id, messageId: message.id, isPinned: !isPinned))
        }
      }
    }
    Button(LocalizedStringKey(isSaved ? "unsave" : "save_for_later"), systemImage: isSaved ? "bookmark.slash" : "bookmark") {
      Task { await model.perform(.setSaved(conversationId: conversation.id, messageId: message.id, isSaved: !isSaved)) }
    }
    Button("remind_me", systemImage: "bell") { maybeReminding = MessageTarget(message: message) }
    Button("copy_link", systemImage: "link") {
      Task {
        if let link = await model.permalink(conversationId: conversation.id, messageId: message.id) {
          UIPasteboard.general.string = link
          confirmCopy()
        }
      }
    }
    Button("mark_unread_from_here", systemImage: "envelope.badge") {
      Task { await model.perform(.markUnread(conversationId: conversation.id, fromMessageId: message.id)) }
    }
    if !(maybeExtras?.edits ?? []).isEmpty {
      Button("edit_history", systemImage: "clock.arrow.circlepath") { maybeShowingEdits = MessageTarget(message: message) }
    }
  }

  private func react(_ message: Message, _ emoji: String) {
    // Light, like the system's own toggles; UIKit leaves it out when the user turned haptics off (#2004).
    UISelectionFeedbackGenerator().selectionChanged()
    Task {
      await model.perform(.toggleReaction(conversationId: conversation.id, messageId: message.id, emoji: emoji))
    }
  }

  /// Whether the composer holds what can wait: text, without files.
  private var canSchedule: Bool {
    attachments.isEmpty && sendableOtherFiles.isEmpty && maybeEditing == nil
      && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  /// A client message ID as the core reads it: 32 lowercase hex digits.
  private func newClientMessageId() -> String {
    UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
  }

  /// Hands the composer's text to the server to hold, to go out at `dueAtMs`.
  private func schedule(dueAtMs: Int64) async {
    let body = emojiConvert(text: draft.trimmingCharacters(in: .whitespacesAndNewlines))
    let replying = maybeReply
    draft = ""
    maybeReply = nil
    let id = maybeScheduleAttempt.flatMap { $0.body == body ? $0.id : nil } ?? newClientMessageId()
    maybeScheduleAttempt = nil
    // The core compares the text with the one its preview is for (#2073).
    await model.perform(.updateComposerLink(conversationId: conversation.id, maybeThreadId: threadId, body: body))
    let request = SendRequest(
      conversationId: conversation.id, maybeThreadId: threadId, body: body,
      maybeReplyToId: replying?.messageId, maybeReplyAttachmentId: replying?.maybeAttachmentId, maybeClientMessageId: id,
      linkPreview: .asShown)
    if let failure = await model.performReporting(.scheduleMessage(request, dueAtMs: dueAtMs)) {
      draft = body
      // After the text: its change would drop the attempt again.
      maybeScheduleAttempt = (body, id)
      maybeReply = replying
      if failure == .tooLarge { isScheduleTooLarge = true } else { isSendFailed = true }
    }
  }

  /// Sends (or schedules for `dueAtMs`) after the confirmations the text needs: `@channel`, or
  /// group mentions that notify more people than the same setting (issue #1619). The reach is read
  /// for this text; an edit is not asked about.
  private func confirmThenSend(dueAtMs: Int64?) async {
    let checked = draft
    if maybeEditing == nil, checked.contains("@") {
      let reach = await model.groupMentionReach(conversation.id, body: checked)
      // Typed on while it was read: the next tap asks again for the new text.
      guard draft == checked else { return }
      if let needed = MentionConfirmation.needed(
        body: checked, memberCount: memberCount, notified: Int(reach.notifiedCount),
        confirmOver: AppSettingsStores.confirmChannelOver())
      {
        maybePendingMention = PendingMention(confirmation: needed, dueAtMs: dueAtMs)
        return
      }
    }
    await sendNow(dueAtMs: dueAtMs)
  }

  private func sendConfirmed(_ pending: PendingMention) async {
    maybePendingMention = nil
    await sendNow(dueAtMs: pending.dueAtMs)
  }

  private func sendNow(dueAtMs: Int64?) async {
    if let dueAtMs { await schedule(dueAtMs: dueAtMs) } else { await submit() }
  }

  private func submit() async {
    // `:)` and `:tada:` become emoji, as on desktop and Android.
    let body = emojiConvert(text: draft.trimmingCharacters(in: .whitespacesAndNewlines))
    if let editing = maybeEditing {
      guard !body.isEmpty else { return }
      draft = ""
      feelSend()
      maybeEditing = nil
      await model.perform(.editMessage(conversationId: conversation.id, messageId: editing.id, body: body))
    } else if otherFiles.contains(where: { $0.fileState == .expired }) {
      // A file the server held too long is gone: the user decides, nothing goes out without it unsaid.
      attachmentError = .draftFilesExpired
      return
    } else if attachments.isEmpty && sendableOtherFiles.isEmpty && maybeReply == nil {
      guard !body.isEmpty else { return }
      let clientMessageId = newClientMessageId()
      // The message shows in the list in this frame, as on Android and desktop (#2532): the row the
      // core's outbox message replaces.
      let maybeShown = shownAhead(clientMessageId: clientMessageId, body: body, reply: nil, items: [])
      if let shown = maybeShown { model.shownSends.show(shown) }
      draft = ""
      feelSend()
      // With the preview the composer showed (#2073): the core compares the text with the one its
      // preview is for, so a link changed in the last pause goes out without one.
      await model.perform(.updateComposerLink(conversationId: conversation.id, maybeThreadId: threadId, body: body))
      let request = SendRequest(
        conversationId: conversation.id, maybeThreadId: threadId, body: body, maybeClientMessageId: clientMessageId,
        linkPreview: .asShown)
      if await model.performChecked(.sendMessage(request)) {
        if threadId == nil { Perf.begin(.messageSend, key: conversation.id) }
        // The core has it: the next read of the list has its row, under either ID.
        if let shown = maybeShown { model.shownSends.confirm(place: shown.place, id: shown.message.id) }
      } else {
        // Nothing was sent: its row goes, and the text comes back for another try unless the user
        // typed the next message meanwhile.
        if let shown = maybeShown { model.shownSends.withdraw(place: shown.place, id: shown.message.id) }
        if draft.isEmpty { draft = body }
        isSendFailed = true
      }
    } else {
      let files = attachments
      let fromDraft = sendableOtherFiles
      // The draft's files go with the message; they don't show again while the core catches up.
      let sentIds = Set(files.compactMap(\.maybeDraftId) + fromDraft.map(\.id))
      let replying = maybeReply
      let clientMessageId = newClientMessageId()
      // Shown at once with its quote and files when the row can draw them as the core's will
      // (#2729); otherwise the message comes with the core's row.
      var maybeShown: ShownSends.Row?
      if let items = ShownSends.draftItems(picked: files, fromDraft: fromDraft, draft: draftFileItems) {
        maybeShown = shownAhead(clientMessageId: clientMessageId, body: body, reply: replying, items: items)
      }
      if let shown = maybeShown { model.shownSends.show(shown) }
      draft = ""
      feelSend()
      attachments = []
      goneDraftIds.formUnion(sentIds)
      maybeReply = nil
      await model.perform(.updateComposerLink(conversationId: conversation.id, maybeThreadId: threadId, body: body))
      let request = SendRequest(
        conversationId: conversation.id, maybeThreadId: threadId, body: body, files: files, draftFiles: fromDraft,
        maybeReplyToId: replying?.messageId, maybeReplyAttachmentId: replying?.maybeAttachmentId,
        maybeClientMessageId: clientMessageId, linkPreview: .asShown)
      if await model.performChecked(.sendMessage(request)) {
        if let shown = maybeShown { model.shownSends.confirm(place: shown.place, id: shown.message.id) }
      } else {
        // Nothing was sent: its row goes, and the text, the quote and the files come back for
        // another try (the text and quote unless the user started the next message meanwhile).
        if let shown = maybeShown { model.shownSends.withdraw(place: shown.place, id: shown.message.id) }
        if draft.isEmpty { draft = body }
        attachments = files + attachments
        goneDraftIds.subtract(sentIds)
        if maybeReply == nil { maybeReply = replying }
        if files.isEmpty && fromDraft.isEmpty { isSendFailed = true } else { attachmentError = .sendFailed }
      }
    }
    await reload()
  }

  /// The extras a row draws: the core's, or a row shown ahead of the core's own (#2729).
  private func drawnExtras(of messageId: String) -> MessageExtras? {
    let shown: [ShownSends.Row]? = model.shownSends.all[shownPlace]
    return ShownSends.extras(messageId, core: extras, shown: shown)
  }

  /// Where this pane's list shows the rows sent ahead of the core: the conversation or the thread.
  private var shownPlace: ShownSends.Place {
    ShownSends.Place(conversationId: conversation.id, maybeThreadId: threadId)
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
    let files: [FileInfo] = items.map { ShownSends.file(conversationId: conversation.id, messageId: id, item: $0) }
    let maybeFiles: [FileInfo]? = files.isEmpty ? nil : files
    let message = Message(
      id: id, conversationId: conversation.id, authorId: account.userId,
      sentAtMs: Int64(Date().timeIntervalSince1970 * 1000), body: body, maybeThreadId: threadId)
    let extras = MessageExtras(
      shownFor: id, files: maybeFiles, maybeLinkPreview: linkPreview.maybeReady, maybeReply: maybeQuote)
    return ShownSends.Row(message: message, extras: extras)
  }

  /// Says a copy worked: a success tap and a short "Copied" pill, as iOS has nothing of its own for it.
  private func confirmCopy() {
    UINotificationFeedbackGenerator().notificationOccurred(.success)
    withAnimation(Motion.base(reduceMotion)) { isCopiedShown = true }
    Task {
      try? await Task.sleep(for: .seconds(1.5))
      withAnimation(Motion.exit) { isCopiedShown = false }
    }
  }

  /// A light tap as the message leaves the composer (#2004), and the share sheet learns the user
  /// writes here (#2059).
  private func feelSend() {
    UIImpactFeedbackGenerator(style: .light).impactOccurred()
    SendDonation.donate(conversationId: conversation.id, title: conversation.name, isDirect: conversation.isDirect)
  }

  /// Sends the recorded take of this composer as a voice message, with the reply it answers.
  private func sendVoice() async {
    let importer = await model.attachmentImporter()
    let file: PickedFile
    do {
      guard let take = try await VoiceRecorder.shared.takeForSending(owner: draftKey, importer: importer) else { return }
      file = take
    } catch let error as AttachmentError {
      attachmentError = error
      return
    } catch {
      attachmentError = .unreadable
      return
    }
    let replying = maybeReply
    maybeReply = nil
    let request = SendRequest(
      conversationId: conversation.id, maybeThreadId: threadId, body: "", files: [file],
      maybeReplyToId: replying?.messageId, maybeReplyAttachmentId: replying?.maybeAttachmentId)
    if !(await model.performChecked(.sendMessage(request))) {
      maybeReply = replying
      attachmentError = .sendFailed
    }
    await reload()
  }

  private func attach(photos items: [PhotosPickerItem]) async {
    let importer = await model.attachmentImporter()
    for item in items {
      do {
        guard let media = try await item.loadTransferable(type: PickedMedia.self) else { continue }
        var file = try importer.importPickedMedia(media)
        // A Live Photo goes with its motion (#2181), converted to H.264 beside the picture.
        if LivePhotoMotion.isSendingMotion {
          file.maybeMotion = await LivePhotoMotion.motion(of: item, beside: file, limits: await model.motionLimits())
        }
        await attach([file])
      } catch let error as AttachmentError {
        attachmentError = error
      } catch {
        attachmentError = .unreadable
      }
    }
    photoSelection = []
  }

  /// Pictures pasted or inserted by the keyboard: written to a file, as they came, and attached like a picked one (#2053).
  private func attach(pasted images: [PastedImage]) async {
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
    do {
      try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
      let importer = await model.attachmentImporter()
      for (index, image) in images.enumerated() {
        let file = folder.appendingPathComponent(image.fileName(index: index))
        try image.data.write(to: file)
        await attach([try importer.importPickedMedia(PickedMedia(url: file))])
      }
    } catch let error as AttachmentError {
      attachmentError = error
    } catch {
      attachmentError = .unreadable
    }
  }

  /// A photo just taken: saved as a JPEG and attached like a picked one.
  private func attach(photo image: UIImage) async {
    guard let data = image.jpegData(compressionQuality: 0.85) else {
      attachmentError = .unreadable
      return
    }
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
    let file = folder.appendingPathComponent("Photo-\(Int(Date().timeIntervalSince1970)).jpg")
    do {
      try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
      try data.write(to: file)
      let importer = await model.attachmentImporter()
      let picked = try importer.importPickedMedia(PickedMedia(url: file))
      await attach([picked])
    } catch let error as AttachmentError {
      attachmentError = error
    } catch {
      attachmentError = .unreadable
    }
  }

  private func attach(documents result: Result<[URL], Error>) async {
    guard case .success(let urls) = result else { return }
    let importer = await model.attachmentImporter()
    for url in urls {
      do {
        let file = try importer.importDocument(at: url)
        await attach([file])
      } catch let error as AttachmentError {
        attachmentError = error
      } catch {
        attachmentError = .unreadable
      }
    }
  }

  private var draftKey: String { "\(conversation.id)/\(threadId ?? "")" }

  /// Picked files join the composer and go up with its draft at once (#1220): the draft keeps them
  /// after the app was killed, and the user's other devices show and send them.
  private func attach(_ files: [PickedFile]) async {
    let inDraft = files.map { file in
      var file = file
      file.maybeDraftId = PickedFile.newDraftId()
      return file
    }
    attachments.append(contentsOf: inDraft)
    await attachToDraft(inDraft)
  }

  private func attachToDraft(_ files: [PickedFile]) async {
    guard !files.isEmpty else { return }
    await model.perform(.attachDraftFiles(conversationId: conversation.id, maybeThreadId: threadId, files: files))
  }

  /// A picked file taken out of the composer leaves the draft too.
  private func removeAttachment(_ file: PickedFile) {
    attachments.removeAll { $0.id == file.id }
    if let id = file.maybeDraftId { removeDraftFile(id) }
  }

  /// Takes a file out of the draft on every device of the user; it doesn't show again meanwhile.
  private func removeDraftFile(_ id: String) {
    goneDraftIds.insert(id)
    Task { await model.perform(.removeDraftFile(conversationId: conversation.id, maybeThreadId: threadId, id: id)) }
  }

  private func reloadLinkPreview() async {
    let read = await model.composerLinkPreview(conversationId: conversation.id, threadId: threadId)
    guard read != linkPreview else { return }
    withAnimation(Motion.base(reduceMotion)) { linkPreview = read }
  }

  private func reloadDraftFiles() async {
    guard let files = await model.draftFiles(conversationId: conversation.id, threadId: threadId) else { return }
    if files != draftFileItems { draftFileItems = files }
  }

  /// Keeps the composer text in the core; an edit of a sent message is no draft.
  /// With `typed`, only if that text still waits (the pause is over); else whatever waits.
  private func saveDraft(ifStill typed: String? = nil) async {
    guard maybeEditing == nil else { return }
    let maybeDue = typed.map { draftSave.takeDue(for: $0) } ?? draftSave.takePending()
    guard let due = maybeDue else { return }
    await model.perform(.setDraft(conversationId: due.conversationId, maybeThreadId: due.maybeThreadId, body: due.text))
    // The pause in typing is the link preview's debounce too (#2073).
    await model.perform(
      .updateComposerLink(conversationId: due.conversationId, maybeThreadId: due.maybeThreadId, body: due.text))
  }

  private func cancelEditing() {
    maybeEditing = nil
    draft = ""
  }

  /// Performance data (#1521): a send ends once the server took it, the catch-up once the store
  /// has what the server has. The switch ends when the list shows the first read (`listShown`).
  private func observePerf(_ read: [Message], gaps: [HistoryGap]) {
    if Perf.isRunning(.messageSend, key: conversation.id) && !read.contains(where: \.isPending) {
      Perf.end(.messageSend, key: conversation.id)
    }
    guard let catchUp = maybeCatchUp else { return }
    let isFromPush = maybeNotified != nil
    catchUp.observe(isBehind: isFromPush || conversation.isCatchingUp, isFromPush: isFromPush, hasGaps: !gaps.isEmpty)
  }

  /// Everything the conversation shows from the store, read together (#2533); `false` when a read
  /// failed, so the next change reads in full again.
  private func fullPass() async -> Bool {
    await waitForRestingList()
    guard !Task.isCancelled else { return false }
    let isRead = await reload()
    await reloadDraftFiles()
    await reloadLinkPreview()
    if isChannel { maybeAnchorMarks = await model.channelAnchorMarks(conversation.id) }
    if threadId == nil { maybeLegalHold = await model.legalHold(on: conversation.id) }
    mentionableGroups = await model.mentionableGroups(conversation.id)
    await readMentionMembers()
    return isRead
  }

  /// The members the composer offers after `@`, with their presence and custom status: also after
  /// a change that moved only those (#2533), which leaves the feed and its extras alone. The header
  /// shows the list's row, which follows every change.
  private func readMentionMembers() async {
    (mentionPeople, memberCount) = await model.mentionMembers(conversation.id)
  }

  /// After a change that moved nothing of this conversation's (#2533), only while they last: the
  /// server's answer for older history, the notified message and the key catch-up, whose progress
  /// moves with other conversations' records. Otherwise it calls nothing (the calls running here
  /// come from the app model's one read per change, `runningCallCount`).
  private func quickPass() async {
    if threadId == nil && serverHistory == .loading { await readOlderHistory() }
    if threadId == nil && maybeNotified != nil,
      case .success(let notified) = await model.readNotifiedConversation(conversation.id)
    {
      maybeNotified = notified
      rebuildFeed()
    }
    if maybeKeyCatchUp != nil { maybeKeyCatchUp = await model.keyCatchUp() }
  }

  /// The messages with their extras and names, and what shows with them; `false` when a read
  /// failed, which keeps what is shown.
  @discardableResult
  private func reload() async -> Bool {
    var isRead = true
    // The messages are shown together with their extras and the senders' names (issue #1425): one
    // of them alone draws bubbles that change height once the rest arrives, and the feed jumps.
    if let threadId {
      let shownRead = model.shownSends.read()
      guard let read = await model.thread(conversationId: conversation.id, threadId: threadId) else { return false }
      let maybeExtras = await model.extrasIfRead(conversationId: conversation.id, messageIds: read.map(\.id))
      await warmThumbnails(maybeExtras)
      await loadDisplayNamesOnce()
      let unknown = Set(read.map(\.authorId)).subtracting(threadAuthors.keys)
      if !unknown.isSubset(of: askedThreadAuthors) {
        askedThreadAuthors.formUnion(unknown)
        threadAuthors = await model.messageAuthors()
      }
      messages = read.map { $0.named(threadAuthors) }
      // The core's rows replace the ones the composer showed ahead of it.
      model.shownSends.settle(place: shownPlace, tail: read, extras: maybeExtras ?? [:], read: shownRead)
      rebuildFeed()
      hasLoadedMessages = true
      showExtras(maybeExtras)
      isRead = maybeExtras != nil
    } else {
      // A failed read keeps what is shown and tries again a few times (the store may be opening
      // again just now, #2206); after that the next change reads again.
      let shownRead = model.shownSends.read()
      guard let page = await pagedFeed().reread(retries: 4) else { return false }
      // Before the first messages show, and before they are marked read.
      if !hasLookedForUnread {
        hasLookedForUnread = true
        if conversation.unreadCount > 0 {
          maybeFirstUnreadId = await model.firstUnread(conversationId: conversation.id)
        }
      }
      let maybeExtras = await model.extrasIfRead(
        conversationId: conversation.id, messageIds: page.messages.map(\.id))
      await warmThumbnails(maybeExtras)
      await loadDisplayNamesOnce()
      // A read that fails keeps the notified row shown, until one says the store has it (#2374).
      if case .success(let notified) = await model.readNotifiedConversation(conversation.id) {
        maybeNotified = notified
      }
      // A message that arrives at the end eases in (the list sees it, `MessageFeed.isArrival`); the
      // first load and history paging don't animate (#2005).
      onScreen.isWindowChange = hasNewer || page.hasNewer
      hasNewer = page.hasNewer
      arrivals = pagedFeed().arrivals
      messages = page.messages
      gaps = page.gaps
      // The core's rows replace the ones the composer showed ahead of it.
      model.shownSends.settle(place: shownPlace, tail: page.messages, extras: maybeExtras ?? [:], read: shownRead)
      rebuildFeed()
      hasLoadedMessages = true
      showExtras(maybeExtras)
      isRead = maybeExtras != nil
      hasOlder = page.hasOlder
      observePerf(page.messages, gaps: page.gaps)
      isFillingGap = false
      await readOlderHistory()
      pageBackIfNearOldest()
      fillGapIfNear()
    }
    maybeKeyCatchUp = await model.keyCatchUp()
    if threadId == nil {
      if let unseen = await model.unseenReactions(conversationId: conversation.id) {
        unseenReactions = unseen
      } else {
        isRead = false
      }
      reportSeenReactions()
    }
    return isRead
  }

  /// The extras of the messages just read; a failed read keeps those shown (the next pass reads them
  /// again).
  private func showExtras(_ maybeRead: [String: MessageExtras]?) {
    if let read = maybeRead { extras = read }
    dropGoneFromSelection()
  }

  /// Reads and decodes the thumbnails the extras name before they show (#2180, #2674): an album
  /// draws its pictures on the first paint. Awaited before the rows change, so rows and extras
  /// still show together (#1425).
  private func warmThumbnails(_ maybeRead: [String: MessageExtras]?) async {
    guard let read = maybeRead else { return }
    let refs: [ThumbnailRef] = read.values.flatMap { item -> [ThumbnailRef] in
      let quoted = [item.maybeLinkPreview?.maybeImage, item.maybeReply?.attachment?.thumbnail].compactMap { $0 }
      return (item.files ?? []).compactMap(\.thumbnail) + quoted
    }
    guard !refs.isEmpty, let core = try? await model.core() else { return }
    await ThumbnailCache.warm(refs, core: core)
  }

  /// What the server holds beyond the store, and the end of a page's measure once it is shown.
  private func readOlderHistory() async {
    if let history = await model.olderHistory(conversationId: conversation.id) { serverHistory = history }
    if serverHistory != .loading && Perf.isRunning(.olderHistoryPage, key: conversation.id) {
      // The page asked for is shown, or none came (history.older_page).
      Perf.end(.olderHistoryPage, key: conversation.id, isOk: serverHistory != .failed)
    }
  }

  /// How long a read after a change waits at most for the list to rest.
  private static let maxReadWait: TimeInterval = 2

  /// A change in the store while the reader scrolls is read once the list rests (#2180): reading
  /// the page again in the middle of a fling costs frames. Never longer than `maxReadWait` in all,
  /// also over several changes, so a long scroll doesn't hold new messages back.
  private func waitForRestingList() async {
    guard listController.isScrolling else {
      onScreen.maybeReadWaitsSince = nil
      return
    }
    let since = onScreen.maybeReadWaitsSince ?? .now
    onScreen.maybeReadWaitsSince = since
    while listController.isScrolling, Date.now.timeIntervalSince(since) < Self.maxReadWait {
      try? await Task.sleep(for: .milliseconds(60))
      if Task.isCancelled { return }
    }
    onScreen.maybeReadWaitsSince = nil
  }

  /// Lays the messages out for the list once per read, not on every render (#2180). A thread
  /// shows no holes.
  private func rebuildFeed() {
    // A read that brought nothing new (a change elsewhere in the store) keeps the revision: the
    // list isn't applied again, which would stop a scroll in flight.
    let fromStore = threadId == nil ? withNotified(messages, maybeNotified) : messages
    // A window away from the newest messages has no end to add sends to (issue #2618).
    let shown = hasNewer ? fromStore : ShownSends.merged(fromStore, model.shownSends.all[shownPlace])
    var next = messageFeed(shown, gaps: threadId == nil ? gaps : [], revision: feed.revision)
    guard next != feed else { return }
    next.revision = feed.revision &+ 1
    feed = next
  }

  /// The senders' names, read once with the first messages so no bubble shows without its sender.
  private func loadDisplayNamesOnce() async {
    guard displayNames.isEmpty else { return }
    displayNames = await model.displayNames()
  }

  /// The window of this conversation the feed shows, read again when the pane shows another one.
  private func pagedFeed() -> PagedFeed {
    if let maybeFeed, maybeFeed.conversationId == conversation.id { return maybeFeed.feed }
    let conversationId = conversation.id
    let feed = PagedFeed(
      reach: { [model] messageId, older, newer in
        await model.messages(conversationId: conversationId, around: messageId, older: older, newer: newer)
      },
      read: { [model] asked in
        await model.messages(conversationId: conversationId, span: asked)
      })
    feed.isAtNewest = isAtBottom
    maybeFeed = (conversationId, feed)
    hasOlder = false
    hasNewer = false
    arrivals = 0
    serverHistory = .complete
    gaps = []
    return feed
  }

  private func loadOlder() async {
    guard threadId == nil, !isLoadingOlder else { return }
    guard hasOlder else {
      // The core answers in the store: the change that follows says how it went.
      if serverHistory != .complete && serverHistory != .loading {
        serverHistory = .loading
        Perf.begin(.olderHistoryPage, key: conversation.id)
        await model.perform(.loadOlderHistory(conversationId: conversation.id))
      }
      return
    }
    isLoadingOlder = true
    defer { isLoadingOlder = false }
    // A failed read keeps what is shown; the trigger row asks again when it scrolls back in.
    guard let page = await pagedFeed().older() else { return }
    await show(page)
  }

  /// The next newer page of a window away from the newest messages (issue #2618).
  private func loadNewer() async {
    guard threadId == nil, hasNewer, !isLoadingNewer else { return }
    isLoadingNewer = true
    defer { isLoadingNewer = false }
    // A failed read keeps what is shown; the rows near the end ask again when they scroll.
    guard let page = await pagedFeed().newer() else { return }
    await show(page)
  }

  /// The jump to the newest messages from a window away from them: the newest page, at its end.
  private func jumpToNewest() async {
    guard let page = await pagedFeed().toNewest() else { return }
    await show(page)
    newBelowCount = 0
    listController.scrollToBottom(animated: false)
  }

  /// A page read beyond the rows shown (paged back or forward, or reaching a linked message), with
  /// its extras.
  private func show(_ page: MessagePage) async {
    let readExtras = await model.extras(conversationId: conversation.id, messageIds: page.messages.map(\.id))
    await warmThumbnails(readExtras)
    onScreen.isWindowChange = hasNewer || page.hasNewer
    hasNewer = page.hasNewer
    arrivals = pagedFeed().arrivals
    messages = page.messages
    gaps = page.gaps
    rebuildFeed()
    extras = readExtras
    hasOlder = page.hasOlder
  }

  private func reloadExtras() async {
    let read = await model.extras(conversationId: conversation.id, messageIds: messages.map(\.id))
    await warmThumbnails(read)
    extras = read
    dropGoneFromSelection()
  }

  /// People in the call running here; 0 without one (issue #1352).
  private var runningCallCount: Int { model.runningCallCounts[conversation.id] ?? 0 }

  private var passKey: PassKey {
    PassKey(conversationId: conversation.id, readAgain: readAgain, isCatchingUp: conversation.isCatchingUp)
  }

  private var readMarkKey: ReadMarkKey {
    ReadMarkKey(isLoaded: hasLoadedMessages, hasUnread: conversation.unreadCount > 0, maybeNewestId: messages.last?.id)
  }

  /// A file of a shown message moves (`followTransfers`).
  private var isTransferring: Bool {
    extras.values.contains { $0.files?.contains { $0.transfer.isInProgress } == true }
  }

  /// While a file moves, its progress is re-read every second (the core reports changes in the
  /// store, not every chunk).
  private func followTransfers() async {
    while isTransferring {
      try? await Task.sleep(for: .seconds(1))
      if Task.isCancelled { return }
      await reloadExtras()
    }
  }
}

struct ThreadTarget: Hashable {
  let threadId: String
}

/// What starts a conversation pane's passes again (`ChatPane`, #2533).
private struct PassKey: Hashable {
  let conversationId: String
  let readAgain: Int
  let isCatchingUp: Bool
}

/// When a conversation pane marks what it shows read.
private struct ReadMarkKey: Hashable {
  let isLoaded: Bool
  let hasUnread: Bool
  let maybeNewestId: String?
}

/// To the oldest message with others' reactions the user hasn't seen: a heart with their count,
/// above the way down.
struct ReactionJumpButton: View {
  let count: Int
  let action: () -> Void

  var body: some View {
    Button(action: action) {
      Image(systemName: "heart")
        .font(.app(.body).weight(.semibold))
        // 44 pt: the smallest touch target the Human Interface Guidelines allow.
        .frame(width: 44, height: 44)
        .background(.regularMaterial)
        .clipShape(Circle())
        .overlay(alignment: .topTrailing) {
          CountBadge(count: UInt32(min(count, 999)), tone: .unread).offset(x: 6, y: -6)
        }
    }
    .buttonStyle(.plain)
    .accessibilityLabel(Text("jump_to_reaction \(count)"))
  }
}

/// Back to the newest message, with how many arrived below.
struct JumpDownButton: View {
  let count: Int
  let action: () -> Void

  var body: some View {
    Button(action: action) {
      Image(systemName: "chevron.down")
        .font(.app(.body).weight(.semibold))
        // 44 pt: the smallest touch target the Human Interface Guidelines allow.
        .frame(width: 44, height: 44)
        .background(.regularMaterial)
        .clipShape(Circle())
        .overlay(alignment: .topTrailing) {
          if count > 0 { CountBadge(count: UInt32(min(count, 999)), tone: .unread).offset(x: 6, y: -6) }
        }
    }
    .buttonStyle(.plain)
    .accessibilityLabel(count > 0 ? Text("jump_down_new \(count)") : Text("jump_down"))
  }
}

/// A message as the item of a sheet.
struct MessageTarget: Identifiable {
  let message: Message

  var id: String { message.id }
}

/// Pick where to forward a message; it is sent as a copy, re-encrypted for the target.
struct ForwardSheet: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let fromConversationId: String
  let messageId: String
  /// Only this file of the message (#241).
  var maybeAttachmentId: String?
  /// The messages of a selection (#2070), oldest first: each goes through the single-message forward.
  var batchIds: [String] = []
  var onForwarded: () -> Void = {}

  @State private var targets: [ConversationItem] = []
  @State private var isFileGone = false

  var body: some View {
    NavigationStack {
      List(targets, id: \.id) { target in
        Button(target.listName) {
          Task { await forward(to: target.id) }
        }
      }
      .navigationTitle(forwardTitle)
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { ToolbarItem(placement: .cancellationAction) { Button("cancel") { dismiss() } } }
      .alert("file_gone", isPresented: $isFileGone) { Button("done", role: .cancel) { dismiss() } }
    }
    .task { targets = await model.conversations().filter(\.canPost) }
  }

  private var forwardTitle: LocalizedStringKey {
    if batchIds.count > 1 { return "forward_many \(batchIds.count)" }
    return maybeAttachmentId == nil ? "forward" : "image_forward_one"
  }

  /// The core sends nothing for a file that went meanwhile (never the album instead): says so here.
  private func forward(to target: String) async {
    if batchIds.count > 1 {
      for id in batchIds {
        await model.perform(.forward(fromConversationId: fromConversationId, messageId: id, toConversationId: target))
      }
      onForwarded()
      dismiss()
      return
    }
    guard let attachmentId = maybeAttachmentId else {
      await model.perform(
        .forward(fromConversationId: fromConversationId, messageId: messageId, toConversationId: target))
      onForwarded()
      dismiss()
      return
    }
    let extras = await model.extras(conversationId: fromConversationId, messageIds: [messageId])
    guard extras[messageId]?.files?.contains(where: { $0.fileId == attachmentId }) == true else {
      isFileGone = true
      return
    }
    await model.perform(
      .forwardAttachment(
        fromConversationId: fromConversationId, messageId: messageId, fileId: attachmentId, toConversationId: target))
    dismiss()
  }
}

/// Earlier versions of an edited message, oldest first, then the current text.
struct EditHistorySheet: View {
  @Environment(\.dismiss) private var dismiss
  let edits: [MessageEdit]
  let current: String

  var body: some View {
    NavigationStack {
      List {
        ForEach(Array(edits.enumerated()), id: \.offset) { _, edit in
          VStack(alignment: .leading, spacing: 4) {
            Text(edit.body)
            Text(Date(timeIntervalSince1970: TimeInterval(edit.replacedAt) / 1000), style: .date)
              .font(.app(.caption)).foregroundStyle(Theme.textMuted)
          }
        }
        Text(current).fontWeight(.semibold)
      }
      .navigationTitle("edit_history")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { ToolbarItem(placement: .confirmationAction) { Button("done") { dismiss() } } }
    }
  }
}

/// Emoji for the `:name` being typed, from the core's catalog; a tap puts the emoji in.
struct EmojiSuggestionBar: View {
  @Environment(AppModel.self) private var model
  let text: String
  var caret: Int?
  let onPick: (String) -> Void
  /// The workspace's emoji whose names match what is typed (issue #207), first in the bar.
  @State private var workspace: [CustomEmojiItem] = []

  private var maybeQuery: String? { activeEmojiQuery(text, caret: caret) }

  var body: some View {
    content
      // Reads again when what every screen reads changed: an emoji or picture can arrive after the
      // first read.
      .task(id: "\(maybeQuery ?? "")/\(model.storeChanges.sharedCount)") {
        guard let query = maybeQuery, let core = try? await model.core() else {
          workspace = []
          return
        }
        workspace = (try? await core.customEmoji(query: query, limit: 8)) ?? []
        await CustomEmojiPictures.want(core: core)
      }
  }

  @ViewBuilder
  private var content: some View {
    if let query = maybeQuery {
      let suggestions = emojiSuggestions(query: query, limit: 8)
      if !suggestions.isEmpty || !workspace.isEmpty {
        ScrollView(.horizontal, showsIndicators: false) {
          HStack(spacing: 6) {
            ForEach(workspace, id: \.sha256) { item in
              Button { onPick(":\(item.shortcode):") } label: {
                HStack(spacing: 4) {
                  CustomEmojiGlyph(reference: CustomEmojiRef(shortcode: item.shortcode, sha256: item.sha256), height: 18)
                  Text(verbatim: ":\(item.shortcode):").font(.app(.caption))
                }
                .padding(.horizontal, 10).padding(.vertical, 6)
                .background(Theme.surface)
                .clipShape(Capsule())
              }
              .buttonStyle(.plain)
            }
            ForEach(suggestions, id: \.emoji) { suggestion in
              Button { onPick(suggestion.emoji) } label: {
                Text("\(suggestion.emoji) :\(suggestion.shortcode):")
                  .font(.app(.caption))
                  .padding(.horizontal, 10).padding(.vertical, 6)
                  .background(Theme.surface)
                  .clipShape(Capsule())
              }
              .buttonStyle(.plain)
            }
          }
        }
      }
    }
  }
}

/// A send that waits for the user's yes (issue #1619).
struct PendingMention: Equatable {
  let confirmation: MentionConfirmation
  let dueAtMs: Int64?

  var titleKey: LocalizedStringKey {
    switch confirmation {
    case .channel: "channel_mention_confirm_title"
    case .groups: "group_mention_confirm_title"
    }
  }

  var message: Text {
    switch confirmation {
    case .channel(let count): Text("channel_mention_confirm \(count)")
    case .groups(let notified):
      notified > Int(maxMentionsPerMessage())
        ? Text("group_mention_confirm_capped \(Int(maxMentionsPerMessage())) \(notified)")
        : Text("group_mention_confirm \(notified)")
    }
  }
}

/// Asks before a send that notifies many people (issue #1619); a modifier of its own keeps the
/// conversation view's body light enough for the type checker.
struct MentionConfirmationAlert: ViewModifier {
  @Binding var pending: PendingMention?
  let onSend: (PendingMention) async -> Void

  private var isShown: Binding<Bool> {
    Binding<Bool>(get: { pending != nil }, set: { if !$0 { pending = nil } })
  }

  func body(content: Content) -> some View {
    let title: LocalizedStringKey = pending?.titleKey ?? "channel_mention_confirm_title"
    content.alert(title, isPresented: isShown, presenting: pending) { (item: PendingMention) in
      Button("send") { Task { await onSend(item) } }
      Button("cancel", role: .cancel) {}
    } message: { (item: PendingMention) in
      item.message
    }
  }
}

/// People and groups to mention after `@` (issues #206, #1619), the groups with how many they notify here.
struct MentionSuggestionBar: View {
  let text: String
  var caret: Int?
  let people: [PeopleSnapshot.Person]
  let groups: [MentionableGroupItem]
  var priority: [String] = []
  let onPick: (String) -> Void

  var body: some View {
    if let query = activeMentionQuery(text, caret: caret) {
      let adminsName = String(localized: "group_mention_admins")
      let shownPeople = personSuggestions(query: query, people: people, priority: priority)
      let shownGroups = groupSuggestions(query: query, groups: groups, adminsName: adminsName)
      if !shownPeople.isEmpty || !shownGroups.isEmpty {
        ScrollView(.horizontal, showsIndicators: false) {
          HStack(spacing: 6) {
            ForEach(shownPeople, id: \.id) { person in
              Button { onPick(person.username) } label: {
                Text(verbatim: "@\(person.username) · \(person.displayName)").chip()
              }
              .buttonStyle(.plain)
            }
            ForEach(shownGroups, id: \.handle) { group in
              Button { onPick(group.handle) } label: {
                HStack(spacing: 4) {
                  Text(verbatim: "@\(group.handle) · \(shownGroupName(group, adminsName: adminsName)) ·")
                  Text("group_mention_people \(Int(group.notifiedCount))")
                }
                .chip()
              }
              .buttonStyle(.plain)
            }
          }
        }
      }
    }
  }
}

private extension View {
  func chip() -> some View {
    font(.app(.caption))
      .padding(.horizontal, 10).padding(.vertical, 6)
      .background(Theme.surface)
      .clipShape(Capsule())
  }
}

/// Drag a message to the right to reply to it, as in most messengers. Vertical drags keep
/// scrolling: only a mostly horizontal drag moves the message.
struct SwipeToReply<Content: View>: View {
  let isEnabled: Bool
  let onReply: () -> Void
  @ViewBuilder let content: () -> Content

  @State private var offset: CGFloat = 0
  @State private var isPastThreshold = false
  private static var threshold: CGFloat { 64 }

  var body: some View {
    content()
      .offset(x: offset)
      .background(alignment: .leading) {
        Image(systemName: "arrowshape.turn.up.left.fill")
          .foregroundStyle(Theme.accent)
          .opacity(Double(min(offset / Self.threshold, 1)))
          .padding(.leading, 4)
          .accessibilityHidden(true)
      }
      .simultaneousGesture(drag, including: isEnabled ? .all : .subviews)
  }

  private var drag: some Gesture {
    DragGesture(minimumDistance: 20)
      .onChanged { value in
        guard value.translation.width > 0, abs(value.translation.width) > abs(value.translation.height) * 2 else { return }
        offset = min(value.translation.width, Self.threshold * 1.5)
        let isPast = offset >= Self.threshold
        if isPast && !isPastThreshold { UIImpactFeedbackGenerator(style: .light).impactOccurred() }
        isPastThreshold = isPast
      }
      .onEnded { _ in
        if isPastThreshold { onReply() }
        isPastThreshold = false
        withAnimation(.spring(duration: 0.25)) { offset = 0 }
      }
  }
}

/// What the call buttons say before joining: the running call has the notetaker in it, and/or the
/// conversation's call moved into a room that runs now (issue #1321).
struct PreJoinNotice {
  let withVideo: Bool
  let isNotetakerIn: Bool
  let maybeMoved: MovedCallHint?

  /// The sentences that apply, one paragraph each.
  var message: String {
    var lines: [String] = []
    if let moved = maybeMoved {
      lines.append(String(localized: "call_prejoin_moved \(moved.roomName)"))
    }
    if isNotetakerIn {
      lines.append(String(localized: "call_prejoin_notetaker"))
    }
    return lines.joined(separator: "\n\n")
  }
}

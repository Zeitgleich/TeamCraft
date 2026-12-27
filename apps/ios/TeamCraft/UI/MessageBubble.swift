import SwiftUI

/// How a conversation shows its messages: the desktop's message density (#576, #598) on mobile,
/// stored under the same names, a setting of this device. Mobile starts with bubbles.
enum MessageLayout: String, CaseIterable {
  /// Chat-app style: own messages on the trailing side in accent bubbles, others leading.
  case bubbles
  /// Every message on the leading side with its sender's picture, name and time on one line (#1488).
  case comfortable
  /// The same list, denser: smaller pictures, less room between senders.
  case compact

  static let key = "message_density"
}

/// What every bubble of a conversation shares: how wide a bubble may get, whether bubbles name
/// their sender (not in a one-to-one chat) and who can be mentioned.
struct BubbleLook: Equatable {
  /// A bubble takes at most this share of the list's width, and never more than `maxBubbleWidth`.
  static let widthShare: CGFloat = 0.8
  static let maxBubbleWidth: CGFloat = 520

  /// The list's messages may be wider than a bubble: they have no bubble around them.
  static let maxListWidth: CGFloat = 640

  let bubbleWidth: CGFloat
  let showsSenders: Bool
  var names = MentionNames()
  /// The desktop's comfortable or compact list instead of bubbles (#598, #1488).
  var layout = MessageLayout.bubbles

  var isList: Bool { layout != .bubbles }
  var avatarSize: CGFloat { layout == .compact ? 28 : listAvatarSize }
  var avatarGap: CGFloat { layout == .compact ? 8 : listAvatarGap }
  var groupGap: CGFloat { layout == .compact ? 0 : 6 }

  init(listWidth: CGFloat, showsSenders: Bool, names: MentionNames, layout: MessageLayout = .bubbles) {
    self.layout = layout
    self.showsSenders = showsSenders
    self.names = names
    let avatarRoom: CGFloat = layout == .compact ? 28 + 8 : listAvatarSize + listAvatarGap
    bubbleWidth =
      layout != .bubbles
      ? max(120, min(listWidth - avatarRoom, Self.maxListWidth))
      : max(120, min(listWidth * Self.widthShare, Self.maxBubbleWidth))
  }

  /// The room beside a bubble that stays free, so a long message doesn't span the whole row.
  func gutter(listWidth: CGFloat) -> CGFloat {
    max(0, listWidth - bubbleWidth)
  }
}

/// Room for the sender's avatar beside the bubbles of others in channels and groups.
private let senderAvatarSize: CGFloat = 30
private let senderAvatarGap: CGFloat = 6
/// Media sit close to the bubble's edge, text has room.
private let bubbleMediaInset: CGFloat = 3
private let bubbleTextInset: CGFloat = 9
/// The list layout (#1488): large avatars and room between senders, as on the desktop.
private let listAvatarSize: CGFloat = 40
private let listAvatarGap: CGFloat = 12

/// One message as a chat bubble (#713, the same design as the Android app): own messages on the
/// trailing side in the accent, others on the leading side in a neutral bubble with the sender's
/// name and avatar once per group (channels and groups). Reactions, "not sent" and the thread link
/// go below the bubble. System messages (joins, renames, who added whom) are a quiet line instead,
/// worded as on desktop and web (#769).
struct MessageRow: View {
  let entry: FeedEntry
  let maybeExtras: MessageExtras?
  let isMine: Bool
  let look: BubbleLook
  let listWidth: CGFloat
  let showsThreadLink: Bool
  let onOpenThread: () -> Void
  var displayNames: [String: String] = [:]
  /// Without the right to react, the reactions stay readable but don't toggle (issue #758).
  var canReact = true
  /// Opens another conversation: the room a call moved into (issue #1290).
  var onOpenConversation: (String) -> Void = { _ in }
  /// The reactions the add-reaction pill offers, and how to react; nil where the user can't.
  var quickReactions: [String] = []
  var maybeOnReact: ((String) -> Void)?
  /// Joins the conversation's call from its tile; the conversation is a channel (a huddle).
  var onJoinCall: () -> Void = {}
  var isChannel = false

  var body: some View {
    if let call = message.maybeCall {
      CallTileRow(
        call: call, starterName: message.authorName, sentDate: message.sentDate, isChannel: isChannel,
        onJoin: onJoinCall)
    } else if let line = SystemLine(message: message, maybeExtras: maybeExtras, names: displayNames) {
      VStack(spacing: 2) {
        Text(line.text)
          .font(.app(.footnote).italic())
          .foregroundStyle(Theme.textMuted)
          .multilineTextAlignment(.center)
        // The room a call moved into, where its summary lands.
        if case .callMoved(_, let room?, _) = line {
          Button("event_call_moved_open") { onOpenConversation(room) }
            .font(.app(.footnote))
        }
      }
      .frame(maxWidth: .infinity)
      .padding(.vertical, 4)
    } else if look.isList {
      listRow
    } else {
      bubbleRow
    }
  }

  /// The list layout (#1488): avatar, then the name in bold and the time on one line at the start
  /// of a group, the message below without a bubble, everything on the leading side.
  private var listRow: some View {
    HStack(alignment: .top, spacing: look.avatarGap) {
      Group {
        if entry.isContinuation {
          Color.clear
        } else {
          SenderAvatar(
            name: message.authorName, userId: message.authorId, conversationId: message.conversationId,
            maybeSourcePictureSha256: message.maybeSourcePictureSha256, size: look.avatarSize)
        }
      }
      .frame(width: look.avatarSize, height: entry.isContinuation ? 1 : look.avatarSize)
      VStack(alignment: .leading, spacing: 2) {
        if !entry.isContinuation {
          HStack(alignment: .firstTextBaseline, spacing: 8) {
            // A source's name always says it's a bot.
            Text(verbatim: message.shownAuthorName)
              .font(.app(.subheadline).weight(.bold))
              .foregroundStyle(PersonColor.name(message.authorId))
              .lineLimit(1)
            Text(message.sentDate, style: .time)
              .font(.app(.caption))
              .foregroundStyle(Theme.textMuted)
          }
          .accessibilityElement(children: .combine)
        }
        MessageBubble(
          entry: entry, maybeExtras: maybeExtras, isMine: isMine, look: look, showsName: false,
          displayNames: displayNames, canVote: canReact)
        BelowBubble(
          message: message, maybeExtras: maybeExtras, showsThreadLink: showsThreadLink, onOpenThread: onOpenThread,
          canReact: canReact, quickReactions: quickReactions, maybeOnReact: maybeOnReact)
      }
      Spacer(minLength: 0)
    }
    .padding(.top, entry.isContinuation ? 0 : look.groupGap)
    .frame(maxWidth: .infinity, alignment: .leading)
  }

  private var message: Message { entry.message }
  private var showsSender: Bool { look.showsSenders && !isMine }

  private var bubbleRow: some View {
    VStack(alignment: isMine ? .trailing : .leading, spacing: 2) {
      HStack(alignment: .bottom, spacing: senderAvatarGap) {
        if isMine { Spacer(minLength: look.gutter(listWidth: listWidth)) }
        if showsSender {
          // The avatar sits by the group's last bubble; the others keep its room so bubbles line up.
          Group {
            if entry.isGroupEnd {
              SenderAvatar(
                name: message.authorName, userId: message.authorId, conversationId: message.conversationId,
                maybeSourcePictureSha256: message.maybeSourcePictureSha256)
            } else {
              Color.clear
            }
          }
          .frame(width: senderAvatarSize, height: senderAvatarSize)
        }
        MessageBubble(
          entry: entry, maybeExtras: maybeExtras, isMine: isMine, look: look,
          showsName: showsSender && !entry.isContinuation, displayNames: displayNames, canVote: canReact)
        if !isMine { Spacer(minLength: look.gutter(listWidth: listWidth)) }
      }
      BelowBubble(
        message: message, maybeExtras: maybeExtras, showsThreadLink: showsThreadLink, onOpenThread: onOpenThread,
        canReact: canReact, quickReactions: quickReactions, maybeOnReact: maybeOnReact
      )
        .padding(.leading, showsSender ? senderAvatarSize + senderAvatarGap : 0)
    }
    .frame(maxWidth: .infinity, alignment: isMine ? .trailing : .leading)
  }
}

/// The bubble itself: name, forward and reply headers, media first, the text as caption, files and
/// the link preview, and the time with the sent state at the bottom trailing corner.
struct MessageBubble: View {
  let entry: FeedEntry
  let maybeExtras: MessageExtras?
  let isMine: Bool
  let look: BubbleLook
  let showsName: Bool
  let displayNames: [String: String]
  /// Votes in a poll are taken here (#205): the same right as reacting.
  var canVote = true

  var body: some View {
    BubbleStack {
      if showsName {
        // A source's name always says it's a bot.
        Text(verbatim: message.shownAuthorName)
          .font(.app(.subheadline).weight(.semibold))
          .foregroundStyle(PersonColor.name(message.authorId))
          .lineLimit(1)
          .padding(.horizontal, textInset)
          .padding(.top, 4)
      }
      if let forwarded = maybeExtras?.maybeForwarded {
        Text("forwarded_from \(forwarded.authorName)")
          .font(.app(.caption).italic())
          .foregroundStyle(.secondary)
          .padding(.horizontal, textInset)
          .padding(.top, 4)
      }
      if let reply = maybeExtras?.maybeReply {
        BubbleReplyQuote(
          author: displayNames[reply.author] ?? "", excerpt: reply.excerpt, accent: quoteAccent,
          maybeMessageId: reply.maybeMessage, maybeImage: reply.attachment)
          .padding(.top, showsName ? 4 : 0)
          .bubbleStretch()
      }
      if !images.isEmpty && !isDeleted {
        // While the files go up, one control for all of them (Signal-style), in the pictures' corner.
        media
          .overlay(alignment: .topLeading) {
            if let pill = maybeUpload { UploadControl(files: files, pill: pill) }
          }
          .padding(.top, hasHeader ? 4 : 0)
      }
      if let placeholder = message.maybePlaceholder {
        PlaceholderLine(placeholder: placeholder)
          .padding(.horizontal, textInset)
          .padding(.top, 3)
      } else if isDeleted {
        Text("message_deleted")
          .font(.app(.body).italic())
          .foregroundStyle(.secondary)
          .padding(.horizontal, textInset)
          .padding(.top, 3)
      } else if let poll = message.maybePoll {
        PollCardView(message: message, poll: poll, canVote: canVote, displayNames: displayNames)
          .padding(.horizontal, textInset)
          .padding(.top, 3)
      } else if let sticker = message.maybeSticker {
        // A sticker (issue #2132) stands on the feed without a bubble; its text is only the fallback.
        StickerMessageView(sticker: sticker, fallbackText: message.body)
          .padding(.top, hasHeader ? 4 : 0)
      } else if hasText {
        MessageBodyView(
          text: message.body, colors: markupColors, names: look.names.forMessage(message),
          customEmoji: message.customEmoji)
          .padding(.horizontal, textInset)
          .padding(.top, 3)
      }
      if !isDeleted {
        ForEach(otherFiles) { file in
          // A video's poster spans the bubble like a picture.
          AttachmentView(
            file: file, maybeMediaWidth: file.isVideo ? mediaWidth : nil, isInBubble: true,
            isVoiceUnplayed: maybeExtras?.isVoiceUnplayed == true
          )
            .overlay(alignment: .topLeading) {
              if let pill = maybeUpload, file.id == maybeUploadVideo?.id { UploadControl(files: files, pill: pill) }
            }
            .padding(.top, 4)
        }
        // Documents only: the upload's control is a row under them.
        if let pill = maybeUpload, images.isEmpty, maybeUploadVideo == nil {
          UploadControl(files: files, pill: pill, isOnMedia: false).padding(.horizontal, textInset).padding(.top, 4)
        }
        if let preview = maybeExtras?.maybeLinkPreview {
          LinkPreviewCard(preview: preview, isInBubble: true).padding(.top, 4).bubbleStretch()
        }
      }
      // The list has the time next to the name; only markers and the own message's state stay.
      if !look.isList || BubbleFooter.hasMarks(message: message, maybeExtras: maybeExtras, isMine: isMine) {
        BubbleFooter(message: message, maybeExtras: maybeExtras, isMine: isMine, showsTime: !look.isList)
          .padding(.horizontal, textInset == 0 ? 0 : textInset - 2)
          .padding(.top, 2)
      }
    }
    .padding(mediaInset)
    // Pictures set the bubble's width and the caption wraps to it.
    .frame(width: images.isEmpty || isDeleted ? nil : shownMediaWidth + mediaInset * 2)
    .foregroundStyle(isOwnStyle ? Theme.onOwnBubble : Theme.text)
    .tint(isOwnStyle ? Theme.onOwnBubble : Theme.accent)
    .background(look.isList || isSticker ? Color.clear : (isMine ? Theme.ownBubble : Theme.otherBubble), in: shape)
    .contentShape(shape)
  }

  /// The list has no bubble: the text sits on the feed in the others' colours, mine included. A
  /// sticker has none either.
  private var isOwnStyle: Bool { isMine && !look.isList && !isSticker }
  /// A readable sticker message (issue #2132): its picture shows without the bubble's background.
  private var isSticker: Bool { message.maybeSticker != nil && message.maybePlaceholder == nil && !isDeleted }
  private var mediaInset: CGFloat { look.isList ? 0 : bubbleMediaInset }
  private var textInset: CGFloat { look.isList ? 0 : bubbleTextInset }

  private var message: Message { entry.message }
  private var files: [FileInfo] { maybeExtras?.files ?? [] }
  private var images: [FileInfo] { files.filter { $0.isImage && ($0.thumbnail != nil || $0.drawsFromOriginal) } }
  private var otherFiles: [FileInfo] { files.filter { file in !images.contains(file) } }
  private var isDeleted: Bool { maybeExtras?.isDeleted == true }
  private var maybeUpload: UploadPill? { isDeleted ? nil : UploadPill.of(files) }
  /// Without pictures, the upload's pill sits on the first video's poster.
  private var maybeUploadVideo: FileInfo? {
    images.isEmpty ? otherFiles.first { $0.isVideo && $0.thumbnail != nil } : nil
  }
  private var hasHeader: Bool { showsName || maybeExtras?.maybeForwarded != nil || maybeExtras?.maybeReply != nil }

  private var hasText: Bool {
    !message.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !isOnlyFileLabel(message.body, files: files)
  }

  /// The pictures' width: the bubble's room inside its edge (and beside the avatar).
  private var mediaWidth: CGFloat {
    let avatarRoom = look.showsSenders && !isMine && !look.isList ? senderAvatarSize + senderAvatarGap : 0
    return look.bubbleWidth - avatarRoom - mediaInset * 2
  }

  /// How wide the pictures show: a grid takes the room, one picture its own shape's width.
  private var shownMediaWidth: CGFloat {
    guard images.count == 1, let file = images.first else { return mediaWidth }
    if let image = ThumbnailCache.image(for: file) { return bubblePictureSize(image, room: mediaWidth).width }
    // Not decoded yet (#2674): the thumbnail's size gives the same shape.
    guard let size = file.thumbnail?.size else { return mediaWidth }
    return bubblePictureSize(shape: size.cgSize, room: mediaWidth).width
  }

  @ViewBuilder
  private var media: some View {
    if images.count >= 2 {
      ImageGrid(images: images, width: mediaWidth)
    } else if let image = images.first {
      AttachmentView(file: image, maybeMediaWidth: mediaWidth)
    }
  }

  private var shape: UnevenRoundedRectangle {
    let corners = BubbleCorners(isMine: isMine, isContinuation: entry.isContinuation, isGroupEnd: entry.isGroupEnd)
    return UnevenRoundedRectangle(
      cornerRadii: RectangleCornerRadii(
        topLeading: corners.topLeading, bottomLeading: corners.bottomLeading,
        bottomTrailing: corners.bottomTrailing, topTrailing: corners.topTrailing),
      style: .continuous)
  }

  private var quoteAccent: Color { isOwnStyle ? Theme.onOwnBubble : Theme.accent }

  /// Inside an own (accent) bubble everything is in the bubble's text colour; in others' the
  /// accent and the mention colours of the app.
  private var markupColors: MarkupColors {
    if isOwnStyle {
      let content = Theme.onOwnBubble
      return MarkupColors(
        link: content, mention: content, mentionMe: content, mentionMeBackground: content.opacity(0.22),
        codeBackground: content.opacity(0.18))
    }
    return MarkupColors(
      link: Theme.accent, mention: Theme.accent, mentionMe: Theme.mentionText,
      mentionMeBackground: Theme.mentionBackground, codeBackground: Theme.text.opacity(0.08))
  }
}

/// What a placeholder bubble says (issue #888): waiting with a clock, not available with a lock,
/// failed with a warning. The clock is still: a row may wait for days, and nothing animates while
/// the app idles.
struct PlaceholderLine: View {
  let placeholder: Message.Placeholder

  var body: some View {
    Label {
      Text(text).font(.app(.body).italic())
    } icon: {
      Image(systemName: symbol).font(.app(.footnote))
    }
    .foregroundStyle(.secondary)
  }

  private var text: String { Self.text(placeholder) }

  static func text(_ placeholder: Message.Placeholder) -> String {
    String(localized: resource(placeholder))
  }

  static func resource(_ placeholder: Message.Placeholder) -> String.LocalizationValue {
    switch placeholder {
    case .waiting: "message_placeholder_waiting"
    case .notAvailable: "message_placeholder_not_available"
    case .failed: "message_placeholder_failed"
    case .empty: "message_placeholder_empty"
    }
  }

  private var symbol: String {
    switch placeholder {
    case .waiting: "clock"
    case .notAvailable: "lock"
    case .failed: "exclamationmark.triangle"
    case .empty: "text.bubble"
    }
  }
}

private struct BodyHeightKey: PreferenceKey {
  static let defaultValue: CGFloat = 0
  static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// A message body in the shared Markdown subset, rendered like desktop and web: paragraphs,
/// headings, quotes, lists and code blocks. The core parses (`messageMarkup`), so every platform
/// reads a body the same way.
struct MessageBodyView: View {
  let text: String
  let colors: MarkupColors
  let names: MentionNames
  /// The workspace emoji the text names (issue #207): drawn as their pictures.
  var customEmoji: [CustomEmojiRef] = []
  @Environment(AppModel.self) private var model
  /// The pictures of `customEmoji` this device holds, as they arrive.
  @State private var pictures: [String: UIImage] = [:]
  /// The body size in points, scaled with Dynamic Type; jumbomoji multiply it.
  @ScaledMetric(relativeTo: .body) private var bodySize: CGFloat = 17

  /// How much larger than body text this message is drawn: only 1-3 emoji get more than 1 (#1603).
  /// The core decides, as on web, desktop and Android.
  private var jumbo: CGFloat { CGFloat(jumboEmojiScale(text: text)) }

  /// Lines of text a body shows before it collapses (issue #2049).
  private static let collapsedLines: CGFloat = 14
  /// A body only just over the limit isn't collapsed: hiding a line or two isn't worth a button.
  private static let longSlack: CGFloat = 1.2

  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var isExpanded = false
  @State private var fullHeight: CGFloat = 0

  private var collapsedHeight: CGFloat { bodySize * 1.3 * Self.collapsedLines }
  private var isLong: Bool { fullHeight > collapsedHeight * Self.longSlack }

  var body: some View {
    VStack(alignment: .leading, spacing: 4) {
      content
        // The full height is measured at its natural size, then the frame shows the first lines.
        .fixedSize(horizontal: false, vertical: true)
        .background(
          GeometryReader { Color.clear.preference(key: BodyHeightKey.self, value: $0.size.height) }
        )
        .frame(maxHeight: isLong && !isExpanded ? collapsedHeight : nil, alignment: .top)
        .clipped()
        .onPreferenceChange(BodyHeightKey.self) { fullHeight = $0 }
        .task(id: pictureKey) { await loadPictures() }
      if isLong {
        Button {
          withAnimation(Motion.base(reduceMotion)) { isExpanded.toggle() }
        } label: {
          Text(isExpanded ? "message_show_less" : "message_show_more")
            .font(.app(.subheadline).weight(.semibold))
            .foregroundStyle(colors.link)
            .frame(minHeight: 32)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityHint(Text(isExpanded ? "message_show_less_hint" : "message_show_more_hint"))
      }
    }
  }

  /// Changes when a picture is missing and what every screen reads changed (the pictures are
  /// shared, #2533), so the load looks again once the core has downloaded it; fixed once they are
  /// all here.
  private var pictureKey: String {
    let hashes = customEmoji.map(\.sha256)
    let isMissing = hashes.contains { pictures[$0] == nil }
    return hashes.joined(separator: ",") + "/" + (isMissing ? String(model.storeChanges.sharedCount) : "held")
  }

  private func loadPictures() async {
    guard !customEmoji.isEmpty, let core = try? await model.core() else { return }
    var found = pictures
    for reference in customEmoji where found[reference.sha256] == nil {
      if let image = await CustomEmojiPictures.picture(reference.sha256, core: core) {
        found[reference.sha256] = image
      }
    }
    if found.count != pictures.count { pictures = found }
    if found.count < Set(customEmoji.map(\.sha256)).count { await CustomEmojiPictures.want(core: core) }
  }

  /// A run of lines as text, its workspace emoji drawn as pictures at `size` points.
  private func richText(_ lines: [MarkupLine], size: CGFloat) -> Text {
    emojiText(styled(lines), refs: customEmoji, pictures: pictures, size: size)
  }

  private var content: some View {
    VStack(alignment: .leading, spacing: 6) {
      ForEach(Array(MarkupCache.blocks(text).enumerated()), id: \.offset) { _, block in
        blockView(block)
      }
    }
    .textSelection(.enabled)
  }

  @ViewBuilder
  private func blockView(_ block: MarkupBlock) -> some View {
    switch block {
    case .paragraph(let lines):
      richText(lines, size: bodySize * jumbo).font(jumbo > 1 ? .system(size: bodySize * jumbo) : .app(.body))
        .accessibilityLabel(Text(verbatim: plainText(lines)))
    case .heading(let level, let line):
      richText([line], size: bodySize).font(headingFont(level))
        .accessibilityAddTraits(.isHeader)
    case .quote(let lines):
      richText(lines, size: bodySize)
        .font(.app(.body))
        .opacity(0.85)
        .padding(.leading, 11)
        .overlay(alignment: .leading) {
          RoundedRectangle(cornerRadius: 1.5).fill(HierarchicalShapeStyle.primary.opacity(0.45)).frame(width: 3)
        }
    case .items(let kind, let items):
      VStack(alignment: .leading, spacing: 2) {
        ForEach(Array(items.enumerated()), id: \.offset) { index, item in
          HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(marker(kind, index)).monospacedDigit()
            richText([item], size: bodySize)
          }
          .font(.app(.body))
        }
      }
    case .code(_, let code):
      // Monospace on its own surface, scrolled sideways rather than wrapped.
      ScrollView(.horizontal, showsIndicators: false) {
        Text(code).font(.app(.callout).monospaced()).fixedSize().padding(.horizontal, 10).padding(.vertical, 8)
      }
      .background(colors.codeBackground, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    case .table(let alignments, let header, let rows):
      tableView(alignments: alignments, header: header, rows: rows)
    }
  }

  /// A table on hairlines, the header in a semibold weight on a light fill; wider than the bubble it
  /// scrolls sideways. Cells wrap at a readable width instead of stretching a long text.
  private func tableView(alignments: [MarkupAlignment], header: [MarkupLine], rows: [MarkupRow]) -> some View {
    let alignment = { (column: Int) -> Alignment in
      switch column < alignments.count ? alignments[column] : .natural {
      case .natural, .left: return .leading
      case .center: return .center
      case .right: return .trailing
      }
    }
    let cell = { (line: MarkupLine, column: Int, isHeader: Bool) -> AnyView in
      AnyView(
        Text(styled([line]))
          .font(isHeader ? .app(.callout).weight(.semibold) : .app(.callout))
          .monospacedDigit()
          .fixedSize(horizontal: false, vertical: true)
          .frame(maxWidth: 240, alignment: alignment(column))
          .padding(.horizontal, 10)
          .padding(.vertical, 5)
          .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: alignment(column))
          .background(isHeader ? HierarchicalShapeStyle.primary.opacity(0.06) : HierarchicalShapeStyle.primary.opacity(0))
      )
    }
    return ScrollView(.horizontal, showsIndicators: false) {
      Grid(alignment: .topLeading, horizontalSpacing: 0, verticalSpacing: 0) {
        GridRow {
          ForEach(Array(header.enumerated()), id: \.offset) { column, line in cell(line, column, true) }
        }
        ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
          Divider()
          GridRow {
            ForEach(Array(row.cells.enumerated()), id: \.offset) { column, line in cell(line, column, false) }
          }
        }
      }
      .fixedSize()
    }
    .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).stroke(HierarchicalShapeStyle.primary.opacity(0.2), lineWidth: 1))
    .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
    .accessibilityElement(children: .contain)
    .accessibilityLabel(Text("message_table_label"))
  }

  private func styled(_ lines: [MarkupLine]) -> AttributedString {
    markupText(lines, colors: colors, names: names, permalinkLabel: String(localized: "message_link_label"))
  }

  /// What a screen reader says for lines that show pictures: the text, with the emoji's names.
  private func plainText(_ lines: [MarkupLine]) -> String {
    String(styled(lines).characters)
  }

  private func headingFont(_ level: UInt8) -> Font {
    switch level {
    case 1: return .title3.weight(.semibold)
    case 2: return .headline
    default: return .subheadline.weight(.semibold)
    }
  }

  private func marker(_ kind: MarkupListKind, _ index: Int) -> String {
    switch kind {
    case .bulleted: return "•"
    case .numbered(let start): return "\(Int(start) + index)."
    }
  }
}

/// Parsed bodies by text: a list re-renders often, the markup only changes with the text.
enum MarkupCache {
  private final class Blocks {
    let blocks: [MarkupBlock]

    init(_ blocks: [MarkupBlock]) {
      self.blocks = blocks
    }
  }

  private static let cache: NSCache<NSString, Blocks> = {
    let cache = NSCache<NSString, Blocks>()
    cache.countLimit = 500
    return cache
  }()

  static func blocks(_ body: String) -> [MarkupBlock] {
    let key = body as NSString
    if let cached = cache.object(forKey: key) { return cached.blocks }
    let blocks = messageMarkup(body: body)
    cache.setObject(Blocks(blocks), forKey: key)
    return blocks
  }
}

/// Bottom trailing inside the bubble: pinned, "edited", the time and, for own messages, the state
/// (sending, sent, not sent), time first and the state at the far edge.
struct BubbleFooter: View {
  let message: Message
  let maybeExtras: MessageExtras?
  let isMine: Bool
  var showsTime = true

  /// Whether the list's footer has anything to say: pinned, edited, or an own message that is
  /// still sending, failed, was delivered or read. The plain "sent" tick alone isn't worth a line.
  static func hasMarks(message: Message, maybeExtras: MessageExtras?, isMine: Bool) -> Bool {
    let ownState = isMine && SendState.shown(message, maybeExtras).isWorthALine
    return ownState || message.isEdited || maybeExtras?.isPinned == true
  }

  var body: some View {
    HStack(spacing: 3) {
      if maybeExtras?.isPinned == true {
        Image(systemName: "pin.fill").accessibilityLabel(Text("pinned"))
      }
      if message.isEdited { Text("edited") }
      if showsTime { Text(message.sentDate, style: .time) }
      if isMine { stateIcon }
    }
    .font(.app(.caption2))
    .foregroundStyle(.secondary)
    .lineLimit(1)
    .accessibilityElement(children: .combine)
  }

  /// The state the core decided (#2536), mapped to its icon only.
  @ViewBuilder
  private var stateIcon: some View {
    switch SendState.shown(message, maybeExtras) {
    case .failed:
      Image(systemName: "exclamationmark.circle").accessibilityLabel(Text("not_sent"))
    case .queued:
      // Not confirmed by the server yet; the core keeps retrying in the background.
      Image(systemName: "clock").accessibilityLabel(Text("pending"))
    case .read:
      // The other member of the DM read it: two ticks at the bubble's full text colour, where the
      // single "sent" tick is muted (desktop and web: two accent ticks, #769).
      DoubleCheckmark().foregroundStyle(Theme.onOwnBubble).accessibilityLabel(Text("message_read"))
    case .delivered:
      // A device of every other member has it: two muted ticks (#598).
      DoubleCheckmark().accessibilityLabel(Text("message_delivered"))
    case .sent:
      Image(systemName: "checkmark").accessibilityLabel(Text("message_sent"))
    }
  }
}

/// Two overlapping ticks, the read state of an own message. SF Symbols has no double tick, so two
/// `checkmark`s share some room; the overlap scales with the text like the symbols do.
struct DoubleCheckmark: View {
  @ScaledMetric(relativeTo: .caption2) private var overlap: CGFloat = 5

  var body: some View {
    HStack(spacing: -overlap) {
      Image(systemName: "checkmark")
      Image(systemName: "checkmark")
    }
    .accessibilityElement(children: .ignore)
  }
}

/// Reactions, "not sent" and the thread link, under the bubble.
struct BelowBubble: View {
  @Environment(AppModel.self) private var model
  let message: Message
  let maybeExtras: MessageExtras?
  let showsThreadLink: Bool
  let onOpenThread: () -> Void
  var canReact = true
  /// The add-reaction pill's choices and action (#1488); nil where the user can't react.
  var quickReactions: [String] = []
  var maybeOnReact: ((String) -> Void)?

  var body: some View {
    if SendState.shown(message, maybeExtras) == .failed {
      notSentLine
    } else if message.isPending, let wait = maybeExtras?.sendWait {
      // Waiting longer than a blip: why (#2535).
      sendWaitLine(wait)
    }
    if !message.reactions.isEmpty {
      FlowStack(spacing: 4) {
        ForEach(message.reactions, id: \.emoji) { reaction in
          ReactionPill(reaction: reaction, isEnabled: canReact) {
            Task {
              await model.perform(
                .toggleReaction(conversationId: message.conversationId, messageId: message.id, emoji: reaction.emoji))
            }
          }
        }
        if let onReact = maybeOnReact, !quickReactions.isEmpty {
          Menu {
            ForEach(quickReactions, id: \.self) { emoji in
              Button(emoji) { onReact(emoji) }
            }
            WorkspaceEmojiButtons(onReact: onReact)
          } label: {
            Image(systemName: "face.smiling")
              .font(.app(.caption))
              .foregroundStyle(Theme.textMuted)
              .padding(.horizontal, 10).padding(.vertical, 4)
              .background(Theme.surface, in: Capsule())
              .overlay(Capsule().stroke(Theme.border))
          }
          .accessibilityLabel(Text("react_add"))
        }
      }
    }
    if showsThreadLink && message.replyCount > 0 {
      Button(action: onOpenThread) {
        Text("replies_count \(Int(message.replyCount))").font(.app(.footnote).weight(.semibold))
      }
      .padding(.horizontal, 4)
    }
  }

  /// An own message the server rejected: say so, and offer to send it again or drop it.
  /// Why an own message waits in the outbox (#2535): muted, as it goes out by itself.
  private func sendWaitLine(_ wait: SendWait) -> some View {
    let key: LocalizedStringKey =
      switch wait.reason {
      case "rate_limited": "send_wait_rate_limited"
      case "server_unavailable": "send_wait_server_unavailable"
      case "unreachable": "send_wait_unreachable"
      case "sign_in_required": "send_wait_sign_in"
      default: "send_wait_other"
      }
    return Label(key, systemImage: "clock")
      .font(.app(.caption))
      .foregroundStyle(Theme.textMuted)
  }

  private var notSentLine: some View {
    HStack(spacing: 12) {
      Label("not_sent", systemImage: "exclamationmark.circle").font(.app(.caption)).foregroundStyle(Theme.danger)
      Button("not_sent_retry") {
        Task { await model.perform(.retrySend(conversationId: message.conversationId, messageId: message.id)) }
      }
      .font(.app(.caption).weight(.semibold))
      Button("not_sent_delete", role: .destructive) {
        Task { await model.perform(.discardUnsent(conversationId: message.conversationId, messageId: message.id)) }
      }
      .font(.app(.caption).weight(.semibold))
    }
  }
}

/// One reaction: the emoji and how many, outlined in the accent when the user is among them. A tap
/// toggles it; a long press lists who reacted (issue #2176), and VoiceOver hears the names.
struct ReactionPill: View {
  let reaction: Reaction
  /// Without the right to react the count stays readable and the long press still lists people.
  var isEnabled = true
  let action: () -> Void
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var showsPeople = false
  /// Counts the user's toggles, so each one is felt (the store's answer may take a moment).
  @State private var toggles = 0

  var body: some View {
    Button {
      guard isEnabled else { return }
      toggles += 1
      action()
    } label: {
      pillLabel
        .font(.app(.caption))
        .padding(.horizontal, 8).padding(.vertical, 4)
        .background(reaction.reactedByMe ? Theme.accentSoft : Theme.surface, in: Capsule())
        .overlay(Capsule().stroke(reaction.reactedByMe ? Theme.accent : Theme.border))
        // The count or the own reaction changing pops the pill, as `motion-pop` does on the web.
        .popOnChange(of: PopKey(count: reaction.count, isMine: reaction.reactedByMe), reduceMotion: reduceMotion)
    }
    .buttonStyle(.plain)
    .sensoryFeedback(.impact(weight: .light), trigger: toggles)
    .onLongPressGesture(minimumDuration: 0.4) {
      showsPeople = true
    }
    .sensoryFeedback(.impact(weight: .light), trigger: showsPeople) { _, isShown in isShown }
    .accessibilityLabel(peopleSummary.map { Text(verbatim: $0) } ?? Text(verbatim: "\(reaction.emoji) \(reaction.count)"))
    .accessibilityAddTraits(reaction.reactedByMe ? .isSelected : [])
    .accessibilityAction(named: Text("reaction_show_people")) { showsPeople = true }
    .sheet(isPresented: $showsPeople) { ReactionPeopleSheet(reaction: reaction).presentationDetents([.medium, .large]) }
  }

  /// What makes the pill pop when it changes.
  private struct PopKey: Equatable {
    let count: UInt32
    let isMine: Bool
  }

  /// "Alex, Sam and you" for VoiceOver; nil when no name is known (the count alone then).
  private var peopleSummary: String? {
    var names = (reaction.reactedByMe ? [String(localized: "reaction_you")] : []) + reaction.otherNames
    if names.isEmpty { return nil }
    if reaction.unnamedCount > 0 { names.append(String(localized: "reaction_more \(reaction.unnamedCount)")) }
    let list = names.formatted(.list(type: .and))
    let emoji = reaction.maybeCustom.map { ":\($0.shortcode):" } ?? reaction.emoji
    return String(localized: "reaction_by \(emoji) \(list)")
  }

  /// A workspace emoji's picture (issue #207) or the emoji as text, then how many.
  @ViewBuilder
  private var pillLabel: some View {
    if let custom = reaction.maybeCustom {
      HStack(spacing: 4) {
        CustomEmojiGlyph(reference: custom, height: 16)
        Text(verbatim: "\(reaction.count)")
      }
      .accessibilityElement(children: .ignore)
      .accessibilityLabel(Text(verbatim: ":\(custom.shortcode): \(reaction.count)"))
    } else {
      Text("\(reaction.emoji) \(reaction.count)")
    }
  }
}

/// Everyone behind a reaction, as far as this device knows them: "You" first, the others by name,
/// and a line for those it can't name.
struct ReactionPeopleSheet: View {
  let reaction: Reaction

  var body: some View {
    NavigationStack {
      List {
        if reaction.reactedByMe { Text("reaction_you") }
        ForEach(Array(reaction.otherNames.enumerated()), id: \.offset) { _, name in
          Text(verbatim: name)
        }
        if reaction.unnamedCount > 0 {
          Text("reaction_more_line \(reaction.unnamedCount)").foregroundStyle(Theme.textMuted)
        }
      }
      .navigationTitle(Text(verbatim: reaction.maybeCustom.map { ":\($0.shortcode):" } ?? reaction.emoji))
      .navigationBarTitleDisplayMode(.inline)
    }
  }
}

/// The quoted message at the top of a reply's bubble: an accent bar, the author in the accent and
/// one line of the text, on a tint of the bubble's text colour.
struct BubbleReplyQuote: View {
  let author: String
  let excerpt: String
  let accent: Color
  var maybeMessageId: String?
  /// A reply to one picture of an album (#241): its thumbnail, and a way to it while it is there.
  var maybeImage: ReplyAttachmentPreview?

  @Environment(\.openQuotedPicture) private var maybeOpenQuoted
  @Environment(\.openQuotedMessage) private var maybeJumpToQuoted

  var body: some View {
    if let image = maybeImage, image.canOpen == true, let messageId = maybeMessageId, let open = maybeOpenQuoted {
      Button { open(messageId, image.fileId) } label: { quote }
        .buttonStyle(.plain)
    } else if let messageId = maybeMessageId, let jump = maybeJumpToQuoted {
      Button { jump(messageId) } label: { quote }
        .buttonStyle(.plain)
        .accessibilityHint(Text("quote_show_original"))
    } else {
      quote
    }
  }

  private var quote: some View {
    HStack(spacing: 8) {
      VStack(alignment: .leading, spacing: 1) {
        if !author.isEmpty {
          Text(author).font(.app(.footnote).weight(.semibold)).foregroundStyle(accent).lineLimit(1)
        }
        // An empty excerpt is never an empty line (issue #2523): same wording as desktop.
        Group {
          if excerpt.isEmpty { Text("quote_unavailable") } else { Text(excerpt) }
        }
        .font(.app(.footnote)).foregroundStyle(.secondary).lineLimit(2)
      }
      Spacer(minLength: 0)
      if let image = maybeImage { QuotedPicture(image: image, side: 40) }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .padding(.leading, 11).padding(.trailing, 8).padding(.vertical, 6)
    .background(HierarchicalShapeStyle.primary.opacity(0.08))
    .overlay(alignment: .leading) { Rectangle().fill(accent).frame(width: 3) }
    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
    .accessibilityElement(children: .combine)
  }
}

/// The thumbnail a reply carries of the picture it answers; it outlives the picture.
struct QuotedPicture: View {
  let image: ReplyAttachmentPreview
  let side: CGFloat

  var body: some View {
    Group {
      if let ref = image.thumbnail {
        ThumbnailRefImage(ref: ref) { placeholder }
      } else {
        placeholder
      }
    }
    .frame(width: side, height: side)
    .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
    .accessibilityLabel(Text(verbatim: image.fileName))
  }

  private var placeholder: some View {
    Image(systemName: "photo").foregroundStyle(.secondary)
  }
}

/// A message's pictures as an album across the bubble, laid out as on every platform (the core's
/// `albumLayout`): two side by side, three with the first spanning both rows, four in two rows, and
/// "+N" on the last tile for the rest. A tap opens the viewer on that picture; it pages through all of
/// them.
struct ImageGrid: View {
  let images: [FileInfo]
  let width: CGFloat

  private let spacing: CGFloat = 3

  var body: some View {
    let layout =
      albumLayout(pictures: UInt32(clamping: images.count))
      ?? AlbumLayout(tiles: UInt32(clamping: images.count), hidden: 0, isFirstTall: false)
    let shown = Array(images.prefix(Int(layout.tiles)))
    let side = max(0, (width - spacing) / 2)
    Group {
      if layout.isFirstTall, shown.count == 3 {
        HStack(spacing: spacing) {
          tile(shown, 0, layout).frame(width: side, height: side * 2 + spacing)
          VStack(spacing: spacing) {
            tile(shown, 1, layout).frame(width: side, height: side)
            tile(shown, 2, layout).frame(width: side, height: side)
          }
        }
      } else {
        VStack(spacing: spacing) {
          ForEach(Array(stride(from: 0, to: shown.count, by: 2)), id: \.self) { row in
            HStack(spacing: spacing) {
              ForEach(row..<min(row + 2, shown.count), id: \.self) { index in
                tile(shown, index, layout).frame(width: side, height: side)
              }
            }
            .frame(width: width, alignment: .leading)
          }
        }
      }
    }
    .frame(width: width, alignment: .leading)
  }

  private func tile(_ shown: [FileInfo], _ index: Int, _ layout: AlbumLayout) -> some View {
    let isLast = index + 1 == Int(layout.tiles)
    return AttachmentView(
      file: shown[index], isTile: true, maybeHiddenCount: isLast && layout.hidden > 0 ? Int(layout.hidden) : nil)
  }
}

/// The pill that confirms a copy (#2014).
struct CopiedPill: View {
  var body: some View {
    Label("copied", systemImage: "checkmark")
      .font(.app(.footnote).weight(.medium))
      .padding(.horizontal, 12).padding(.vertical, 6)
      .background(.regularMaterial, in: Capsule())
      .accessibilityAddTraits(.updatesFrequently)
  }
}

/// The line above the first message the user had not read when the conversation opened (#2013).
struct UnreadDivider: View {
  var body: some View {
    HStack(spacing: 8) {
      Rectangle().fill(Theme.accent.opacity(0.4)).frame(height: 1)
      Text("unread_divider")
        .font(.app(.footnote).weight(.medium))
        .foregroundStyle(Theme.accent)
      Rectangle().fill(Theme.accent.opacity(0.4)).frame(height: 1)
    }
    .padding(.vertical, 8)
    .accessibilityElement(children: .combine)
    .accessibilityAddTraits(.isHeader)
  }
}

/// The message lifted above the long-press menu (#2015): who wrote it and what it says, at most
/// a few lines; a message of files alone says so.
struct MessageMenuPreview: View {
  let name: String
  let text: String

  var body: some View {
    VStack(alignment: .leading, spacing: 4) {
      Text(verbatim: name).font(.app(.caption).weight(.semibold)).foregroundStyle(Theme.textMuted).lineLimit(1)
      if text.isEmpty {
        Text("message_preview_attachment").font(.app(.body)).foregroundStyle(.secondary)
      } else {
        Text(verbatim: text).font(.app(.body)).lineLimit(12)
      }
    }
    .padding(14)
    .frame(maxWidth: 320, alignment: .leading)
    .background(Theme.surface)
  }
}

/// Rows with the shape of what is on its way, instead of a spinner (#2008): an avatar and two
/// lines, as the web's skeleton. Read out once as "Loading".
struct ListSkeleton: View {
  var rows = 7

  var body: some View {
    VStack(spacing: 0) {
      ForEach(0..<rows, id: \.self) { index in
        HStack(spacing: 12) {
          Circle().fill(Color.secondary.opacity(0.2)).frame(width: 40, height: 40)
          VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: "Placeholder name").font(.app(.footnote))
            Text(verbatim: index.isMultiple(of: 2) ? "A longer placeholder line of text that stands in" : "A shorter placeholder line")
              .font(.app(.body))
              .lineLimit(1)
          }
          Spacer(minLength: 0)
        }
        .padding(.vertical, 10)
      }
    }
    .redacted(reason: .placeholder)
    .allowsHitTesting(false)
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(Text("loading"))
  }
}

/// "Today", "Yesterday" or the date, as a small centred pill; pinned while its day scrolls by.
struct DayPill: View {
  let date: Date

  var body: some View {
    Text(label)
      .font(.app(.footnote).weight(.medium))
      .foregroundStyle(Theme.textMuted)
      .padding(.horizontal, 12).padding(.vertical, 4)
      .background(.regularMaterial, in: Capsule())
      .frame(maxWidth: .infinity)
      .padding(.vertical, 6)
      .accessibilityAddTraits(.isHeader)
  }

  private var label: String {
    if Calendar.current.isDateInToday(date) { return String(localized: "day_today") }
    if Calendar.current.isDateInYesterday(date) { return String(localized: "day_yesterday") }
    return Self.showsYear(date, now: .now)
      ? date.formatted(.dateTime.weekday(.wide).day().month(.wide).year())
      : date.formatted(.dateTime.weekday(.wide).day().month(.wide))
  }

  /// Whether a day's label names its year: only outside the current year (#1086). `now` is read
  /// on every render, so the year appears after New Year's Eve without a timer.
  static func showsYear(_ date: Date, now: Date, calendar: Calendar = .current) -> Bool {
    !calendar.isDate(date, equalTo: now, toGranularity: .year)
  }
}

/// A round avatar with the sender's initials on their own colour.
struct SenderAvatar: View {
  let name: String
  let userId: String
  var conversationId = ""
  /// An integration source's own picture (docs/bridge.md, "Source identity"), from this device's store.
  var maybeSourcePictureSha256: String?
  var size: CGFloat = senderAvatarSize

  @Environment(AppModel.self) private var model
  @Environment(\.openProfile) private var maybeOpenProfile
  @State private var maybePicture: UIImage?

  var body: some View {
    // The avatar opens the person's profile (#2002); an integration source has none.
    if let open = maybeOpenProfile, maybeSourcePictureSha256 == nil, !userId.isEmpty {
      Button { open(userId) } label: { avatar }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("profile_open \(name)"))
    } else {
      avatar.accessibilityHidden(true)
    }
  }

  private var avatar: some View {
    Group {
      if let maybePicture {
        Image(uiImage: maybePicture).resizable().scaledToFill()
          .frame(width: size, height: size)
          .clipShape(Circle())
      } else {
        Text(AvatarView.initials(of: name))
          .font(.system(size: size * 0.4, weight: .semibold))
          .foregroundStyle(.white)
          .frame(width: size, height: size)
          .background(PersonColor.avatar(userId), in: Circle())
      }
    }
    .task(id: maybeSourcePictureSha256) {
      guard let sha256 = maybeSourcePictureSha256 else {
        maybePicture = nil
        return
      }
      // The initials stay when this device doesn't hold it: a picture, nothing depends on it.
      let maybeBytes = try? await model.core().integrationSourcePicture(conversationId: conversationId, sha256: sha256)
      maybePicture = maybeBytes.flatMap { UIImage(data: $0) }
    }
  }
}

/// A person's own colour (from their ID), readable in light and dark.
enum PersonColor {
  static func name(_ userId: String) -> Color {
    let hue = personHue(userId)
    return Color(
      uiColor: UIColor { traits in
        let isDark = traits.userInterfaceStyle == .dark
        return UIColor(hue: hue, saturation: isDark ? 0.45 : 0.75, brightness: isDark ? 0.95 : 0.55, alpha: 1)
      })
  }

  static func avatar(_ userId: String) -> Color {
    Color(hue: personHue(userId), saturation: 0.5, brightness: 0.6)
  }

  /// The avatar colour of a hue (0..<360) the core named, as `avatar(_:)` makes it from an ID.
  static func avatar(hue degrees: UInt16) -> Color {
    Color(hue: Double(degrees % 360) / 360, saturation: 0.5, brightness: 0.6)
  }
}

/// Marks a bubble child that takes the bubble's full width (a reply quote, a link preview) without
/// making the bubble wider than its other content needs.
private struct BubbleStretchKey: LayoutValueKey {
  static let defaultValue = false
}

extension View {
  fileprivate func bubbleStretch() -> some View {
    layoutValue(key: BubbleStretchKey.self, value: true)
  }
}

/// The bubble's column: as wide as its widest child needs (at most the room offered), children
/// leading, except the last one (the time) at the trailing edge, and stretching children across.
struct BubbleStack: Layout {
  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    let width = contentWidth(proposal: proposal, subviews: subviews)
    let height = subviews.reduce(0) { total, subview in
      total + subview.sizeThatFits(ProposedViewSize(width: width, height: nil)).height
    }
    return CGSize(width: width, height: height)
  }

  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    var y = bounds.minY
    for (index, subview) in subviews.enumerated() {
      let isStretching = subview[BubbleStretchKey.self]
      let size = subview.sizeThatFits(ProposedViewSize(width: bounds.width, height: nil))
      let width = isStretching ? bounds.width : min(size.width, bounds.width)
      let isLast = index == subviews.count - 1
      let x = isLast ? bounds.maxX - width : bounds.minX
      subview.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(width: width, height: size.height))
      y += size.height
    }
  }

  private func contentWidth(proposal: ProposedViewSize, subviews: Subviews) -> CGFloat {
    let room = proposal.width ?? .infinity
    let widths = subviews.map { subview -> CGFloat in
      // A stretching child counts with what it needs, not with all it could take.
      let offer = subview[BubbleStretchKey.self] ? ProposedViewSize.unspecified : ProposedViewSize(width: room, height: nil)
      return subview.sizeThatFits(offer).width
    }
    return min(widths.max() ?? 0, room)
  }
}

/// Children in rows, wrapping to the next row when one is full (reactions).
struct FlowStack: Layout {
  var spacing: CGFloat = 4

  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    let rows = arrange(width: proposal.width ?? .infinity, subviews: subviews)
    let width = rows.map(\.width).max() ?? 0
    let height = rows.map(\.height).reduce(0, +) + spacing * CGFloat(max(rows.count - 1, 0))
    return CGSize(width: width, height: height)
  }

  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    var y = bounds.minY
    for row in arrange(width: bounds.width, subviews: subviews) {
      var x = bounds.minX
      for index in row.indices {
        let size = subviews[index].sizeThatFits(.unspecified)
        subviews[index].place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
        x += size.width + spacing
      }
      y += row.height + spacing
    }
  }

  private struct Row {
    var indices: [Int] = []
    var width: CGFloat = 0
    var height: CGFloat = 0
  }

  private func arrange(width: CGFloat, subviews: Subviews) -> [Row] {
    var rows: [Row] = []
    var current = Row()
    for index in subviews.indices {
      let size = subviews[index].sizeThatFits(.unspecified)
      let needed = current.indices.isEmpty ? size.width : current.width + spacing + size.width
      if needed > width && !current.indices.isEmpty {
        rows.append(current)
        current = Row()
      }
      current.width = current.indices.isEmpty ? size.width : current.width + spacing + size.width
      current.height = max(current.height, size.height)
      current.indices.append(index)
    }
    if !current.indices.isEmpty { rows.append(current) }
    return rows
  }
}

/// The workspace's own emoji (issue #207) as reaction choices, under the quick reactions of a menu.
/// The list is the one the chat pane last read; a menu builds when it opens, so it needn't observe.
struct WorkspaceEmojiButtons: View {
  let onReact: (String) -> Void

  var body: some View {
    if !CustomEmojiPictures.workspace.isEmpty {
      Menu {
        ForEach(CustomEmojiPictures.workspace, id: \.sha256) { item in
          Button {
            onReact(":\(item.shortcode):")
          } label: {
            Label {
              Text(verbatim: ":\(item.shortcode):")
            } icon: {
              if let image = CustomEmojiPictures.image(item.sha256, height: 22) {
                Image(uiImage: image.withRenderingMode(.alwaysOriginal))
              }
            }
          }
        }
      } label: {
        Label("react_workspace_emoji", systemImage: "face.smiling")
      }
    }
  }
}

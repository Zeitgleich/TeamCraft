import QuickLook
import SwiftUI
import UIKit

/// A file in a message: images as a large preview, other files with icon, name and size; progress
/// while it moves. A tap on a picture opens the image viewer where the screen offers it (#240);
/// other files open in Quick Look once downloaded (the core decrypts them into the app's private
/// storage), and are downloaded first.
struct AttachmentView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.openPicture) private var maybeOpenPicture
  @Environment(\.openVideo) private var maybeOpenVideo
  @Environment(\.imageActions) private var maybeImageActions
  @Environment(\.accessibilityReduceMotion) private var isMotionReduced
  @Environment(\.areAnimationsCovered) private var areAnimationsCovered
  @Environment(\.scenePhase) private var scenePhase
  @Environment(\.displayScale) private var displayScale
  @AppStorage(AnimatedImagesSetting.key) private var animatedImages = AnimatedImagesSetting.fallback.rawValue
  let file: FileInfo
  /// A tile of an album, sized by the album, instead of the large preview.
  var isTile = false
  /// On the album's last tile: how many pictures the album doesn't show ("+3").
  var maybeHiddenCount: Int?
  /// In a chat bubble: a picture spans this width at its own shape, and a file row takes the
  /// bubble's colours (`isInBubble`).
  var maybeMediaWidth: CGFloat?
  var isInBubble = false
  /// A voice message the user hasn't played yet.
  var isVoiceUnplayed = false

  @State private var maybePreviewURL: URL?
  @State private var maybeTextPreview: TextPreviewTarget?
  @State private var isPreviewRefused = false
  @State private var isWaitingToOpen = false
  /// How saving to Photos went from the tile's menu (#2011).
  @State private var maybeSaveOutcome: PhotosSaver.Outcome?
  @Environment(\.pictureZoomNamespace) private var pictureZoom
  @State private var animation = AnimationPlayer()
  @State private var playChoice = PlayChoice.unset
  @State private var maybeVideo: FileInfo?
  /// This tile started the file's download by itself (an animation that plays on its own).
  @State private var isAutoFetching = false
  /// Bumped when a picture's thumbnail or original was decoded for its tile, so the tile draws it.
  @State private var originalDrawn = 0
  /// The retry round its automatic download failed in, for a reason that passes (#1617).
  @State private var maybeFailedInRound: Int?
  /// A file that failed during an outage is asked for once when the tile comes on screen.
  @State private var mayRetryOnAppear = true

  var body: some View {
    withImageMenu(content)
      .photosSaveAlert($maybeSaveOutcome)
  }

  /// A tile of an album has its own menu on a long press (#241); everything else keeps the message's.
  @ViewBuilder
  private func withImageMenu(_ view: some View) -> some View {
    if isTile, let actions = maybeImageActions {
      view.contextMenu {
        if let reply = actions.maybeReply {
          Button("image_reply", systemImage: "arrowshape.turn.up.left") { reply(file) }
        }
        Button("image_forward_one", systemImage: "arrowshape.turn.up.right") { actions.forward(file) }
        if file.transfer.state == "local", let path = file.transfer.path {
          ShareLink(item: URL(fileURLWithPath: path)) { Label("picture_share", systemImage: "square.and.arrow.up") }
          if file.isImage || file.isVideo {
            Button("picture_save_to_photos", systemImage: "square.and.arrow.down") {
              Task {
                let outcome = await PhotosSaver.save(picture: file, at: URL(fileURLWithPath: path), model: model)
                if outcome == .saved {
                  UINotificationFeedbackGenerator().notificationOccurred(.success)
                } else {
                  maybeSaveOutcome = outcome
                }
              }
            }
          }
        } else {
          Button("file_download", systemImage: "arrow.down.circle") {
            Task {
              await model.perform(
                .downloadAttachment(conversationId: file.conversation, messageId: file.message, fileId: file.fileId))
            }
          }
        }
        Button("open", systemImage: "eye", action: open)
      }
    } else {
      view
    }
  }

  private var content: some View {
    VStack(alignment: .leading, spacing: 2) {
      if file.isVoiceMessage {
        // A voice message plays in place (#204); the message's menu still downloads or forwards it.
        VoiceCard(file: file, isInBubble: isInBubble, isUnplayed: isVoiceUnplayed)
      } else {
        mediaButton
      }
    }
    .quickLookPreview($maybePreviewURL)
    .alert("video_unplayable", isPresented: $isPreviewRefused) { Button("done", role: .cancel) {} }
    .fullScreenCover(item: $maybeVideo) { video in VideoViewer(opened: video) }
    .fullScreenCover(item: $maybeTextPreview) { target in TextPreviewView(target: target) }
    .onChange(of: file.transfer.state) { _, state in
      automaticDownloadMoved(to: state)
      guard isWaitingToOpen, state == "local" || state == "failed" else { return }
      isWaitingToOpen = false
      if state == "local", let path = file.transfer.path { preview(path) }
    }
  }

  private var mediaButton: some View {
    Button(action: open) {
      // `originalDrawn` is read first, so a picture decoded for this tile draws it.
      if originalDrawn >= 0, file.isImage, let image = ThumbnailCache.image(for: file) {
        if isTile {
          tile(image)
        } else if let width = maybeMediaWidth {
          bubblePreview(image, width: width)
        } else {
          imagePreview(image)
        }
      } else if file.isVideo, let image = ThumbnailCache.image(for: file), let width = maybeMediaWidth {
        bubblePreview(image, width: width)
          .overlay { VideoPlayMark() }
          .overlay(alignment: .bottomLeading) { VideoBadge(file: file) }
      } else if file.isImage, isTile, file.thumbnail != nil {
        // The thumbnail is on its way (#2674): its space is kept, so nothing moves when it comes.
        tile(nil)
      } else if file.isImage || file.isVideo, let pending = file.thumbnail, let width = maybeMediaWidth {
        bubblePreview(nil, shape: pending.size?.cgSize ?? .zero, width: width)
      } else {
        fileRow
      }
    }
    .buttonStyle(.plain)
    .pictureZoomSource(id: "\(file.message):\(file.fileId)", in: file.isViewablePicture ? pictureZoom : nil)
    .accessibilityLabel(Text(file.fileName))
    .accessibilityValue(maybeHiddenCount.map { Text("album_more_pictures \($0)") } ?? Text(verbatim: ""))
    // Beside the picture's button, not in it: a tap here stops or starts it (#201), a tap on the
    // rest opens the viewer as on any picture.
    .overlay(alignment: .topLeading) {
      if canMoveHere { AnimationButton(isMoving: isGoing, action: toggleMotion) }
    }
    .overlay(alignment: .bottomLeading) {
      if canMoveHere && !isMoving {
        AnimationBadge(
          text: file.transfer.state == "failed" ? Text("animation_failed") : Text(verbatim: AnimationKind.label(file.mediaType)))
      }
    }
    // A Live Photo or Motion Photo (#2181): its badge plays the motion over the picture.
    .overlay {
      if file.isLive && !isPlainSurface { LiveMotionOverlay(file: file) }
    }
    .task(id: motionTask) { await runMotion() }
    .task(id: originalTask) { await runOriginal() }
    .loadsThumbnail(file.thumbnail, bump: $originalDrawn)
  }

  // MARK: Animated images (#201)

  private var mayMove: Bool { file.isImage && AnimationKind.mayMove(file.mediaType) && !isPlainSurface }

  /// Pictures in the plain preview (search, files) stay still: only the conversation's tiles move.
  private var isPlainSurface: Bool { !isTile && maybeMediaWidth == nil }

  private var localPath: String? { file.transfer.state == "local" ? file.transfer.path : nil }

  private var canMoveHere: Bool {
    mayMove && (AnimationKind.isAnimation(file.mediaType) || animation.maybeMoves == true) && animation.maybeMoves != false
  }

  private var wantsToMove: Bool {
    playChoice.wantsToMove(AnimatedImagesSetting.stored(animatedImages).effective(isMotionReduced: isMotionReduced))
  }

  /// It moves right now, or will as soon as its file is here.
  private var isGoing: Bool { isMoving || (wantsToMove && file.transfer.state == "downloading") }

  private var isVisible: Bool { scenePhase == .active && !areAnimationsCovered }

  private var isMoving: Bool { wantsToMove && isVisible && localPath != nil }

  /// What `runMotion` depends on; the running task ends when it changes.
  private var motionTask: MotionTask {
    MotionTask(
      mayMove: mayMove, state: file.transfer.state, path: localPath, isMoving: isMoving, wantsToMove: wantsToMove,
      maybeWaitingRound: maybeWaitingRound)
  }

  private struct MotionTask: Equatable {
    let mayMove: Bool
    let state: String
    let path: String?
    let isMoving: Bool
    let wantsToMove: Bool
    let maybeWaitingRound: Int?
  }

  // MARK: Retries after an outage (#1617)

  /// The shared retry round, read only while this file's automatic download waits for it.
  private var maybeWaitingRound: Int? {
    maybeFailedInRound == nil ? nil : model.pictureRetries.round
  }

  /// The download failed for a reason that passes, and a round ran since its automatic download
  /// failed here, or the tile has just come on screen (once).
  private var isRetryDue: Bool {
    guard file.transfer.state == "failed", PictureRetries.isTransient(fileFailure: file.transfer.reason) else {
      return false
    }
    guard let failed = maybeFailedInRound else { return mayRetryOnAppear }
    return model.pictureRetries.round != failed
  }

  /// How the automatic download ended: one that failed for a reason that passes waits for the next
  /// shared round; refusals (missing, corrupted) and the user's own downloads aren't asked again.
  private func automaticDownloadMoved(to state: String) {
    guard isAutoFetching else { return }
    switch state {
    case "local":
      isAutoFetching = false
      model.pictureRetries.succeeded()
    case "failed":
      isAutoFetching = false
      guard PictureRetries.isTransient(fileFailure: file.transfer.reason) else { return }
      maybeFailedInRound = model.pictureRetries.round
      model.pictureRetries.failed()
    case "downloading": break
    default: isAutoFetching = false
    }
  }

  /// What `runOriginal` depends on; the running task ends when it changes.
  private var originalTask: [String] { [file.fileId, file.transfer.state, localPath ?? "", isVisible ? "on" : "off"] }

  /// A picture without the sender's thumbnail (AVIF, HEIC): draws it from the original once it is
  /// here, fetching it first while the tile is on screen, on the networks and up to the size
  /// animated pictures use.
  private func runOriginal() async {
    guard file.drawsFromOriginal, ThumbnailCache.image(for: file) == nil else { return }
    if let path = localPath {
      if await ThumbnailCache.loadOriginal(for: file, path: path) { originalDrawn += 1 }
      return
    }
    guard isVisible, file.sizeBytes <= AnimationKind.maxAutomaticBytes, file.transfer.state == "remote" else { return }
    try? await Task.sleep(for: AnimationKind.fetchSettle)
    guard !Task.isCancelled,
      fetchesOriginalAutomatically(
        setting: OriginalDownloadSetting.current.setting, isMetered: NetworkMonitor.shared.isMetered),
      AutoFetchBudget.shared.take(file.sizeBytes)
    else { return }
    fetchFile()
  }

  private func toggleMotion() {
    let wasGoing = isGoing
    playChoice = wasGoing ? .paused : .playing
    // Asked for by hand: on any network and at any size.
    if !wasGoing, file.transfer.state == "remote" || file.transfer.state == "failed" { fetchFile() }
  }

  private func fetchFile() {
    Task {
      await model.perform(
        .downloadAttachment(conversationId: file.conversation, messageId: file.message, fileId: file.fileId))
    }
  }

  /// `.task` runs this while the tile is on screen and cancels it when the tile leaves.
  private func runMotion() async {
    guard mayMove else { return }
    guard let path = localPath else {
      guard AnimationKind.isAnimation(file.mediaType), wantsToMove, isVisible, playChoice == .unset,
        file.sizeBytes <= AnimationKind.maxAutomaticBytes, file.transfer.state == "remote" || isRetryDue
      else { return }
      // Cancelled when the tile leaves, so a tile scrolled past fetches nothing; a fetch once started
      // runs on.
      try? await Task.sleep(for: AnimationKind.fetchSettle)
      guard !Task.isCancelled,
        fetchesOriginalAutomatically(
          setting: OriginalDownloadSetting.current.setting, isMetered: NetworkMonitor.shared.isMetered),
        AutoFetchBudget.shared.take(file.sizeBytes)
      else { return }
      maybeFailedInRound = nil
      mayRetryOnAppear = false
      isAutoFetching = true
      fetchFile()
      return
    }
    if isMoving {
      await animation.run(path: path, maxPixels: tileMaxPixels)
      if animation.hasEnded { playChoice = .paused }
    } else if animation.maybeMoves == nil {
      await animation.probe(path: path)
    }
  }

  private var tileMaxPixels: CGFloat { (maybeMediaWidth ?? 240) * displayScale }

  /// `nil` while the thumbnail is on its way: the tile's ground shows.
  private func tile(_ maybeImage: UIImage?) -> some View {
    Color.clear
      .overlay { picture(maybeImage) }
      .overlay {
        if let hidden = maybeHiddenCount {
          // The pictures beyond the album's tiles; they open in the viewer.
          Text(verbatim: "+\(hidden)")
            .font(.app(.title2).weight(.semibold))
            .foregroundStyle(.white)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color.black.opacity(0.45))
        }
      }
      .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
      .overlay(alignment: .bottom) {
        if file.transfer.state == "downloading", let progress = file.transfer.maybeProgress {
          ProgressView(value: progress).padding(4)
        }
      }
      .contentShape(Rectangle())
  }

  /// A picture across the bubble at its own shape, at most `bubbleMediaMaxHeight` tall: panoramas
  /// and tall screenshots are cut to a sensible shape rather than shrunk to a line.
  private func bubblePreview(_ image: UIImage, width: CGFloat) -> some View {
    bubblePreview(image, shape: image.size, width: width)
  }

  /// `maybeImage` is nil while the thumbnail is on its way: the space of its `shape` is kept.
  private func bubblePreview(_ maybeImage: UIImage?, shape: CGSize, width: CGFloat) -> some View {
    let size = bubblePictureSize(shape: shape, room: width)
    return Color.clear
      .frame(width: size.width, height: size.height)
      .overlay { picture(maybeImage) }
      .clipShape(RoundedRectangle(cornerRadius: bubbleMediaCornerRadius, style: .continuous))
      .overlay(alignment: .bottom) {
        if file.transfer.state == "downloading", let progress = file.transfer.maybeProgress {
          ProgressView(value: progress).padding(6)
        }
      }
      .overlay(alignment: .bottomLeading) {
        if file.transfer.state == "failed" || file.transfer.state == "upload_failed" {
          FileStateLine(file: file)
            .padding(.horizontal, 8).padding(.vertical, 4)
            .background(.regularMaterial, in: Capsule())
            .padding(6)
        }
      }
  }

  /// The animation's frame or the thumbnail, filling its frame; the tile's ground without either.
  @ViewBuilder
  private func picture(_ maybeImage: UIImage?) -> some View {
    if let image = animation.maybeFrame ?? maybeImage {
      Image(uiImage: image).resizable().scaledToFill()
    } else {
      Theme.accentSoft
    }
  }

  private func imagePreview(_ image: UIImage) -> some View {
    VStack(alignment: .leading, spacing: 4) {
      Image(uiImage: image).resizable().scaledToFit()
        .frame(maxWidth: 260, maxHeight: 220, alignment: .leading)
        .clipShape(RoundedRectangle(cornerRadius: Theme.radius))
      FileStateLine(file: file)
    }
  }

  private var fileRow: some View {
    HStack(spacing: 10) {
      FileThumbnail(file: file, side: 56)
      VStack(alignment: .leading, spacing: 2) {
        Text(file.fileName).font(.app(.subheadline).weight(.semibold)).lineLimit(2)
        Text(FileSizeText.format(file.sizeBytes)).font(.app(.caption))
          .foregroundStyle(isInBubble ? AnyShapeStyle(HierarchicalShapeStyle.secondary) : AnyShapeStyle(Theme.textMuted))
        FileStateLine(file: file)
      }
      if !isInBubble { Spacer(minLength: 0) }
    }
    .padding(8)
    .background(rowBackground)
    .overlay(RoundedRectangle(cornerRadius: Theme.radius).stroke(isInBubble ? Color.clear : Theme.border))
    .clipShape(RoundedRectangle(cornerRadius: Theme.radius))
  }

  private var rowBackground: AnyShapeStyle {
    isInBubble ? AnyShapeStyle(HierarchicalShapeStyle.primary.opacity(0.08)) : AnyShapeStyle(Theme.surface)
  }

  private func preview(_ path: String) {
    DownloadUse.mark(path)
    if TextPreviewKind.isPreviewable(fileName: file.fileName, mediaType: file.mediaType) {
      maybeTextPreview = TextPreviewTarget(path: path, fileName: file.fileName, mediaType: file.mediaType)
      return
    }
    maybePreviewURL = VideoFileCheck.previewURL(path: path, mediaType: file.mediaType)
    isPreviewRefused = maybePreviewURL == nil
  }

  private func open() {
    if file.isViewablePicture, let openPicture = maybeOpenPicture {
      openPicture(file)
      return
    }
    if file.opensInVideoPlayer {
      if let openVideo = maybeOpenVideo { openVideo(file) } else { maybeVideo = file }
      return
    }
    switch file.transfer.state {
    case "local":
      if let path = file.transfer.path { preview(path) }
    case "remote", "failed":
      isWaitingToOpen = true
      Task { await model.perform(.downloadFile(conversationId: file.conversation, messageId: file.message)) }
    default:
      break
    }
  }
}

/// A download's progress, a failure or the hint to tap, under a file's name; an upload's progress is
/// the message's one `UploadControl`.
struct FileStateLine: View {
  let file: FileInfo

  var body: some View {
    switch file.transfer.state {
    case "downloading":
      VStack(alignment: .leading, spacing: 2) {
        if let progress = file.transfer.maybeProgress { ProgressView(value: progress) } else { ProgressView() }
        Text("file_downloading").font(.app(.caption2)).foregroundStyle(Theme.textMuted)
      }
    case "failed":
      Text("file_failed").font(.app(.caption2)).foregroundStyle(Theme.danger)
    case "upload_failed":
      uploadFailure.font(.app(.caption2)).foregroundStyle(Theme.danger)
    case "remote":
      Text("file_tap_to_download").font(.app(.caption2)).foregroundStyle(Theme.textMuted)
    default:
      EmptyView()
    }
  }

  /// Why an own file did not go up; one over the limit names it.
  private var uploadFailure: Text {
    switch file.transfer.reason {
    case "too_large":
      if let limit = file.transfer.limitBytes {
        Text("file_upload_too_large_limit \(FileSizeText.format(limit))")
      } else {
        Text("file_upload_too_large")
      }
    case "local_file": Text("file_upload_unreadable")
    case "missing": Text("file_upload_missing")
    default: Text("file_upload_failed")
    }
  }
}

/// The one control of a message's upload, as on Android, desktop and web: a ring for all its files
/// with a stop square that cancels them, and "Processing…" or "3.2 MB / 70 MB" next to it; "Try
/// again" once it stopped. Over pictures a translucent pill in their corner, under documents a row.
struct UploadControl: View {
  @Environment(AppModel.self) private var model
  let files: [FileInfo]
  let pill: UploadPill
  var isOnMedia = true

  var body: some View {
    content
      .font(.app(.caption).weight(.semibold))
      .monospacedDigit()
      .lineLimit(1)
      .padding(.leading, 2)
      .padding(.trailing, isFailed ? 2 : 12)
      .frame(minHeight: 36)
      .foregroundStyle(isOnMedia ? Color.white : Color.primary)
      .background {
        if isOnMedia {
          Capsule().fill(.ultraThinMaterial).environment(\.colorScheme, .dark)
        } else {
          Capsule().fill(Color.primary.opacity(0.1))
        }
      }
      .padding(isOnMedia ? 6 : 0)
      .animation(Motion.fast, value: isFailed)
  }

  @ViewBuilder
  private var content: some View {
    switch pill {
    case .failed(let isStorageUnavailable):
      HStack(spacing: 0) {
        Button(action: retry) {
          Label("retry", systemImage: "arrow.up").padding(.horizontal, 8).frame(minHeight: 32)
        }
        .accessibilityHint(Text(isStorageUnavailable ? "file_upload_storage_unavailable" : "file_upload_stalled"))
        Button(action: cancel) {
          Image(systemName: "xmark").font(.app(.caption2).weight(.bold)).frame(width: 32, height: 32)
        }
        .accessibilityLabel(Text("file_cancel_upload"))
      }
      .buttonStyle(.plain)
    default:
      HStack(spacing: 4) {
        Button(action: cancel) { UploadRing(maybeFraction: pill.maybeFraction) }
          .buttonStyle(.plain)
          .accessibilityLabel(Text("file_cancel_upload"))
        label
      }
    }
  }

  private var isFailed: Bool {
    if case .failed = pill { return true }
    return false
  }

  @ViewBuilder
  private var label: some View {
    switch pill {
    case .processing: Text("file_upload_processing")
    case .retrying: Text("file_upload_retrying")
    case .sending(let done, let total):
      Text("file_upload_progress \(FileSizeText.format(done)) \(FileSizeText.format(total))")
    case .failed: EmptyView()
    }
  }

  private func cancel() {
    guard let file = files.first else { return }
    Task { await model.perform(.cancelMessageUpload(conversationId: file.conversation, messageId: file.message)) }
  }

  private func retry() {
    guard let file = files.first else { return }
    Task { await model.perform(.retrySend(conversationId: file.conversation, messageId: file.message)) }
  }
}

/// An upload's ring with a stop square in the middle: filled to how far the files got, or a quarter
/// arc that turns before the first byte. It eases to each value; with Reduce Motion it doesn't move.
struct UploadRing: View {
  @Environment(\.accessibilityReduceMotion) private var isMotionReduced
  let maybeFraction: Double?
  @State private var isTurning = false

  var body: some View {
    ZStack {
      Circle().stroke(lineWidth: 2.5).opacity(0.3)
      if let fraction = maybeFraction {
        Circle()
          .trim(from: 0, to: fraction)
          .stroke(style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
          .rotationEffect(.degrees(-90))
          .animation(isMotionReduced ? nil : .easeOut(duration: 0.3), value: fraction)
      } else {
        Circle()
          .trim(from: 0, to: 0.25)
          .stroke(style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
          .rotationEffect(.degrees(isTurning ? 270 : -90))
          .animation(isMotionReduced ? nil : .linear(duration: 1).repeatForever(autoreverses: false), value: isTurning)
          .onAppear { isTurning = true }
      }
      RoundedRectangle(cornerRadius: 2, style: .continuous).frame(width: 9, height: 9)
    }
    .frame(width: 26, height: 26)
    .frame(width: 32, height: 32)
    .contentShape(Circle())
  }
}

/// The sender's thumbnail, or an icon by file kind.
struct FileThumbnail: View {
  let file: FileInfo
  let side: CGFloat
  /// Bumped once the thumbnail is decoded, so the view draws it.
  @State private var loaded = 0

  var body: some View {
    Group {
      if loaded >= 0, let image = ThumbnailCache.image(for: file) {
        Image(uiImage: image).resizable().scaledToFill()
      } else {
        Image(systemName: icon).font(.app(.title2)).foregroundStyle(Theme.textMuted)
          .frame(maxWidth: .infinity, maxHeight: .infinity).background(Theme.accentSoft)
      }
    }
    .frame(width: side, height: side)
    .clipShape(RoundedRectangle(cornerRadius: 8))
    .overlay {
      if file.isVideo, ThumbnailCache.image(for: file) != nil { VideoPlayMark(side: side * 0.4) }
    }
    .loadsThumbnail(file.thumbnail, bump: $loaded)
  }

  private var icon: String {
    if file.isImage { return "photo" }
    if file.mediaType.hasPrefix("video/") { return "film" }
    if file.mediaType.hasPrefix("audio/") { return "waveform" }
    return "doc"
  }
}

/// Sizes the way the system writes them ("1.2 MB").
enum FileSizeText {
  static func format(_ bytes: Int64) -> String {
    ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file)
  }
}

/// The tallest a picture in a bubble gets; its width is the bubble's.
let bubbleMediaMaxHeight: CGFloat = 340
let bubbleMediaCornerRadius: CGFloat = 14

/// A picture's size in a bubble: its own shape (panoramas and tall screenshots cut to a sensible
/// one), as wide as `room` allows and at most `bubbleMediaMaxHeight` tall.
func bubblePictureSize(_ image: UIImage, room: CGFloat) -> CGSize {
  bubblePictureSize(shape: image.size, room: room)
}

/// The same for a picture not drawn yet, by its thumbnail's size in pixels (#2674).
func bubblePictureSize(shape size: CGSize, room: CGFloat) -> CGSize {
  let ratio = size.height > 0 ? size.width / size.height : 4 / 3
  let shape = min(max(ratio, 0.6), 2.2)
  let width = min(room, bubbleMediaMaxHeight * shape)
  return CGSize(width: width, height: width / shape)
}

extension PixelSize {
  var cgSize: CGSize { CGSize(width: width, height: height) }
}

/// Decoded thumbnails, so scrolling past a picture doesn't decode it again on every render. The
/// core's answers name a thumbnail by the SHA-256 of its bytes (#2674): a picture is kept under
/// that key, read from the core and decoded once, off the main thread. Lookups never decode or
/// fetch, so the main thread only draws. A file can also have a picture under its id: a gallery
/// tile read without its reference (#2512), or one drawn from the original.
enum ThumbnailCache {
  /// About 50 thumbnails at their largest (640 pixels a side, 4 bytes a pixel), more of the
  /// usual smaller ones; the system evicts earlier under memory pressure.
  private static let maxDecodedBytes = 64 * 1024 * 1024

  private static let images: NSCache<NSString, UIImage> = {
    let cache = NSCache<NSString, UIImage>()
    cache.countLimit = 200
    cache.totalCostLimit = maxDecodedBytes
    return cache
  }()

  /// The decoded thumbnail kept for a file, by its reference or else its id. A lookup only.
  static func image(for file: FileInfo) -> UIImage? {
    if let ref = file.thumbnail, let image = image(for: ref) { return image }
    return images.object(forKey: fileKey(file.fileId))
  }

  /// The decoded thumbnail kept under a reference. A lookup only.
  static func image(for ref: ThumbnailRef) -> UIImage? {
    images.object(forKey: refKey(ref.key))
  }

  /// Reads a thumbnail's bytes from the core and decodes them, both off the main thread, and keeps
  /// the picture under its key; false when the core no longer holds it or it doesn't decode. A
  /// miss isn't kept: the next answer that names the thumbnail puts its bytes back in the core.
  static func load(_ ref: ThumbnailRef, core: TeamCraft) async -> Bool {
    if image(for: ref) != nil { return true }
    let key = ref.key
    return await Task.detached(priority: .userInitiated) { fetch(key, core: core) != nil }.value
  }

  /// Loads a file's thumbnail and keeps it under the file's id too (#2512), so `image(for:)` finds
  /// it for the same file read without its reference (a gallery page); false when it has none.
  static func load(_ file: FileInfo, core: TeamCraft) async -> Bool {
    guard let ref = file.thumbnail else { return image(for: file) != nil }
    guard await load(ref, core: core), let image = image(for: ref) else { return false }
    keep(image, under: fileKey(file.fileId))
    return true
  }

  /// Reads and decodes the thumbnails a page names before it shows (#2180): a picture that scrolls
  /// in is then only drawn, not decoded in the frame it appears in. In parallel, off the main
  /// thread; the ones already kept are skipped.
  static func warm(_ refs: [ThumbnailRef], core: TeamCraft) async {
    let missing = Set(refs.map(\.key)).filter { images.object(forKey: refKey($0)) == nil }
    guard !missing.isEmpty else { return }
    await Task.detached(priority: .userInitiated) {
      await withTaskGroup(of: Void.self) { group in
        for key in missing {
          group.addTask { _ = fetch(key, core: core) }
        }
      }
    }.value
  }

  /// A picture the sender made no thumbnail of, decoded from its file down to tile size (off the
  /// main thread) and kept under the file's id, so `image(for:)` finds it afterwards.
  static func loadOriginal(for file: FileInfo, path: String) async -> Bool {
    if images.object(forKey: fileKey(file.fileId)) != nil { return true }
    let decoded = await Task.detached(priority: .userInitiated) {
      PictureDecoding.downsampled(path: path, maxPixel: originalTilePixels)?.preparingForDisplay()
    }.value
    guard let decoded else { return false }
    keep(decoded, under: fileKey(file.fileId))
    return true
  }

  private static let originalTilePixels: CGFloat = 1024

  /// Reads the bytes from the core (a getter over its memory) and decodes them for display. Never
  /// on the main thread: decoding a picture takes milliseconds.
  private static func fetch(_ key: String, core: TeamCraft) -> UIImage? {
    guard let bytes = core.thumbnail(key: key), let image = UIImage(data: bytes) else { return nil }
    let decoded = image.preparingForDisplay() ?? image
    keep(decoded, under: refKey(key))
    return decoded
  }

  /// Costs a picture by its decoded bytes, which bound the cache.
  private static func keep(_ image: UIImage, under key: NSString) {
    let pixels = image.size.width * image.scale * image.size.height * image.scale
    images.setObject(image, forKey: key, cost: Int(pixels) * 4)
  }

  private static func refKey(_ key: String) -> NSString { "thumbnail:\(key)" as NSString }

  private static func fileKey(_ fileId: String) -> NSString { "file:\(fileId)" as NSString }
}

extension View {
  /// Reads the thumbnail `maybeRef` names into `ThumbnailCache` while the view shows, unless it is
  /// kept already, and bumps `loaded` once it is (#2674): the view reads `loaded` in its body and
  /// draws the picture then. A thumbnail the core no longer holds leaves the view as it is.
  func loadsThumbnail(_ maybeRef: ThumbnailRef?, bump loaded: Binding<Int>) -> some View {
    modifier(ThumbnailLoader(maybeRef: maybeRef, loaded: loaded))
  }
}

private struct ThumbnailLoader: ViewModifier {
  @Environment(AppModel.self) private var model
  let maybeRef: ThumbnailRef?
  @Binding var loaded: Int

  func body(content: Content) -> some View {
    content.task(id: maybeRef?.key) {
      guard let ref = maybeRef, ThumbnailCache.image(for: ref) == nil, let core = try? await model.core() else { return }
      if await ThumbnailCache.load(ref, core: core), !Task.isCancelled { loaded += 1 }
    }
  }
}

/// A thumbnail by reference, filling its frame: drawn from `ThumbnailCache`, read when it shows
/// (#2674). `placeholder` stands in until then, and for good when the core no longer holds it.
struct ThumbnailRefImage<Placeholder: View>: View {
  let ref: ThumbnailRef
  private let placeholder: () -> Placeholder
  /// Bumped once the thumbnail is decoded, so the view draws it.
  @State private var loaded = 0

  init(ref: ThumbnailRef, @ViewBuilder placeholder: @escaping () -> Placeholder) {
    self.ref = ref
    self.placeholder = placeholder
  }

  var body: some View {
    Group {
      if loaded >= 0, let image = ThumbnailCache.image(for: ref) {
        Image(uiImage: image).resizable().scaledToFill()
      } else {
        placeholder()
      }
    }
    .loadsThumbnail(ref, bump: $loaded)
  }
}

/// A link preview card from the data the sender's core fetched.
struct LinkPreviewCard: View {
  let preview: LinkPreview
  /// In a chat bubble: tinted with the bubble's text colour instead of a card of its own.
  var isInBubble = false
  /// Bumped once the preview's picture is decoded, so the card draws it.
  @State private var imageLoaded = 0

  var body: some View {
    let content = VStack(alignment: .leading, spacing: 4) {
      if imageLoaded >= 0, let ref = preview.maybeImage, let image = ThumbnailCache.image(for: ref) {
        Image(uiImage: image).resizable().scaledToFit().frame(maxHeight: 160)
          .clipShape(RoundedRectangle(cornerRadius: 8))
      }
      if let site = preview.maybeSiteName {
        Text(site).font(.app(.caption)).foregroundStyle(muted)
      }
      if let title = preview.maybeTitle {
        Text(title).font(.app(.subheadline).weight(.semibold)).lineLimit(2)
      }
      if let description = preview.maybeDescription {
        Text(description).font(.app(.caption)).foregroundStyle(muted).lineLimit(3)
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .padding(10)
    .padding(.leading, 3)
    .background(isInBubble ? AnyShapeStyle(HierarchicalShapeStyle.primary.opacity(0.08)) : AnyShapeStyle(Theme.surface))
    .overlay(alignment: .leading) {
      Rectangle().fill(isInBubble ? AnyShapeStyle(HierarchicalShapeStyle.primary) : AnyShapeStyle(Theme.accent)).frame(width: 3)
    }
    .clipShape(RoundedRectangle(cornerRadius: 8))
    .loadsThumbnail(preview.maybeImage, bump: $imageLoaded)
    if let url = preview.maybeOpenableURL {
      Link(destination: url) { content }.buttonStyle(.plain)
    } else {
      content
    }
  }

  private var muted: AnyShapeStyle {
    isInBubble ? AnyShapeStyle(HierarchicalShapeStyle.secondary) : AnyShapeStyle(Theme.textMuted)
  }
}

/// The files a gallery reads at a time, and how many tiles before the end of what it holds the next
/// page is asked for (#2512).
private enum FilesPaging {
  static let pageSize = 60
  static let loadMoreAhead = 20
}

/// The files of a conversation or space as a gallery, newest first, a page at a time (#2512); tap
/// opens or downloads.
struct FilesGalleryView: View {
  /// Whose files it shows.
  enum Source: Hashable {
    case conversation(String)
    case space(String)

    /// The changes the gallery reads again after: a space's files span its conversations.
    var storeScope: StoreScope {
      switch self {
      case .conversation(let conversationId): .conversation(conversationId)
      case .space: .any
      }
    }
  }

  @Environment(AppModel.self) private var model
  let source: Source

  @State private var maybePage: FilePage?
  /// How many files the gallery reads: a page more each time the grid nears the end of them.
  @State private var limit = FilesPaging.pageSize
  @State private var maybePreviewURL: URL?
  @State private var maybeTextPreview: TextPreviewTarget?
  @State private var isPreviewRefused = false
  @State private var maybeViewing: PictureTarget?
  @State private var maybeVideo: FileInfo?

  private let columns = [GridItem(.adaptive(minimum: 110), spacing: 8)]

  init(conversation: ConversationItem) {
    source = .conversation(conversation.id)
  }

  init(spaceId: String) {
    source = .space(spaceId)
  }

  var body: some View {
    Group {
      if let page = maybePage, page.files.isEmpty {
        Text(emptyText).foregroundStyle(Theme.textMuted)
      } else {
        ScrollView {
          LazyVGrid(columns: columns, spacing: 8) {
            ForEach(Array((maybePage?.files ?? []).enumerated()), id: \.element.id) { entry in
              tile(entry.element)
                .onAppear { tileAppeared(at: entry.offset) }
            }
          }
          .padding()
        }
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background(Theme.background)
    .navigationTitle("files_title")
    .navigationBarTitleDisplayMode(.inline)
    // A store change (a download's progress or end) reads again only the files already shown; the
    // page carries no thumbnails, so this stays small however long the list grows. A conversation's
    // files only after a change that concerns it (#2533).
    .task(id: LoadKey(source: source, limit: limit)) {
      await model.storeChanges.follow(source.storeScope) { await load() }
    }
    .quickLookPreview($maybePreviewURL)
    .alert("video_unplayable", isPresented: $isPreviewRefused) { Button("done", role: .cancel) {} }
    .fullScreenCover(item: $maybeViewing) { target in PictureViewer(target: target) }
    .fullScreenCover(item: $maybeVideo) { video in VideoViewer(opened: video) }
    .fullScreenCover(item: $maybeTextPreview) { target in TextPreviewView(target: target) }
  }

  private struct LoadKey: Hashable {
    let source: Source
    let limit: Int
  }

  private var emptyText: LocalizedStringKey {
    switch source {
    case .conversation: return "files_empty"
    case .space: return "space_files_empty"
    }
  }

  /// The newest `limit` files; while the core can't answer, what shows stays.
  private func load() async {
    let maybeRead: FilePage?
    switch source {
    case .conversation(let conversation): maybeRead = await model.filesPage(conversationId: conversation, limit: limit)
    case .space(let space): maybeRead = await model.filesPage(spaceId: space, maxFiles: limit)
    }
    guard !Task.isCancelled else { return }
    if let read = maybeRead {
      maybePage = read
    } else if maybePage == nil {
      maybePage = FilePage(files: [], hasMore: false)
    }
  }

  /// Near the end of the files read so far: one more page, asked once the one before it came.
  private func tileAppeared(at index: Int) {
    guard let page = maybePage, page.hasMore, page.files.count >= limit,
      index >= page.files.count - FilesPaging.loadMoreAhead
    else { return }
    limit += FilesPaging.pageSize
  }

  private func tile(_ listed: FileInfo) -> some View {
    Button {
      Task { await open(listed) }
    } label: {
      VStack(alignment: .leading, spacing: 4) {
        GalleryThumbnail(file: listed, side: 110)
        Text(listed.fileName).font(.app(.caption)).lineLimit(1)
        Text(FileSizeText.format(listed.sizeBytes)).font(.app(.caption2)).foregroundStyle(Theme.textMuted)
        FileStateLine(file: listed)
      }
      .frame(width: 110, alignment: .leading)
    }
    .buttonStyle(.plain)
  }

  /// Opens a tile's file. The list carries no thumbnails (#2512), so a picture is read on its own
  /// first: its thumbnail decides whether the viewer opens it and shows while the original loads.
  private func open(_ listed: FileInfo) async {
    var file = listed
    if listed.isImage,
      let read = await model.file(conversationId: listed.conversation, messageId: listed.message, fileId: listed.fileId)
    {
      file = read
    }
    if file.isViewablePicture {
      maybeViewing = PictureTarget(file: file)
    } else if file.opensInVideoPlayer {
      maybeVideo = file
    } else if file.transfer.state == "local", let path = file.transfer.path {
      DownloadUse.mark(path)
      if TextPreviewKind.isPreviewable(fileName: file.fileName, mediaType: file.mediaType) {
        maybeTextPreview = TextPreviewTarget(path: path, fileName: file.fileName, mediaType: file.mediaType)
      } else {
        maybePreviewURL = VideoFileCheck.previewURL(path: path, mediaType: file.mediaType)
        isPreviewRefused = maybePreviewURL == nil
      }
    } else if file.transfer.state == "remote" || file.transfer.state == "failed" {
      await model.perform(.downloadFile(conversationId: file.conversation, messageId: file.message))
    }
  }
}

/// A gallery tile's picture (#2512): the list carries no thumbnails, so the tile reads its own file
/// when it shows and keeps the decoded picture in `ThumbnailCache`, not the bytes. A tile scrolled
/// past before its read ends is cancelled; one that comes back reads again only if the cache let
/// its picture go.
private struct GalleryThumbnail: View {
  @Environment(AppModel.self) private var model
  let file: FileInfo
  let side: CGFloat
  /// Bumped once the thumbnail is decoded, so the tile draws it.
  @State private var decoded = 0

  var body: some View {
    FileThumbnail(file: file, side: side)
      .id(decoded)
      .task(id: file.fileId) { await read() }
  }

  private func read() async {
    guard file.isImage || file.isVideo, ThumbnailCache.image(for: file) == nil else { return }
    guard
      let read = await model.file(conversationId: file.conversation, messageId: file.message, fileId: file.fileId),
      !Task.isCancelled, let core = try? await model.core(), await ThumbnailCache.load(read, core: core)
    else { return }
    decoded += 1
  }
}

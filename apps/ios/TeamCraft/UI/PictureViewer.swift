import ImageIO
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// The in-app image viewer (#240), over the conversation: the tapped picture at once from its
/// thumbnail, the original swapped in when it is here (fetched by itself or on "Load original",
/// Settings → Chats), with its progress, or "Try again" when it failed. Swipe through the pictures of
/// the message, or of the whole conversation; the ends don't wrap around. Pinch, double tap and pan
/// to zoom (the same limits as on every platform); a tap shows or hides the bars. Sender and time on
/// top; share and forward at the bottom.
struct PictureViewer: View {
  @Environment(AppModel.self) private var app
  @Environment(\.dismiss) private var dismiss
  @Environment(\.displayScale) private var displayScale
  @State private var model: PictureViewerModel
  @State private var isChromeShown = true
  /// The page that is zoomed in: it pans instead of turning the page.
  @State private var maybeZoomedKey: String?
  /// How far a vertical swipe has carried the picture; the viewer closes past a distance (#1999).
  @State private var swipeOffset: CGFloat = 0
  @State private var viewerHeight: CGFloat = 0
  @State private var maybeForwarding: ForwardTarget?
  /// How saving to Photos went, until the alert or the tick is dismissed (#2011).
  @State private var maybeSaveOutcome: PhotosSaver.Outcome?
  @State private var displayNames: [String: String] = [:]

  /// Starts a reply to the picture on screen; nil where the user can't reply.
  private let maybeOnReply: ((FileInfo) -> Void)?

  init(target: PictureTarget, maybeOnReply: ((FileInfo) -> Void)? = nil) {
    _model = State(initialValue: PictureViewerModel(target: target))
    self.maybeOnReply = maybeOnReply
  }

  var body: some View {
    @Bindable var model = model
    ZStack {
      // The backdrop fades with the swipe.
      Color.black.opacity(1 - swipeProgress).ignoresSafeArea()
      Group {
        if model.items.isEmpty {
          // The opened message is still being read: its thumbnail stands in.
          page(key: model.target.id, file: model.target.file)
        } else {
          pager(position: $model.currentKey)
        }
      }
      .offset(y: swipeOffset)
      .swipeDismiss(offset: $swipeOffset, extent: viewerHeight, isEnabled: maybeZoomedKey == nil) { dismiss() }
      if isChromeShown {
        chrome.transition(.opacity).opacity(1 - swipeProgress)
      }
    }
    // Clear, so the fading backdrop shows what is behind it.
    .presentationBackground(.clear)
    .animation(Motion.fast, value: isChromeShown)
    .environment(\.colorScheme, .dark)
    .statusBarHidden(!isChromeShown)
    .persistentSystemOverlays(isChromeShown ? .automatic : .hidden)
    .background {
      GeometryReader { proxy in
        Color.clear
          .onAppear {
            model.maxDecodePixels = PictureDecoder.maxPixels(screen: proxy.size, scale: displayScale)
            viewerHeight = proxy.size.height
          }
          .onChange(of: proxy.size) { _, size in viewerHeight = size.height }
      }
    }
    .task {
      displayNames = await app.displayNames()
      await model.load(app: app)
    }
    .task(id: app.changeCount) { await model.refresh(app: app) }
    // A shared retry round ran: an original that failed during an outage is asked for again (#1617).
    .onChange(of: app.pictureRetries.round) { Task { await model.refresh(app: app) } }
    .task(id: model.isDownloading) {
      // Download progress doesn't always come as a change: read it while it runs, on screen only.
      while model.isDownloading {
        try? await Task.sleep(for: .seconds(1))
        if Task.isCancelled { return }
        await model.refresh(app: app)
      }
    }
    .onChange(of: model.currentKey) { _, key in
      maybeZoomedKey = nil
      model.show(key)
      Task { await model.load(app: app) }
    }
    .onChange(of: model.isGone) { _, isGone in
      if isGone { dismiss() }
    }
    .sheet(item: $maybeForwarding) { target in
      ForwardSheet(
        fromConversationId: target.conversationId, messageId: target.messageId, maybeAttachmentId: target.fileId)
    }
    .photosSaveAlert($maybeSaveOutcome)
    .onChange(of: model.currentFile?.fileId) { _, _ in maybeSaveOutcome = nil }
  }

  private var swipeProgress: Double { SwipeDismiss.progress(offset: swipeOffset, extent: viewerHeight) }

  private func pager(position: Binding<String?>) -> some View {
    ScrollView(.horizontal) {
      LazyHStack(spacing: 0) {
        ForEach(model.items, id: \.key) { item in
          page(key: item.key, file: model.files[item.key])
            .containerRelativeFrame([.horizontal, .vertical])
            .id(item.key)
        }
      }
      .scrollTargetLayout()
    }
    .scrollTargetBehavior(.paging)
    .scrollPosition(id: position)
    .scrollIndicators(.hidden)
    .scrollDisabled(maybeZoomedKey != nil)
    .ignoresSafeArea()
  }

  /// One picture. Pages outside the window have no file yet: their thumbnail comes as they near.
  private func page(key: String, file maybeFile: FileInfo?) -> some View {
    let state = maybeFile == nil ? OriginalState.loading(nil) : model.originalState(key)
    return PicturePage(
      maybeFile: maybeFile,
      maybeOriginal: model.originals[key],
      // The pager prepares its neighbours: only the page on screen moves.
      isCurrent: model.currentKey.map { $0 == key } ?? true,
      state: state,
      maxZoom: model.maxZoom,
      doubleTapZoom: model.doubleTapZoom,
      onTap: { isChromeShown.toggle() },
      onZoomChange: { isZoomed in
        if isZoomed {
          maybeZoomedKey = key
        } else if maybeZoomedKey == key {
          maybeZoomedKey = nil
        }
      },
      onFetch: { Task { await model.fetchOriginal(key, app: app) } })
  }

  /// The bars over the picture, on a dark material so the picture stays visible under them.
  private var chrome: some View {
    VStack(spacing: 0) {
      topBar
      Spacer(minLength: 0)
      bottomBar
    }
  }

  private var topBar: some View {
    HStack(spacing: 4) {
      Button { dismiss() } label: {
        Image(systemName: "xmark").font(.app(.body).weight(.semibold)).frame(width: 44, height: 44)
      }
      .accessibilityLabel(Text("picture_close"))
      // Esc on a hardware keyboard closes the viewer (#2075).
      .keyboardShortcut(.cancelAction)
      VStack(alignment: .leading, spacing: 1) {
        if let name = senderName {
          Text(name).font(.app(.subheadline).weight(.semibold)).lineLimit(1)
        }
        if let date = sentDate {
          Text(date.formatted(date: .abbreviated, time: .shortened)).font(.app(.caption)).foregroundStyle(.secondary)
        }
      }
      .accessibilityElement(children: .combine)
      Spacer(minLength: 8)
      if let index = model.currentIndex, model.items.count > 1 {
        Text("picture_position \(index + 1) \(model.items.count)")
          .font(.app(.footnote).monospacedDigit())
          .foregroundStyle(.secondary)
          .padding(.trailing, 12)
      }
    }
    .foregroundStyle(.white)
    .padding(.horizontal, 4)
    .background(.ultraThinMaterial)
  }

  private var bottomBar: some View {
    HStack(spacing: 16) {
      if model.canSwitchScope {
        Picker("picture_scope", selection: scopeBinding) {
          Text("picture_scope_message").tag(MediaScope.album)
          Text("picture_scope_conversation").tag(MediaScope.conversation)
        }
        .pickerStyle(.segmented)
        .fixedSize()
      }
      Spacer(minLength: 0)
      if let url = localURL {
        ShareLink(item: url) {
          Image(systemName: "square.and.arrow.up").frame(width: 44, height: 44)
        }
        .accessibilityLabel(Text("picture_share"))
        if let file = model.currentFile, file.isImage || file.isVideo {
          Button {
            Task {
              if file.isLive {
                // The picture and its motion (#2181).
                let outcome = await PhotosSaver.save(picture: file, at: url, model: app)
                maybeSaveOutcome = outcome
                if outcome == .saved { UINotificationFeedbackGenerator().notificationOccurred(.success) }
              } else {
                await save(url, mediaType: file.mediaType)
              }
            }
          } label: {
            Image(systemName: maybeSaveOutcome == .saved ? "checkmark" : "square.and.arrow.down")
              .frame(width: 44, height: 44)
          }
          .accessibilityLabel(Text("picture_save_to_photos"))
        }
      }
      if let file = model.currentFile ?? (model.items.isEmpty ? model.target.file : nil) {
        if let reply = maybeOnReply {
          Button {
            reply(file)
            dismiss()
          } label: {
            Image(systemName: "arrowshape.turn.up.left").frame(width: 44, height: 44)
          }
          .accessibilityLabel(Text("reply"))
        }
        // The picture on screen: of an album only this one, a message with just it goes whole.
        Button {
          maybeForwarding = ForwardTarget(conversationId: file.conversation, messageId: file.message, fileId: file.fileId)
        } label: {
          Image(systemName: "arrowshape.turn.up.right").frame(width: 44, height: 44)
        }
        .accessibilityLabel(Text("picture_forward"))
      }
    }
    .foregroundStyle(.white)
    .padding(.horizontal, 12)
    .padding(.vertical, 4)
    .background(.ultraThinMaterial)
  }

  private var scopeBinding: Binding<MediaScope> {
    Binding(
      get: { model.scope },
      set: { scope in Task { await model.setScope(scope, app: app) } })
  }

  private var shownFile: FileInfo? { model.currentFile ?? model.target.file }

  private var senderName: String? {
    shownFile?.maybeSender.flatMap { displayNames[$0] } ?? shownFile?.importedAuthor?.standInName
  }

  private var sentDate: Date? {
    shownFile?.maybeSentAt.map { Date(timeIntervalSince1970: TimeInterval($0) / 1000) }
  }

  private func save(_ url: URL, mediaType: String) async {
    let outcome = await PhotosSaver.save(fileAt: url, mediaType: mediaType)
    maybeSaveOutcome = outcome
    if outcome == .saved { UINotificationFeedbackGenerator().notificationOccurred(.success) }
  }

  /// The downloaded original, to share (save to Photos, send elsewhere): the user's explicit choice.
  private var localURL: URL? {
    guard let file = model.currentFile, file.transfer.state == "local", let path = file.transfer.path else {
      return nil
    }
    return URL(fileURLWithPath: path)
  }
}

/// The namespace the chat's pictures and the viewer share, so the viewer can zoom out of the
/// picture that was tapped and back into it on close (#2012).
private struct PictureZoomNamespaceKey: EnvironmentKey {
  static let defaultValue: Namespace.ID? = nil
}

extension EnvironmentValues {
  var pictureZoomNamespace: Namespace.ID? {
    get { self[PictureZoomNamespaceKey.self] }
    set { self[PictureZoomNamespaceKey.self] = newValue }
  }
}

extension View {
  /// Marks a picture as where the viewer zooms from (iOS 18 and later; earlier, the viewer just covers).
  @ViewBuilder
  func pictureZoomSource(id: String, in namespace: Namespace.ID?) -> some View {
    if #available(iOS 18.0, *), let namespace {
      matchedTransitionSource(id: id, in: namespace)
    } else {
      self
    }
  }

  /// The viewer grows out of its source picture and shrinks back into it; without the iOS 18
  /// transition, or with Reduce Motion, the default presentation (a fade or a slide) stays.
  @ViewBuilder
  func pictureZoomTransition(id: String, in namespace: Namespace.ID, reduceMotion: Bool) -> some View {
    if #available(iOS 18.0, *), !reduceMotion {
      navigationTransition(.zoom(sourceID: id, in: namespace))
    } else {
      self
    }
  }
}

/// A picture to forward from the viewer.
private struct ForwardTarget: Identifiable {
  let conversationId: String
  let messageId: String
  let fileId: String

  var id: String { "\(messageId):\(fileId)" }
}

/// One page of the viewer: the original when it is here, else the thumbnail (softened when small),
/// with the original's progress, "Load original" or "Try again" over it.
private struct PicturePage: View {
  @Environment(\.accessibilityReduceMotion) private var isMotionReduced
  @Environment(\.scenePhase) private var scenePhase
  @AppStorage(AnimatedImagesSetting.key) private var animatedImages = AnimatedImagesSetting.fallback.rawValue
  @State private var animation = AnimationPlayer()
  @State private var playChoice = PlayChoice.unset
  /// A finger holds a Live Photo down (#2181): its motion plays meanwhile.
  @State private var isHeld = false
  /// Bumped once the thumbnail is decoded, so the page draws it.
  @State private var thumbnailLoaded = 0
  let maybeFile: FileInfo?
  let maybeOriginal: UIImage?
  let isCurrent: Bool
  let state: OriginalState
  let maxZoom: CGFloat
  let doubleTapZoom: CGFloat
  let onTap: () -> Void
  let onZoomChange: (Bool) -> Void
  let onFetch: () -> Void

  /// Thumbnails smaller than this are blurred while they stand in for the original.
  private static let sharpThumbnailPixels: CGFloat = 480

  var body: some View {
    ZStack(alignment: .bottom) {
      ZoomableImage(
        image: animation.maybeFrame ?? maybeOriginal ?? thumbnail, maxZoom: maxZoom, doubleTapZoom: doubleTapZoom, onTap: onTap,
        onZoomChange: onZoomChange,
        maybeOnHold: maybeFile?.isLive == true ? { isHeld = $0 } : nil
      )
      .blur(radius: isSoftened ? 12 : 0)
      .accessibilityLabel(Text(maybeFile?.fileName ?? ""))
      .accessibilityAddTraits(.isImage)
      // A Live Photo or Motion Photo (#2181): its badge plays the motion over the picture.
      if let file = maybeFile, file.isLive, isCurrent {
        LiveMotionOverlay(file: file, isHeld: isHeld, badgeAlignment: .bottomLeading, isFilling: false)
          .padding(.bottom, 96)
      }
      overlay.padding(.bottom, 96)
      if animation.maybeMoves == true {
        AnimationButton(isMoving: wantsToMove) { playChoice = wantsToMove ? .paused : .playing }
          .padding(.trailing, 8).padding(.bottom, 96)
          .frame(maxWidth: .infinity, alignment: .trailing)
      }
    }
    .task(id: motionTask) { await runMotion() }
    .loadsThumbnail(maybeFile?.thumbnail, bump: $thumbnailLoaded)
  }

  // MARK: Animated images (#201)

  private var wantsToMove: Bool {
    playChoice.wantsToMove(AnimatedImagesSetting.stored(animatedImages).effective(isMotionReduced: isMotionReduced))
  }

  /// A file that may hold an animation, once it is here. Other pictures stay plain images.
  private var maybeAnimationPath: String? {
    guard let file = maybeFile, file.transfer.state == "local",
      AnimationKind.mayMove(file.mediaType) || file.mediaType.lowercased().hasPrefix("image/png")
    else { return nil }
    return file.transfer.path
  }

  private struct MotionTask: Equatable {
    let maybePath: String?
    let isMoving: Bool
  }

  private var motionTask: MotionTask {
    MotionTask(maybePath: isCurrent ? maybeAnimationPath : nil, isMoving: isMoving)
  }

  private var isMoving: Bool { wantsToMove && isCurrent && scenePhase == .active }

  /// Cancelled when the page leaves the screen or the animation is to stop.
  private func runMotion() async {
    guard isCurrent, let path = maybeAnimationPath else { return }
    if isMoving {
      await animation.run(path: path, maxPixels: AnimationKind.viewerMaxPixels)
      if animation.hasEnded { playChoice = .paused }
    } else if animation.maybeMoves == nil {
      await animation.probe(path: path)
    }
  }

  private var thumbnail: UIImage? {
    // Read here so a thumbnail decoded for this page draws it.
    guard thumbnailLoaded >= 0 else { return nil }
    return maybeFile.flatMap(ThumbnailCache.image(for:))
  }

  private var isSoftened: Bool {
    guard maybeOriginal == nil, let image = thumbnail else { return false }
    return max(image.size.width, image.size.height) * image.scale < Self.sharpThumbnailPixels
  }

  @ViewBuilder
  private var overlay: some View {
    switch state {
    case .loading(let maybeProgress):
      Group {
        if let progress = maybeProgress {
          ProgressRing(progress: progress)
        } else {
          ProgressView().tint(.white)
        }
      }
      .frame(width: 28, height: 28)
      .padding(10)
      .background(.ultraThinMaterial, in: Circle())
      .accessibilityElement()
      .accessibilityLabel(Text("picture_loading"))
      .accessibilityValue(maybeProgress.map { Text($0, format: .percent.precision(.fractionLength(0))) } ?? Text(verbatim: ""))
    case .onRequest:
      Button(action: onFetch) {
        Label(loadLabel, systemImage: "arrow.down.circle")
          .font(.app(.subheadline).weight(.semibold))
          .padding(.horizontal, 14).padding(.vertical, 8)
          .background(.ultraThinMaterial, in: Capsule())
      }
      .foregroundStyle(.white)
    case .failed:
      VStack(spacing: 8) {
        Text("picture_load_failed").font(.app(.subheadline)).multilineTextAlignment(.center)
        Button("picture_try_again", action: onFetch)
          .font(.app(.subheadline).weight(.semibold))
          .buttonStyle(.borderedProminent)
      }
      .foregroundStyle(.white)
      .padding(14)
      .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    case .unreadable:
      Text("picture_unreadable").font(.app(.subheadline))
        .foregroundStyle(.white)
        .padding(.horizontal, 14).padding(.vertical, 8)
        .background(.ultraThinMaterial, in: Capsule())
    case .shown, .thumbnailOnly:
      EmptyView()
    }
  }

  private var loadLabel: String {
    guard let file = maybeFile else { return String(localized: "picture_load_original") }
    return String(localized: "picture_load_original_size \(FileSizeText.format(file.sizeBytes))")
  }
}

/// How far a download got, as a ring that fills clockwise from the top.
private struct ProgressRing: View {
  let progress: Double

  var body: some View {
    ZStack {
      Circle().stroke(Color.white.opacity(0.3), lineWidth: 3)
      Circle()
        .trim(from: 0, to: min(max(progress, 0), 1))
        .stroke(Color.white, style: StrokeStyle(lineWidth: 3, lineCap: .round))
        .rotationEffect(.degrees(-90))
        .animation(.linear(duration: 0.2), value: progress)
    }
    .padding(2)
  }
}

/// A picture that zooms and pans like Photos: pinch and double tap within the shared limits, soft
/// edges (it rubber-bands past them), centred while it is smaller than the screen. UIKit's scroll
/// view, because it already zooms around the fingers with momentum and bounce.
private struct ZoomableImage: UIViewRepresentable {
  let image: UIImage?
  let maxZoom: CGFloat
  let doubleTapZoom: CGFloat
  let onTap: () -> Void
  let onZoomChange: (Bool) -> Void
  /// A Live Photo's press and hold (#2181): true while a finger stays down, `nil` for other pictures.
  var maybeOnHold: ((Bool) -> Void)?

  func makeCoordinator() -> Coordinator { Coordinator(self) }

  func makeUIView(context: Context) -> ZoomingScrollView {
    let scroll = ZoomingScrollView()
    scroll.delegate = context.coordinator
    scroll.minimumZoomScale = 1
    scroll.maximumZoomScale = maxZoom
    scroll.bouncesZoom = true
    scroll.showsHorizontalScrollIndicator = false
    scroll.showsVerticalScrollIndicator = false
    scroll.contentInsetAdjustmentBehavior = .never
    scroll.decelerationRate = .fast
    let doubleTap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.doubleTapped(_:)))
    doubleTap.numberOfTapsRequired = 2
    scroll.addGestureRecognizer(doubleTap)
    let tap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.tapped))
    tap.require(toFail: doubleTap)
    scroll.addGestureRecognizer(tap)
    // Held down, a Live Photo moves (#2181). It runs beside pinch and pan, so a finger that holds and
    // then pans or a second one that pinches still zoom as before.
    let hold = UILongPressGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.held(_:)))
    hold.minimumPressDuration = 0.3
    hold.delegate = context.coordinator
    scroll.addGestureRecognizer(hold)
    scroll.show(image)
    return scroll
  }

  func updateUIView(_ scroll: ZoomingScrollView, context: Context) {
    context.coordinator.parent = self
    scroll.maximumZoomScale = maxZoom
    if scroll.imageView.image !== image { scroll.show(image) }
  }

  final class Coordinator: NSObject, UIScrollViewDelegate, UIGestureRecognizerDelegate {
    var parent: ZoomableImage
    private var wasZoomed = false

    init(_ parent: ZoomableImage) {
      self.parent = parent
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? {
      (scrollView as? ZoomingScrollView)?.imageView
    }

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
      (scrollView as? ZoomingScrollView)?.centerImage()
      let isZoomed = scrollView.zoomScale > 1.01
      if isZoomed != wasZoomed {
        wasZoomed = isZoomed
        parent.onZoomChange(isZoomed)
      }
    }

    @objc func tapped() {
      parent.onTap()
    }

    @objc func held(_ recognizer: UILongPressGestureRecognizer) {
      guard let onHold = parent.maybeOnHold else { return }
      switch recognizer.state {
      case .began: onHold(true)
      case .ended, .cancelled, .failed: onHold(false)
      default: break
      }
    }

    /// The hold only starts on a Live Photo, and never stops the scroll view's own gestures.
    func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
      parent.maybeOnHold != nil
    }

    func gestureRecognizer(
      _ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool {
      true
    }

    /// A fitted picture zooms in around the tap; a zoomed one goes back to fit.
    @objc func doubleTapped(_ recognizer: UITapGestureRecognizer) {
      guard let scroll = recognizer.view as? ZoomingScrollView else { return }
      if scroll.zoomScale > 1.01 {
        scroll.setZoomScale(1, animated: true)
        return
      }
      let point = recognizer.location(in: scroll.imageView)
      let zoom = min(parent.doubleTapZoom, scroll.maximumZoomScale)
      let size = CGSize(width: scroll.bounds.width / zoom, height: scroll.bounds.height / zoom)
      scroll.zoom(
        to: CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width, height: size.height),
        animated: true)
    }
  }
}

/// The scroll view of a page: its picture fitted into the bounds and centred.
private final class ZoomingScrollView: UIScrollView {
  let imageView = UIImageView()
  private var fittedBounds = CGSize.zero

  override init(frame: CGRect) {
    super.init(frame: frame)
    imageView.contentMode = .scaleAspectFit
    addSubview(imageView)
  }

  @available(*, unavailable)
  required init?(coder: NSCoder) {
    fatalError("not used from storyboards")
  }

  /// Shows `image`. The original replacing its thumbnail has the same shape: the zoom stays.
  func show(_ image: UIImage?) {
    let isSameShape = Self.ratio(of: imageView.image).map { old in
      Self.ratio(of: image).map { abs($0 - old) < 0.01 } ?? false
    } ?? false
    imageView.image = image
    if !isSameShape { fit() }
  }

  override func layoutSubviews() {
    super.layoutSubviews()
    if bounds.size != fittedBounds { fit() }
    centerImage()
  }

  func centerImage() {
    let horizontal = max(0, (bounds.width - contentSize.width) / 2)
    let vertical = max(0, (bounds.height - contentSize.height) / 2)
    contentInset = UIEdgeInsets(top: vertical, left: horizontal, bottom: vertical, right: horizontal)
  }

  private func fit() {
    fittedBounds = bounds.size
    setZoomScale(1, animated: false)
    guard let image = imageView.image, image.size.width > 0, image.size.height > 0, bounds.width > 0 else {
      imageView.frame = CGRect(origin: .zero, size: bounds.size)
      contentSize = bounds.size
      return
    }
    let scale = min(bounds.width / image.size.width, bounds.height / image.size.height)
    let size = CGSize(width: image.size.width * scale, height: image.size.height * scale)
    imageView.frame = CGRect(origin: .zero, size: size)
    contentSize = size
    centerImage()
  }

  private static func ratio(of image: UIImage?) -> CGFloat? {
    guard let image, image.size.height > 0 else { return nil }
    return image.size.width / image.size.height
  }
}

/// Opens the image viewer on a picture; set by the screens that show messages.
struct OpenPictureAction {
  let handler: (FileInfo) -> Void

  func callAsFunction(_ file: FileInfo) {
    handler(file)
  }
}

private struct OpenPictureKey: EnvironmentKey {
  static let defaultValue: OpenPictureAction? = nil
}

/// Opens the picture a reply quotes: the message's ID and the file's.
struct OpenQuotedPictureAction {
  let run: (String, String) -> Void

  func callAsFunction(_ messageId: String, _ fileId: String) { run(messageId, fileId) }
}

private struct OpenQuotedPictureKey: EnvironmentKey {
  static let defaultValue: OpenQuotedPictureAction? = nil
}

/// Jumps to the message a reply's text quote points at and flashes it (#2001): the message's ID.
struct OpenQuotedMessageAction {
  let run: (String) -> Void

  func callAsFunction(_ messageId: String) { run(messageId) }
}

private struct OpenQuotedMessageKey: EnvironmentKey {
  static let defaultValue: OpenQuotedMessageAction? = nil
}

/// What a long press on a picture of an album offers (#241).
struct ImageActions {
  /// Nil where the user can't reply here.
  let maybeReply: ((FileInfo) -> Void)?
  let forward: (FileInfo) -> Void
}

private struct ImageActionsKey: EnvironmentKey {
  static let defaultValue: ImageActions? = nil
}

extension EnvironmentValues {
  var openPicture: OpenPictureAction? {
    get { self[OpenPictureKey.self] }
    set { self[OpenPictureKey.self] = newValue }
  }

  var openQuotedPicture: OpenQuotedPictureAction? {
    get { self[OpenQuotedPictureKey.self] }
    set { self[OpenQuotedPictureKey.self] = newValue }
  }

  var openQuotedMessage: OpenQuotedMessageAction? {
    get { self[OpenQuotedMessageKey.self] }
    set { self[OpenQuotedMessageKey.self] = newValue }
  }

  var imageActions: ImageActions? {
    get { self[ImageActionsKey.self] }
    set { self[ImageActionsKey.self] = newValue }
  }
}

extension FileInfo {
  /// A picture the viewer opens: one with a thumbnail to show first, or one this phone can draw
  /// from the original (the sender's device made no thumbnail of an AVIF or HEIC).
  var isViewablePicture: Bool { isImage && (thumbnail != nil || drawsFromOriginal) }

  /// A picture without the sender's thumbnail that ImageIO can read: tiles draw it from the
  /// original once it is here. Any other format without a thumbnail stays a file row.
  var drawsFromOriginal: Bool {
    isImage && thumbnail == nil && PictureDecoding.canDecode(mediaType: mediaType)
  }
}

enum PictureDecoding {
  /// Whether ImageIO on this system reads `mediaType` (AVIF from iOS 16, HEIC natively).
  static func canDecode(mediaType: String) -> Bool {
    let essence = mediaType.split(separator: ";").first.map { $0.trimmingCharacters(in: .whitespaces).lowercased() }
    guard let essence, let type = UTType(mimeType: essence) else { return false }
    let readable = CGImageSourceCopyTypeIdentifiers() as? [String] ?? []
    return readable.contains(type.identifier)
  }

  /// The picture file decoded down to `maxPixel` on its longer side, upright: never full size.
  static func downsampled(path: String, maxPixel: CGFloat) -> UIImage? {
    let options = [kCGImageSourceShouldCache: false] as CFDictionary
    guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, options) else { return nil }
    let thumbnailOptions =
      [
        kCGImageSourceCreateThumbnailFromImageAlways: true,
        kCGImageSourceCreateThumbnailWithTransform: true,
        kCGImageSourceShouldCacheImmediately: true,
        kCGImageSourceThumbnailMaxPixelSize: maxPixel,
      ] as CFDictionary
    guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, thumbnailOptions) else { return nil }
    return UIImage(cgImage: image)
  }
}

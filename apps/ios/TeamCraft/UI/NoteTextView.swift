import SwiftUI
import UIKit

/// The text field of a block of the notes (#2361): a `UITextView`, since a `TextField` doesn't say
/// where its caret is, which the mention picker and the formatting need. It shows the block's formatting while the user
/// types, as attributes only (`ComposerStyler`), and grows with its text.
struct NoteTextView: UIViewRepresentable {
  let typing: NoteTyping
  /// `typing`'s text and block, passed so that a change of them updates the view.
  let text: String
  let block: CanvasBlockItem
  /// `typing.focusRequests`: one more brings the keyboard back.
  let focusRequests: Int

  @Environment(\.colorScheme) private var colorScheme
  @Environment(\.dynamicTypeSize) private var dynamicTypeSize

  /// An empty code block still shows where to type.
  private static let minWidth: CGFloat = 120

  func makeCoordinator() -> Coordinator { Coordinator(self) }

  func makeUIView(context: Context) -> UITextView {
    let view = UITextView()
    view.delegate = context.coordinator
    view.backgroundColor = .clear
    view.textContainerInset = .zero
    view.textContainer.lineFragmentPadding = 0
    // It grows with its text; the page scrolls.
    view.isScrollEnabled = false
    view.adjustsFontForContentSizeCategory = false
    view.accessibilityLabel = String(localized: "channel_notes_edit_block")
    view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
    view.text = typing.text
    view.selectedRange = NSRange(typing.selection)
    context.coordinator.focusRequests = focusRequests
    restyle(view)
    DispatchQueue.main.async { view.becomeFirstResponder() }
    return view
  }

  func updateUIView(_ view: UITextView, context: Context) {
    context.coordinator.parent = self
    if context.coordinator.focusRequests != focusRequests {
      context.coordinator.focusRequests = focusRequests
      DispatchQueue.main.async { view.becomeFirstResponder() }
    }
    // Not while the keyboard composes: that text is the keyboard's.
    guard view.markedTextRange == nil else { return }
    if !(view.text as NSString).isEqual(to: text) {
      let selection = typing.selection
      view.text = text
      view.selectedRange = NSRange(selection)
    }
    restyle(view)
  }

  func sizeThatFits(_ proposal: ProposedViewSize, uiView view: UITextView, context: Context) -> CGSize? {
    // A code block scrolls sideways and proposes no width: its lines don't wrap.
    let maybeWidth = proposal.width.flatMap { $0.isFinite ? $0 : nil }
    let fitting = view.sizeThatFits(
      CGSize(width: maybeWidth ?? .greatestFiniteMagnitude, height: .greatestFiniteMagnitude))
    return CGSize(width: maybeWidth ?? max(fitting.width, Self.minWidth), height: fitting.height)
  }

  private func restyle(_ view: UITextView) {
    let palette = ComposerPalette.app(font: font, text: textColor, colorScheme: colorScheme)
    ComposerStyler.apply(ChannelNotes.spans(block.runs, in: view.text), to: view.textStorage, palette: palette)
    view.typingAttributes = ComposerStyler.baseAttributes(palette)
  }

  /// The fonts and colors of `ChannelNoteBlock`.
  private var font: UIFont {
    switch block.kind {
    case .heading: .app(.title2, isBold: true)
    case .heading2: .app(.title3, isBold: true)
    case .heading3: .app(.headline, isBold: true)
    case .code: .monospacedSystemFont(ofSize: UIFont.preferredFont(forTextStyle: .callout).pointSize, weight: .regular)
    case .paragraph, .bullet, .numbered, .check, .quote, .file: .app(.body)
    }
  }

  private var textColor: Color {
    switch block.kind {
    case .quote: Theme.textMuted
    case .check: block.isChecked ? Theme.textMuted : Theme.text
    default: Theme.text
    }
  }

  @MainActor
  final class Coordinator: NSObject, UITextViewDelegate {
    var parent: NoteTextView
    var focusRequests = 0

    init(_ parent: NoteTextView) { self.parent = parent }

    func textViewDidChange(_ view: UITextView) {
      parent.typing.isComposing = view.markedTextRange != nil
      parent.typing.typed(view.text, caret: NSMaxRange(view.selectedRange))
    }

    func textViewDidChangeSelection(_ view: UITextView) {
      // While typing the selection moves before the text is reported.
      guard (view.text as NSString).isEqual(to: parent.typing.text) else { return }
      parent.typing.moved(to: view.selectedRange.location..<NSMaxRange(view.selectedRange))
    }
  }
}

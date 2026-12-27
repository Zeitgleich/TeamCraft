import SwiftUI

/// The formatting of the block the user types in (#2361): bold, italic, strikethrough, code and a
/// link, with the composer's buttons.
struct NoteFormatBar: View {
  let typing: NoteTyping
  @State private var maybeLinking: NoteLinkTarget?

  /// The composer's formats a page has too, as the page names them.
  private static let marks: [ComposerFormat: CanvasInlineMark] = [
    .bold: .bold, .italic: .italic, .strike: .strike, .code: .code,
  ]

  var body: some View {
    let format = typing.format
    let marks = typing.active(over: format.marks)
    let formats = ComposerFormatting.formats.filter { $0 == .link || Self.marks[$0] != nil }
    let active = formats.filter { shown in
      Self.marks[shown].map { marks.contains($0) } ?? (format.maybeLink != nil)
    }
    FormatBar(formats: formats, active: Set(active)) { chosen in
      if let mark = Self.marks[chosen] {
        typing.toggle(mark, over: format.marks)
      } else {
        maybeLinking = NoteLinkTarget(maybeCurrent: format.maybeLink, isCaret: typing.selection.isEmpty)
      }
    }
    .sheet(item: $maybeLinking, onDismiss: { typing.takeKeyboard() }) { target in
      NoteLinkSheet(target: target, typing: typing)
    }
  }
}

/// What the link sheet works on: the address of the link there, and whether only a caret is.
private struct NoteLinkTarget: Identifiable {
  let id = UUID()
  let maybeCurrent: String?
  let isCaret: Bool

  /// With text selected, or in a link, the text is there already.
  var asksForText: Bool { isCaret && maybeCurrent == nil }
}

/// The address of a link, with its text where none is selected; an address no page may link to is
/// refused at its field.
private struct NoteLinkSheet: View {
  let target: NoteLinkTarget
  let typing: NoteTyping

  @Environment(\.dismiss) private var dismiss
  @State private var label = ""
  @State private var address: String
  @State private var wasRefused = false
  @FocusState private var focused: Field?
  @AccessibilityFocusState private var accessibilityFocused: Field?

  private enum Field { case text, address }

  init(target: NoteLinkTarget, typing: NoteTyping) {
    self.target = target
    self.typing = typing
    _address = State(initialValue: target.maybeCurrent ?? "")
  }

  var body: some View {
    let maybeError: LocalizedStringKey? =
      wasRefused && canvasLinkAddress(typed: address) == nil ? "channel_notes_link_invalid" : nil
    NavigationStack {
      Form {
        if target.asksForText {
          Section {
            TextField("channel_notes_link_text", text: $label)
              .submitLabel(.next)
              .focused($focused, equals: .text)
              .onSubmit { focused = .address }
          } header: {
            Text("channel_notes_link_text")
          }
        }
        Section {
          TextField("channel_notes_link_address", text: $address)
            .keyboardType(.URL)
            .textContentType(.URL)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .submitLabel(.done)
            .focused($focused, equals: .address)
            .accessibilityFocused($accessibilityFocused, equals: .address)
            .fieldError(maybeError)
            .onSubmit { save() }
          FieldMessage(maybeError: maybeError)
        } header: {
          Text("channel_notes_link_address")
        }
        if target.maybeCurrent != nil {
          Section {
            Button("channel_notes_link_remove", role: .destructive) {
              typing.removeLink()
              dismiss()
            }
          }
        }
      }
      .navigationTitle(Text("composer_format_link"))
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button("cancel") { dismiss() } }
        ToolbarItem(placement: .confirmationAction) { Button("channel_notes_link_save") { save() }.fontWeight(.semibold) }
      }
      .onAppear { focused = target.asksForText ? .text : .address }
    }
    .presentationDetents([.medium, .large])
  }

  private func save() {
    guard let url = canvasLinkAddress(typed: address) else {
      wasRefused = true
      focused = .address
      accessibilityFocused = .address
      return
    }
    typing.setLink(url, label: label, hasLink: target.maybeCurrent != nil)
    dismiss()
  }
}

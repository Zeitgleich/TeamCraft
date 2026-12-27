import Observation
import SwiftUI

/// Editing a page of the notes on the phone (issue #2361, e2ee.md §4.11): the core's editor of the
/// page (the one desktop and web run) and the block the user types in. Every edit goes to the core in
/// order and comes back as the page with it; the core says when the edits of a burst of typing go out
/// (`flushAfterMs`), and they go out at once when the page is left or the app goes to the background.
@MainActor
@Observable
final class NotesEditor {
  /// `nil` for a page ID beyond the rules: the page then shows read-only.
  let maybeEditor: CanvasPageEditor?
  /// The block the user types in, and where the caret goes when it opens; `nil` while nobody types.
  private(set) var maybeFocus: CanvasFocusItem?
  /// The field of that block while it shows: what the bar above the keyboard offers mentions for.
  var maybeTyping: NoteTyping?
  private(set) var canUndo = false
  private(set) var canRedo = false
  /// Edits handed to the core whose answer hasn't come: a page read meanwhile may not have them yet.
  private(set) var inFlight = 0
  /// Why the last edit failed, shown under the page until the next one goes through.
  private(set) var maybeFailure: LocalizedStringKey?
  /// The page after each edit.
  var onPage: (CanvasPageItem) -> Void = { _ in }

  @ObservationIgnored private let model: AppModel
  /// The last queued piece of work: each waits for the one before, so edits reach the core in order.
  @ObservationIgnored private var maybeTail: Task<Void, Never>?
  @ObservationIgnored private var maybeFlush: Task<Void, Never>?

  init(model: AppModel, conversationId: String, pageId: String?) {
    self.model = model
    maybeEditor = try? CanvasPageEditor(conversationId: conversationId, maybePageId: pageId)
  }

  func edit(_ edit: CanvasEdit) {
    guard let editor = maybeEditor else { return }
    inFlight += 1
    enqueue { [self] in
      do {
        let outcome = try await model.canvasEdit(editor, edit)
        inFlight -= 1
        maybeFailure = nil
        onPage(outcome.page)
        canUndo = outcome.canUndo
        canRedo = outcome.canRedo
        if let focus = outcome.maybeFocus { maybeFocus = focus }
        scheduleFlush(outcome.flushAfterMs)
      } catch {
        inFlight -= 1
        maybeFailure = AppFailure(CoreFailure(error)).message
      }
    }
  }

  /// Reads the page and hands it over in order with the edits: a read that started before an edit
  /// and ended after its answer would bring the older text back into the field.
  func refresh(_ editor: CanvasPageEditor) async -> CanvasPageItem? {
    let previous = maybeTail
    let reading = Task { @MainActor in
      await previous?.value
      let maybeRead = await model.canvasEditorPage(editor)
      if let page = maybeRead { onPage(page) }
      return maybeRead
    }
    maybeTail = Task { @MainActor in _ = await reading.value }
    return await reading.value
  }

  /// The user taps a block to type in it, the caret at its end.
  func startEditing(_ blockId: String, caret: Int) {
    maybeFocus = CanvasFocusItem(blockId: blockId, caret: UInt32(max(caret, 0)))
  }

  /// Done typing: the waiting edits go out now.
  func stopEditing() {
    maybeFocus = nil
    flushNow()
  }

  func flushNow() {
    guard let editor = maybeEditor else { return }
    maybeFlush?.cancel()
    enqueue { [self] in await flush(editor) }
  }

  /// The page is left: the waiting edits go out and the core lets go of the editor, after the
  /// edits still on their way.
  func close() {
    guard let editor = maybeEditor else { return }
    maybeFlush?.cancel()
    let model = model
    enqueue {
      // Nothing to tell: the sheet is gone; an edit that didn't go out is in the core's outbox or lost
      // with the editor, as on desktop when its view closes.
      try? await model.closeCanvasEditor(editor)
    }
  }

  private func scheduleFlush(_ maybeAfterMs: UInt32?) {
    guard let editor = maybeEditor else { return }
    maybeFlush?.cancel()
    guard let afterMs = maybeAfterMs else { return }
    maybeFlush = Task { [weak self] in
      try? await Task.sleep(for: .milliseconds(Int(afterMs)))
      guard !Task.isCancelled, let self else { return }
      self.enqueue { [self] in await self.flush(editor) }
    }
  }

  private func flush(_ editor: CanvasPageEditor) async {
    do {
      try await model.flushCanvasEdits(editor)
    } catch {
      maybeFailure = AppFailure(CoreFailure(error)).message
    }
  }

  private func enqueue(_ work: @escaping @MainActor () async -> Void) {
    let previous = maybeTail
    maybeTail = Task { @MainActor in
      await previous?.value
      await work()
    }
  }
}

/// The text of the block the user types in. It is the user's while they type; a change of the block
/// from elsewhere (another member) is taken in once the own edits got their answer.
@MainActor
@Observable
final class NoteTyping {
  private(set) var block: CanvasBlockItem
  private(set) var text: String
  /// What is selected in `text` (UTF-16 units); empty at a caret.
  private(set) var selection: Range<Int>
  /// Formatting switched on or off at the caret, for the text typed next; gone once the caret moves.
  private(set) var picked: [CanvasInlineMark: Bool] = [:]
  /// Counts the times the field takes the keyboard back, after a sheet that had it.
  private(set) var focusRequests = 0
  /// While the keyboard composes (Japanese, Chinese, Korean) its text isn't replaced.
  @ObservationIgnored var isComposing = false

  /// The block's text as the own edits left it: what the next one starts from.
  @ObservationIgnored private var synced: String
  /// The core puts text in (a mention, a link) and its answer says where the caret goes.
  private(set) var awaitsCaret = false
  @ObservationIgnored private let send: (CanvasEdit) -> Void

  init(block: CanvasBlockItem, caret: Int, send: @escaping (CanvasEdit) -> Void) {
    self.block = block
    let shown = ChannelNotes.plain(block.runs)
    text = shown
    synced = shown
    let place = min(max(caret, 0), shown.utf16.count)
    selection = place..<place
    self.send = send
  }

  /// The caret, or the end of the selection.
  var caret: Int { selection.upperBound }

  /// The name being typed after an `@`, and where the `@` is.
  var maybeMentionQuery: (query: String, start: UInt32)? {
    guard block.kind != .code, !awaitsCaret, selection.isEmpty else { return nil }
    return ChannelNotes.mentionQuery(text, caret: caret, runs: block.runs)
  }

  /// The formatting and the link at the selection, as the page has them.
  var format: CanvasFormatItem {
    canvasFormatAt(
      runs: block.runs, text: text, start: UInt32(selection.lowerBound), end: UInt32(selection.upperBound))
  }

  func moved(to selection: Range<Int>) {
    guard self.selection != selection else { return }
    self.selection = selection
    picked = [:]
  }

  func takeKeyboard() { focusRequests += 1 }

  /// The user typed: Return splits the block (in code it is a line break).
  func typed(_ next: String, caret: Int) {
    selection = caret..<caret
    text = next
    guard next != synced else { return }
    awaitsCaret = false
    let marks = CanvasInlineMark.ordered.compactMap { mark in
      picked[mark].map { CanvasMarkChange(mark: mark, isOn: $0) }
    }
    picked = [:]
    if block.kind != .code, let lineBreak = next.firstIndex(where: \.isNewline) {
      // The first line break splits the block; further ones (a paste) become spaces.
      let split = next[..<lineBreak].utf16.count
      var joined = next
      joined.remove(at: lineBreak)
      joined = String(joined.map { $0.isNewline ? " " : $0 })
      send(.enter(blockId: block.id, base: synced, text: joined, caret: UInt32(split)))
      synced = joined
      text = joined
      selection = split..<split
      return
    }
    send(.type(blockId: block.id, base: synced, text: next, marks: marks))
    synced = next
  }

  /// The user picked a member for the `@` they type.
  func mention(_ userId: String) {
    guard let typed = maybeMentionQuery else { return }
    awaitsCaret = true
    send(
      .mention(
        blockId: block.id, base: synced, text: text, start: typed.start, caret: UInt32(caret), userId: userId))
  }

  /// What the buttons show as on: the formatting of the text there (`inText`) and what was picked over it.
  func active(over inText: [CanvasInlineMark]) -> Set<CanvasInlineMark> {
    Set(CanvasInlineMark.ordered.filter { picked[$0] ?? inText.contains($0) })
  }

  /// A formatting button: formats the selection, or with only a caret what is typed next.
  func toggle(_ mark: CanvasInlineMark, over inText: [CanvasInlineMark]) {
    guard selection.isEmpty else {
      send(
        .toggleMark(
          blockId: block.id, base: synced, text: text, start: UInt32(selection.lowerBound),
          end: UInt32(selection.upperBound), mark: mark))
      return
    }
    let isOn = !(picked[mark] ?? inText.contains(mark))
    // Back to what the text there has anyway: nothing picked.
    picked[mark] = isOn == inText.contains(mark) ? nil : isOn
  }

  /// Links the selection, or puts `label` in at the caret; without one the link there gets the new
  /// address.
  func setLink(_ url: String, label: String, hasLink: Bool) {
    awaitsCaret = selection.isEmpty && !hasLink
    send(
      .setLink(
        blockId: block.id, base: synced, text: text, start: UInt32(selection.lowerBound),
        end: UInt32(selection.upperBound), url: url, label: label))
  }

  func removeLink() {
    send(
      .removeLink(
        blockId: block.id, base: synced, text: text, start: UInt32(selection.lowerBound),
        end: UInt32(selection.upperBound)))
  }

  /// The page's block now; `focusCaret` is where the core's last edit put the caret.
  func follow(_ block: CanvasBlockItem, inFlight: Int, focusCaret: Int) {
    self.block = block
    guard inFlight == 0, !isComposing else { return }
    let shown = ChannelNotes.plain(block.runs)
    if shown != synced, text == synced {
      let old = synced
      let place = { (at: Int) in
        let moved = self.awaitsCaret ? focusCaret : Int(canvasCaretAfter(old: old, new: shown, caret: UInt32(at)))
        return min(max(moved, 0), shown.utf16.count)
      }
      let start = place(selection.lowerBound)
      let end = max(place(selection.upperBound), start)
      synced = shown
      text = shown
      selection = start..<end
    }
    awaitsCaret = false
  }
}

extension CanvasInlineMark {
  /// In the order of the buttons.
  static let ordered: [CanvasInlineMark] = [.bold, .italic, .strike, .code]
}

extension AppModel {
  /// The page an editor shows, with its own edits not sent yet (#2361); `nil` when the core can't answer.
  func canvasEditorPage(_ editor: CanvasPageEditor) async -> CanvasPageItem? {
    try? await core().canvasEditorPage(editor: editor)
  }

  /// Makes an edit on the editor's page: the page with it, and when to send the waiting edits.
  func canvasEdit(_ editor: CanvasPageEditor, _ edit: CanvasEdit) async throws -> CanvasEditOutcome {
    try await core().canvasEdit(editor: editor, edit: edit)
  }

  /// Sends the edits waiting in the editor: typing paused, or the page is left.
  func flushCanvasEdits(_ editor: CanvasPageEditor) async throws {
    try await core().flushCanvasEdits(editor: editor)
  }

  /// The page is left: the editor's waiting edits go out and the core lets go of it.
  func closeCanvasEditor(_ editor: CanvasPageEditor) async throws {
    try await core().closeCanvasEditor(editor: editor)
  }

  /// A page's versions as this device holds them, newest first; `nil` when the core can't answer.
  func canvasVersions(_ conversationId: String, pageId: String?) async -> [CanvasVersionItem]? {
    try? await core().canvasVersions(conversationId: conversationId, maybePageId: pageId)
  }

  /// The page as it was at `version`; `nil` when this device no longer has that version or the core
  /// can't answer.
  func canvasVersionPage(_ conversationId: String, pageId: String?, version: CanvasVersionKey) async
    -> [CanvasBlockItem]?
  {
    // `try?` flattens the core's optional: a failure reads as "not on this device".
    try? await core().canvasVersionPage(conversationId: conversationId, maybePageId: pageId, version: version)
  }
}

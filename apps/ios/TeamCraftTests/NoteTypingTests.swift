import XCTest

@testable import TeamCraft

/// Typing in a block of the notes and mentioning members in it (issue #2361).
@MainActor
final class NoteTypingTests: XCTestCase {
  private var sent: [CanvasEdit] = []

  func testReturnSplitsTheBlockAndFurtherLineBreaksBecomeSpaces() {
    let typing = self.typing("one")
    typing.typed("one\ntwo\nthree", caret: 13)
    XCTAssertEqual(sent, [.enter(blockId: "b", base: "one", text: "onetwo three", caret: 3)])
    XCTAssertEqual(typing.text, "onetwo three")
    XCTAssertEqual(typing.caret, 3)
  }

  func testAPickedMemberGoesInPlaceOfWhatWasTyped() {
    let typing = self.typing("ask ")
    typing.typed("ask @bo", caret: 7)
    XCTAssertEqual(typing.maybeMentionQuery?.query, "bo")

    typing.mention("2")

    XCTAssertEqual(
      sent.last, .mention(blockId: "b", base: "ask @bo", text: "ask @bo", start: 4, caret: 7, userId: "2"))
    // Not offered again until the answer is here.
    XCTAssertNil(typing.maybeMentionQuery)

    let runs = [run("ask "), run("@Bob Example", maybeMention: "2"), run(" ")]
    typing.follow(block(runs), inFlight: 0, focusCaret: 17)
    XCTAssertEqual(typing.text, "ask @Bob Example ")
    XCTAssertEqual(typing.caret, 17)
  }

  func testNothingIsOfferedInAMentionOrInCode() {
    let mention = NoteTyping(block: block([run("@Bob Example", maybeMention: "2")]), caret: 3) { _ in }
    XCTAssertNil(mention.maybeMentionQuery)
    let code = NoteTyping(block: block([run("@bo")], kind: .code), caret: 3) { _ in }
    XCTAssertNil(code.maybeMentionQuery)
  }

  func testAnotherMembersTypingIsTakenInOnceTheOwnEditsAreAnswered() {
    let typing = self.typing("two")
    typing.follow(block([run("one two")]), inFlight: 1, focusCaret: 0)
    XCTAssertEqual(typing.text, "two")
    typing.follow(block([run("one two")]), inFlight: 0, focusCaret: 0)
    XCTAssertEqual(typing.text, "one two")
    // The caret stays behind "two".
    XCTAssertEqual(typing.caret, 7)
  }

  func testFormattingMovesWithTheTyping() {
    let runs = [run("ask "), run("@Bob", maybeMention: "2")]
    let spans = ChannelNotes.spans(runs, in: "I ask @Bob")
    XCTAssertEqual(spans, [ComposerSpan(start: 6, end: 10, kind: .mention)])
  }

  private func typing(_ text: String) -> NoteTyping {
    NoteTyping(block: block([run(text)]), caret: text.utf16.count) { [weak self] in self?.sent.append($0) }
  }

  private func block(_ runs: [CanvasRunItem], kind: CanvasBlockKind = .paragraph) -> CanvasBlockItem {
    CanvasBlockItem(id: "b", kind: kind, runs: runs, isChecked: false, number: 0, maybeFile: nil)
  }

  private func run(_ text: String, maybeMention: String? = nil) -> CanvasRunItem {
    CanvasRunItem(
      text: text, isBold: false, isItalic: false, isStrike: false, isCode: false, maybeLink: nil,
      maybeMention: maybeMention)
  }
}

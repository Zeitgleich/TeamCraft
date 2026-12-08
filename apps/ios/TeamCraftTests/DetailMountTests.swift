import XCTest

@testable import TeamCraft

/// #2685: on a phone the chat list's detail column is pushed and popped. Content put into the
/// popped column is counted as gone by SwiftUI while it is on screen, so it waits for the column.
final class DetailMountTests: XCTestCase {
  private enum Key: Equatable {
    case nothing
    case conversation(Int)
  }

  func testAColumnThatWasToldNothingShowsItsContent() {
    var mount = DetailMount<Key>()
    XCTAssertTrue(mount.shows(.nothing))
    XCTAssertFalse(mount.changed(to: .conversation(1)))
    XCTAssertTrue(mount.shows(.conversation(1)))
  }

  func testAConversationPickedAfterTheWayBackWaitsForTheColumn() {
    var mount = DetailMount<Key>()
    mount.appeared(showing: .nothing)
    XCTAssertFalse(mount.changed(to: .conversation(1)))
    // Back to the list: nothing is picked, then the column goes.
    XCTAssertFalse(mount.changed(to: .nothing))
    mount.disappeared()
    XCTAssertTrue(mount.shows(.nothing))

    XCTAssertTrue(mount.changed(to: .conversation(2)), "it waits")
    XCTAssertFalse(mount.shows(.conversation(2)))
    mount.appeared(showing: .conversation(2))
    XCTAssertTrue(mount.shows(.conversation(2)))
  }

  func testWhatIsInStaysWhileTheColumnIsCovered() {
    var mount = DetailMount<Key>()
    mount.appeared(showing: .conversation(1))
    mount.disappeared()
    XCTAssertTrue(mount.shows(.conversation(1)))
    XCTAssertFalse(mount.changed(to: .conversation(1)), "the same content doesn't wait")
    mount.appeared(showing: .conversation(1))
    XCTAssertTrue(mount.shows(.conversation(1)))
  }

  func testContentThatWaitedTooLongGoesInAnyway() {
    var mount = DetailMount<Key>()
    mount.appeared(showing: .nothing)
    mount.disappeared()
    XCTAssertTrue(mount.changed(to: .conversation(1)))
    mount.waitedOut(for: .conversation(1))
    XCTAssertTrue(mount.shows(.conversation(1)))
    // Another conversation picked meanwhile waits for its own turn.
    XCTAssertTrue(mount.changed(to: .conversation(2)))
    XCTAssertFalse(mount.shows(.conversation(2)))
  }

  func testAWaitThatEndsAfterTheColumnAppearedChangesNothing() {
    var mount = DetailMount<Key>()
    mount.appeared(showing: .nothing)
    mount.disappeared()
    XCTAssertTrue(mount.changed(to: .conversation(1)))
    mount.appeared(showing: .conversation(2))
    mount.waitedOut(for: .conversation(1))
    XCTAssertEqual(mount.maybeMounted, .conversation(2))
  }
}

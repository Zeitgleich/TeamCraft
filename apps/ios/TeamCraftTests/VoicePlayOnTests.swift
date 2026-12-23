import XCTest

@testable import TeamCraft

/// Which message follows is the core's rule (`voice::next_voice_to_play`, tested there).
final class VoicePlayOnTests: XCTestCase {
  func testPlaysTheMessageTheRulePicksAfterTheEndedOne() throws {
    let first = try voice(message: "1")
    let last = try voice(message: "3")
    let queue = [
      VoiceEntry(follower: .played, maybeFile: first),
      VoiceEntry(follower: .other, maybeFile: nil),
      VoiceEntry(follower: .unplayed, maybeFile: last),
    ]
    var asked: [VoiceFollower] = []
    let next = nextVoice(in: queue, after: "1") { after in
      asked = after
      return 1
    }
    XCTAssertEqual(next, last)
    XCTAssertEqual(asked, [.other, .unplayed])
    XCTAssertNil(nextVoice(in: queue, after: "1") { _ in nil })
    XCTAssertNil(nextVoice(in: queue, after: "9") { _ in 0 })
  }

  func testTheCoresRulePlaysOnPastPlainMessagesToAnUnplayedOne() throws {
    let first = try voice(message: "1")
    let last = try voice(message: "3")
    let queue = [
      VoiceEntry(follower: .played, maybeFile: first),
      VoiceEntry(follower: .other, maybeFile: nil),
      VoiceEntry(follower: .unplayed, maybeFile: last),
    ]
    XCTAssertEqual(nextVoice(in: queue, after: "1"), last)
  }

  private func voice(message: String) throws -> FileInfo {
    let json = """
      {"conversation":"1","message":"\(message)","file_id":"f","file_name":"v.ogg","media_type":"audio/ogg",
       "size_bytes":1,"transfer":{"state":"local"},"maybe_waveform":[8]}
      """
    return try XCTUnwrap(Wire.decode(FileInfo.self, from: json))
  }
}

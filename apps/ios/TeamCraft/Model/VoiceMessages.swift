import AVFoundation
import Foundation
import MediaPlayer
import Observation
import UIKit

/// Voice messages (#204). Recording goes through the core (`VoiceRecording` of teamcraft-ffi: the
/// microphone, Opus in Ogg, written to the private takes folder); the app asks for the permission,
/// owns the audio session and stops a recording on a call, the background or the lock. A take is
/// never sent by itself: the user sends or discards it. A voice message is an ordinary encrypted
/// attachment whose length and waveform travel inside the message.
///
/// Playback: AVFoundation reads neither Ogg nor WebM, so the core decodes such a message into a WAV
/// file in the private playback folder, which lives only while the player holds it.

/// The private folders of voice messages, in the caches (not in backups), emptied at every start: a
/// take left by a crash or a killed app is never sent.
enum VoiceFolders {
  static var takes: URL { prepared("voice-takes") }
  static var playback: URL { prepared("voice-playback") }

  /// Empties both folders: at start (takes left by a killed app) and at sign-out.
  static func clearAll() {
    for folder in [takes, playback] {
      let entries = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
      for entry in entries { try? FileManager.default.removeItem(at: entry) }
    }
  }

  private static func prepared(_ name: String) -> URL {
    var url = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
      .appendingPathComponent(name, isDirectory: true)
    try? FileManager.default.createDirectory(
      at: url, withIntermediateDirectories: true,
      attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication])
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try? url.setResourceValues(values)
    return url
  }
}

/// The speeds a voice message plays at; the choice is remembered on the device.
enum VoiceSpeed: String, CaseIterable, Sendable {
  case normal = "1"
  case oneAndHalf = "1.5"
  case double = "2"

  static let key = "voice_speed"

  var rate: Float {
    switch self {
    case .normal: return 1
    case .oneAndHalf: return 1.5
    case .double: return 2
    }
  }

  /// What a press on the speed button goes to.
  var next: VoiceSpeed {
    switch self {
    case .normal: return .oneAndHalf
    case .oneAndHalf: return .double
    case .double: return .normal
    }
  }

  /// The button's text: a number, the same in every language.
  var label: String { "\(rawValue)×" }

  static func stored(_ raw: String) -> VoiceSpeed { VoiceSpeed(rawValue: raw) ?? .normal }
}

/// What a finger held on the record button does when it lets go: send, cancel (slid to the left)
/// or keep recording hands-free (slid up).
enum VoiceHoldGesture {
  /// Held this long, a press records; shorter is a tap (hands-free recording).
  static let holdDelay = Duration.milliseconds(250)
  static let cancelDistance: CGFloat = 100
  static let lockDistance: CGFloat = 70

  enum Outcome: Equatable {
    case send
    case cancel
    case lock
  }

  static func outcome(translation: CGSize) -> Outcome {
    let up = -translation.height
    let left = -translation.width
    if up >= lockDistance && up > left { return .lock }
    if left >= cancelDistance { return .cancel }
    return .send
  }
}

/// A finished take, waiting for the user to send or discard it.
struct VoiceTake: Equatable {
  let path: String
  let durationMs: Int64
  let waveform: [UInt8]
  let maybeStop: VoiceStop?
}

/// The app's one voice recording; a take belongs to the composer that recorded it.
@MainActor
@Observable
final class VoiceRecorder {
  static let shared = VoiceRecorder()
  /// The explanation before the system's first microphone question was shown.
  static let explainedKey = "voice_microphone_explained"
  /// Recent levels the recording bar draws.
  static let shownLevels = 32

  enum Refusal: Equatable {
    /// The microphone permission is refused: Settings has the switch.
    case permission
    /// The microphone didn't start (busy, gone).
    case failed
  }

  enum Phase: Equatable {
    case idle
    /// Before the system asks for the microphone the first time: what it is for.
    case explaining
    /// The microphone opens.
    case starting(isLocked: Bool)
    case recording(isLocked: Bool)
    case finishing
    case review(VoiceTake)
    case refused(Refusal)
  }

  private(set) var phase = Phase.idle
  /// The composer (conversation and thread) the recording or take is for.
  private(set) var maybeOwner: String?
  private(set) var elapsedMs: Int64 = 0
  private(set) var recentLevels: [Float] = []

  @ObservationIgnored private var maybeRecording: VoiceRecording?
  @ObservationIgnored private var maybePoll: Task<Void, Never>?
  @ObservationIgnored private var maybeMaxSeconds: UInt32?
  @ObservationIgnored private var hasAudioSession = false
  @ObservationIgnored private var interruptionObserver: NSObjectProtocol?

  private init() {
    // A phone call or another app taking the audio stops the recording; the take stays.
    interruptionObserver = NotificationCenter.default.addObserver(
      forName: AVAudioSession.interruptionNotification, object: nil, queue: .main
    ) { notification in
      let raw = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
      guard raw == AVAudioSession.InterruptionType.began.rawValue else { return }
      MainActor.assumeIsolated { VoiceRecorder.shared.interrupt(.call) }
    }
  }

  /// What the composer of `owner` shows.
  func phase(for owner: String) -> Phase {
    maybeOwner == owner ? phase : .idle
  }

  /// Another composer has a recording or a take: this one can't start one.
  func isBusy(elsewhereThan owner: String) -> Bool {
    maybeOwner != nil && maybeOwner != owner && phase != .idle
  }

  /// The record button: the explanation the first time, then the system's question, then the
  /// recording. `isLocked`: hands-free (a tap) instead of held.
  func begin(owner: String, maxSeconds: UInt32, isLocked: Bool) async {
    guard !isBusy(elsewhereThan: owner), phase == .idle || isRefusal else { return }
    maybeOwner = owner
    maybeMaxSeconds = maxSeconds
    switch AVAudioApplication.shared.recordPermission {
    case .granted:
      await start(maxSeconds: maxSeconds, isLocked: isLocked)
    case .denied:
      phase = .refused(.permission)
    default:
      if UserDefaults.standard.bool(forKey: Self.explainedKey) {
        await askAndStart()
      } else {
        phase = .explaining
      }
    }
  }

  /// "Continue" under the explanation: the system's question, then a hands-free recording.
  func askAndStart() async {
    UserDefaults.standard.set(true, forKey: Self.explainedKey)
    guard await AVAudioApplication.requestRecordPermission() else {
      phase = .refused(.permission)
      return
    }
    await start(maxSeconds: maybeMaxSeconds ?? VoiceMessagePolicy.fallback.maxSeconds, isLocked: true)
  }

  /// A held recording goes on hands-free.
  func lock() {
    switch phase {
    case .starting: phase = .starting(isLocked: true)
    case .recording: phase = .recording(isLocked: true)
    default: break
    }
  }

  /// A held recording (or its microphone opening) shows in place of the text field, beside the
  /// button the finger holds.
  func isHeld(by owner: String) -> Bool {
    switch phase(for: owner) {
    case .starting(isLocked: false), .recording(isLocked: false): return true
    default: return false
    }
  }

  /// The composer shows the recording bar instead of its row.
  func showsBar(for owner: String) -> Bool {
    switch phase(for: owner) {
    case .idle, .starting(isLocked: false), .recording(isLocked: false): return false
    default: return true
    }
  }

  /// Stops the recording and shows the take. `reason`: why the app stopped it, when the user didn't.
  func finish(reason: VoiceStop? = nil) async {
    guard case .recording = phase, let recording = maybeRecording else { return }
    phase = .finishing
    stopPolling()
    maybeRecording = nil
    let result: Result<VoiceTakeInfo, Error>
    do {
      result = .success(try await recording.finish(maybeReason: reason))
    } catch {
      result = .failure(error)
    }
    endAudioSession()
    switch result {
    case .success(let take):
      phase = .review(
        VoiceTake(
          path: take.path, durationMs: Int64(take.durationMs), waveform: [UInt8](take.waveform),
          maybeStop: take.maybeStop))
    case .failure:
      // Nothing recorded (stopped at once): nothing to show.
      reset()
    }
  }

  /// The app stopped a recording (a call, the background, the lock, leaving the conversation).
  func interrupt(_ reason: VoiceStop, owner maybeOnlyOwner: String? = nil) {
    if let owner = maybeOnlyOwner, owner != maybeOwner { return }
    switch phase {
    case .recording:
      Task { await finish(reason: reason) }
    case .starting:
      // The microphone is still opening: nothing recorded yet, nothing to keep.
      discard()
    case .explaining, .refused:
      // Nothing recorded yet: the question goes.
      if reason == .left { reset() }
    default:
      break
    }
  }

  /// Discards the recording or the take.
  func discard() {
    stopPolling()
    if let recording = maybeRecording {
      maybeRecording = nil
      Task { await recording.cancel() }
    }
    if case .review(let take) = phase {
      VoicePlayer.shared.forgetTake(path: take.path)
      try? FileManager.default.removeItem(atPath: take.path)
    }
    endAudioSession()
    reset()
  }

  /// The take of `owner` as a file to send: finished first if still recording, then moved into the
  /// uploads folder (the core reads it there while it encrypts and uploads it). `nil` when there is
  /// none.
  func takeForSending(owner: String, importer: AttachmentImporter) async throws -> PickedFile? {
    guard maybeOwner == owner else { return nil }
    if case .recording = phase { await finish() }
    guard case .review(let take) = phase else { return nil }
    VoicePlayer.shared.forgetTake(path: take.path)
    let source = URL(fileURLWithPath: take.path)
    let folder = VoiceFolders.takes.appendingPathComponent(UUID().uuidString, isDirectory: true)
    let named = folder.appendingPathComponent(Self.fileName(at: Date()))
    defer { try? FileManager.default.removeItem(at: folder) }
    do {
      try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
      try FileManager.default.moveItem(at: source, to: named)
    } catch {
      throw AttachmentError.unreadable
    }
    let picked: PickedFile
    do {
      picked = try importer.importPickedMedia(PickedMedia(url: named))
    } catch {
      // The take goes back where it was and stays in review for another try.
      try? FileManager.default.moveItem(at: named, to: source)
      throw error
    }
    reset()
    return PickedFile(
      fileName: picked.fileName, mediaType: "audio/ogg", path: picked.path, maybeDurationMs: take.durationMs,
      maybeWaveform: take.waveform)
  }

  static func fileName(at date: Date) -> String {
    let parts = Calendar.current.dateComponents([.year, .month, .day, .hour, .minute, .second], from: date)
    return voiceFileName(
      year: Int32(parts.year ?? 0), month: UInt32(parts.month ?? 0), day: UInt32(parts.day ?? 0),
      hour: UInt32(parts.hour ?? 0), minute: UInt32(parts.minute ?? 0), second: UInt32(parts.second ?? 0))
  }

  private var isRefusal: Bool {
    if case .refused = phase { return true }
    return false
  }

  private func start(maxSeconds: UInt32, isLocked: Bool) async {
    // Never during a call: the call owns the microphone and the audio session.
    guard AppModel.shared.calls.activeCall == nil else {
      reset()
      return
    }
    VoicePlayer.shared.yieldSound()
    let session = AVAudioSession.sharedInstance()
    do {
      try session.setCategory(.playAndRecord, mode: .default, options: [.defaultToSpeaker, .allowBluetooth])
      try session.setActive(true)
      hasAudioSession = true
    } catch {
      phase = .refused(.failed)
      return
    }
    phase = .starting(isLocked: isLocked)
    let path = VoiceFolders.takes.appendingPathComponent("take-\(UUID().uuidString).ogg").path
    let result: Result<VoiceRecording, Error>
    do {
      result = .success(try await VoiceRecording.start(path: path, maxSeconds: maxSeconds))
    } catch {
      result = .failure(error)
    }
    switch result {
    case .success(let recording):
      // Discarded or interrupted while the microphone opened.
      guard case .starting(let isLockedNow) = phase else {
        Task { await recording.cancel() }
        return
      }
      maybeRecording = recording
      elapsedMs = 0
      recentLevels = []
      phase = .recording(isLocked: isLockedNow)
      startPolling(recording)
    case .failure:
      endAudioSession()
      phase = .refused(.failed)
    }
  }

  /// The level and length ten times a second while recording; a recording that stopped by itself
  /// (the maximum length, the microphone gone) is finished and shown.
  private func startPolling(_ recording: VoiceRecording) {
    maybePoll = Task { [weak self] in
      while !Task.isCancelled {
        guard let self else { return }
        elapsedMs = Int64(recording.elapsedMs())
        recentLevels.append(recording.level())
        if recentLevels.count > Self.shownLevels { recentLevels.removeFirst(recentLevels.count - Self.shownLevels) }
        if recording.stoppedByItself() != nil {
          await finish()
          return
        }
        try? await Task.sleep(for: .milliseconds(100))
      }
    }
  }

  private func stopPolling() {
    maybePoll?.cancel()
    maybePoll = nil
  }

  private func endAudioSession() {
    guard hasAudioSession else { return }
    hasAudioSession = false
    // A call that started meanwhile owns the session now.
    guard AppModel.shared.calls.activeCall == nil else { return }
    try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
  }

  private func reset() {
    phase = .idle
    maybeOwner = nil
    elapsedMs = 0
    recentLevels = []
  }
}

/// A message as the player looks at it for playing on: what it is, and its voice message if it has one.
struct VoiceEntry: Equatable {
  let follower: VoiceFollower
  let maybeFile: FileInfo?
}

/// The messages of a conversation or thread (oldest first) for the voice player.
func voiceEntries(messages: [Message], extras: [String: MessageExtras]) -> [VoiceEntry] {
  messages.map { message in
    let maybeExtras = extras[message.id]
    guard maybeExtras?.isDeleted != true, let file = maybeExtras?.files?.first(where: \.isVoiceMessage) else {
      return VoiceEntry(follower: .other, maybeFile: nil)
    }
    return VoiceEntry(follower: maybeExtras?.isVoiceUnplayed == true ? .unplayed : .played, maybeFile: file)
  }
}

/// The voice message of `queue` that plays by itself after the one of `endedMessage`, by the `rule`
/// every app shares (the core's, #204).
func nextVoice(
  in queue: [VoiceEntry], after endedMessage: String, rule: ([VoiceFollower]) -> UInt32? = voiceNextToPlay(after:)
) -> FileInfo? {
  guard let at = queue.firstIndex(where: { $0.maybeFile?.message == endedMessage }) else { return nil }
  let after = Array(queue.dropFirst(at + 1))
  guard let next = rule(after.map(\.follower)), after.indices.contains(Int(next)) else { return nil }
  return after[Int(next)].maybeFile
}

/// The system's media controls (lock screen, Control Center, headphones, CarPlay) of the voice
/// message that plays (#204). They show that a voice message plays and the app's name, never who sent
/// it or where: they are on a locked screen whatever the notification settings say.
@MainActor
final class VoiceNowPlaying {
  private var isShown = false

  func show(positionMs: Int64, durationMs: Int64, rate: Float, isPlaying: Bool) {
    if !isShown { connect() }
    let center = MPNowPlayingInfoCenter.default()
    center.nowPlayingInfo = [
      MPMediaItemPropertyTitle: String(localized: "voice_message"),
      MPMediaItemPropertyArtist: Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String ?? "TeamCraft",
      MPMediaItemPropertyPlaybackDuration: Double(durationMs) / 1000,
      MPNowPlayingInfoPropertyElapsedPlaybackTime: Double(positionMs) / 1000,
      MPNowPlayingInfoPropertyPlaybackRate: isPlaying ? Double(rate) : 0,
      MPNowPlayingInfoPropertyDefaultPlaybackRate: Double(rate),
      MPNowPlayingInfoPropertyMediaType: MPNowPlayingInfoMediaType.audio.rawValue,
    ]
    center.playbackState = isPlaying ? .playing : .paused
  }

  func clear() {
    guard isShown else { return }
    isShown = false
    let commands = MPRemoteCommandCenter.shared()
    for command in [
      commands.playCommand, commands.pauseCommand, commands.togglePlayPauseCommand, commands.changePlaybackPositionCommand,
    ] {
      command.removeTarget(nil)
      command.isEnabled = false
    }
    MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
    MPNowPlayingInfoCenter.default().playbackState = .stopped
  }

  private func connect() {
    isShown = true
    let commands = MPRemoteCommandCenter.shared()
    on(commands.playCommand) { player, _ in player.resumeHeld() }
    on(commands.pauseCommand) { player, _ in player.pause() }
    on(commands.togglePlayPauseCommand) { player, _ in
      if player.state == .playing { player.pause() } else { player.resumeHeld() }
    }
    on(commands.changePlaybackPositionCommand) { player, maybeSeconds in
      if let maybeSeconds { player.moveHeld(toSeconds: maybeSeconds) }
    }
  }

  /// `act` gets the player and, from the position command, the seconds to go to.
  private func on(_ command: MPRemoteCommand, _ act: @escaping @MainActor (VoicePlayer, Double?) -> Void) {
    command.isEnabled = true
    command.addTarget { event -> MPRemoteCommandHandlerStatus in
      let maybeSeconds = (event as? MPChangePlaybackPositionCommandEvent)?.positionTime
      // The system calls the targets on the main thread.
      return MainActor.assumeIsolated { () -> MPRemoteCommandHandlerStatus in
        guard VoicePlayer.shared.maybeKey != nil else { return .noActionableNowPlayingItem }
        act(VoicePlayer.shared, maybeSeconds)
        return .success
      }
    }
  }
}

/// Holding the phone to the ear while a voice message plays (#2068): the proximity sensor is on
/// only while a message plays; near, the sound moves from the speaker to the receiver (the system
/// turns the screen off with the sensor), far it moves back. Headphones, Bluetooth, AirPlay and the
/// like keep the route they have.
@MainActor
final class VoiceProximity {
  private var observer: NSObjectProtocol?

  /// Ports of the phone itself; any other output is something the user connected.
  private static let builtInPorts: Set<AVAudioSession.Port> = [.builtInSpeaker, .builtInReceiver]

  func start() {
    guard observer == nil else { return }
    UIDevice.current.isProximityMonitoringEnabled = true
    observer = NotificationCenter.default.addObserver(
      forName: UIDevice.proximityStateDidChangeNotification, object: nil, queue: .main
    ) { [weak self] _ in
      MainActor.assumeIsolated { self?.route(isNear: UIDevice.current.proximityState) }
    }
  }

  /// Playback ended or paused: the sensor goes off and the speaker route comes back.
  func stop() {
    guard let observer else { return }
    NotificationCenter.default.removeObserver(observer)
    self.observer = nil
    let wasNear = UIDevice.current.proximityState
    UIDevice.current.isProximityMonitoringEnabled = false
    if wasNear { route(isNear: false) }
  }

  private func route(isNear: Bool) {
    let session = AVAudioSession.sharedInstance()
    if isNear {
      let outputs = session.currentRoute.outputs
      guard outputs.allSatisfy({ Self.builtInPorts.contains($0.portType) }) else { return }
      // Play and record without the speaker option plays through the receiver.
      try? session.setCategory(.playAndRecord, mode: .voiceChat, options: [])
    } else {
      try? session.setCategory(.playback, mode: .spokenAudio)
    }
    try? session.setActive(true)
  }
}

/// The app's one voice message player: one plays at a time, and it pauses for a recording and a
/// call. It plays on in the background and on the lock screen, with the system's controls, unless app
/// lock is on: then it pauses, as nobody may play messages without unlocking the app. It also plays the
/// user's own recording before it is sent, only while the app is in front.
@MainActor
@Observable
final class VoicePlayer {
  static let shared = VoicePlayer()
  /// Received messages are decoded at most this long (the longest a workspace allows, and a minute).
  static let maxDecodedSeconds: UInt32 = 61 * 60

  enum Failure: Equatable {
    /// Not downloaded (offline, server trouble): worth trying again.
    case unavailable
    /// Here, but not playable on this device.
    case unplayable
  }

  enum State: Equatable {
    case idle
    case loading
    case playing
    case paused
    case failed(Failure)
  }

  /// The file the player holds (its message and file id).
  private(set) var maybeKey: String?
  private(set) var state = State.idle
  private(set) var positionMs: Int64 = 0
  private(set) var durationMs: Int64 = 0
  private(set) var speed = VoiceSpeed.stored(UserDefaults.standard.string(forKey: VoiceSpeed.key) ?? "")

  @ObservationIgnored private var maybePlayer: AVAudioPlayer?
  @ObservationIgnored private var maybeDecoded: URL?
  @ObservationIgnored private var maybeLoad: Task<Void, Never>?
  @ObservationIgnored private var maybeTick: Task<Void, Never>?
  @ObservationIgnored private var hasAudioSession = false
  @ObservationIgnored private let proximity = VoiceProximity()
  @ObservationIgnored private var interruptionObserver: NSObjectProtocol?
  @ObservationIgnored private let nowPlaying = VoiceNowPlaying()
  /// The messages of the open conversation, oldest first, and who set them: what plays after one ends.
  @ObservationIgnored private var queue: [VoiceEntry] = []
  @ObservationIgnored private var queueOwner: String?
  /// The message the player holds; `nil` while it holds a recording that wasn't sent.
  @ObservationIgnored private var maybeFile: FileInfo?

  private init() {
    interruptionObserver = NotificationCenter.default.addObserver(
      forName: AVAudioSession.interruptionNotification, object: nil, queue: .main
    ) { notification in
      let raw = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
      guard raw == AVAudioSession.InterruptionType.began.rawValue else { return }
      MainActor.assumeIsolated { VoicePlayer.shared.pause() }
    }
  }

  static func key(of file: FileInfo) -> String { "\(file.message)/\(file.fileId)" }

  /// The messages the player plays on through, from the view `owner` (a conversation or thread).
  func setQueue(_ entries: [VoiceEntry], owner: String) {
    queue = entries
    queueOwner = owner
  }

  /// The view `owner` left: its messages are not played on through any more.
  func clearQueue(owner: String) {
    guard queueOwner == owner else { return }
    queue = []
    queueOwner = nil
  }

  /// Where the player stands with `file`; `.idle` while it holds another or none.
  func state(of file: FileInfo) -> State {
    maybeKey == Self.key(of: file) ? state : .idle
  }

  /// Where the player stands with the recording `take`.
  func state(of take: VoiceTake) -> State {
    maybeKey == take.path ? state : .idle
  }

  /// Play or pause a recording before it is sent.
  func toggle(_ take: VoiceTake) {
    guard maybeKey == take.path else {
      load(take, startFraction: 0)
      return
    }
    switch state {
    case .playing: pause()
    case .paused: resume()
    case .loading: break
    case .idle, .failed: load(take, startFraction: 0)
    }
  }

  /// Seeks within the recording, or starts it there.
  func seek(_ take: VoiceTake, to fraction: Double) {
    let fraction = min(max(fraction, 0), 1)
    guard maybeKey == take.path, let player = maybePlayer else {
      load(take, startFraction: fraction)
      return
    }
    moveHeld(toSeconds: player.duration * fraction)
  }

  /// The recording at `path` is sent or discarded.
  func forgetTake(path: String) {
    if maybeKey == path { stop() }
  }

  /// The app left the screen. `isAppLockOn`: its content needs unlocking.
  func appLeft(isAppLockOn: Bool) {
    proximity.stop()
    if isAppLockOn || maybeFile == nil { yieldSound() }
  }

  /// The app is in front again: the ear is followed only there, not in a pocket.
  func appCameBack() {
    if state == .playing { proximity.start() }
  }

  /// Pauses and gives the lock screen's controls away: a call or a recording starts, or the app locks.
  func yieldSound() {
    if state == .loading { stop() }
    pause()
    nowPlaying.clear()
  }

  /// "Play" from the system's controls.
  func resumeHeld() {
    if state == .paused { resume() }
  }

  func moveHeld(toSeconds seconds: Double) {
    guard let player = maybePlayer else { return }
    player.currentTime = min(max(seconds, 0), player.duration)
    positionMs = Int64(player.currentTime * 1000)
    showNowPlaying()
  }

  /// Play or pause `file`; another file stops the one before. `startFraction`: where to start
  /// (0...1) when it isn't loaded yet.
  func toggle(_ file: FileInfo, model: AppModel, startFraction: Double = 0) {
    let key = Self.key(of: file)
    if maybeKey == key {
      switch state {
      case .playing: pause()
      case .paused: resume()
      case .loading: break
      case .idle, .failed: load(file, model: model, startFraction: startFraction)
      }
    } else {
      load(file, model: model, startFraction: startFraction)
    }
  }

  /// Seeks within the held file, or starts `file` there.
  func seek(_ file: FileInfo, to fraction: Double, model: AppModel) {
    let fraction = min(max(fraction, 0), 1)
    guard maybeKey == Self.key(of: file), let player = maybePlayer else {
      load(file, model: model, startFraction: fraction)
      return
    }
    moveHeld(toSeconds: player.duration * fraction)
  }

  /// Seeks by `seconds` within the held file (VoiceOver's adjustable action).
  func skip(_ file: FileInfo, by seconds: Double) {
    guard maybeKey == Self.key(of: file), let player = maybePlayer else { return }
    moveHeld(toSeconds: player.currentTime + seconds)
  }

  func cycleSpeed() {
    speed = speed.next
    UserDefaults.standard.set(speed.rawValue, forKey: VoiceSpeed.key)
    guard maybeFile != nil else { return }
    maybePlayer?.rate = speed.rate
    showNowPlaying()
  }

  func pause() {
    guard state == .playing else { return }
    maybePlayer?.pause()
    state = .paused
    stopTicking()
    showNowPlaying()
    endAudioSession()
  }

  /// Lets go of the file: playback ends, the decoded copy is deleted, and the system's controls go.
  func stop() {
    maybeLoad?.cancel()
    maybeLoad = nil
    letGoOfFile()
    nowPlaying.clear()
    endAudioSession()
  }

  private func letGoOfFile() {
    stopTicking()
    maybePlayer?.stop()
    maybePlayer = nil
    if let decoded = maybeDecoded { try? FileManager.default.removeItem(at: decoded) }
    maybeDecoded = nil
    maybeKey = nil
    maybeFile = nil
    state = .idle
    positionMs = 0
    durationMs = 0
  }

  private func load(_ file: FileInfo, model: AppModel, startFraction: Double) {
    stop()
    // The recording goes first; a call owns the audio.
    guard canPlay else { return }
    begin(file, model: model, startFraction: startFraction)
  }

  private func load(_ take: VoiceTake, startFraction: Double) {
    stop()
    guard canPlay else { return }
    maybeKey = take.path
    durationMs = take.durationMs
    state = .loading
    maybeLoad = Task { [weak self] in
      await self?.open(path: take.path, mediaType: "audio/ogg", key: take.path, startFraction: startFraction)
    }
  }

  /// Fetches `file` if it isn't here and plays it. In the background iOS grants the time for it, with
  /// the store open (#2179): between two messages nothing sounds that would keep the app running.
  private func begin(_ file: FileInfo, model: AppModel, startFraction: Double) {
    let key = Self.key(of: file)
    maybeKey = key
    maybeFile = file
    durationMs = file.maybeDurationMs ?? 0
    state = .loading
    maybeLoad = Task { [weak self] in
      await model.inBackgroundJob("Play a voice message") {
        guard let path = await Self.localPath(of: file, model: model) else {
          if !Task.isCancelled { self?.failIfCurrent(key, .unavailable) }
          return
        }
        guard !Task.isCancelled else { return }
        DownloadUse.mark(path)
        await self?.open(
          path: path, mediaType: file.mediaType, fileName: file.fileName, key: key, startFraction: startFraction)
        guard let self, self.maybeKey == key, self.state == .playing else { return }
        // Played on all of the user's devices.
        await model.perform(.markVoicePlayed(conversationId: file.conversation, messageId: file.message))
        // Here already when this one ends.
        if let next = nextVoice(in: self.queue, after: file.message), next.transfer.state == "remote" {
          await model.perform(
            .downloadAttachment(conversationId: next.conversation, messageId: next.message, fileId: next.fileId))
        }
      }
    }
  }

  /// Opens the file at `path` and plays it, unless the player went on to something else meanwhile.
  private func open(path: String, mediaType: String, fileName: String = "", key: String, startFraction: Double) async {
    let prepared = await Self.playable(path: path, mediaType: mediaType, fileName: fileName)
    guard !Task.isCancelled, maybeKey == key else {
      if let decoded = prepared.maybeDecoded { try? FileManager.default.removeItem(at: decoded) }
      return
    }
    maybeDecoded = prepared.maybeDecoded
    guard let url = prepared.maybeURL, let player = try? AVAudioPlayer(contentsOf: url) else {
      failIfCurrent(key, .unplayable)
      return
    }
    player.enableRate = true
    player.prepareToPlay()
    player.currentTime = player.duration * startFraction
    maybePlayer = player
    durationMs = Int64(player.duration * 1000)
    positionMs = Int64(player.currentTime * 1000)
    state = .paused
    resume()
  }

  /// No call and no running recording.
  private var canPlay: Bool {
    AppModel.shared.calls.activeCall == nil && (VoiceRecorder.shared.phase == .idle || isReviewing)
  }

  /// The user's own recording plays at its own speed.
  private var rate: Float { maybeFile == nil ? 1 : speed.rate }

  private func showNowPlaying() {
    guard maybeFile != nil, state == .playing || state == .paused else { return }
    nowPlaying.show(positionMs: positionMs, durationMs: durationMs, rate: rate, isPlaying: state == .playing)
  }

  private var isReviewing: Bool {
    if case .review = VoiceRecorder.shared.phase { return true }
    return false
  }

  private func resume() {
    guard let player = maybePlayer, canPlay else { return }
    startAudioSession()
    player.rate = rate
    if player.currentTime >= player.duration - 0.05 { player.currentTime = 0 }
    guard player.play() else {
      state = .failed(.unplayable)
      nowPlaying.clear()
      endAudioSession()
      return
    }
    state = .playing
    showNowPlaying()
    if UIApplication.shared.applicationState != .background { proximity.start() }
    startTicking(player)
  }

  /// The position for the waveform while it plays, and what follows its end.
  private func startTicking(_ player: AVAudioPlayer) {
    stopTicking()
    maybeTick = Task { [weak self] in
      while !Task.isCancelled {
        guard let self else { return }
        positionMs = Int64(player.currentTime * 1000)
        if !player.isPlaying && state == .playing {
          ended()
          return
        }
        try? await Task.sleep(for: .milliseconds(100))
      }
    }
  }

  /// Played to its end: the next voice message plays (`nextVoice`), or the player lets go of
  /// everything, so the lock screen's controls and other apps' sound come back.
  private func ended() {
    guard let file = maybeFile, canPlay, let next = nextVoice(in: queue, after: file.message) else {
      stop()
      return
    }
    // The audio session stays: it is what lets the app go on in the background.
    letGoOfFile()
    begin(next, model: AppModel.shared, startFraction: 0)
  }

  private func stopTicking() {
    maybeTick?.cancel()
    maybeTick = nil
  }

  private func failIfCurrent(_ key: String, _ failure: Failure) {
    guard maybeKey == key else { return }
    state = .failed(failure)
    nowPlaying.clear()
    endAudioSession()
  }

  /// Sound also with the silent switch on, as for a message the user pressed play on. A running
  /// call keeps its session.
  private func startAudioSession() {
    guard !hasAudioSession, AppModel.shared.calls.activeCall == nil else { return }
    let session = AVAudioSession.sharedInstance()
    try? session.setCategory(.playback, mode: .spokenAudio)
    try? session.setActive(true)
    hasAudioSession = true
  }

  private func endAudioSession() {
    proximity.stop()
    guard hasAudioSession else { return }
    hasAudioSession = false
    guard AppModel.shared.calls.activeCall == nil, VoiceRecorder.shared.phase == .idle || isReviewing else { return }
    try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
  }

  /// Follows the file until it is here, asking for it once (downloads report their end in the store,
  /// not every chunk, so this looks every second while one runs). `nil` once it failed or is gone.
  private static func localPath(of file: FileInfo, model: AppModel) async -> String? {
    var hasRequested = false
    while !Task.isCancelled {
      let extras = await model.extras(conversationId: file.conversation, messageIds: [file.message])
      guard let current = extras[file.message]?.files?.first(where: { $0.fileId == file.fileId }) else { return nil }
      switch current.transfer.state {
      case "local":
        if let path = current.transfer.path { return path }
      case "failed" where hasRequested:
        return nil
      case "remote", "failed":
        hasRequested = true
        await model.perform(
          .downloadAttachment(conversationId: file.conversation, messageId: file.message, fileId: file.fileId))
      default:
        break
      }
      try? await Task.sleep(for: .seconds(1))
    }
    return nil
  }

  /// What AVAudioPlayer opens: the file itself, or for Opus in Ogg or WebM a WAV copy the core
  /// decodes into the private playback folder.
  private static func playable(path: String, mediaType: String, fileName: String) async -> (
    maybeURL: URL?, maybeDecoded: URL?
  ) {
    guard VoiceFormat.needsDecoding(mediaType: mediaType, fileName: fileName) else {
      return (URL(fileURLWithPath: path), nil)
    }
    let output = VoiceFolders.playback.appendingPathComponent("\(UUID().uuidString).wav")
    let outputPath = output.path
    let maxSeconds = maxDecodedSeconds
    let decoded = (try? await voiceDecodeToWav(input: path, output: outputPath, maxSeconds: maxSeconds)) != nil
    return decoded ? (output, output) : (nil, nil)
  }
}

/// Which voice messages AVFoundation can't read and the core decodes: Opus in Ogg (the apps,
/// Firefox) or WebM (Chrome, Edge). By the message's type; a type that says nothing goes by the
/// name.
enum VoiceFormat {
  private static let decodedTypes: Set<String> = ["audio/ogg", "audio/opus", "audio/webm", "video/webm"]
  private static let decodedExtensions: Set<String> = ["ogg", "oga", "opus", "webm"]

  static func needsDecoding(mediaType: String, fileName: String) -> Bool {
    let essence =
      mediaType.split(separator: ";").first.map { $0.trimmingCharacters(in: .whitespaces).lowercased() } ?? ""
    if decodedTypes.contains(essence) { return true }
    guard essence.isEmpty || essence == "application/octet-stream" else { return false }
    return decodedExtensions.contains(URL(fileURLWithPath: fileName).pathExtension.lowercased())
  }
}

extension AppModel {
  /// Whether voice messages may be recorded and how long (the verified workspace policy).
  func voiceMessagePolicy() async -> VoiceMessagePolicy {
    guard let json = try? await core().snapshot(),
      let policy = Wire.decode(VoicePolicySnapshot.self, from: json)?.security?.voiceMessagePolicy
    else { return .fallback }
    return policy
  }
}

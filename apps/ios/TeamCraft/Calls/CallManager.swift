import AVFAudio
import CallKit
import Foundation
import Observation
import PushKit

/// The call this device is in or rings for, as the in-call screen shows it.
struct ActiveCall: Identifiable, Equatable {
  enum Phase: Equatable, Hashable { case ringing, connecting, connected, reconnecting }

  let id: UUID
  /// Empty while a VoIP push is still being opened (the call was reported before it was readable).
  var conversationId: String
  /// The server's call, when a push named it (a later `dismiss` with it stops the ring).
  var maybeCallId: String?
  var displayName: String
  let isOutgoing: Bool
  var phase: Phase
  var isMuted = false
  /// End-to-end encrypted with every participant's device verified.
  var isSecured = false
  var participantCount: UInt32 = 0
  /// The people of the other devices in the call, each once (the call's verified roster).
  var participantUserIds: [String] = []
  /// Which user each other device in the call belongs to (to name a video tile).
  var userIdByDevice: [String: String] = [:]
  /// The users whose audio is forwarded right now, loudest first.
  var speakingUserIds: [String] = []
  /// The users all of whose devices are rejoining.
  var reconnectingUserIds: [String] = []
  /// The users with a device whose call key binding did not verify (it gets no audio or video).
  var unverifiedUserIds: [String] = []
  /// The users who record the call, from their signed notices (#216, e2ee.md §8.3).
  var recordingUserIds: [String] = []
  /// The others' recordings that ask this device for consent, and its answers (#2115).
  var recordingConsents: [RecordingConsentInfo] = []
  /// The people left out of a running recording that asked for consent: "Not recorded" on their tile.
  var leftOutOfRecordingUserIds: [String] = []
  /// The users who muted their microphone.
  var mutedUserIds: [String] = []
  /// The users with a raised hand (#2324): their tiles show it.
  var raisedHandUserIds: [String] = []
  /// This device's hand is raised (#2324), as the call has it.
  var isHandRaised = false
  /// The others' latest reactions (#2324), oldest first: the screen floats each one above the
  /// last id it showed.
  var reactions: [CallReactionInfo] = []
  /// Live captions on this device are on (#215): the captions panel shows.
  var isCaptionsOn = false
  /// Their latest lines, oldest first; a line not final yet is replaced by the same id. Only here.
  var captions: [CaptionLineInfo] = []
  /// The code participants compare to rule out a man in the middle (once secured).
  var maybePrivacyCode: String?
  /// Put on hold from the system's call UI: nothing is sent or played.
  var isOnHold = false
  /// The call runs on the WebSocket fallback for networks that block UDP (ARCHITECTURE.md §6.6):
  /// the call screen says quality may be lower.
  var isOnLimitedNetwork = false
  /// The own video is held back while the own voice is lost on the uplink (#1871): the call screen
  /// says the voice comes first, so nobody wonders why the camera froze.
  var isVideoHeldForVoice = false
  /// The SFU holds the others' video back while this device's voice is lost on the way (#1891):
  /// the call screen says the voice comes first.
  var isVideoYieldedForVoice = false
  /// The microphone stopped and couldn't be opened again for a while (#2692): the call screen
  /// says so until it works again or the devices change.
  var isMicrophoneFailed = false
  /// The speakers stopped and couldn't be opened again for a while (#2692), as above.
  var isSpeakersFailed = false
  /// Others' video streams their senders hold back for their voice (#1891): the tile says so.
  var pausedVideoStreamIds: Set<String> = []
  /// The join waits for this device's way into the call's encryption (just added to a meeting
  /// chat, #1994): the call screen says "Getting the call ready…".
  var isAwaitingEncryption = false
  /// The call's encryption refused this device, or no secured media came in time (#1555): the
  /// SFU's wait in seconds before joining again may work. The call screen shows the failure banner
  /// with "Try again" (#1624); `nil` while the call is fine.
  var maybeEncryptionRetryAfterSecs: UInt32?
  /// When the call first connected: the clock on the call screen and the return bar starts here
  /// and runs through reconnects and a move into a meeting room.
  var maybeConnectedAt: Date?

  /// The call is connected; the first time also starts its clock.
  mutating func markConnected(at now: Date = Date()) {
    phase = .connected
    if maybeConnectedAt == nil { maybeConnectedAt = now }
  }
}

/// A move of the call into a meeting room that somebody else announced in the conversation's
/// encryption group (docs/meetings.md, "A call becomes a meeting"); the call screen offers to
/// follow it.
struct CallMoveOffer: Equatable {
  let fromConversationId: String
  let toConversationId: String
  let byName: String
  /// The added people this device knows by name.
  let addedNames: [String]
  /// It added nobody but the notetaker ("Add notetaker", e2ee.md §8.2): the banner says where the
  /// audio goes.
  var isNotetakerOnly = false
}

/// A move of the call from a DM into a meeting room, as the server or this device announced it.
private struct CallMove: Equatable {
  let from: String
  let to: String
}

/// A switch into another call waits for this device's end of the previous one.
private struct LeaveWaiter {
  let conversationId: String
  let continuation: CheckedContinuation<Void, Never>
}

/// Where a rejoin of the same conversation stands: while the old session leaves, every state of the
/// conversation is the old session's; while the new one joins, an end can still be the old one's
/// (it came after `leaveTimeout`), and a failed join ends the call anyway.
private enum Rejoin {
  case leaving
  case joining
}

/// A remote camera or screen track that is shown in the call.
struct RemoteVideoStream: Identifiable {
  let id: String
  let deviceId: String
  let isScreen: Bool
  /// In a codec the phone decodes; otherwise not watched, and the tile says why (#1838).
  let isPlayable: Bool
  let renderer: RemoteVideoRenderer
}

/// Calls through CallKit (docs/e2ee.md §8, PLAN.md §15): the system shows the incoming call screen
/// (lock screen, CarPlay, headset buttons), the Rust core runs the call. Incoming rings reach a
/// sleeping app as an encrypted push: the notification extension decrypts it and calls
/// `CXProvider.reportNewIncomingVoIPPushPayload`, which wakes the app into
/// `pushRegistry(_:didReceiveIncomingPushWith:)` and from there into CallKit (e2ee.md §7).
@Observable
final class CallManager: NSObject, @unchecked Sendable {
  /// How long a switch into a meeting room waits for the core to report the DM call's end before
  /// joining anyway (one call at a time keeps audio and its end sounds apart).
  private static let leaveTimeout: Duration = .seconds(5)
  /// How long "being added" shows after asking, if the notetaker doesn't come.
  private static let notetakerAskedNotice: Duration = .seconds(90)
  /// How long a call whose ring ended waits for somebody who answered at the last moment.
  private static let unansweredGrace: Duration = .seconds(3)

  /// Main-thread state; the in-call screen observes it.
  private(set) var activeCall: ActiveCall? {
    didSet {
      followProximity()
      if let call = activeCall, call.phase == .connected, !call.conversationId.isEmpty,
        oldValue?.phase != .connected || oldValue?.conversationId != call.conversationId
      {
        onConnected?(call.conversationId)
      }
    }
  }
  /// Told once this device is in a call: in somebody else's meeting it may be an admitter now, so
  /// the meeting watch looks at the meeting's lobby (#2258).
  @ObservationIgnored var onConnected: ((String) -> Void)?
  /// The call screen is put away while the call goes on (#2066): the app shows a bar to return.
  /// A new call always opens its screen.
  private(set) var isMinimised = false
  /// Why the last call ended, shown briefly on the screen.
  private(set) var maybeEndNote: LocalizedStringResource?
  /// Tracks of other participants that arrived, in the order they were published.
  private(set) var remoteVideo: [RemoteVideoStream] = []
  /// Display names by user ID, for naming the people in the call.
  private(set) var names: [String: String] = [:]
  /// This device sends its camera.
  private(set) var isCameraOn = false
  /// The user refused camera access; the screen explains where to change it.
  private(set) var isCameraDenied = false
  /// A move into a meeting room somebody else announced; the screen offers to follow it.
  private(set) var maybeMoveOffer: CallMoveOffer?
  /// The call is being checked and switched into a meeting room.
  private(set) var isMoving = false
  /// Why following a move failed (the call stays where it is).
  private(set) var maybeMoveFailure: AppFailure?
  /// Why captions are off although the user turned them on (#215): the call screen says so once.
  private(set) var maybeCaptionsNote: LocalizedStringResource?
  /// "Add notetaker" runs (asking it in, or moving the call into a room with it).
  private(set) var isAddingNotetaker = false
  /// "Try again" on the encryption failure banner runs (#1624): the call rejoins in place.
  private(set) var isRetryingEncryption = false
  /// The notetaker was asked in: the screen says it is coming until it is there, for a while.
  private(set) var isNotetakerAsked = false
  /// Why "Add notetaker" failed (the call goes on unchanged).
  private(set) var maybeNotetakerFailure: AppFailure?
  /// Local picture and sender of the camera.
  /// Counts knocks at a meeting's lobby (`lobby_join`, sent to its hosts, #1859): the call screen
  /// reads the lobby of its meeting again when it changes.
  private(set) var lobbyKnocks = 0
  @ObservationIgnored let camera = CameraStreamer()
  /// The app's own hang-up asked CallKit to end the call: no lobby reminder, the call screen asked.
  @ObservationIgnored private var isEndingFromApp = false

  @ObservationIgnored private let provider: CXProvider
  @ObservationIgnored private let controller = CXCallController()
  @ObservationIgnored private var maybeRegistry: PKPushRegistry?
  @ObservationIgnored private var maybeSession: CallSession?
  /// The last state's reason captions stopped by themselves, to say a new one once (#215).
  @ObservationIgnored private var lastCaptionsStop: CaptionsStop?
  @ObservationIgnored private var maybePendingAction: CXAction?
  @ObservationIgnored private var wantsJoin = false
  @ObservationIgnored private var isAudioActive = false
  @ObservationIgnored private var isJoining = false
  @ObservationIgnored private var wantsVideoStart = false
  @ObservationIgnored private let renderers = RendererRegistry()
  /// A move the server (`call_move`) or this device announced; followed only once the encrypted
  /// announcement is in and `acceptCallMove` checked it.
  @ObservationIgnored private var maybeAnnouncedMove: CallMove?
  @ObservationIgnored private var maybeLeaveWaiter: LeaveWaiter?
  /// A rejoin of the same conversation runs ("Try again", #1624): the old session's states, its
  /// end above all, are not the new call's.
  @ObservationIgnored private var maybeRejoin: Rejoin?
  /// This device hangs up because nobody answered: the end note says "No answer".
  @ObservationIgnored private var isEndingUnanswered = false
  /// The screen goes off at the ear while a call runs on the receiver; made on the main thread.
  @ObservationIgnored private var maybeProximity: CallProximity?
  @ObservationIgnored private var proximityState: CallProximityState?

  override init() {
    let configuration = CXProviderConfiguration()
    configuration.supportsVideo = true
    configuration.maximumCallGroups = 1
    configuration.maximumCallsPerCallGroup = 1
    configuration.supportedHandleTypes = [.generic]
    configuration.includesCallsInRecents = false
    provider = CXProvider(configuration: configuration)
    super.init()
    provider.setDelegate(self, queue: .main)
  }

  /// Follows the call with the screen-off at the ear (`CallProximity`), on the main thread.
  private func followProximity() {
    let state = activeCall.map { CallProximityState(isRingingIn: $0.phase == .ringing && !$0.isOutgoing) }
    guard state != proximityState else { return }
    proximityState = state
    DispatchQueue.main.async {
      MainActor.assumeIsolated {
        if self.maybeProximity == nil { self.maybeProximity = CallProximity() }
        self.maybeProximity?.follow(state)
      }
    }
  }

  /// Registers for the forwarded wake-ups; call at launch, before the app finished starting, so a
  /// push that launches the app is delivered.
  func start() {
    guard maybeRegistry == nil else { return }
    let registry = PKPushRegistry(queue: .main)
    registry.delegate = self
    registry.desiredPushTypes = [.voIP]
    maybeRegistry = registry
  }

  /// Once the core is open: rings of the gateway and the call state come to this manager.
  func attach(core: TeamCraft) async {
    try? await core.setCallListener(listener: self)
  }

  // MARK: Commands from the app

  /// Starts (or joins) the conversation's call; with `withVideo` the camera goes on once connected.
  @MainActor
  func startCall(conversationId: String, displayName: String, withVideo: Bool = false) {
    guard activeCall == nil else { return }
    let uuid = UUID()
    let handle = CXHandle(type: .generic, value: conversationId)
    let action = CXStartCallAction(call: uuid, handle: handle)
    action.isVideo = withVideo
    wantsVideoStart = withVideo
    activeCall = ActiveCall(
      id: uuid, conversationId: conversationId, displayName: displayName, isOutgoing: true,
      phase: .connecting)
    // Asked for at once, so that a hang-up always finds a call the system knows; the name follows
    // when the policy is read, however long the core takes.
    // notification-policy: names nobody; `nameOutgoing` adds the name
    action.contactIdentifier = String(localized: "app_name")
    controller.request(CXTransaction(action: action)) { [weak self] error in
      guard let self else { return }
      if error != nil {
        self.clear()
      } else {
        Task { @MainActor in await self.nameOutgoing(uuid, conversationId, displayName) }
      }
    }
  }

  /// Gives the system the outgoing call's name, as far as it may show it.
  @MainActor
  private func nameOutgoing(_ callId: UUID, _ conversationId: String, _ displayName: String) async {
    let systemName = await self.systemName(displayName)
    // Ended meanwhile, or moved to a meeting room, which has its own name (`switchCall`).
    guard let call = activeCall, call.id == callId, call.conversationId == conversationId else { return }
    let update = CXCallUpdate()
    // notification-policy: systemName
    update.localizedCallerName = systemName
    provider.reportCall(with: callId, updated: update)
  }

  /// `name` as the system's call screen may show it (`NotificationPrivacy`).
  @MainActor
  private func systemName(_ name: String) async -> String {
    await AppModel.shared.notificationPrivacy().name(name, or: String(localized: "app_name"))
  }

  /// The policy, the setting or the app lock got stricter: the system's call screen forgets the
  /// name; the app's own keeps it.
  @MainActor
  func hideCallerName() {
    guard let call = activeCall else { return }
    let update = CXCallUpdate()
    // notification-policy: names nobody
    update.localizedCallerName = String(localized: "app_name")
    provider.reportCall(with: call.id, updated: update)
  }

  func setMuted(_ isMuted: Bool) {
    guard let call = activeCall else { return }
    controller.request(CXTransaction(action: CXSetMutedCallAction(call: call.id, muted: isMuted)), completion: { _ in })
  }

  /// Shows a reaction (a name from `callReactions()`) to everybody else in the call (#2324),
  /// end-to-end encrypted. Only queued for the call's thread: nothing here waits.
  func sendReaction(_ reaction: String) {
    maybeSession?.sendReaction(reaction: reaction)
  }

  /// Raises or lowers this device's hand for everybody else in the call (#2324).
  func setHandRaised(_ isRaised: Bool) {
    maybeSession?.setHandRaised(isRaised: isRaised)
  }

  /// Turns live captions on or off (#215, e2ee.md §8.6): the others' voices as this iPhone plays
  /// them go to `SFSpeechRecognizer` on the device only, in the app's language; the text shows on
  /// the call screen. Nothing is sent anywhere, and nobody in the call is told.
  @MainActor
  func setCaptions(_ isOn: Bool) async {
    guard let session = maybeSession else { return }
    guard isOn else {
      session.stopCaptions()
      return
    }
    guard await CallCaptions.authorize() else {
      maybeCaptionsNote = "call_captions_denied"
      return
    }
    // The call may have ended or moved while the system asked.
    guard maybeSession === session else { return }
    guard let recognizer = OnDeviceCaptionRecognizer(locale: CallCaptions.locale) else {
      maybeCaptionsNote = "call_captions_language_unsupported"
      return
    }
    session.startCaptions(recognizer: recognizer)
  }

  func dismissCaptionsNote() {
    maybeCaptionsNote = nil
  }

  /// Answers a person's recordings of the call that ask for consent (#2115): this device's voice
  /// in them, or left out. The core signs the answer; only queued for the call's thread.
  func answerRecording(_ recorderUserId: String, isAllowed: Bool) {
    maybeSession?.answerRecording(recorderUserId: recorderUserId, isAllowed: isAllowed)
  }

  /// Turns the camera on or off during a call (CallKit is told so the system UI shows a video call).
  @MainActor
  func setCameraEnabled(_ isEnabled: Bool) async {
    guard let session = maybeSession, activeCall != nil else { return }
    if isEnabled {
      guard await CameraStreamer.requestAccess() else {
        isCameraDenied = true
        return
      }
      camera.start(sending: session)
    } else {
      camera.stop()
    }
    isCameraOn = isEnabled
    reportHasVideo(isEnabled)
  }

  /// Puts the call screen away; the call goes on and a bar at the top leads back (#2066). A ringing
  /// call stays in front: it waits for an answer.
  func minimise() {
    guard let call = activeCall, call.phase != .ringing else { return }
    isMinimised = true
  }

  /// Brings the call screen back.
  func restore() {
    isMinimised = false
  }

  func flipCamera() {
    camera.flip()
  }

  func dismissCameraDenied() {
    isCameraDenied = false
  }

  func hangUp() {
    guard let call = activeCall else { return }
    isEndingFromApp = true
    controller.request(CXTransaction(action: CXEndCallAction(call: call.id)), completion: { _ in })
  }

  /// The ring of this device's one-to-one call ended (ring timeout, declined everywhere): unless
  /// somebody came in within a grace period, the call ends with "No answer", as on a phone,
  /// instead of waiting in an empty call.
  @MainActor
  private func endIfUnanswered(_ callId: UUID) async {
    try? await Task.sleep(for: Self.unansweredGrace)
    guard let call = activeCall, call.id == callId, call.phase == .connected, call.participantCount == 0 else { return }
    let isDirect = await AppModel.shared.conversations().first { $0.id == call.conversationId }?.kind == .direct
    guard isDirect, activeCall?.id == callId, activeCall?.participantCount == 0 else { return }
    isEndingUnanswered = true
    hangUp()
  }

  // MARK: Moving into a meeting room

  /// "Add people" in the DM or group DM call of `conversationId`: a meeting room with the people in
  /// the call and `added`, into which the call moves (docs/meetings.md, "A call becomes a
  /// meeting"). Throws when it failed; a retry with the same `requestKey` gets the same room.
  @MainActor
  func addPeople(conversationId: String, inCall: [String], added: [String], requestKey: String) async throws {
    guard activeCall?.conversationId == conversationId else { return }
    let room = try await AppModel.shared.addPeopleToCall(
      conversationId: conversationId, inCall: inCall, added: added, requestKey: requestKey)
    // The server's `call_move` reaches this device too, but the own announcement is in the store
    // already: follow it now (still through `acceptCallMove`).
    noteAnnouncedMove(CallMove(from: conversationId, to: room))
  }

  /// "Add notetaker" in the call of `conversationId` (e2ee.md §8.2, "In every call"), on the route
  /// desktop and web take: where the notetaker is a member the core asks it in; in a channel whose
  /// members the user manages or a meeting the user organizes the core adds it there first and the
  /// call stays where it is. Anywhere else the call moves into a meeting room with everybody in it
  /// and the notetaker, which the core asks in there (it isn't rung), and this device follows. A
  /// retry with the same `requestKey` gets the same room.
  @MainActor
  func addNotetaker(conversationId: String, notetaker: NotetakerCallInfo, requestKey: String) async {
    guard activeCall?.conversationId == conversationId, notetaker.canInvite, !isAddingNotetaker else { return }
    isAddingNotetaker = true
    maybeNotetakerFailure = nil
    defer { isAddingNotetaker = false }
    do {
      if try await AppModel.shared.bringInNotetaker(conversationId: conversationId) == .moveToRoom {
        guard let me = AppModel.shared.maybeUserId else { return }
        // The people in the call and the user; the core keeps only members of the group.
        let inCall = Array(Set((activeCall?.participantUserIds ?? []) + [me])).sorted()
        let room = try await AppModel.shared.addPeopleToCall(
          conversationId: conversationId, inCall: inCall, added: [notetaker.botUserId],
          maybeTitle: String(localized: "call_notetaker_room_title"), requestKey: requestKey)
        noteAnnouncedMove(CallMove(from: conversationId, to: room))
      }
    } catch {
      maybeNotetakerFailure = AppFailure(CoreFailure(error))
      return
    }
    isNotetakerAsked = true
    Task { @MainActor in
      try? await Task.sleep(for: Self.notetakerAskedNotice)
      isNotetakerAsked = false
    }
  }

  /// The notetaker is in the call: "being added" has done its job.
  @MainActor
  func notetakerArrived() {
    isNotetakerAsked = false
  }

  /// "Remove notetaker" in the call of `conversationId`.
  @MainActor
  func sendNotetakerAway(conversationId: String) {
    Task { try? await AppModel.shared.sendNotetakerAway(conversationId: conversationId) }
  }

  func dismissNotetakerFailure() {
    maybeNotetakerFailure = nil
  }

  /// The user tapped "Join the meeting room" on the offered move.
  @MainActor
  func joinMovedCall() {
    guard let offer = maybeMoveOffer else { return }
    Task { await follow(CallMove(from: offer.fromConversationId, to: offer.toConversationId)) }
  }

  /// "Try again" after the call's encryption refused this device (#1555, #1624): leaves the core's
  /// call and joins the same conversation again inside the same CallKit call, with microphone,
  /// camera and hold as they were, so the entry path (incoming, notification, app, CarPlay)
  /// doesn't matter. Only once the SFU's wait passed (the banner's button); a second tap is ignored.
  /// A failed join ends the call as failed, like a failed move into a meeting room.
  @MainActor
  func retryEncryption() {
    guard let call = activeCall, call.maybeEncryptionRetryAfterSecs != nil, maybeSession != nil,
      !isRetryingEncryption, !isMoving
    else { return }
    isRetryingEncryption = true
    Task {
      defer { self.isRetryingEncryption = false }
      await self.switchCall(to: call.conversationId)
    }
  }

  func dismissMoveFailure() {
    maybeMoveFailure = nil
  }

  /// The store changed: an announced move may have its encrypted announcement now.
  @MainActor
  func storeDidChange() {
    guard maybeAnnouncedMove != nil, maybeMoveOffer == nil, !isMoving else { return }
    Task { await checkAnnouncedMove() }
  }

  /// A move of the active call was announced. Nothing moves on this alone: the DM's encrypted
  /// announcement decides, asked now and again on later store changes.
  @MainActor
  private func noteAnnouncedMove(_ move: CallMove) {
    guard activeCall?.conversationId == move.from, maybeAnnouncedMove != move else { return }
    maybeAnnouncedMove = move
    maybeMoveOffer = nil
    Task { await checkAnnouncedMove() }
  }

  /// Every device in the call follows at once, after the core's check, so the whole call moves
  /// together; for a move somebody else made, the call screen says who moved it (and where the
  /// audio goes) while it follows, and keeps its button when following failed.
  @MainActor
  private func checkAnnouncedMove() async {
    guard let move = maybeAnnouncedMove,
      let info = await AppModel.shared.callMoveOffer(from: move.from, to: move.to),
      maybeAnnouncedMove == move, activeCall?.conversationId == move.from
    else { return }
    if info.isRequestedHere {
      await follow(move)
      return
    }
    let names = await AppModel.shared.displayNames()
    let maybeBot = await AppModel.shared.notetakerInCall(conversationId: move.from, participants: [])?.botUserId
    guard maybeAnnouncedMove == move else { return }
    maybeMoveOffer = CallMoveOffer(
      fromConversationId: move.from, toConversationId: move.to,
      byName: names[info.byUserId] ?? String(localized: "call_move_someone"),
      addedNames: info.addedUserIds.map { names[$0] ?? String(localized: "call_move_someone") },
      isNotetakerOnly: maybeBot.map { info.addedUserIds == [$0] } ?? false)
    await follow(move)
  }

  /// Checks the move in the core, then switches the call over. A refused move is dropped (the
  /// call stays); any other failure keeps it for another try.
  @MainActor
  private func follow(_ move: CallMove) async {
    guard !isMoving, !isRetryingEncryption, activeCall?.conversationId == move.from else { return }
    isMoving = true
    defer { isMoving = false }
    do {
      try await AppModel.shared.acceptCallMove(from: move.from, to: move.to)
    } catch {
      let failure = AppFailure(CoreFailure(error))
      maybeMoveFailure = failure
      if failure == .callMoveRefused {
        maybeAnnouncedMove = nil
        maybeMoveOffer = nil
      }
      return
    }
    guard activeCall?.conversationId == move.from else { return }
    maybeAnnouncedMove = nil
    maybeMoveOffer = nil
    await switchCall(to: move.to)
  }

  /// Leaves the DM's call and joins the meeting room's with microphone, camera and hold as they
  /// were. The CallKit call stays; only the core's call underneath changes. The same conversation
  /// again is "Try again" after an encryption failure (#1624).
  @MainActor
  private func switchCall(to conversationId: String) async {
    guard var call = activeCall else { return }
    let previousConversationId = call.conversationId
    let isRejoin = conversationId == previousConversationId
    if isRejoin { maybeRejoin = .leaving }
    defer { if isRejoin { maybeRejoin = nil } }
    let wasMuted = call.isMuted
    let wasCameraOn = isCameraOn
    let name = await AppModel.shared.conversationName(conversationId)
    guard activeCall?.id == call.id else { return }
    call.conversationId = conversationId
    call.displayName = name
    call.phase = .connecting
    call.isSecured = false
    call.participantCount = 0
    call.participantUserIds = []
    call.userIdByDevice = [:]
    call.speakingUserIds = []
    call.reconnectingUserIds = []
    call.unverifiedUserIds = []
    call.recordingUserIds = []
    call.recordingConsents = []
    call.leftOutOfRecordingUserIds = []
    call.mutedUserIds = []
    call.raisedHandUserIds = []
    call.isHandRaised = false
    call.reactions = []
    call.maybePrivacyCode = nil
    call.maybeEncryptionRetryAfterSecs = nil
    activeCall = call
    camera.stop()
    isCameraOn = false
    renderers.removeAll()
    remoteVideo = []
    if let previous = maybeSession {
      maybeSession = nil
      await leave(previous, conversationId: previousConversationId)
    }
    if isRejoin { maybeRejoin = .joining }
    do {
      // Muted from the first frame: no audio slips out before the mute is applied.
      let session = try await AppModel.shared.joinCall(
        conversationId: conversationId, isMuted: wasMuted, progress: self)
      guard activeCall?.id == call.id else {
        // Hung up while joining.
        session.leave()
        return
      }
      maybeSession = session
      configure(session)
      if call.isOnHold { session.setHeld(isHeld: true) }
      if var current = activeCall {
        current.markConnected()
        activeCall = current
      }
      if wasCameraOn {
        camera.start(sending: session)
        isCameraOn = true
      }
      let update = CXCallUpdate()
      update.remoteHandle = CXHandle(type: .generic, value: conversationId)
      // notification-policy: systemName
      update.localizedCallerName = await systemName(name)
      provider.reportCall(with: call.id, updated: update)
    } catch {
      failCall(call, reason: .failed)
    }
  }

  /// Leaves `session` and waits until the core reported its end (or `leaveTimeout` passed), so the
  /// next call starts after the previous one is gone.
  @MainActor
  private func leave(_ session: CallSession, conversationId: String) async {
    await withCheckedContinuation { continuation in
      maybeLeaveWaiter = LeaveWaiter(conversationId: conversationId, continuation: continuation)
      session.leave()
      Task { @MainActor in
        try? await Task.sleep(for: Self.leaveTimeout)
        self.resumeLeaveWaiter(for: conversationId)
      }
    }
  }

  /// On the main thread, like the rest of the call state.
  private func resumeLeaveWaiter(for conversationId: String) {
    guard let waiter = maybeLeaveWaiter, waiter.conversationId == conversationId else { return }
    maybeLeaveWaiter = nil
    waiter.continuation.resume()
  }

  // MARK: Incoming

  /// Shows the system's incoming call screen. `completion` runs once CallKit has the call (PushKit
  /// requires that before it returns). `systemName` is what the system may show (`systemName(_:)`),
  /// `displayName` what the app itself does.
  func reportIncoming(
    conversationId: String, displayName: String, systemName: String, maybeCallId: String? = nil,
    completion: (() -> Void)? = nil
  ) {
    if activeCall != nil {
      // Already in a call (or ringing for one): CallKit allows one; a second ring isn't shown.
      completion?()
      return
    }
    let uuid = UUID()
    let update = CXCallUpdate()
    update.remoteHandle = CXHandle(type: .generic, value: conversationId)
    // notification-policy: systemName, or what the extension forwarded within the policy
    update.localizedCallerName = systemName
    update.hasVideo = false
    update.supportsHolding = true
    update.supportsGrouping = false
    update.supportsUngrouping = false
    update.supportsDTMF = false
    configureAudioSession()
    activeCall = ActiveCall(
      id: uuid, conversationId: conversationId, maybeCallId: maybeCallId, displayName: displayName,
      isOutgoing: false, phase: .ringing)
    provider.reportNewIncomingCall(with: uuid, update: update) { [weak self] error in
      if error != nil { self?.clear() }
      completion?()
    }
  }

  /// A `dismiss` wake-up for a call: the ring ended (answered elsewhere, declined, timed out), so
  /// this phone stops ringing. A call that was already answered here goes on.
  @MainActor
  func endRinging(conversationId: String, maybeCallId: String?) {
    guard let call = activeCall, call.phase == .ringing, !call.isOutgoing else { return }
    var isSameCall = call.conversationId == conversationId
    if let callId = maybeCallId, let ringing = call.maybeCallId { isSameCall = callId == ringing }
    guard isSameCall else { return }
    provider.reportCall(with: call.id, endedAt: Date(), reason: .answeredElsewhere)
    clear()
  }

  // MARK: Joining

  /// Joins in the core once CallKit activated the audio session and an answer or start is pending.
  private func joinIfReady() {
    guard wantsJoin, isAudioActive, !isJoining, maybeSession == nil, let call = activeCall,
      !call.conversationId.isEmpty
    else { return }
    isJoining = true
    Task { @MainActor in
      defer { isJoining = false }
      guard await requestMicrophone() else {
        failCall(call, reason: .failed)
        return
      }
      do {
        // Answering joins only the call that rang: a ring that outlived its call would otherwise
        // start a new call that rings the caller back instead of reaching them.
        let session: CallSession
        if call.isOutgoing {
          session = try await AppModel.shared.joinCall(conversationId: call.conversationId, progress: self)
        } else {
          session = try await AppModel.shared.answerCall(
            conversationId: call.conversationId, maybeCallId: call.maybeCallId, progress: self)
        }
        maybeSession = session
        configure(session)
        if var current = activeCall {
          current.markConnected()
          activeCall = current
        }
        if call.isOutgoing { provider.reportOutgoingCall(with: call.id, connectedAt: Date()) }
        maybePendingAction?.fulfill()
        maybePendingAction = nil
        if wantsVideoStart {
          wantsVideoStart = false
          await setCameraEnabled(true)
        }
      } catch {
        if CoreFailure(error) == .callEnded {
          endAnsweredLate(call)
        } else {
          failCall(call, reason: .failed)
        }
      }
    }
  }

  /// The ring was answered after its call ended: CallKit hears the caller hung up, the screen says
  /// the call ended. Nothing was joined.
  private func endAnsweredLate(_ call: ActiveCall) {
    maybePendingAction?.fail()
    maybePendingAction = nil
    provider.reportCall(with: call.id, endedAt: Date(), reason: .remoteEnded)
    maybeEndNote = "call_ended_before_answer"
    clear()
  }

  /// What every joined session of this manager gets: the status sounds and the encoded video path.
  private func configure(_ session: CallSession) {
    session.setStatusSounds(sounds: CallStatusSoundsSetting.current.sounds)
    session.setEncodedVideoListener(listener: self)
  }

  private func requestMicrophone() async -> Bool {
    await withCheckedContinuation { continuation in
      AVAudioApplication.requestRecordPermission { continuation.resume(returning: $0) }
    }
  }

  /// `playAndRecord` for calls; a call that starts with video uses the video chat mode (speaker by default).
  private func configureAudioSession(video: Bool = false) {
    let session = AVAudioSession.sharedInstance()
    let options: AVAudioSession.CategoryOptions = video ? [.allowBluetooth, .defaultToSpeaker] : [.allowBluetooth]
    try? session.setCategory(.playAndRecord, mode: video ? .videoChat : .voiceChat, options: options)
  }

  @MainActor
  private func reportHasVideo(_ hasVideo: Bool) {
    guard let call = activeCall else { return }
    let update = CXCallUpdate()
    update.hasVideo = hasVideo
    provider.reportCall(with: call.id, updated: update)
  }

  @MainActor
  private func failCall(_ call: ActiveCall, reason: CXCallEndedReason) {
    maybePendingAction?.fail()
    maybePendingAction = nil
    provider.reportCall(with: call.id, endedAt: Date(), reason: reason)
    maybeEndNote = "call_failed"
    clear()
  }

  private func clear() {
    DispatchQueue.main.async {
      self.camera.stop()
      self.renderers.removeAll()
      self.remoteVideo = []
      self.isCameraOn = false
      self.wantsVideoStart = false
      self.maybeSession = nil
      self.lastCaptionsStop = nil
      self.wantsJoin = false
      self.isAudioActive = false
      self.maybeAnnouncedMove = nil
      self.maybeMoveOffer = nil
      self.maybeMoveFailure = nil
      self.isNotetakerAsked = false
      self.maybeNotetakerFailure = nil
      self.maybeRejoin = nil
      self.isEndingFromApp = false
      self.isMinimised = false
      self.activeCall = nil
    }
  }
}

// MARK: - CallKit

extension CallManager: CXProviderDelegate {
  func providerDidReset(_ provider: CXProvider) {
    maybeSession?.leave()
    clear()
  }

  func provider(_ provider: CXProvider, perform action: CXStartCallAction) {
    configureAudioSession(video: action.isVideo)
    provider.reportOutgoingCall(with: action.callUUID, startedConnectingAt: nil)
    maybePendingAction = action
    wantsJoin = true
    joinIfReady()
  }

  func provider(_ provider: CXProvider, perform action: CXAnswerCallAction) {
    configureAudioSession()
    if var call = activeCall {
      call.phase = .connecting
      activeCall = call
    }
    maybePendingAction = action
    wantsJoin = true
    joinIfReady()
  }

  func provider(_ provider: CXProvider, perform action: CXEndCallAction) {
    // Ended in the system's call UI (the lock screen, a headset, CarPlay), which can't ask about a
    // handover (#1859): the organizer is reminded of people still in the lobby afterwards.
    if !isEndingFromApp, maybeSession != nil, let call = activeCall, call.phase == .connected {
      let conversationId = call.conversationId
      Task { @MainActor in await AppModel.shared.remindOfLobby(conversationId: conversationId) }
    }
    isEndingFromApp = false
    maybeSession?.leave()
    maybePendingAction?.fail()
    maybePendingAction = nil
    clear()
    action.fulfill()
  }

  func provider(_ provider: CXProvider, perform action: CXSetMutedCallAction) {
    maybeSession?.setMuted(isMuted: action.isMuted)
    if var call = activeCall {
      call.isMuted = action.isMuted
      activeCall = call
    }
    action.fulfill()
  }

  /// Hold silences the microphone, stops playing the others and pauses the camera; the call stays
  /// joined, so resuming is instant.
  func provider(_ provider: CXProvider, perform action: CXSetHeldCallAction) {
    maybeSession?.setHeld(isHeld: action.isOnHold)
    camera.setPaused(action.isOnHold)
    if var call = activeCall {
      call.isOnHold = action.isOnHold
      activeCall = call
    }
    action.fulfill()
  }

  func provider(_ provider: CXProvider, didActivate audioSession: AVAudioSession) {
    isAudioActive = true
    joinIfReady()
  }

  func provider(_ provider: CXProvider, didDeactivate audioSession: AVAudioSession) {
    isAudioActive = false
  }
}

// MARK: - PushKit (the extension's forwarded wake-up)

extension CallManager: PKPushRegistryDelegate {
  func pushRegistry(_ registry: PKPushRegistry, didUpdate pushCredentials: PKPushCredentials, for type: PKPushType) {
    // The server pushes through APNs only; this registry exists to receive the extension's forward.
  }

  /// Two sources: the extension's forward (already decrypted: conversation and caller name), or a
  /// VoIP push from the server with the sealed wake-up under `w`. Every VoIP push must end in a
  /// reported call before this returns, or iOS stops waking the app: the sealed one is reported
  /// first with a placeholder name and filled in (or ended) once the core opened it.
  func pushRegistry(
    _ registry: PKPushRegistry, didReceiveIncomingPushWith payload: PKPushPayload, for type: PKPushType,
    completion: @escaping () -> Void
  ) {
    let info = payload.dictionaryPayload
    if let sealed = PushPayload.sealedBytes(from: info) {
      reportSealedIncoming(sealed, completion: completion)
      return
    }
    let conversationId = (info[CallForward.conversationKey] as? String) ?? ""
    // The extension forwards it within what notifications may show.
    let name = (info[CallForward.callerNameKey] as? String) ?? String(localized: "app_name")
    let maybeCallId = info[CallForward.callIdKey] as? String
    if activeCall != nil {
      reportBusyRing(completion: completion)
      return
    }
    reportIncoming(
      conversationId: conversationId, displayName: name, systemName: name, maybeCallId: maybeCallId,
      completion: completion)
  }

  /// CallKit holds one call: a VoIP push during a call is reported and ended at once, only to
  /// satisfy PushKit.
  private func reportBusyRing(completion: @escaping () -> Void) {
    let uuid = UUID()
    let update = CXCallUpdate()
    // notification-policy: names nobody
    update.localizedCallerName = String(localized: "call_incoming_placeholder")
    provider.reportNewIncomingCall(with: uuid, update: update) { [weak self] error in
      completion()
      if error == nil { self?.provider.reportCall(with: uuid, endedAt: Date(), reason: .unanswered) }
    }
  }

  private func reportSealedIncoming(_ sealed: Data, completion: @escaping () -> Void) {
    if activeCall != nil {
      reportBusyRing(completion: completion)
      return
    }
    let uuid = UUID()
    let update = CXCallUpdate()
    // notification-policy: names nobody
    update.localizedCallerName = String(localized: "call_incoming_placeholder")
    update.hasVideo = false
    update.supportsHolding = true
    update.supportsGrouping = false
    update.supportsUngrouping = false
    update.supportsDTMF = false
    configureAudioSession()
    activeCall = ActiveCall(
      id: uuid, conversationId: "", displayName: String(localized: "call_incoming_placeholder"),
      isOutgoing: false, phase: .ringing)
    provider.reportNewIncomingCall(with: uuid, update: update) { [weak self] error in
      completion()
      guard let self else { return }
      if error != nil {
        self.clear()
        return
      }
      Task { @MainActor in await self.resolveSealedCall(uuid: uuid, sealed: sealed) }
    }
  }

  /// Fills in the reported call from the opened wake-up, or ends it if it isn't a ring to show
  /// (unreadable, not a call, already shown, or silenced by mute or DND on this device).
  @MainActor
  private func resolveSealedCall(uuid: UUID, sealed: Data) async {
    let maybeNotification = await AppModel.shared.openPush(sealed)
    guard var call = activeCall, call.id == uuid else { return }
    guard let notification = maybeNotification, notification.kind == .call, !notification.isDuplicate,
      notification.maybeSuppression == nil
    else {
      provider.reportCall(with: uuid, endedAt: Date(), reason: maybeNotification == nil ? .failed : .remoteEnded)
      clear()
      return
    }
    var name = notification.maybeSenderName ?? notification.maybeConversationName ?? ""
    if name.isEmpty { name = await AppModel.shared.conversationName(notification.conversationId) }
    call.conversationId = notification.conversationId
    call.maybeCallId = notification.maybeCallId
    call.displayName = name
    activeCall = call
    let systemName = await self.systemName(name)
    guard activeCall?.id == uuid else { return }
    let update = CXCallUpdate()
    update.remoteHandle = CXHandle(type: .generic, value: notification.conversationId)
    // notification-policy: systemName, or what the extension forwarded within the policy
    update.localizedCallerName = systemName
    provider.reportCall(with: uuid, updated: update)
    // Answered while it was being opened: join now.
    joinIfReady()
  }
}

// MARK: - The join's wait for the call's encryption (#1994)

extension CallManager: JoinProgress {
  func onAwaitingEncryption(isAwaiting: Bool) {
    DispatchQueue.main.async {
      guard var call = self.activeCall, call.isAwaitingEncryption != isAwaiting else { return }
      call.isAwaitingEncryption = isAwaiting
      self.activeCall = call
    }
  }
}

// MARK: - The core's call events

extension CallManager: CallListener {
  func onCallState(state: CallStateInfo) {
    DispatchQueue.main.async {
      if state.phase == .ended { self.resumeLeaveWaiter(for: state.conversationId) }
      guard var call = self.activeCall, call.conversationId == state.conversationId else { return }
      // "Try again" (#1624): the old session's states and its end are not the new call's.
      switch self.maybeRejoin {
      case .some(.leaving): return
      case .some(.joining) where state.phase == .ended: return
      case .some(.joining), .none: break
      }
      call.isMuted = state.isMuted
      call.isSecured = state.isSecured
      call.participantCount = state.participantCount
      let hasNewPeople = call.participantUserIds != state.participantUserIds
      call.participantUserIds = state.participantUserIds
      call.userIdByDevice = Dictionary(
        state.peers.map { ($0.deviceId, $0.userId) }, uniquingKeysWith: { first, _ in first })
      call.speakingUserIds = state.speakingUserIds
      call.reconnectingUserIds = state.reconnectingUserIds
      call.unverifiedUserIds = state.unverifiedUserIds
      call.recordingUserIds = state.recordingUserIds
      call.recordingConsents = state.recordingConsents
      call.leftOutOfRecordingUserIds = state.leftOutOfRecordingUserIds
      call.mutedUserIds = state.mutedUserIds
      call.raisedHandUserIds = state.raisedHandUserIds
      call.isHandRaised = state.isHandRaised
      call.reactions = state.reactions
      // Captions went off by themselves: said once (the core clears it when they start again).
      if self.lastCaptionsStop == nil, let stop = state.maybeCaptionsStop {
        self.maybeCaptionsNote = Self.note(for: stop)
      }
      self.lastCaptionsStop = state.maybeCaptionsStop
      call.isCaptionsOn = state.isCaptionsOn
      call.captions = state.captions
      if hasNewPeople { Task { @MainActor in self.names = await AppModel.shared.displayNames() } }
      call.maybePrivacyCode = state.maybePrivacyCode
      call.isOnLimitedNetwork = state.isOnLimitedNetwork
      call.isVideoHeldForVoice = state.isVideoHeldForVoice
      call.isVideoYieldedForVoice = state.isVideoYieldedForVoice
      call.isMicrophoneFailed = state.isMicrophoneFailed
      call.isSpeakersFailed = state.isSpeakersFailed
      call.pausedVideoStreamIds = Set(state.pausedVideoStreamIds)
      call.maybeEncryptionRetryAfterSecs = state.maybeEncryptionRetryAfterSecs
      switch state.phase {
      case .connected: call.markConnected()
      // The connection broke; the core rejoins (the others keep this device's place meanwhile).
      case .reconnecting: call.phase = .reconnecting
      case .connecting, .ended: break
      }
      self.activeCall = call
      if state.phase == .ended {
        self.maybeEndNote = self.isEndingUnanswered ? "call_no_answer" : Self.note(for: state.maybeEndReason)
        self.isEndingUnanswered = false
        self.provider.reportCall(with: call.id, endedAt: Date(), reason: Self.reason(for: state.maybeEndReason))
        self.maybeSession = nil
        self.clear()
      }
    }
  }

  func onIncomingCall(call: IncomingCallInfo) {
    Task { @MainActor in
      let name = await AppModel.shared.conversationName(call.conversationId)
      self.reportIncoming(
        conversationId: call.conversationId, displayName: name, systemName: await self.systemName(name))
    }
  }

  func onRingEnded(conversationId: String) {
    DispatchQueue.main.async {
      guard let call = self.activeCall, call.conversationId == conversationId else { return }
      guard call.phase == .ringing else {
        // This device's own call stopped ringing the others: maybe nobody answered.
        if call.isOutgoing { Task { @MainActor in await self.endIfUnanswered(call.id) } }
        return
      }
      // Answered on another device, declined or over: stop ringing here.
      self.provider.reportCall(with: call.id, endedAt: Date(), reason: .answeredElsewhere)
      self.clear()
    }
  }

  /// The server says the call moved into a meeting room; only the encrypted announcement makes it
  /// an offer (or, for the user's own move, followed at once).
  func onCallMoved(fromConversationId: String, toConversationId: String) {
    Task { @MainActor in
      self.noteAnnouncedMove(CallMove(from: fromConversationId, to: toConversationId))
    }
  }

  /// Somebody knocked at a meeting's lobby (#1859): a host's call screen reads it again.
  func onLobbyKnock(meetingId: String) {
    DispatchQueue.main.async {
      guard self.activeCall != nil else { return }
      self.lobbyKnocks += 1
    }
  }

  private static func reason(for end: CallEndReason?) -> CXCallEndedReason {
    switch end {
    case .failed, .serverLost: return .failed
    case .deviceLimit: return .failed
    case .removedByHost, .endedByHost: return .remoteEnded
    default: return .remoteEnded
    }
  }

  private static func note(for end: CallEndReason?) -> LocalizedStringResource? {
    switch end {
    case .failed: return "call_failed"
    case .serverLost: return "call_server_lost"
    case .deviceLimit: return "call_device_limit"
    case .removedByHost: return "call_removed_by_host"
    case .endedByHost: return "call_ended_by_host"
    default: return nil
    }
  }

  /// Why captions went off by themselves (#215).
  private static func note(for stop: CaptionsStop) -> LocalizedStringResource {
    switch stop {
    case .overloaded: return "call_captions_overloaded"
    case .failed: return "call_captions_failed"
    }
  }
}

// MARK: - Video from the core

/// Remote tracks and keyframe requests of the core's call session (called on the call thread).
extension CallManager: EncodedVideoListener {
  func onRemoteVideoTrack(track: RemoteVideoTrack) {
    let renderer = renderers.renderer(for: track.streamId, creating: true)
    DispatchQueue.main.async {
      guard let renderer, self.maybeSession != nil else { return }
      let stream = RemoteVideoStream(track: track, renderer: renderer)
      if !self.remoteVideo.contains(where: { $0.id == track.streamId }) {
        self.remoteVideo.append(stream)
      }
      // A codec the phone doesn't decode (#1838): the SFU refuses it, the tile says why instead.
      if stream.isPlayable {
        self.maybeSession?.watchEncodedVideo(streamId: track.streamId)
      }
    }
  }

  func onRemoteVideoEnded(streamId: String) {
    renderers.remove(streamId)
    DispatchQueue.main.async { self.remoteVideo.removeAll { $0.id == streamId } }
  }

  func onRemoteVideoFrame(frame: RemoteVideoFrame) {
    renderers.renderer(for: frame.streamId, creating: false)?.push(data: frame.data, timestamp: frame.timestamp)
  }

  func onKeyframeRequested() {
    camera.requestKeyframe()
  }

  func onCameraBitrate(bitrateBps: UInt32) {
    camera.setUplinkBitrate(bitrateBps)
  }
}

/// The renderers of the remote tracks, shared between the call thread (frames) and the main thread
/// (screens).
final class RendererRegistry: @unchecked Sendable {
  private let lock = NSLock()
  private var renderers: [String: RemoteVideoRenderer] = [:]

  func renderer(for streamId: String, creating: Bool) -> RemoteVideoRenderer? {
    lock.lock()
    defer { lock.unlock() }
    if let existing = renderers[streamId] { return existing }
    guard creating else { return nil }
    let created = RemoteVideoRenderer()
    renderers[streamId] = created
    return created
  }

  func remove(_ streamId: String) {
    lock.lock()
    let removed = renderers.removeValue(forKey: streamId)
    lock.unlock()
    removed?.reset()
  }

  func removeAll() {
    lock.lock()
    let all = renderers
    renderers = [:]
    lock.unlock()
    for renderer in all.values { renderer.reset() }
  }
}

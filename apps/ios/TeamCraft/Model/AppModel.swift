import Foundation
import OSLog
import Observation
import SwiftUI
import UIKit
import UserNotifications

/// Why something failed, as the screens show it (translated per case). An `Error`, so calls can
/// answer `Result<_, AppFailure>` (the directory's invitations).
enum AppFailure: Error, Equatable {
  case network, signedOut, wrongPassphrase, recoveryKeyNotCurrent, storage, signInFailed, recoveryPending, orgRecoveryUnavailable, callMoveRefused, callDeviceLimit, callEncryptionPending, generic
  case tooLarge
  /// The changed security code the user accepted is not the one the server shows by now.
  case notTheShownKey
  /// A deletion refused because the conversation is under legal hold.
  case legalHold
  /// Setting up refused while, or after, an admin reset the encryption (docs/e2ee.md §6.7).
  case encryptionResetRunning, encryptionResetSignIn
  /// Refusals of a queued action (`CommandFailure`, #2242), worded by the server's error code.
  case lastChannelAdmin, importInProgress, spaceHasHiddenChannels, forbidden, rateLimited, conflict, notFound, serverTrouble
  case backupOutOfMemory, backupTooNew, backupDamaged
  case linkCodeInvalid, linkCodeForNewDevice, linkCodeForSignedInDevice, linkCodeExpired, linkNotConfirmed
  /// The session is bound to a device key that is gone (docs/e2ee.md §3.1.2).
  case deviceKeyLost
  /// The identity provider refused the sign-in (issue #1063); `code` is its cleaned `error`.
  case providerDenied, providerAlreadySignedIn
  case providerMisconfigured(code: String), providerRefused(code: String)
  /// The calendar editor's entry is gone; no calendar takes new entries (docs/calendar.md §10.2).
  case calendarEntryGone, noCalendarToWrite

  init(_ failure: CoreFailure) {
    switch failure {
    case .network: self = .network
    case .signedOut: self = .signedOut
    case .wrongPassphrase: self = .wrongPassphrase
    case .recoveryKeyNotCurrent: self = .recoveryKeyNotCurrent
    case .backupOutOfMemory: self = .backupOutOfMemory
    case .backupTooNew: self = .backupTooNew
    case .backupDamaged: self = .backupDamaged
    case .storage: self = .storage
    case .recoveryPending: self = .recoveryPending
    case .orgRecoveryUnavailable: self = .orgRecoveryUnavailable
    case .callMoveRefused: self = .callMoveRefused
    case .callDeviceLimit: self = .callDeviceLimit
    case .callEncryptionPending: self = .callEncryptionPending
    case .tooLarge: self = .tooLarge
    case .legalHold: self = .legalHold
    case .notTheShownKey: self = .notTheShownKey
    case .encryptionResetRunning: self = .encryptionResetRunning
    case .encryptionResetSignIn: self = .encryptionResetSignIn
    case .linkCodeInvalid: self = .linkCodeInvalid
    case .linkCodeForNewDevice: self = .linkCodeForNewDevice
    case .linkCodeForSignedInDevice: self = .linkCodeForSignedInDevice
    case .linkCodeExpired: self = .linkCodeExpired
    case .linkNotConfirmed: self = .linkNotConfirmed
    case .notEnrolled, .linkCodeRejected, .linkAttemptEnded, .callEnded, .other: self = .generic
    }
  }

  /// A queued action the server or the network refused; unknown codes read as a generic failure.
  init(_ failure: CommandFailure) {
    switch failure.kind {
    case .unreachable: self = .network
    case .other: self = .generic
    case .refused:
      let code = failure.maybeErrorCode ?? ""
      switch code {
      case "legal_hold": self = .legalHold
      case "last_channel_admin": self = .lastChannelAdmin
      case "import_in_progress": self = .importInProgress
      case "space_has_hidden_channels": self = .spaceHasHiddenChannels
      case "forbidden", "not_space_member": self = .forbidden
      case "unauthorized", "invalid_token", "account_deleted": self = .signedOut
      case "rate_limited": self = .rateLimited
      case "conflict", "epoch_conflict", "version_conflict": self = .conflict
      case "payload_too_large": self = .tooLarge
      case "unavailable", "internal": self = .serverTrouble
      // Every `*_not_found` code, including ones this version doesn't know yet.
      case _ where code.hasSuffix("_not_found"): self = .notFound
      default: self = .generic
      }
    }
  }

  var message: LocalizedStringKey {
    switch self {
    case .network: return "error_network"
    case .signedOut: return "error_signed_out"
    case .deviceKeyLost: return "error_device_key_lost"
    case .wrongPassphrase: return "error_wrong_passphrase"
    case .recoveryKeyNotCurrent: return "error_recovery_key_not_current"
    case .backupOutOfMemory: return "error_backup_out_of_memory"
    case .backupTooNew: return "error_backup_too_new"
    case .backupDamaged: return "error_backup_damaged"
    case .storage: return "error_storage"
    case .signInFailed: return "sign_in_failed"
    case .recoveryPending: return "recovery_pending"
    case .orgRecoveryUnavailable: return "error_org_recovery_unavailable"
    case .callMoveRefused: return "call_move_refused"
    case .callDeviceLimit: return "call_device_limit"
    case .callEncryptionPending: return "call_encryption_pending"
    case .tooLarge: return "error_too_large"
    case .legalHold: return "error_legal_hold"
    case .notTheShownKey: return "error_not_the_shown_key"
    case .encryptionResetRunning: return "error_reset_running"
    case .encryptionResetSignIn: return "error_reset_sign_in"
    case .lastChannelAdmin: return "error_last_channel_admin"
    case .importInProgress: return "error_import_in_progress"
    case .spaceHasHiddenChannels: return "error_space_has_hidden_channels"
    case .forbidden: return "error_forbidden"
    case .rateLimited: return "error_rate_limited"
    case .conflict: return "error_conflict"
    case .notFound: return "error_not_found"
    case .serverTrouble: return "error_server_trouble"
    case .generic: return "error_generic"
    case .linkCodeInvalid: return "link_code_invalid"
    case .linkCodeForNewDevice: return "link_code_for_new_device"
    case .linkCodeForSignedInDevice: return "link_code_for_signed_in_device"
    case .linkCodeExpired: return "link_code_expired"
    case .linkNotConfirmed: return "link_not_confirmed"
    case .providerDenied: return "sign_in_provider_denied"
    case .providerAlreadySignedIn: return "sign_in_provider_already_signed_in"
    case .providerMisconfigured(let code): return "sign_in_provider_misconfigured \(code)"
    case .providerRefused(let code): return "sign_in_provider_refused \(code)"
    case .calendarEntryGone: return "calendar_entry_gone"
    case .noCalendarToWrite: return "calendar_editor_no_calendar"
    }
  }

  /// What the sign-in screen says after a failed browser sign-in; `nil` when the user cancelled.
  /// The one automatic retry of `already_logged_in` happened before (`WebLogin`).
  static func signIn(_ error: Error) -> AppFailure? {
    switch error {
    case OidcError.cancelled: return nil
    case OidcError.network: return .network
    case OidcError.providerRefused(let code):
      switch authorizationErrorKind(code: code) {
      case .alreadySignedIn: return .providerAlreadySignedIn
      case .accessDenied: return .providerDenied
      case .misconfigured: return .providerMisconfigured(code: code)
      case .other: return .providerRefused(code: code)
      }
    default: return .signInFailed
    }
  }
}

struct Account: Equatable {
  let userId: String
  let displayName: String
  /// Shown for out-of-band comparison (safety number).
  let identityFingerprint: String
}

/// A device link this (new) phone waits for. It shows no code (nobody could scan it, issue #998):
/// the other device approves it from a prompt, or this phone scans the code a computer shows.
/// `attempt` counts fresh starts, so the screen forgets an earlier "asked"; `maybeNotice` says why
/// the last attempt ended.
struct LinkProgress: Equatable {
  var maybeShortCode: String?
  var attempt = 0
  var maybeNotice: LocalizedStringKey?
}

/// An organization recovery this device asked for: the code the user reads to an admin.
struct RecoveryProgress: Equatable {
  let verificationCode: String
}

/// What the app shows at the top level.
enum AppPhase {
  case starting
  /// Asks for the server address; `address` prefills the field (a preconfigured or the last input).
  case needsServer(address: String, failure: ServerFailure?)
  /// A server passed the checks; the user confirms it before signing in.
  case confirmServer(CheckedServer)
  case signedOut(AppFailure?)
  case needsEnrollment(hasExistingIdentity: Bool, failure: AppFailure?)
  case linking(LinkProgress)
  case recovering(RecoveryProgress, failure: AppFailure?)
  case ready(Account)
  case failed(AppFailure)
  /// The local data can't be read by this version (issue #414); `failure` says why a reset failed.
  case storeUnreadable(StoreProblem, failure: AppFailure?)
}

/// The app's state and its one entry to the Rust core. Screens read; the core does the work
/// (docs/e2ee.md, ARCHITECTURE.md §8). All account data stays in the core's encrypted store.
@MainActor
@Observable
final class AppModel {
  static let shared = AppModel()
  private static let signInLog = Logger(subsystem: "de.zeitgleich.teamcraft", category: "sign-in")
  private static let syncLog = Logger(subsystem: "de.zeitgleich.teamcraft", category: "sync")
  /// One wait for the cross-process lock; the extension holds it at most for its push budget.
  private static let lockWaitSeconds: TimeInterval = 5
  /// The longest a background flush waits, even if the system grants more time.
  private static let maxBackgroundFlushSeconds: TimeInterval = 25
  /// Background time kept for stopping the sync loop and closing the store after a flush.
  private static let backgroundStopMarginSeconds: TimeInterval = 5

  private(set) var phase: AppPhase = .starting
  private(set) var isBusy = false
  /// Increments on every store change (the `any` scope of `storeChanges`): only for screens that
  /// read what the core doesn't number. A screen of one conversation, or of what every screen
  /// reads, follows its scope instead (#2533).
  var changeCount: Int { storeChanges.count }
  /// The store's changes by what they concern (#2533), from one look at the open core per change.
  @ObservationIgnored private(set) lazy var storeChanges = StoreChanges { [weak self] since in
    self?.lookViewMoves(since: since)
  }
  /// Conversations with a call running now and how many people are in each (issue #1352), read
  /// once per change for every screen: the chat list marks them, the conversation offers to join.
  private(set) var runningCallCounts: [String: Int] = [:]
  /// Increments when the user's meetings changed (a meeting, a knock, admitters this device may
  /// act on) or the app came back (#2258): the meeting screens read again then, not on every change.
  var meetingsChanges = 0
  /// The core's meetings revision last seen, and the meeting watch's run (`AppModel+MeetingWatch`).
  @ObservationIgnored var maybeMeetingsRevision: UInt64?
  @ObservationIgnored var maybeMeetingWatch: Task<Void, Never>?
  @ObservationIgnored var isMeetingWatchAsked = false
  /// The server was told once that this app lets guests of the link in by itself (#987).
  @ObservationIgnored var isAdmitterMarked = false
  /// The newest queued action the server or the network refused (#2242); the root view shows it once.
  var maybeQueuedFailure: AppFailure?
  /// The last conversation opened from a notification, counted so the same one twice is a change.
  private(set) var reopenedConversation: ReopenedConversation?
  /// Everyone typing anywhere right now (#882): the chat list's rows, the header and the typing
  /// lines each read their own place from it with `typingNames(in:conversation:thread:)`.
  private(set) var typingNow: [TypingNow] = []
  private var typingTask: Task<Void, Never>?
  /// Scheduled messages that wait for the user (docs/scheduled-messages.md).
  private(set) var scheduledAttentionCount = 0
  /// Scheduled messages waiting to be sent, from the same read (Home's Scheduled card, #1488);
  /// `nil` while scheduling is off for the instance and nothing is scheduled.
  private(set) var maybeScheduledCount: Int?
  /// The instance lets the user schedule messages, from the same read: the composer offers "Send
  /// later" (one read for all screens, not one per conversation pane).
  private(set) var isSchedulingEnabled = false
  /// The conversation a notification asked to open.
  var openConversationId: String?
  /// The notes a notification of a mention in them asked to open; the conversation's pane takes it.
  var openedNotes: OpenedNotes?
  /// "Hand over" on the lobby reminder after leaving a meeting's call from CallKit (#1859): the
  /// choice of whom to hand the meeting to shows over whatever screen is up.
  var maybeLobbyHandover: LobbyHandoverRequest?
  /// A message to show once its conversation is open (from a message link).
  var focusMessageId: String?
  /// The thread or composer "Drafts & sent" asked for; the conversation's pane takes it (#1220).
  var openedPlace: OpenedPlace?
  /// What another app shared, until the user picked a conversation (AppModel+Share.swift).
  var waitingShare: StagedShare?
  /// A share on its way into its conversation's composer.
  var shareHandover: ShareHandover?
  /// A composer is taking the handed-over share; a second run of its task leaves it alone.
  var isTakingShare = false
  /// Why files of a share couldn't be attached, for the picker that comes back with them.
  var shareImportError: AttachmentError?
  /// The conversation picked in the share extension can't take the share any more (left, removed,
  /// no posting): the app's picker asks again and says why (#1037).
  var isShareDestinationGone = false
  /// A share from before the sign-in went: it was kept for the person signed in before.
  var isShareGoneForAccount = false
  /// A link the system handed over, until it was acted on (AppModel+AppLinks.swift).
  var pendingAppLink: String?
  /// The question a waiting link asks.
  var appLinkQuestion: OpenedAppLink?
  /// The question was answered with "Sign in there": it doesn't come back on the way there.
  var isHostQuestionHandled = false
  /// The server being confirmed came from a link, not from the user (docs/app-links.md).
  var isServerFromLink = false
  var appLinkWebURL: URL?
  var isAskingAboutMeetingLink = false
  /// A meetings link was followed: the chats screen selects its Meetings tab (#1786) and clears this.
  var isMeetingsTabAsked = false
  /// A calendar reminder or change notice asked to open an entry (or the calendar): the chat list
  /// switches to the Calendar tab, which takes it (docs/calendar.md §8.1).
  var calendarToOpen: CalendarOpenRequest?
  /// Schedules the calendar's reminders and posts its change notices (docs/calendar.md §8).
  @ObservationIgnored let calendarReminders = CalendarReminders()
  /// Schedules the user's own reminders (docs/reminders.md).
  @ObservationIgnored let ownReminders = OwnReminders()
  /// What is on screen follows a policy, setting or app lock that gets stricter (#2823).
  @ObservationIgnored let notificationLimits = NotificationLimits()
  /// The open reminders as `ownReminders` read them last; nil until the first read.
  var maybeReminders: ReminderOverview?
  /// A reminder without a message to open was tapped: the chat list shows the reminders.
  var isRemindersListAsked = false
  var isPermalinkFromLinkMissing = false
  var browserLink: BrowserLink?
  /// The conversation on screen; its notifications are not shown as banners.
  var visibleConversationId: String?
  private(set) var pushStatus: PushStatus = .unknown
  /// Where the core's gateway connection stands (`nil`: no core open); the banner follows it.
  private(set) var connection: ConnectionState?
  /// The connection needs a sign-in because the session's device key is gone: the banner says so.
  private(set) var isDeviceKeyLost = false
  /// Since when the connection (or the device's network) is down: the banner waits out its grace
  /// period, the screens show the local store meanwhile (#713).
  private(set) var connectionDownSince = ConnectionDownSince()
  /// New devices of this account waiting for a decision; the popup on every signed-in screen.
  private(set) var linkPrompts: [LinkPrompt] = []
  /// The request or scanned code this device is typing the confirmation for (see `LinkReview`).
  private(set) var maybeLinkReview: LinkReview?
  /// Admins' requests to join channels the user owns, oldest first (issue #799); read on every
  /// change (`AppModel+JoinRequests`).
  var joinRequests: [JoinRequestItem] = []
  /// The core's totals for the tab bar and the icon badge (docs/unread-model.md §4.5); `nil` before
  /// the first read.
  var attentionTotals: AttentionTotals?
  /// Every conversation's row as the core last reported it, by conversation ID (the widget's rows).
  @ObservationIgnored private(set) var attentionRows: [String: AttentionRow] = [:]
  /// Where the rows stand (`summariesSince`), and the core they were read from.
  @ObservationIgnored private var attentionRevision: UInt64 = 0
  @ObservationIgnored private var maybeAttentionCore: ObjectIdentifier?
  @ObservationIgnored private var maybeAttentionRead: Task<Void, Never>?
  var expiringGuests: [ExpiringGuest] = []
  /// Requests (`JoinRequests.key`) and channels (ID) whose action runs: their buttons wait.
  var pendingJoinKeys: Set<String> = []
  /// Why the last action on a request didn't go through; the screen showing it clears it.
  var joinNote: JoinNote?

  let calls = CallManager()
  /// Messages sent from a composer that the core hasn't listed yet (#2532): shown at once.
  let shownSends = ShownSends()
  /// The home screen widget's unread conversations (#2076).
  @ObservationIgnored let homeWidget = HomeWidgetUpdater()
  /// The share extension's conversation list (issue #1037).
  @ObservationIgnored let shareTargetsUpdater = ShareTargetsUpdater()
  /// The server's brand for the confirmation and sign-in screens.
  let brand = BrandStore()
  /// The server the device's management or the build names (read at start).
  private(set) var managedServer = ManagedServer(maybeAddress: nil, isLocked: false)
  /// The account's server; `nil` until one is chosen.
  private(set) var maybeServer: StoredServer?
  /// What the sign-in screen offers; `nil` while it is being asked for.
  private(set) var maybeSignInPage: SignInPageInfo?

  @ObservationIgnored private let servers = ServerStore()
  @ObservationIgnored private lazy var vault = SessionVault(servers: servers, bindsSessions: true)
  @ObservationIgnored private let container = SharedContainer()
  @ObservationIgnored private lazy var factory = CoreFactory(container: container, vault: vault, servers: servers)
  @ObservationIgnored private let login = WebLogin()
  /// The running link of this (new) phone; a scan or a fresh start replaces it.
  @ObservationIgnored private var maybeLinkTask: Task<Void, Never>?
  @ObservationIgnored private let serverInfo = ServerInfoClient()
  @ObservationIgnored private let localAuth = LocalAuthClient()
  /// The sign-in page came with the server check just now: the screen need not ask again.
  @ObservationIgnored private var isSignInPageFromCheck = false
  /// Who in this process holds the cross-process lock (`LockHolds`).
  @ObservationIgnored private lazy var lockHolds = LockHolds(lock: ProcessLock(fileURL: container.lockFileURL))
  /// Counts `stopSyncing` calls, so a take of the lock that ends after one lets it go again.
  @ObservationIgnored private var syncStops = 0
  /// The notification extension's commits to the shared store (`StoreChangeNotifier`).
  @ObservationIgnored private let otherProcessChanges = StoreChangeNotifier()
  @ObservationIgnored private var maybeCore: TeamCraft?
  /// The open of the core under way, off the main thread (`core()`); `nil` once it is done.
  @ObservationIgnored private var maybeCoreOpening: Task<Result<TeamCraft, Error>, Never>?
  @ObservationIgnored private var maybeSettingsSync: SettingsSyncer?
  @ObservationIgnored private var settingsDefaultsObserver: NSObjectProtocol?
  /// When pictures that failed during an outage are asked for again (issue #1617).
  let pictureRetries = PictureRetries()
  /// Pictures of spaces on disk, by version (AppModel+SpacePictures.swift).
  @ObservationIgnored let spacePictureStore = SpacePictureStore(
    directory: FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
      .appendingPathComponent("space-pictures", isDirectory: true))
  @ObservationIgnored private var isSyncing = false
  /// Background jobs under way, and whether the store is closed for a suspension (#2179).
  @ObservationIgnored private var suspension = SuspensionGate()
  /// The foreground was reported while the store was closed, which drops the report: it goes again
  /// once the store is open.
  @ObservationIgnored private var isForegroundReportOwed = false
  /// Counts the returns to the foreground: a background flush that outlasted one leaves syncing on.
  @ObservationIgnored private var foregroundGeneration = 0
  @ObservationIgnored private var maybePushToken: String?
  @ObservationIgnored private var isPushUpkeepRunning = false
  @ObservationIgnored private var maybeLastPushAttempt: Date?
  @ObservationIgnored private var maybeLinkExpiry: Task<Void, Never>?
  @ObservationIgnored private var maybeReconcile: Task<Void, Never>?
  /// The scheduled messages' attention and the guests about to expire, read after a change only
  /// once what they show moved (#2533).
  @ObservationIgnored private let scheduledRead = GatedRead()
  @ObservationIgnored private let expiringGuestsRead = GatedRead()
  /// The conversations of the scheduled messages, from their last read: their records decide
  /// whether a message waits for the user.
  @ObservationIgnored private var scheduledConversationIds: Set<String> = []
  @ObservationIgnored private var isReadingLinkRequests = false
  @ObservationIgnored private var isLinkRequestsDirty = false

  private init() {
    calls.onConnected = { [weak self] _ in
      Task { @MainActor in self?.requestMeetingWatch() }
    }
  }

  enum PushStatus: Equatable {
    case unknown, enabled, denied
  }

  // MARK: Start and sign-in

  /// Opens the stored server and session, if any. Safe to call more than once.
  func bootstrap() async {
    guard case .starting = phase else { return }
    LaunchSteps.mark(.bootstrap)
    otherProcessChanges.observe { [weak self] in self?.storeDidChange(isFromOtherProcess: true) }
    // Starts following the network, so changes reach the core from now on.
    _ = NetworkMonitor.shared
    // Copies of picked files older than a week were uploaded long ago.
    container.pruneUploads(olderThan: 7 * 24 * 3600)
    // A launch in the background (a push, a background task) opens the core too: as a job, so the
    // store closes again before the app is suspended (#2179).
    await inBackgroundJob("Start") { await startWithServer() }
  }

  /// After a failed start: tries to open the account again.
  func retry() async {
    phase = .starting
    await startWithServer()
  }

  // MARK: Server

  /// Whether the user may only use the server the device's management set.
  var isServerLocked: Bool { managedServer.isLocked }
  /// The server in use, as a link's host is compared with it.
  var currentServerOrigin: String? { maybeServer?.address.origin }

  /// Checks what the user typed or pasted (address, URL, invite or message link): normalises it,
  /// asks the server and shows it for confirmation; stays at the entry with the reason otherwise.
  /// `isFromLink`: a link supplied the address, and the confirmation warns about that.
  func checkServer(_ input: String, isFromLink: Bool = false) async {
    isServerFromLink = isFromLink
    await busy {
      do {
        let address = try normalizeServerAddress(input: input, allowInsecureHttp: AppEnvironment.allowsInsecureHttp)
        guard managedServer.allows(origin: address.origin, normalize: Self.normalizedOrigin) else {
          phase = .needsServer(address: input, failure: .locked)
          return
        }
        guard let url = URL(string: address.serverInfoUrl) else { throw URLError(.badURL) }
        let answer = try await serverInfo.fetch(url)
        let environment = AppEnvironment.current
        let checked = try checkServerInfo(
          origin: address.origin, status: answer.status, contentType: answer.contentType, body: answer.body,
          clientVersion: environment.clientVersion, redirectUri: environment.oidcRedirectURI.absoluteString,
          allowInsecureHttp: AppEnvironment.allowsInsecureHttp, language: Locale.preferredLanguages.first ?? "en")
        brand.select(checked.server.address, initial: checked.maybeBrand)
        phase = .confirmServer(checked)
      } catch let error as URLError {
        phase = .needsServer(address: input, failure: ServerFailure(transport: error))
      } catch {
        phase = .needsServer(address: input, failure: ServerFailure(entryError: error))
      }
    }
  }

  /// The user confirmed the checked server: it becomes the account's server, sign-in follows.
  func confirmServer() {
    guard case .confirmServer(let checked) = phase else { return }
    servers.activate(checked.server)
    // As stored: with the login hint of an earlier sign-in to this server kept (issue #448).
    maybeServer = servers.activeServer ?? checked.server
    maybeSignInPage = checked.signInPage
    isSignInPageFromCheck = true
    phase = .signedOut(nil)
  }

  /// Back to the server entry, from the confirmation or the sign-in screen (signed out, so no
  /// account data is at stake). Not while the server is locked.
  func changeServer() {
    guard !managedServer.isLocked else { return }
    if case .signedOut = phase {
      servers.forgetActive()
    }
    // The next server's crash reports setting comes after its sign-in.
    CrashReports.shared.forgetServer()
    maybeServer = nil
    maybeSignInPage = nil
    brand.select(nil)
    phase = .needsServer(address: "", failure: nil)
  }

  /// Asks the server what the sign-in screen offers (it may change at any time), each time the
  /// screen is shown; right after the server check its answer is used. Offline: SSO only.
  func refreshSignInPage() async {
    if isSignInPageFromCheck {
      isSignInPageFromCheck = false
      return
    }
    guard let server = maybeServer else { return }
    let brandName = brand.brand?.displayName ?? server.displayName
    let page = await SignInPageLoader(client: serverInfo).load(address: server.address, brandName: brandName)
    // Another server may have been chosen meanwhile.
    guard maybeServer?.address.origin == server.address.origin else { return }
    maybeSignInPage = page
  }

  func signIn() async {
    guard let server = maybeServer else {
      phase = .needsServer(address: "", failure: nil)
      return
    }
    await busy {
      let session: OidcSession
      do {
        session = try await login.login(
          server: server, maybeLoginPageAlwaysShown: maybeSignInPage?.maybeLoginPageAlwaysShown, proofs: vault.proofs)
      } catch {
        let maybeFailure = AppFailure.signIn(error)
        if maybeFailure != nil {
          // The error's case and the provider's cleaned code; it carries no token or redirect code.
          AppLog.failure("sign-in", error, logger: Self.signInLog)
        }
        phase = .signedOut(maybeFailure)
        return
      }
      do {
        try vault.save(session)
      } catch {
        Self.signInLog.warning("the session could not be stored")
        phase = .signedOut(.storage)
        return
      }
      rememberLoginHint(session.loginHint, for: server)
      claimWaitingShare(for: session.subject)
      container.activeAccount = session.subject
      container.displayName = session.displayName
      await refreshAccountState()
    }
  }

  /// Prefills the account at this server's next sign-in (issue #448).
  private func rememberLoginHint(_ maybeHint: String?, for server: StoredServer) {
    guard let hint = maybeHint, hint != server.maybeLoginHint,
      let updated = storedServerWithLoginHint(profileJson: server.profileJson, loginHint: hint)
    else { return }
    servers.activate(updated)
    if maybeServer?.address.origin == updated.address.origin { maybeServer = updated }
  }

  /// Signs in with a local account's e-mail address, password and optional one-time code. Returns
  /// why it failed for the form to show; `nil` after a sign-in (the phase moved on).
  func signInLocal(email: String, password: String, maybeCode: String?) async -> LocalSignInFailure? {
    guard let server = maybeServer, let origin = URL(string: server.address.origin) else {
      phase = .needsServer(address: "", failure: nil)
      return nil
    }
    var maybeFailure: LocalSignInFailure?
    await busy {
      let result = await localAuth.login(origin: origin, email: email, password: password, maybeCode: maybeCode)
      switch result {
      case .signedIn(let session):
        do {
          try vault.saveLocal(session)
        } catch {
          AppLog.failure("saving the local session", error)
          maybeFailure = .generic
          return
        }
        claimWaitingShare(for: session.userId)
        container.activeAccount = session.userId
        container.displayName = nil
        await refreshAccountState()
      case .failed(let failure):
        maybeFailure = failure
      }
    }
    return maybeFailure
  }

  /// Ends the session; the server stays, so signing in again is one tap ("Change server" leads to
  /// another one).
  func signOut() async {
    await busy {
      await endSession()
      phase = .signedOut(nil)
    }
  }

  // MARK: Unreadable local data

  /// "Set up this device again" (issue #414): the core sets the unreadable database aside (renamed,
  /// never deleted) and opens a new one; enrollment follows. Off the main thread, since the new
  /// store opens while it waits.
  func resetStore() async {
    guard case .storeUnreadable(let problem, _) = phase, let core = maybeCore else { return }
    await busy {
      // The notification extension may have the old file open; the lock keeps it out meanwhile.
      let holder = LockHolder.job(UUID())
      let hasLock = await takeProcessLock(for: holder, timeout: 5)
      defer { if hasLock { releaseProcessLock(for: holder) } }
      do {
        try await core.resetStore()
        await refreshAccountState()
      } catch {
        AppLog.failure("setting the local data aside", error)
        phase = .storeUnreadable(problem, failure: AppFailure(CoreFailure(error)))
      }
    }
  }

  /// "Try again" on the unreadable-data screen: opens the core afresh (after an update, or a
  /// keychain that answers again).
  func retryStore() async {
    guard case .storeUnreadable = phase else { return }
    await busy {
      forgetCore()
      await refreshAccountState()
    }
  }

  // MARK: Enrollment

  func enroll(passphrase: String) async {
    guard case .needsEnrollment(let hasExisting, _) = phase else { return }
    await busy {
      do {
        let account = try await core().enroll(deviceName: deviceName, passphrase: passphrase)
        await adopt(account)
      } catch {
        AppLog.failure("enrollment", error)
        phase = .needsEnrollment(hasExistingIdentity: hasExisting, failure: AppFailure(CoreFailure(error)))
      }
    }
  }

  /// First device of the account: creates the keys with the recovery kit the user saved and
  /// checked (e2ee.md §6.5.4, issue #1701). No passphrase to invent.
  func enroll(recoveryKit kit: RecoveryKitDraft) async {
    guard case .needsEnrollment(let hasExisting, _) = phase else { return }
    await busy {
      do {
        let account = try await core().enrollWithRecoveryKit(deviceName: deviceName, kit: kit)
        await adopt(account)
      } catch {
        AppLog.failure("enrollment with the recovery kit", error)
        phase = .needsEnrollment(hasExistingIdentity: hasExisting, failure: AppFailure(CoreFailure(error)))
      }
    }
  }

  /// New phone: waits in the relay so the other devices can be asked, then receives the keys
  /// (e2ee.md §5). A wait that ran out starts again by itself, saying why.
  func startLinking(notice maybeNotice: LocalizedStringKey? = nil) {
    var attempt = 1
    if case .linking(let progress) = phase { attempt = progress.attempt + 1 }
    let deviceName = deviceName
    runLink(LinkProgress(attempt: attempt, maybeNotice: maybeNotice)) { core in
      _ = try await core.startDeviceLink(deviceName: deviceName, platform: .ios)
      return try await core.waitForLinkPeer()
    }
  }

  /// New phone: scanned the code a signed-in computer shows for it ("Link a phone", issue #998).
  func linkScannedCode(_ code: String) {
    guard case .linking(var progress) = phase else { return }
    progress.maybeNotice = nil
    let trimmed = code.trimmingCharacters(in: .whitespacesAndNewlines)
    runLink(progress) { core in try await core.joinScannedDeviceLink(code: trimmed) }
  }

  private func runLink(_ waiting: LinkProgress, peer: @escaping (TeamCraft) async throws -> String) {
    maybeLinkTask?.cancel()
    maybeLinkTask = Task {
      do {
        let core = try await self.core()
        phase = .linking(waiting)
        let shortCode = try await peer(core)
        guard !Task.isCancelled else { return }
        var connected = waiting
        connected.maybeShortCode = shortCode
        connected.maybeNotice = nil
        phase = .linking(connected)
        let account = try await core.finishDeviceLink(deviceName: deviceName)
        endBrowserLinkTime()
        await adopt(account)
      } catch {
        // A replaced wait ends with an error too; the newer one owns the screen.
        guard !Task.isCancelled else { return }
        endBrowserLinkTime()
        AppLog.failure("linking this device", error)
        switch CoreFailure(error) {
        case .linkCodeExpired where waiting.maybeShortCode == nil: startLinking(notice: "link_expired_restarted")
        // The wait the scan replaced lost its listener: a fresh one, saying what was wrong.
        case .linkCodeForSignedInDevice: startLinking(notice: "link_code_for_signed_in_device")
        case .linkCodeInvalid: startLinking(notice: "link_code_invalid")
        default: phase = .needsEnrollment(hasExistingIdentity: true, failure: AppFailure(CoreFailure(error)))
        }
      }
    }
  }

  /// New device: asks the account's other devices to approve this one. The server then holds the
  /// code's key, which scanning does not need, so this runs only on the user's tap.
  func askOtherDevices() async -> Bool {
    do {
      try await core().announceDeviceLink()
      return true
    } catch {
      AppLog.failure("asking the other devices", error)
      return false
    }
  }

  func cancelLinking() {
    maybeLinkTask?.cancel()
    maybeLinkTask = nil
    endBrowserLinkTime()
    phase = .needsEnrollment(hasExistingIdentity: true, failure: nil)
  }

  // MARK: Approval in the browser on this phone (#2783)

  /// New phone: opens the web client's link page in the default browser with this phone's code in
  /// the fragment, which no browser sends to a server (e2ee.md §5). The browser itself, not Safari's
  /// view in the app: only the browser has the web client's sign-in. The server's association file
  /// excludes `/link`, so the page never comes back here as a Universal Link, and no other app can
  /// claim an https address of a domain it doesn't control. The page asks before it joins; the user then types the number this phone shows.
  func approveInBrowser() async -> Bool {
    guard case .linking = phase, let origin = currentServerOrigin else { return false }
    do {
      let page = try await core().deviceLinkPageUrl(origin: origin)
      guard let url = URL(string: page) else { return false }
      holdBrowserLinkTime()
      let isOpened = await UIApplication.shared.open(url)
      if !isOpened { endBrowserLinkTime() }
      return isOpened
    } catch {
      AppLog.failure("opening the link page in the browser", error)
      return false
    }
  }

  /// Background time while the browser is in front during a link: a suspended app would leave the
  /// browser waiting in the relay. Taken anew each time the app goes to the background while the
  /// link runs (`sceneWillEnterBackground`), so each stay gets the time iOS gives; ended with the
  /// link. Overlapping: the new job starts before the old one ends, so the store stays open.
  private var maybeBrowserLinkTime: BackgroundTime?

  private func holdBrowserLinkTime() {
    let maybeOld = maybeBrowserLinkTime
    maybeBrowserLinkTime = beginBackgroundJob("Device link in the browser")
    if let old = maybeOld { Task { await endBackgroundJob(old) } }
  }

  private func endBrowserLinkTime() {
    guard let time = maybeBrowserLinkTime else { return }
    maybeBrowserLinkTime = nil
    Task { await endBackgroundJob(time) }
  }

  /// New device without the passphrase: asks the organization's admins (e2ee.md §6.3.1).
  func startRecovery() async {
    await busy {
      do {
        let start = try await core().startOrgRecovery()
        phase = .recovering(RecoveryProgress(verificationCode: start.verificationCode), failure: nil)
      } catch {
        AppLog.failure("starting the recovery request", error)
        phase = .needsEnrollment(hasExistingIdentity: true, failure: AppFailure(CoreFailure(error)))
      }
    }
  }

  /// After the admins approved: enrolls with the recovered keys and protects the account with the
  /// new recovery kit (the admins saw the old backup key, e2ee.md §6.3.1).
  func finishRecovery(recoveryKit kit: RecoveryKitDraft) async {
    guard case .recovering(let progress, _) = phase else { return }
    await busy {
      do {
        let account = try await core().finishOrgRecovery(deviceName: deviceName, kit: kit)
        await adopt(account)
      } catch {
        AppLog.failure("recovery through the organization", error)
        phase = .recovering(progress, failure: AppFailure(CoreFailure(error)))
      }
    }
  }

  func cancelRecovery() {
    phase = .needsEnrollment(hasExistingIdentity: true, failure: nil)
  }

  // MARK: Linking another device (existing device)

  /// Existing device: joins the new device whose code was scanned or typed. The new device shows
  /// a short code the user types next (`confirmLink`); this device never shows it (docs/e2ee.md §5).
  func approveLink(code: String) async throws {
    do {
      try await core().approveDeviceLink(code: code.trimmingCharacters(in: .whitespacesAndNewlines))
    } catch {
      AppLog.failure("joining the new device", error)
      throw error
    }
    maybeLinkReview = LinkReview(maybeDeviceName: nil, maybeRequestId: nil)
  }

  /// Existing device: checks the code the user typed from the new device and sends the keys if it
  /// is right.
  func confirmLink(typedCode: String) async -> LinkConfirmResult {
    do {
      try await core().confirmDeviceLink(typedCode: LinkCode.digits(of: typedCode))
      maybeLinkReview = nil
      return .approved
    } catch {
      AppLog.failure("sending the keys to the new device", error)
      switch CoreFailure(error) {
      case .linkCodeRejected: return .wrongCode
      case .linkAttemptEnded:
        maybeLinkReview = nil
        return .attemptEnded
      // The keys are gone with the approval: this attempt is over, the new device starts again.
      case .linkNotConfirmed:
        maybeLinkReview = nil
        return .notConfirmed
      case let failure: return .failed(AppFailure(failure))
      }
    }
  }

  /// Existing device: the user left the typed-code step; nothing is sent.
  func cancelLinkApproval() async {
    maybeLinkReview = nil
    // Best effort: without a core or an attempt there is nothing to cancel.
    try? await core().cancelDeviceLinkApproval()
  }

  /// Popup, Review: takes the request up (the other devices drop their prompt) and moves to the
  /// typed-code step.
  func reviewLinkRequest(_ prompt: LinkPrompt) async throws {
    try await core().reviewLinkRequest(id: prompt.id)
    maybeLinkReview = LinkReview(maybeDeviceName: prompt.deviceName, maybeRequestId: prompt.id)
    linkPrompts.removeAll { $0.id == prompt.id }
  }

  /// Popup, Deny: closes the request; the new device is told and stops.
  func rejectLinkRequest(_ prompt: LinkPrompt) async throws {
    try await core().rejectLinkRequest(id: prompt.id)
    linkPrompts.removeAll { $0.id == prompt.id }
  }

  /// Reads the open requests again; called on every change the core reports (cheap), and when the
  /// account becomes ready.
  func refreshLinkRequests() async {
    guard case .ready = phase, let core = maybeCore else {
      linkPrompts = []
      maybeLinkReview = nil
      armLinkExpiry()
      return
    }
    // A burst of changes costs at most two reads (issue #1900): a change while one runs only marks
    // it dirty, and the running one reads once more when it is done.
    if isReadingLinkRequests {
      isLinkRequestsDirty = true
      return
    }
    isReadingLinkRequests = true
    defer { isReadingLinkRequests = false }
    repeat {
      isLinkRequestsDirty = false
      // A failed read keeps what is shown; the next change reads again.
      guard let requests = try? await core.linkRequests() else { return }
      applyLinkRequests(requests)
    } while isLinkRequestsDirty
  }

  // MARK: Reading

  func conversations() async -> [ConversationItem] {
    await conversationsIfRead() ?? []
  }

  /// The conversations, or `nil` when the read failed: no answer, not "no conversations". A screen
  /// that shows them keeps what it shows then (#2374): an empty list made an open conversation fall
  /// back to the notification's single message, then to nothing.
  func conversationsIfRead() async -> [ConversationItem]? {
    try? await core().conversations()
  }

  /// What the newest notification showed of a conversation, while the store hasn't caught it up
  /// yet (issue #1065): its name and the notified message.
  func notifiedConversation(_ conversationId: String) async -> NotifiedConversation? {
    try? await readNotifiedConversation(conversationId).get()
  }

  /// Like ``notifiedConversation(_:)``, telling a failed read apart from "nothing notified"
  /// (#2374): a screen keeps the notified message it shows until a read says the store has it.
  func readNotifiedConversation(_ conversationId: String) async -> Result<NotifiedConversation?, Error> {
    do {
      return .success(try await core().notifiedConversation(conversationId: conversationId))
    } catch {
      return .failure(error)
    }
  }

  /// How far the first sync of a newly set up device is; `nil` when none runs.
  func firstSync() async -> FirstSyncItem? {
    (try? await core().firstSync()) ?? nil
  }

  /// How far conversations waiting for message keys have caught up (issue #888); `nil` while none
  /// waits.
  func keyCatchUp() async -> KeyCatchUpItem? {
    (try? await core().keyCatchUp()) ?? nil
  }

  /// What a feed that pages shows (issues #1058, #2618): the messages from `asked.maybeOldest` (the
  /// oldest one it shows) to `asked.maybeNewest` (or the newest), with a page before or after them,
  /// at most `asked.maxRows`, named by the authors the read came with; `nil` when the read failed.
  /// Read and decoded off the main actor: the feed is read again on every change.
  func messages(conversationId: String, span asked: FeedRead) async -> MessagePage? {
    guard let core = try? await core() else { return nil }
    func edge(_ maybeMessage: Message?) -> FeedEdge? {
      maybeMessage.map { FeedEdge(id: $0.id, sentAtMs: $0.sentAtMs) }
    }
    let span = FeedWindowSpan(
      maybeOldest: edge(asked.maybeOldest), older: asked.older, maybeNewest: edge(asked.maybeNewest),
      newer: asked.newer, maxRows: asked.maxRows)
    return await Self.readSpan(core, conversationId: conversationId, span: span)
  }

  /// The window of a conversation's feed around `messageId`, `older` messages before it and `newer`
  /// after it, however far back it is (a search hit, a link; issue #2618); `nil` when it is no feed
  /// row or the read failed.
  func messages(conversationId: String, around messageId: String, older: UInt32, newer: UInt32) async
    -> MessagePage?
  {
    guard let core = try? await core() else { return nil }
    return await Self.readWindowAt(core, conversationId: conversationId, messageId: messageId, older: older, newer: newer)
  }

  /// Root and replies of a thread, oldest first, their authors not named yet (`Message.named`);
  /// `nil` when the read failed.
  func thread(conversationId: String, threadId: String) async -> [Message]? {
    guard let core = try? await core() else { return nil }
    return await Self.readThread(core, query: ChatQuery.thread(conversationId: conversationId, threadId: threadId).json)
  }

  /// Everyone this device knows by user ID, former accounts included, to name messages' authors.
  func messageAuthors() async -> [String: MessageAuthor] {
    guard let json = try? await core().snapshot() else { return [:] }
    return await Self.decodeAuthors(json)
  }

  private nonisolated static func readSpan(
    _ core: TeamCraft, conversationId: String, span: FeedWindowSpan
  ) async -> MessagePage? {
    guard let json = try? await core.messageSpan(conversationId: conversationId, span: span) else { return nil }
    return Wire.decode(MessageTail.self, from: json)?.page
  }

  private nonisolated static func readWindowAt(
    _ core: TeamCraft, conversationId: String, messageId: String, older: UInt32, newer: UInt32
  ) async -> MessagePage? {
    // `try?` flattens the export's optional: `nil` for a failed read and for no row alike.
    guard
      let json = try? await core.messageWindowAt(
        conversationId: conversationId, messageId: messageId, older: older, newer: newer)
    else { return nil }
    return Wire.decode(MessageTail.self, from: json)?.page
  }

  private nonisolated static func readThread(_ core: TeamCraft, query: String) async -> [Message]? {
    guard let json = try? await core.query(queryJson: query), let read = Wire.decode(ChatAnswer.self, from: json)
    else { return nil }
    return read.messages ?? []
  }

  private nonisolated static func decodeAuthors(_ json: String) async -> [String: MessageAuthor] {
    Wire.decode(PeopleSnapshot.self, from: json)?.authorsById ?? [:]
  }

  /// The line under each conversation of the chat list, in one local read for the whole list: the
  /// newest message people wrote (joins and renames only when nothing was written nearby). Unlike
  /// opening a conversation, it doesn't move the catch-up focus.
  func chatPreviews(_ conversations: [ConversationItem], myId: String) async -> [String: ChatPreview] {
    let ids = conversations.map(\.id)
    let directIds = Set(conversations.filter { $0.kind == .direct }.map(\.id))
    guard let core = try? await core() else { return [:] }
    var previews: [String: ChatPreview] = [:]
    for message in await Self.readPreviews(core, conversationIds: ids) {
      previews[message.conversationId] = chatPreview(
        message, myId: myId, isOneToOne: directIds.contains(message.conversationId))
    }
    return previews
  }

  func search(_ query: String) async -> [SearchHit] {
    guard !query.trimmingCharacters(in: .whitespaces).isEmpty, let core = try? await core() else { return [] }
    return await Self.readSearch(core, query: query)
  }

  /// Decoded off the main actor: the chat list reads this at start and on every change (#1758).
  private nonisolated static func readPreviews(_ core: TeamCraft, conversationIds: [String]) async -> [Message] {
    guard let json = try? await core.chatPreviews(conversationIds: conversationIds) else { return [] }
    return Wire.decode(ChatPreviews.self, from: json)?.named ?? []
  }

  private nonisolated static func readSearch(_ core: TeamCraft, query: String) async -> [SearchHit] {
    guard let json = try? await core.search(query: query) else { return [] }
    return Wire.decode(NamedSearchResults.self, from: json)?.named ?? []
  }

  // MARK: Acting

  /// Sends a text message; `false` when the core refused it (the composer keeps the text then).
  @discardableResult
  func send(conversationId: String, threadId: String?, body: String) async -> Bool {
    do {
      try await core().sendMessage(conversationId: conversationId, maybeThreadId: threadId, body: body)
      // Performance data: from the queued message until the server took it (ChatPane's feed has no
      // pending message left).
      if threadId == nil { Perf.begin(.messageSend, key: conversationId) }
      return true
    } catch {
      return false
    }
  }

  /// `maybeThroughMessageId`: from a notification, the message it shows. The push brought it before
  /// the sync did, so the store may not hold it yet, and a read position at the store's newest
  /// would leave it unread (#2079).
  func markRead(conversationId: String, maybeThroughMessageId: String? = nil) async {
    if let maybeThroughMessageId {
      try? await core().markReadNotified(conversationId: conversationId, messageId: maybeThroughMessageId)
    } else {
      try? await core().markRead(conversationId: conversationId)
    }
    UNUserNotificationCenter.current().removeDeliveredNotifications(
      withIdentifiers: await deliveredIdentifiers(forConversation: conversationId))
  }

  func setFavorite(conversationId: String, isFavorite: Bool) async {
    try? await core().setFavorite(conversationId: conversationId, isFavorite: isFavorite)
  }

  /// Sets the status; with `until` it is automatic again from then ("Reset after", #1578).
  func setPresence(_ presence: Presence, until maybeUntil: Date? = nil) async {
    if let until = maybeUntil {
      try? await core().setPresenceUntil(presence: presence, untilMs: Int64(until.timeIntervalSince1970 * 1000))
    } else {
      try? await core().setPresence(presence: presence)
    }
  }

  func perform(_ action: ChatAction) async {
    try? await core().act(actionJson: action.json)
  }

  /// Like `perform`, but tells whether the core accepted the action.
  func performChecked(_ action: ChatAction) async -> Bool {
    do {
      try await core().act(actionJson: action.json)
      return true
    } catch {
      return false
    }
  }

  /// Like `perform`, but says why the core refused the action (nil when it was taken), so a form
  /// shows the refusal at its field and keeps the input (forms.md, "Submitting").
  func performReporting(_ action: ChatAction) async -> AppFailure? {
    do {
      try await core().act(actionJson: action.json)
      return nil
    } catch {
      return AppFailure(CoreFailure(error))
    }
  }

  // MARK: Files

  /// Importer for picked files, with the server's upload limit if the core knows it.
  func attachmentImporter() async -> AttachmentImporter {
    AttachmentImporter(directory: container.uploadsDirectory, maybeLimitBytes: await maxUploadBytes())
  }

  // MARK: Scheduled messages

  /// The messages waiting for their time, or nil while the core can't say.
  func scheduledOverview() async -> ScheduledOverview? {
    await answer(.scheduledMessages)?.overview
  }

  /// The user's open reminders (docs/reminders.md), or nil while the core can't say.
  func reminderOverview() async -> ReminderOverview? {
    await answer(.reminders)?.reminders
  }

  /// How many scheduled messages wait for the user, and whether scheduling is on; called when the
  /// account is ready and after a change that moved the scheduled list or its conversations.
  /// `false` when the read failed.
  @discardableResult
  func refreshScheduledAttention() async -> Bool {
    guard case .ready = phase else { return true }
    let maybeOverview = await scheduledOverview()
    if let overview = maybeOverview { scheduledConversationIds = Set(overview.messages.map(\.conversation)) }
    // A failed read keeps the composer's offer as it is.
    if let isEnabled = maybeOverview?.policy.isEnabled, isEnabled != isSchedulingEnabled {
      isSchedulingEnabled = isEnabled
    }
    let count = maybeOverview?.messages.filter(\.needsAttention).count ?? 0
    if count != scheduledAttentionCount { scheduledAttentionCount = count }
    let maybeTotal = maybeOverview.flatMap { overview in
      overview.policy.isEnabled || !overview.messages.isEmpty ? overview.messages.count : nil
    }
    if maybeTotal != maybeScheduledCount { maybeScheduledCount = maybeTotal }
    return maybeOverview != nil
  }

  /// A push or background task: seals again the scheduled messages whose group changed
  /// (docs/scheduled-messages.md). Another device being first isn't a failure.
  func sealScheduledMessages() async -> Bool {
    // A cold background launch has no phase yet: the core opens from the store, as for a push.
    guard let core = try? await core(createsKey: false) else { return false }
    // Shares the lock with the sync loop in the foreground; otherwise takes it like the extension does,
    // and releases exactly that hold when done (asleep with the lock held, iOS kills the app).
    let isSealed = await withProcessLock {
      do {
        try await core.sealScheduledMessages()
        return true
      } catch {
        AppLog.failure("sealing scheduled messages again", error)
        return false
      }
    }
    return isSealed ?? false
  }

  /// A `sync` wake-up: the sync loop runs until the connection is up and caught up, within the
  /// background push's time, so what came while the phone wasn't pushed for it is there when the app
  /// opens. The core stops the loop at the end unless the app is in the foreground.
  func catchUpInBackground() async -> Bool {
    // A cold background launch has no phase yet: the core opens from the store, as for a push.
    guard let core = try? await core(createsKey: false) else { return false }
    let budget = Self.maxBackgroundFlushSeconds - Self.backgroundStopMarginSeconds
    let isCaughtUp = await withProcessLock {
      do {
        _ = try await core.catchUpInBackground(maxWaitMs: UInt64(budget * 1000))
        return true
      } catch {
        AppLog.failure("catching up in the background", error)
        return false
      }
    }
    return isCaughtUp ?? false
  }

  /// Sends what a button on a notification changed (a reminder snoozed or done) while the app is in
  /// the background and nothing syncs; runs within the notification action's background job. What
  /// doesn't get there goes out on the next start.
  func sendPendingWhileClosed() async {
    guard isInBackground, !isSyncing, let core = try? await core(createsKey: false) else { return }
    let budget = Self.maxBackgroundFlushSeconds - Self.backgroundStopMarginSeconds
    _ = await withProcessLock {
      do {
        _ = try await core.flushPendingWork(maxWaitMs: UInt64(budget * 1000))
      } catch {
        AppLog.failure("sending a notification's action", error)
      }
    }
  }

  func maxUploadBytes() async -> Int64? {
    await answer(.maxUploadBytes)?.maybeBytes
  }

  /// Others' reactions to the user's messages in the conversation not seen yet (offline from the
  /// local store).
  func olderHistory(conversationId: String) async -> OlderHistory? {
    await answer(.olderHistory(conversationId: conversationId))?.olderHistory
  }

  /// `nil` when the read failed; none unseen when the answer names none.
  func unseenReactions(conversationId: String) async -> UnseenReactions? {
    guard let read = await answer(.unseenReactions(conversationId: conversationId)) else { return nil }
    return read.unseen ?? UnseenReactions()
  }

  /// The oldest message not read yet, which a conversation opens at (#2013); nil when all is read.
  func firstUnread(conversationId: String) async -> String? {
    await answer(.firstUnread(conversationId: conversationId))?.maybeMessage
  }

  /// Files, link previews and other extras of the given messages, by message id.
  func extras(conversationId: String, messageIds: [String]) async -> [String: MessageExtras] {
    await extrasIfRead(conversationId: conversationId, messageIds: messageIds) ?? [:]
  }

  /// Like ``extras(conversationId:messageIds:)``, `nil` when the read failed: a screen keeps the
  /// extras it shows then, and reads again (#2533).
  func extrasIfRead(conversationId: String, messageIds: [String]) async -> [String: MessageExtras]? {
    guard !messageIds.isEmpty else { return [:] }
    guard let read = await answer(.messageExtras(conversationId: conversationId, messageIds: messageIds)) else {
      return nil
    }
    return Dictionary((read.extras ?? []).map { ($0.message, $0) }, uniquingKeysWith: { first, _ in first })
  }

  /// The composer text left unsent in the conversation or thread (empty: none).
  func draft(conversationId: String, threadId: String?) async -> String {
    await answer(.draft(conversationId: conversationId, maybeThreadId: threadId))?.maybeBody ?? ""
  }

  /// What the composer of the conversation replies to, from before the app was killed (#1115).
  func draftReply(conversationId: String) async -> ComposerReply? {
    await answer(.draftReply(conversationId: conversationId))?.maybeReply.flatMap(ComposerReply.init(stored:))
  }

  /// The link preview under the composer's draft (#2073); none when it can't be read.
  func composerLinkPreview(conversationId: String, threadId: String?) async -> ComposerLinkPreview {
    await answer(.composerLinkPreview(conversationId: conversationId, maybeThreadId: threadId))?.preview ?? .none
  }

  func drafts() async -> [DraftItem] {
    await answer(.drafts)?.drafts ?? []
  }

  /// The files of a draft (#1220), in the order they were attached; nil while the core can't say.
  func draftFiles(conversationId: String, threadId: String?) async -> [DraftFileItem]? {
    let query = ChatQuery.draftFiles(conversationId: conversationId, maybeThreadId: threadId)
    guard let json = try? await core().query(queryJson: query.json) else { return nil }
    return Wire.decode(DraftFilesAnswer.self, from: json)?.files
  }

  func sentMessages() async -> [SentItem] {
    await answer(.sentMessages)?.sent ?? []
  }

  /// The newest `limit` files of the conversation, newest first, without their thumbnails (#2512);
  /// nil when the core can't answer.
  func filesPage(conversationId: String, limit: Int) async -> FilePage? {
    await answer(.conversationFilesPage(conversationId: conversationId, limit: limit)).flatMap(FilePage.init(answer:))
  }

  /// One file of a message, with its thumbnail's reference (#2512, #2674); nil when this device has
  /// no such file. The answer is decoded off the main actor, as every answer that may be large.
  func file(conversationId: String, messageId: String, fileId: String) async -> FileInfo? {
    let query = ChatQuery.conversationFile(conversationId: conversationId, messageId: messageId, fileId: fileId)
    guard let json = try? await core().query(queryJson: query.json) else { return nil }
    return await Task.detached(priority: .userInitiated) { Wire.decode(ChatAnswer.self, from: json)?.file }.value
  }

  // MARK: The views of a space (#954), filtered by the core on this device

  /// The newest `maxFiles` files of the space, newest first, without their thumbnails (#2512); nil
  /// when the core can't answer.
  func filesPage(spaceId: String, maxFiles: Int) async -> FilePage? {
    await answer(.spaceFilesPage(spaceId: spaceId, maxFiles: maxFiles)).flatMap(FilePage.init(answer:))
  }

  func savedItems(spaceId: String) async -> [SavedItem] {
    await answer(.spaceSavedItems(spaceId: spaceId))?.items ?? []
  }

  func calls(spaceId: String) async -> [CallHistoryItem] {
    await answer(.spaceCallHistory(spaceId: spaceId))?.calls ?? []
  }

  /// The IDs of the DMs and group DMs the space shows (#701), as the core decided them.
  func spaceDirectConversationIds(spaceId: String) async -> [String] {
    guard let json = try? await core().snapshot(), let snapshot = Wire.decode(SpaceDirectSnapshot.self, from: json) else {
      return []
    }
    return snapshot.spaces.first { $0.id == spaceId }?.directConversations ?? []
  }

  // MARK: Meetings

  /// The user's meetings that haven't ended, soonest first, read through the core's upkeep
  /// (#1841): the organizer's signed admitters of meetings that run or start within a day stay
  /// current, and edits whose chat change is still owed are finished.
  func meetings() async -> [Meeting] {
    guard let json = try? await core().meetingUpkeep(),
      let list = Wire.decode(MeetingList.self, from: json)
    else { return [] }
    return upcomingMeetings(list.meetings, nowMs: Int64(Date().timeIntervalSince1970 * 1000))
  }

  func setRsvp(meetingId: String, answer: RsvpAnswer) async -> Bool {
    let body = jsonText(["status": answer.rawValue])
    do {
      _ = try await core().apiRequest(method: "PUT", path: "/meetings/\(meetingId)/rsvp", maybeBody: body)
      return true
    } catch {
      return false
    }
  }

  // MARK: Notification rules and prefetch

  func mentionSettings() async -> MentionSettings {
    (try? await core().mentionSettings())
      ?? MentionSettings(isFirstNameMention: true, doChannelMentionsNotify: true, keywords: [])
  }

  /// The core keeps them in the store, so the notification extension applies them too.
  func setMentionSettings(_ settings: MentionSettings) async {
    try? await core().setMentionSettings(settings: settings)
    settingsSyncer().localMayHaveChanged()
  }

  /// The sync of the settings that follow the account (#1483); made on first use, and it watches the
  /// app's settings stores from then on.
  func settingsSyncer() -> SettingsSyncer {
    if let maybeSettingsSync { return maybeSettingsSync }
    let stores = AppSettingsStores(
      readMentions: { [weak self] in await self?.mentionSettings() ?? AppSettingsStores.defaultMentions },
      writeMentions: { [weak self] settings in try? await self?.core().setMentionSettings(settings: settings) })
    let syncer = SettingsSyncer(stores: stores, openCore: { [weak self] in self?.maybeCore })
    maybeSettingsSync = syncer
    // Any change of the app's UserDefaults; the syncer tells the user's own from its writes.
    settingsDefaultsObserver = NotificationCenter.default.addObserver(
      forName: UserDefaults.didChangeNotification, object: nil, queue: .main
    ) { _ in
      MainActor.assumeIsolated { syncer.localMayHaveChanged() }
    }
    return syncer
  }

  func segmentPrefetch() async -> SegmentPrefetchMode {
    (try? await core().segmentPrefetch()) ?? .unmeteredOnly
  }

  func setSegmentPrefetch(_ mode: SegmentPrefetchMode) async {
    try? await core().setSegmentPrefetch(mode: mode)
    if mode == .off {
      SegmentPrefetchTask.cancel()
    } else {
      SegmentPrefetchTask.schedule()
    }
  }

  /// Runs in a background processing task (power and network): downloads the search index
  /// segments this device doesn't have yet, if the setting allows it on this network. `true` when
  /// there was nothing to do or the download went through.
  func runSegmentPrefetch() async -> Bool {
    guard let core = try? await core() else { return true }
    guard let mode = try? await core.segmentPrefetch(), mode != .off else { return true }
    let isMetered = await NetworkPath.isMetered()
    guard mode == .always || !isMetered else { return true }
    // Shares the foreground app's lock; otherwise takes it like the extension does.
    let isFetched = await withProcessLock {
      (try? await core.prefetchSegments(isNetworkMetered: isMetered, maxTotalBytes: Self.segmentPrefetchCapBytes))
        != nil
    }
    return isFetched ?? false
  }

  // MARK: Scene and sync

  /// Foreground: this process syncs (it holds the cross-process lock, docs/e2ee.md §7).
  /// The screens show the local store at once; syncing catches up in the background.
  func sceneBecameActive() async {
    foregroundGeneration += 1
    // The move of the local store goes on in the foreground only (#2528). A start it stopped when
    // the app left (or that began in the background) failed as storage: it opens again now.
    setStoreMovesPaused(isPaused: false)
    if case .failed(.storage) = phase { await retry() }
    await resumeStoreAhead()
    guard case .ready = phase else { return }
    // The extension may have written while the app was suspended, and its notification not reached
    // this process: every screen reads again now (the core drops what the disk no longer holds,
    // #1115), also where the core's numbers didn't move.
    storeDidChange(isFromOtherProcess: true)
    // The time in the background doesn't count: the reconnect gets the whole grace period.
    connectionDownSince = connectionAppReturned(down: connectionDownSince, nowMs: Date.now.unixMs)
    refreshCrashReports()
    await startSyncing()
    // What happened to the meetings meanwhile: the list and the lobbies are read once (#2258).
    meetingsChanged()
    await reconcileNotifications()
    // APNs hands out the token once per launch, but the app may stay suspended for days: retry a
    // registration that failed (server unreachable) and re-seal the token when it is due.
    await pushUpkeep()
  }

  /// The app leaves the foreground; call it synchronously from the scene change, before anything
  /// else. Asks for background time at once (Apple: before the work starts, not at its end), sends
  /// what still waits for the server (outbox, uploads, queued actions) within it, stops syncing and
  /// closes the store, so the app is never suspended mid-write or holding a lock in the shared
  /// container (issues #158, #2179). From here on push wakes the app (robustness.md, "Lifecycle").
  /// What is left goes out on the next start; the core keeps it in the store.
  func sceneWillEnterBackground() {
    // A move of the local store under way stops after its current chunk and lets go of its files:
    // a suspended app holding a lock in the shared container is killed (0xdead10cc, #2528).
    setStoreMovesPaused(isPaused: true)
    let time = beginBackgroundJob("Send pending messages")
    // The browser approves this phone (#2783): fresh time for this stay in the background.
    if maybeBrowserLinkTime != nil, case .linking = phase { holdBrowserLinkTime() }
    let generation = foregroundGeneration
    // The next refill of the calendar's reminders while the app is away (docs/calendar.md §8).
    if case .ready = phase { CalendarRefillTask.schedule() }
    Task {
      await flushPendingWork()
      // Back in the foreground meanwhile: it keeps syncing.
      if generation == foregroundGeneration {
        await stopSyncing()
        if case .ready = phase, await segmentPrefetch() != .off { SegmentPrefetchTask.schedule() }
      }
      await endBackgroundJob(time)
    }
  }

  /// Runs `work` while the app is in the background (#2179): a push, a background task, a
  /// notification action, the end of a call. iOS grants time for it, the store opens for it if it
  /// was closed, and once the last such job ended the app is brought into the state it may be
  /// suspended in (`prepareForSuspension`). In the foreground it just runs.
  func inBackgroundJob<T>(_ name: String, _ work: () async -> T) async -> T {
    let time = beginBackgroundJob(name)
    let result = await work()
    await endBackgroundJob(time)
    return result
  }

  /// `backgroundTimeExpired` from a `BGTask`'s expiry handler, which iOS may call on any thread:
  /// runs on the main thread and returns once the store is closed.
  nonisolated static func backgroundTaskExpired() {
    if Thread.isMainThread {
      MainActor.assumeIsolated { shared.backgroundTimeExpired() }
    } else {
      // blocking-ok: the expiry thread waits for the main thread, not the other way round.
      DispatchQueue.main.sync { MainActor.assumeIsolated { shared.backgroundTimeExpired() } }
    }
  }

  /// iOS's time for background work ran out before the work ended (the expiry of a background task
  /// or a `BGTask`): the app is suspended right after this returns, so the store closes now, whatever
  /// still runs on it. That work fails and is done later; the store keeps what it had (the outbox).
  func backgroundTimeExpired() {
    guard isInBackground, calls.activeCall == nil else { return }
    suspension.timeExpired()
    // The core stops syncing as the store closes; the next foreground starts it again.
    syncStops += 1
    isSyncing = false
    dropProcessLock()
    guard let core = maybeCore else { return }
    suspension.storeSuspended()
    // Waits here, on the main thread, at most `MAX_STORE_CLOSE_WAIT` (2 s): an expiry handler
    // can't wait asynchronously, and iOS suspends the app once it returned.
    // blocking-ok: on the main thread on purpose, at most 2 s: iOS suspends once the handler returns.
    let suspended = core.suspend()
    Self.syncLog.notice("background time ran out; store: \(String(describing: suspended), privacy: .public)")
  }

  /// Presence (issue #472): the app came to the foreground, went to the background, or the user
  /// touched it. The open core tells the server (input at most every 30 s), so coming back ends an
  /// away timeout at once. Opens no core and never waits; call it before starting or stopping sync,
  /// so the report is queued ahead of them.
  func reportActivity(_ activity: AppActivity) {
    // A closed store drops the report: the foreground's goes again once the store is open (#2179).
    if activity == .foreground, suspension.isStoreSuspended { isForegroundReportOwed = true }
    maybeCore?.reportActivity(activity: activity)
  }

  // MARK: Push

  // "v2": sealed for the push gateway (docs/push-gateway.md); a registration made by an older version
  // (the raw token) is replaced at the first launch.
  private static let pushTokenKey = "apnsToken.v2"
  /// When the registration was last registered or checked for its reseal (Unix seconds).
  private static let pushCheckedAtKey = "apnsTokenCheckedAt"
  /// Search index segments kept on the phone by the background prefetch (newest months first).
  private static let segmentPrefetchCapBytes: UInt64 = 512 * 1024 * 1024

  /// Asks for the permission and registers with APNs; the token arrives in `didRegisterForRemoteNotifications`.
  func enablePush() async {
    let center = UNUserNotificationCenter.current()
    NotificationCategories.register(in: center)
    let granted = (try? await center.requestAuthorization(options: [.alert, .sound, .badge])) ?? false
    pushStatus = granted ? .enabled : .denied
    if granted { UIApplication.shared.registerForRemoteNotifications() }
  }

  /// After sign-in: registers again when notifications are allowed. The first time, the chat list
  /// asks with a line on why (`NotificationPromptCard`) instead of the bare system prompt.
  private func resumePush() async {
    let settings = await UNUserNotificationCenter.current().notificationSettings()
    switch settings.authorizationStatus {
    case .notDetermined: pushStatus = .unknown
    case .denied: pushStatus = .denied
    default: await enablePush()
    }
  }

  /// The APNs device token: registers it with the server (a fresh push key for the extension).
  func didRegister(deviceToken: Data) async {
    let token = deviceToken.hexString
    maybePushToken = token
    // A token APNs hands out anew is registered at once (once connected), not after the pause.
    if UserDefaults.standard.string(forKey: Self.pushTokenKey) != token { maybeLastPushAttempt = nil }
    await pushUpkeep()
  }

  /// Whether this device's push token is registered with the server (diagnostics).
  var isPushTokenRegistered: Bool {
    UserDefaults.standard.string(forKey: Self.pushTokenKey) != nil
  }

  /// A notification's tap or action (reply, mark as read, answer or decline a call).
  /// The conversation ID comes from the notification, which a forged push could fill: it is only
  /// acted on if the local store knows that conversation (the extension sets it from the decrypted
  /// payload, and drops it when it decrypted nothing). A tap also opens a conversation the store
  /// doesn't have yet when the core kept what a notification of it showed (issue #1065): the
  /// screen shows that until the sync brings the conversation.
  /// Reply, mark-as-read and answer also need the extension's tag over the ID
  /// (`NotificationAuthenticator`): the server can show an alert without the extension, naming a
  /// conversation the user is in.
  func handle(
    notificationAction identifier: String, conversationId: String, tag: String?, replyText: String?,
    maybeThreadId: String? = nil, notificationId: String? = nil, maybeMessageId: String? = nil,
    maybeMeetingId: String? = nil, maybeNotesPage: String? = nil
  ) async {
    guard let read = await conversationsIfRead() else {
      // The store didn't answer (it may be opening again, or busy behind a stuck connection, #2374).
      // A tap still opens the conversation: the screen shows it once a read succeeds, or what the
      // notification showed, or nothing for an ID the store doesn't know. Nothing else is done on
      // an ID the store couldn't confirm.
      if identifier == UNNotificationDefaultActionIdentifier { openConversationId = conversationId }
      return
    }
    guard let conversation = read.first(where: { $0.id == conversationId }) else {
      if identifier == UNNotificationDefaultActionIdentifier, await notifiedConversation(conversationId) != nil {
        openConversationId = conversationId
      }
      return
    }
    let isAuthentic = NotificationAuthenticator().isValid(tag: tag, for: conversationId)
    switch identifier {
    case NotificationCategories.replyAction:
      if isAuthentic, let replyText, !replyText.isEmpty {
        await send(conversationId: conversationId, threadId: maybeThreadId, body: replyText)
      }
    case NotificationCategories.markReadAction:
      if isAuthentic { await markRead(conversationId: conversationId, maybeThroughMessageId: maybeMessageId) }
    case NotificationCategories.answerCallAction:
      removeDelivered(notificationId)
      openConversationId = conversationId
      if isAuthentic { calls.startCall(conversationId: conversationId, displayName: conversation.name) }
    case NotificationCategories.joinMeetingAction:
      removeDelivered(notificationId)
      openConversationId = conversationId
      guard isAuthentic else { return }
      if let meetingId = maybeMeetingId { await prepareMeetingJoinFromNotice(meetingId: meetingId) }
      calls.startCall(conversationId: conversationId, displayName: conversation.name)
    case NotificationCategories.declineCallAction:
      // There is no decline call in the core yet: the ring stops here, the caller rings on.
      removeDelivered(notificationId)
    default:
      openConversationId = conversationId
      reopen(conversationId)
      // A mention in the channel's notes opens them on its page (#2361); "" names the first page.
      if let page = maybeNotesPage {
        openedNotes = OpenedNotes(conversationId: conversationId, maybePageId: page.isEmpty ? nil : page)
      }
    }
  }

  /// A conversation opened from outside the app again (a notification tapped): if it is the one on
  /// screen already, nothing else makes it read again (#2206).
  private func reopen(_ conversationId: String) {
    reopenedConversation = ReopenedConversation(id: conversationId, count: (reopenedConversation?.count ?? 0) &+ 1)
  }

  /// Opens a sealed wake-up with the core in this process (a silent push, a VoIP push, or one the
  /// extension couldn't open because the app held the store). `nil` if it can't be read.
  func openPush(_ sealed: Data) async -> PushNotification? {
    // A VoIP push reaches the app suspended, with the store closed (#2179).
    await inBackgroundJob("Open push") { await openSealedPush(sealed) }
  }

  private func openSealedPush(_ sealed: Data) async -> PushNotification? {
    guard let core = try? await core() else { return nil }
    // Shares the foreground app's lock; otherwise takes it like the extension does.
    let maybeNotification = await withProcessLock {
      try? await core.notificationForPush(payload: sealed, utcOffsetMinutes: PushClock.utcOffsetMinutes())
    }
    return maybeNotification ?? nil
  }

  /// A background (`content-available`) push: a `dismiss` removes what was read or ended elsewhere
  /// and sets the badge; a `sync` fetches what came meanwhile (notifications.md, "Sync wake-ups").
  func handleBackgroundPush(_ userInfo: [AnyHashable: Any]) async -> UIBackgroundFetchResult {
    await inBackgroundJob("Background push") { await openBackgroundPush(userInfo) }
  }

  private func openBackgroundPush(_ userInfo: [AnyHashable: Any]) async -> UIBackgroundFetchResult {
    guard let sealed = PushPayload.sealedBytes(from: userInfo) else { return .noData }
    guard let notification = await openPush(sealed) else { return .failed }
    switch notification.kind {
    case .dismiss:
      await DeliveredNotifications.apply(dismiss: notification)
      if notification.maybeCallId != nil {
        calls.endRinging(conversationId: notification.conversationId, maybeCallId: notification.maybeCallId)
      }
      return .newData
    case .sync:
      let isCaughtUp = await catchUpInBackground()
      // A reminder set or handled on another device may be why this phone was woken: planned before
      // the app is suspended again.
      await ownReminders.refill(self)
      return isCaughtUp ? .newData : .failed
    case .scheduledSeal:
      if await sealScheduledMessages() { return .newData }
      // iOS gave too little time or no network: ask for a later run. It may not come, and the list says
      // what that means.
      ScheduledSealTask.schedule()
      return .failed
    case .message, .call, .meetingReminder, .meetingStart, .meetingCoHost, .meetingHandover, .test, .unknown:
      // Not sent as background pushes; only the badge is taken.
      await DeliveredNotifications.setBadge(notification.maybeBadge)
      return .noData
    }
  }

  /// The system asks the foreground app how to present a notification. One the extension built is
  /// shown unless its conversation is on screen; one it couldn't open (the app held the store) still
  /// has the sealed wake-up, which the app opens and shows itself.
  func presentation(for notification: UNNotification) async -> UNNotificationPresentationOptions {
    let content = notification.request.content
    if content.userInfo[NotificationKeys.kind] as? String == OwnReminders.kind {
      // Shown here: the user's other devices stay quiet.
      Task { await ownReminders.refill(self) }
      return [.banner, .sound, .list]
    }
    guard let sealed = PushPayload.sealedBytes(from: content.userInfo) else {
      let conversationId = content.userInfo[NotificationCategories.conversationKey] as? String
      return conversationId != nil && conversationId == visibleConversationId ? [] : [.banner, .sound, .list]
    }
    guard let opened = await openPush(sealed) else { return [.banner, .sound, .list] }
    await present(opened, base: content)
    return []
  }

  /// A time the screens show passed (a poll's closing, #205): they read again, as after a change,
  /// and the core counts with the new time.
  func noteTimePassed() {
    storeChanges.everythingChanged()
  }

  // MARK: Delivered notifications and badge

  /// The store changed (this process's core, or the extension): screens re-read what the change
  /// concerns, and notifications of conversations that are read now go. The extension's commits
  /// reach no number of this core's, so every screen reads again after one.
  private func storeDidChange(isFromOtherProcess: Bool = false) {
    let isTold = isFromOtherProcess ? storeChanges.everythingChanged() : storeChanges.changed()
    // Only a core that can't tell what moved may have found the store unreadable.
    if !isTold { leaveIfStoreTurnedUnreadable() }
    // Cheap getters over memory, of what the core keeps outside the store and announces with a
    // change: the refusals of queued actions (delete a channel or space, …) and the calls running.
    if let failure = maybeCore?.takeCommandFailures().last { maybeQueuedFailure = AppFailure(failure) }
    readRunningCalls()
    if maybeCore != nil { settingsSyncer().storeDidChange() }
    homeWidget.storeDidChange(self)
    calendarReminders.storeDidChange(self)
    ownReminders.storeDidChange(self)
    notificationLimits.storeDidChange(self)
    shareTargetsUpdater.storeDidChange(self)
    followTyping()
    calls.storeDidChange()
    let wasConnected = connection?.isConnected == true
    setConnection(maybeCore?.connectionState())
    if connection?.isConnected == true && !wasConnected {
      Task { [weak self] in await self?.pushUpkeep() }
      // The server is back: pictures that failed meanwhile ask now.
      pictureRetries.outageEnded()
    }
    Task { [weak self] in await self?.refreshLinkRequests() }
    Task { [weak self] in await self?.refreshJoinRequests() }
    scheduledRead.run(at: storeChanges.revision(of: .conversations(scheduledConversationIds))) { [weak self] in
      await self?.refreshScheduledAttention() ?? true
    }
    expiringGuestsRead.run(at: storeChanges.revision(of: .shared)) { [weak self] in
      await self?.refreshExpiringGuests() ?? true
    }
    Task { [weak self] in await self?.checkMeetingsRevision() }
    guard maybeReconcile == nil else { return }
    maybeReconcile = Task { [weak self] in
      // Coalesces a burst of changes (a sync delivers many) into one pass.
      try? await Task.sleep(for: .milliseconds(500))
      await self?.reconcileNotifications()
      self?.maybeReconcile = nil
    }
  }

  /// Shows `requests` as prompts.
  private func applyLinkRequests(_ requests: [LinkRequestItem]) {
    let prompts = LinkPrompts.merge(
      current: linkPrompts, requests: requests, readAt: Date(), hiding: maybeLinkReview?.maybeRequestId)
    if prompts != linkPrompts { linkPrompts = prompts }
    armLinkExpiry()
  }

  /// The one timer of the prompts: wakes when the first one runs out and drops it. Nothing runs
  /// while no prompt is shown.
  private func armLinkExpiry() {
    maybeLinkExpiry?.cancel()
    maybeLinkExpiry = nil
    guard let expiry = LinkPrompts.nextExpiry(of: linkPrompts) else { return }
    maybeLinkExpiry = Task { [weak self] in
      // A moment past the deadline, so the prompt is expired when it is checked.
      try? await Task.sleep(for: .seconds(max(expiry.timeIntervalSinceNow, 0) + 0.2))
      guard !Task.isCancelled else { return }
      self?.dropExpiredLinkPrompts()
    }
  }

  private func dropExpiredLinkPrompts() {
    let now = Date()
    linkPrompts.removeAll { $0.isExpired(at: now) }
    armLinkExpiry()
  }

  /// While the app is open: the core's attention after a change ([readAttention]). In the
  /// background the push path sets the badge (the core counts it there, docs/unread-model.md §4.6).
  func reconcileNotifications() async {
    guard case .ready = phase, UIApplication.shared.applicationState != .background else { return }
    await readAttention()
  }

  /// Reads what changed of the core's attention (docs/unread-model.md §4.5), one read at a time:
  /// the rows that changed since the last read, never a pass over the chat list. Notifications of
  /// conversations read now go, and the icon badge takes the core's count.
  func readAttention() async {
    let previous = maybeAttentionRead
    let read = Task { [weak self] in
      await previous?.value
      await self?.readAttentionNow()
    }
    maybeAttentionRead = read
    await read.value
  }

  private func readAttentionNow() async {
    guard case .ready = phase, let core = try? await core() else { return }
    if maybeAttentionCore != ObjectIdentifier(core) {
      // Another account's core: its revisions start over.
      maybeAttentionCore = ObjectIdentifier(core)
      attentionRevision = 0
      attentionRows = [:]
    }
    // A failed read keeps what is shown; the next change reads again.
    guard let totals = try? await core.attentionTotals(),
      let changed = try? await core.summariesSince(revision: attentionRevision)
    else { return }
    attentionRevision = changed.revision
    var read = Set<String>()
    for row in changed.rows {
      if row.maybeBadge == nil { read.insert(row.conversationId) }
      attentionRows[row.conversationId] = row
    }
    if attentionTotals != totals { attentionTotals = totals }
    await DeliveredNotifications.removeRead(conversations: read)
    await DeliveredNotifications.setBadge(totals.appBadge)
  }

  /// Shows a push the app opened itself in the foreground, by the same rules as the extension (the
  /// app can drop a notification, so it behaves as with the filtering entitlement).
  private func present(_ notification: PushNotification, base: UNNotificationContent) async {
    let builder = NotificationContentBuilder(strings: .localized)
    let flags = PushFlags(notification)
    let maybeContent: UNNotificationContent?
    switch PushPresentation.of(flags, canFilter: true) {
    case .message, .quietMessage:
      guard notification.conversationId != visibleConversationId else { return }
      await DeliveredNotifications.removeEarlier(of: notification)
      maybeContent = builder.message(for: notification, presentation: .message, base: base).content
    case .test:
      maybeContent = builder.test(for: notification, base: base)
    case .meeting:
      maybeContent = builder.meeting(for: notification, base: base)
    case .meetingHost:
      maybeContent = builder.meetingHost(for: notification, base: base)
    case .callKit, .callAlert:
      // The open app rings through the gateway (`onIncomingCall`); nothing to add.
      maybeContent = nil
    case .drop, .quietGeneric:
      if notification.kind == .dismiss { await DeliveredNotifications.apply(dismiss: notification) }
      maybeContent = nil
    }
    await DeliveredNotifications.setBadge(flags.maybeBadge)
    guard let content = maybeContent else { return }
    let request = UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
    try? await UNUserNotificationCenter.current().add(request)
  }

  private func removeDelivered(_ maybeIdentifier: String?) {
    guard let identifier = maybeIdentifier else { return }
    UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [identifier])
  }

  // MARK: Calls

  /// Joins the conversation's call (CallKit asked: answered, or started by the user).
  /// `isMuted`: the microphone stays muted from the first frame.
  /// `progress` hears while the join waits for this device's way into the call's encryption (#1994).
  func joinCall(
    conversationId: String, isMuted: Bool = false, progress: JoinProgress? = nil
  ) async throws -> CallSession {
    let core = try await core()
    // Read at the join; a change during the call reaches it through `followCallDirectSetting`.
    core.setCallDirectConnections(isAllowed: CallDirectSetting.isAllowed)
    return try await core.joinCall(conversationId: conversationId, isMuted: isMuted, maybeProgress: progress)
  }

  /// "Connect directly in calls" changed (here or from the account): a running call follows (#127).
  func followCallDirectSetting() async {
    guard let core = try? await core() else { return }
    core.setCallDirectConnections(isAllowed: CallDirectSetting.isAllowed)
  }

  /// Answers a ring: joins only while the call that rang (`maybeCallId`, when the ring named it)
  /// still runs. A ring whose call is over throws `CallEnded` and starts no call of its own.
  func answerCall(
    conversationId: String, maybeCallId: String?, isMuted: Bool = false, progress: JoinProgress? = nil
  ) async throws -> CallSession {
    let core = try await core()
    core.setCallDirectConnections(isAllowed: CallDirectSetting.isAllowed)
    return try await core.answerCall(
      conversationId: conversationId, maybeCallId: maybeCallId, isMuted: isMuted, maybeProgress: progress)
  }

  /// Measures the link to the call service before a call (#1969): the call then starts on the
  /// voice step and video the link carries. Once per network (the core keeps it and drops it on a
  /// change), only in the foreground; nothing waits for it and a failure shows nothing.
  func measureLink(meetingId: String? = nil) {
    Task {
      guard let core = try? await core() else { return }
      await core.measureLink(meetingId: meetingId)
    }
  }

  /// "Add people" in a DM or group DM call, or "Add notetaker" where the notetaker is no member:
  /// the meeting room the call moves into (docs/meetings.md, "A call becomes a meeting"). The same
  /// `requestKey` gets the same room.
  func addPeopleToCall(
    conversationId: String, inCall: [String], added: [String], maybeTitle: String? = nil, requestKey: String
  ) async throws -> String {
    try await core().addPeopleToCall(
      conversationId: conversationId, inCall: inCall, added: added, maybeTitle: maybeTitle, requestKey: requestKey)
  }

  /// The notetaker in the call of `conversationId` with `participants` (the others), as the
  /// verified policy names it (e2ee.md §8.2); `nil` without one or when it can't be read.
  func notetakerInCall(conversationId: String, participants: [String]) async -> NotetakerCallInfo? {
    try? await core().notetakerInCall(conversationId: conversationId, participantUserIds: participants)
  }

  /// Whether the call running in `conversationId` has the notetaker in it, for the notice before
  /// joining (e2ee.md §8.2): who it is comes from the verified policy, who is in the call from the
  /// server's roster. `false` when none runs or it can't be read.
  func isNotetakerInRunningCall(conversationId: String) async -> Bool {
    guard let participants = try? await core().callParticipants(conversationId: conversationId) else {
      return false
    }
    return await notetakerInCall(conversationId: conversationId, participants: participants)?.isPresent ?? false
  }

  /// Where the call of `conversationId` moved to (issue #1321): the room the user is in whose call
  /// runs now, for the notice before joining. `nil` when nothing moved, it is over or unreadable.
  func movedCallHint(conversationId: String) async -> MovedCallHint? {
    try? await core().movedCallHint(conversationId: conversationId)
  }

  /// "Add notetaker" where the call is: asked in where it is a member or the core could add it
  /// (a channel whose members the user manages, a meeting the user organizes); `.moveToRoom` where
  /// the call has to move into a room with it.
  func bringInNotetaker(conversationId: String) async throws -> NotetakerAddition {
    try await core().bringInNotetaker(conversationId: conversationId)
  }

  /// "Remove notetaker" in the call of `conversationId`.
  func sendNotetakerAway(conversationId: String) async throws {
    try await core().sendNotetakerAway(conversationId: conversationId)
  }

  /// The user's own ID once the account is ready.
  var maybeUserId: String? {
    if case .ready(let account) = phase { return account.userId }
    return nil
  }

  /// Who moved the call and whom they added, once the DM's encrypted announcement is in (`nil`
  /// before; asked again on later store changes).
  func callMoveOffer(from: String, to: String) async -> CallMoveInfo? {
    // A failed read is the same as "not in yet": the next store change asks again.
    try? await core().callMoveOffer(fromConversationId: from, toConversationId: to)
  }

  /// Checks an announced move before this device follows it; throws `CallMoveRefused` if it
  /// doesn't check out.
  func acceptCallMove(from: String, to: String) async throws {
    try await core().acceptCallMove(fromConversationId: from, toConversationId: to)
  }

  /// Where a message link points, if this device is in that conversation and has the message.
  func resolvePermalink(_ link: String) async -> PermalinkTarget? {
    await answer(.resolvePermalink(link: link))?.maybeTarget
  }

  /// The link to a message ("Copy link"), once the server has it.
  func permalink(conversationId: String, messageId: String) async -> String? {
    await answer(.permalink(conversationId: conversationId, messageId: messageId))?.maybeLink
  }

  /// Spaces, people and conversations for Browse.
  func browseSnapshot() async -> BrowseSnapshot? {
    guard let json = try? await core().snapshot() else { return nil }
    return Wire.decode(BrowseSnapshot.self, from: json)
  }

  /// Reads the stored list, a shared record: after a change that moved the shared scope. A failed
  /// read keeps what is shown (`false`); the next change reads again.
  @discardableResult
  func refreshExpiringGuests() async -> Bool {
    guard case .ready = phase else {
      if !expiringGuests.isEmpty { expiringGuests = [] }
      return true
    }
    guard let read = await answer(.expiringGuests) else { return false }
    let guests = read.guests ?? []
    if guests != expiringGuests { expiringGuests = guests }
    return true
  }

  /// Open spaces the user isn't in (#1526); `nil` when the core couldn't answer.
  func joinableSpaces() async -> [JoinableSpace]? {
    await answer(.joinableSpaces)?.spaces
  }

  func browseChannels(spaceId: String) async -> [BrowsableChannel] {
    await answer(.browseChannels(spaceId: spaceId))?.channels ?? []
  }

  /// The key backup as the core knows it (Settings > Security); `nil` before the first key bag sync.
  func keyBackup() async -> BackupSnapshot.KeyBackup? {
    guard let json = try? await core().snapshot() else { return nil }
    return Wire.decode(BackupSnapshot.self, from: json)?.security?.backup
  }

  /// Whether the owners noted another identity provider account for this user than the one they sign
  /// in with (Settings > Security, issue #1880).
  func isOwnAccountMismatched() async -> Bool {
    guard let json = try? await core().snapshot() else { return false }
    return Wire.decode(OwnRosterSnapshot.self, from: json)?.isOwnAccountMismatched == true
  }

  /// The code this user reads to an admin after their encryption was reset; `nil` in normal use.
  func ownResetCode() async -> String? {
    guard let json = try? await core().snapshot() else { return nil }
    return Wire.decode(OwnRosterSnapshot.self, from: json)?.security?.resetCode
  }

  /// The people whose security code changed, until the user accepts the new one (Settings > Security).
  func keyChanges() async -> [KeyChange] {
    guard let json = try? await core().snapshot(),
      let keys = Wire.decode(ContactKeysSnapshot.self, from: json),
      let people = Wire.decode(PeopleSnapshot.self, from: json)
    else { return [] }
    return keys.changes(namedBy: people)
  }

  /// Display names by user ID, for reply quotes; former accounts too, deleted ones by the app's own
  /// "Deleted user".
  func displayNames() async -> [String: String] {
    guard let json = try? await core().snapshot(), let people = Wire.decode(PeopleSnapshot.self, from: json) else {
      return [:]
    }
    return people.namesById
  }

  /// Reads who types anywhere, now and again every couple of seconds while someone does: typing
  /// indicators run out without an event (#882). A change of the store starts the reading over.
  private func followTyping() {
    typingTask?.cancel()
    typingTask = Task { [weak self] in
      while !Task.isCancelled {
        guard let self else { return }
        let places = await self.readTyping()
        if Task.isCancelled { return }
        // Equal places don't notify: a row follows only its own place.
        if self.typingNow != places { self.typingNow = places }
        if places.isEmpty { return }
        try? await Task.sleep(for: .seconds(2))
      }
    }
  }

  /// Everyone typing anywhere right now, by name (the people whose names aren't known left out).
  private func readTyping() async -> [TypingNow] {
    let places = (await answer(.typingNow)?.typing ?? []).filter { !$0.users.isEmpty }
    guard !places.isEmpty, let json = try? await core().snapshot(),
      let people = Wire.decode(PeopleSnapshot.self, from: json)
    else { return [] }
    let names = Dictionary((people.users ?? []).map { ($0.id, $0.displayName) }, uniquingKeysWith: { first, _ in first })
    return places.compactMap { place in
      let named = place.users.compactMap { names[$0] }.filter { !$0.isEmpty }
      return named.isEmpty ? nil : TypingNow(conversation: place.conversation, maybeThread: place.maybeThread, names: named)
    }
  }

  /// Who can be mentioned (lower-case usernames) and the user's own username, for highlighting.
  func mentionNames() async -> (usernames: Set<String>, me: String) {
    guard let json = try? await core().snapshot(), let people = Wire.decode(PeopleSnapshot.self, from: json) else {
      return ([], "")
    }
    return (Set((people.users ?? []).map { $0.username.lowercased() }), people.me.username)
  }

  func conversationName(_ conversationId: String) async -> String {
    await conversations().first { $0.id == conversationId }?.listName ?? "TeamCraft"
  }

  // MARK: Private

  /// The core of the signed-in account; opened on first use (a notification action may be the first).
  /// `createsKey: false` for background launches: the keychain read before first unlock fails rather
  /// than returning nothing, but a background path still never replaces a database key it can't find
  /// (that would lose the store); it fails and the foreground opens the core.
  ///
  /// Opening waits for the store (recovery after a kill, layout steps, the catalog build), which
  /// can take seconds: it runs off the main thread, and the start screen shows meanwhile. On the
  /// main thread the watchdog killed the app at every launch, and the same work started over.
  /// One open at a time: whoever asks meanwhile waits for it. A store closed for a suspension
  /// opens again off the main thread too (`resumeStore`).
  func core(createsKey: Bool = true) async throws -> TeamCraft {
    if let maybeCore {
      if suspension.isStoreSuspended { try await resumeStore(maybeCore) }
      return maybeCore
    }
    if let opening = maybeCoreOpening {
      let result = await opening.value
      if let maybeCore { return maybeCore }
      _ = try result.get()
      throw CoreFactoryError.noAccount
    }
    guard let account = container.activeAccount, vault.hasSession else { throw CoreFactoryError.noAccount }
    let factory = factory
    // A catch-up reports thousands of changes: one update per burst (`ChangeCoalescer`).
    let changes = ChangeCoalescer { [weak self] in self?.storeDidChange() }
    let listener = ClosureEventListener { changes.signal() }
    let opening = Task.detached(priority: .userInitiated) {
      // Off the main thread: asking for the space iOS can free may take a moment.
      StoreMoves.reportFreeStorage()
      do {
        return Result<TeamCraft, Error>.success(
          try await factory.open(account: account, createKey: createsKey, runsUpkeep: true, listener: listener))
      } catch {
        return .failure(error)
      }
    }
    maybeCoreOpening = opening
    LaunchSteps.mark(.storeOpening)
    let result = await opening.value
    // Signed out, or "try again", while it opened: that core is no longer the account's.
    guard maybeCoreOpening == opening else {
      if case .success(let stale) = result { Self.closeAside(stale) }
      throw CoreFactoryError.noAccount
    }
    maybeCoreOpening = nil
    let opened: TeamCraft
    do {
      opened = try result.get()
    } catch {
      LaunchSteps.mark(.storeOpenFailed)
      throw error
    }
    LaunchSteps.mark(.storeOpen)
    maybeCore = opened
    // A new core's store is open; a flag left from the one before (signed out) doesn't apply.
    suspension.storeResumed()
    setConnection(opened.connectionState())
    settingsSyncer().start()
    return opened
  }

  /// Forgets the open core (sign-out, "try again"), and an open under way with it.
  private func forgetCore() {
    if let core = maybeCore { Self.closeAside(core) }
    maybeCore = nil
    maybeCoreOpening = nil
  }

  /// Lets go of a core off the main thread: dropping the handle waits for the store's threads.
  private nonisolated static func closeAside(_ core: TeamCraft) {
    Task.detached(priority: .utility) { withExtendedLifetime(core) {} }
  }

  /// "Try again" in the banner: the open core checks its connection now. Opens no core.
  func networkChanged() {
    maybeCore?.networkChanged()
  }

  /// The device's network path changed (Wi-Fi to cellular, a VPN, airplane mode off): the grace
  /// period follows it, and on a change after the first path the core checks its connection now
  /// instead of waiting for its own detection and backoff.
  func networkPathChanged(isFirstPath: Bool, cameOnline: Bool) {
    observeConnection()
    if !isFirstPath { networkChanged() }
    // The device is back online: pictures that failed meanwhile ask now (issue #1617).
    if !isFirstPath, cameOnline { pictureRetries.outageEnded() }
  }

  /// Writes only what moved: read on every change of the store, an unchanged connection draws no
  /// screen that shows it again.
  private func setConnection(_ maybeConnection: ConnectionState?) {
    guard maybeConnection != connection else {
      observeConnection()
      return
    }
    Perf.connectionChanged(from: connection, to: maybeConnection)
    connection = maybeConnection
    if case .signInRequired = maybeConnection {
      Task { [weak self] in
        guard let self else { return }
        let isLost = await self.readsDeviceKeyLost()
        // The connection may have come back while the keychain answered.
        if case .signInRequired = self.connection { self.isDeviceKeyLost = isLost }
      }
    } else if isDeviceKeyLost {
      isDeviceKeyLost = false
    }
    observeConnection()
  }

  /// Whether the session's device key is gone: reads the keychain and the Secure Enclave, which can
  /// wait on `securityd`, so off the main thread (#2184).
  private func readsDeviceKeyLost() async -> Bool {
    let vault = vault
    return await Task.detached { vault.isDeviceKeyLost }.value
  }

  private func observeConnection() {
    let down = connectionObserved(
      down: connectionDownSince, isOnline: NetworkMonitor.shared.isOnline, maybeConnection: connection,
      isSyncStartFailing: false, nowMs: Date.now.unixMs)
    // Written only when it moved, so the banner doesn't draw again on every change.
    if down != connectionDownSince { connectionDownSince = down }
  }

  /// The calls running now (`runningCallCounts`): a getter over memory that never waits.
  private func readRunningCalls() {
    var counts: [String: Int] = [:]
    for call in maybeCore?.runningCalls() ?? [] {
      counts[call.conversationId] = call.participantUserIds.count
    }
    if counts != runningCallCounts { runningCallCounts = counts }
  }

  private func answer(_ query: ChatQuery) async -> ChatAnswer? {
    guard let json = try? await core().query(queryJson: query.json) else { return nil }
    return Wire.decode(ChatAnswer.self, from: json)
  }

  /// Picks the server at start: the stored one, a preconfigured one to confirm, or the entry.
  private func startWithServer() async {
    managedServer = ManagedServer.current()
    let stored = servers.activeServer
    // A stored entry the core no longer accepts is dropped; its server is entered again.
    if stored == nil { servers.forgetActive() }
    let decision = ServerStartDecision.decide(
      maybeStoredOrigin: stored?.address.origin, managed: managedServer, normalize: Self.normalizedOrigin)
    switch decision {
    case .useStored:
      maybeServer = stored
      brand.select(stored?.address)
      await refreshAccountState()
    case .forgetStoredAndCheck(let address):
      // The management locks another server: this account may not stay on the device.
      await endSession()
      servers.forgetActive()
      maybeServer = nil
      CrashReports.shared.forgetServer()
      await checkServer(address)
    case .check(let address):
      await checkServer(address)
    case .enterServer:
      phase = .needsServer(address: "", failure: nil)
    }
  }

  /// The origin `address` normalises to, `nil` when unusable.
  nonisolated private static func normalizedOrigin(_ address: String) -> String? {
    try? normalizeServerAddress(input: address, allowInsecureHttp: AppEnvironment.allowsInsecureHttp).origin
  }

  /// Signs the active account out on this device: push registration, keys, session and local
  /// plaintext go; the server entry stays.
  private func endSession() async {
    // A recording, its take and decoded voice messages don't outlive the account here (#204).
    VoicePlayer.shared.stop()
    VoiceRecorder.shared.discard()
    VoiceFolders.clearAll()
    await stopSyncing()
    await clearSpacePictures()
    // Before the keys go: deletes the push key here, ends the sealed device token at the gateway
    // and the registration on the server, so the server can't push to this phone any more.
    // Best effort and at most a few seconds; offline, the push key is still gone.
    if let core = try? await core() {
      await Self.awaitAtMost(seconds: 5) { try? await core.unregisterPush() }
      // A setup given up on leaves no keys behind, and its device is revoked (issue #415); the core
      // waits a few seconds for the server at most.
      await Self.awaitAtMost(seconds: 6) { try? await core.forgetUnfinishedSetup() }
    }
    // A local session also ends on the server (best effort; offline, the token just expires).
    if let local = vault.loadLocal(),
      let origin = (maybeServer ?? servers.activeServer).flatMap({ URL(string: $0.address.origin) })
    {
      let client = localAuth
      let token = local.accessToken
      await Self.awaitAtMost(seconds: 5) { await client.logout(origin: origin, accessToken: token) }
    }
    if let account = container.activeAccount {
      factory.deleteDatabaseKey(account: account)
    }
    forgetCore()
    setConnection(nil)
    readRunningCalls()
    vault.clear()
    NotificationAuthenticator().removeKey()
    container.wipeDownloads()
    container.pruneUploads(olderThan: 0)
    homeWidget.clear()
    notificationLimits.forget()
    shareTargetsUpdater.clear()
    attentionTotals = nil
    attentionRows = [:]
    attentionRevision = 0
    maybeAttentionCore = nil
    // What waits to be shared doesn't outlive the session on this device either.
    ShareInbox.shared()?.wipe()
    waitingShare = nil
    shareHandover = nil
    container.activeAccount = nil
    container.displayName = nil
    UserDefaults.standard.removeObject(forKey: Self.pushTokenKey)
    UserDefaults.standard.removeObject(forKey: Self.pushCheckedAtKey)
    maybeLastPushAttempt = nil
  }

  private func refreshAccountState() async {
    guard maybeServer != nil, vault.hasSession, let account = container.activeAccount else {
      phase = .signedOut(nil)
      return
    }
    // Also for a restored session: only then a later sign-in can tell somebody else from this person.
    // The same value as at the sign-in, not the core's user ID.
    claimWaitingShare(for: account)
    do {
      let core = try await core()
      LaunchSteps.mark(.accountState)
      let state = try await core.accountState()
      switch state {
      case .needsEnrollment(let hasExistingIdentity):
        phase = .needsEnrollment(hasExistingIdentity: hasExistingIdentity, failure: nil)
      case .storeUnreadable(let problem):
        phase = .storeUnreadable(problem, failure: nil)
      case .ready:
        await adopt(state)
      }
    } catch {
      let failure = CoreFailure(error)
      if await readsDeviceKeyLost() {
        // Nothing went out and nothing is lost but the key: the next sign-in replaces the session
        // and makes a new one (docs/e2ee.md §3.1.2).
        phase = .signedOut(.deviceKeyLost)
      } else if failure == .signedOut {
        vault.clear()
        phase = .signedOut(.signedOut)
      } else {
        phase = .failed(AppFailure(failure))
      }
    }
  }

  /// The app shows what the store holds before the core's client opened. Should that find the store
  /// unreadable after all, the core says so on the next change (issue #414): a getter over memory,
  /// not a read of the account on every change.
  private func leaveIfStoreTurnedUnreadable() {
    guard case .ready = phase, let problem = maybeCore?.storeProblem() else { return }
    phase = .storeUnreadable(problem, failure: nil)
  }

  /// One look at the open core's change ledger (`StoreChanges`): what moved since `since`. `nil`
  /// while no core is open or it can't tell (its engine stopped, opens again, or found the store
  /// unreadable), which moves everything. A getter over memory that never waits, so fine on the
  /// main actor; it opens no core.
  private func lookViewMoves(since: UInt64) -> ViewMoves? {
    guard let core = maybeCore, let moves = try? core.viewMovesSince(since: since) else { return nil }
    return ViewMoves(
      at: moves.at, isShared: moves.isShared, isPresence: moves.isPresence, conversationIds: moves.conversationIds)
  }

  private func adopt(_ state: AccountState) async {
    guard case .ready(let userId, let displayName, let fingerprint) = state else {
      phase = .needsEnrollment(hasExistingIdentity: true, failure: nil)
      return
    }
    container.displayName = displayName
    try? NotificationAuthenticator().ensureKey()
    phase = .ready(Account(userId: userId, displayName: displayName, identityFingerprint: fingerprint))
    LaunchSteps.mark(.ready)
    refreshCrashReports()
    if let core = try? await core() {
      await calls.attach(core: core)
    }
    readRunningCalls()
    await startSyncing()
    await refreshLinkRequests()
    // Before any change: the composer's "Send later" shows also when none comes (offline).
    await refreshScheduledAttention()
    await resumePush()
  }

  /// The signed-in server's crash reports setting (docs/crash-reports.md), in the background.
  private func refreshCrashReports() {
    guard let server = maybeServer else { return }
    Task { await CrashReports.shared.refresh(server: server) }
  }

  private func startSyncing() async {
    guard let core = try? await core() else { return }
    if isSyncing {
      // The background time ran out while syncing, which gave the lock up: take it back. A job may
      // hold it meanwhile; the sync loop then shares it and keeps it once the job is done.
      if !lockHolds.contains(.sync) { _ = await acquireSyncLock() }
      return
    }
    // Never sync beside the extension: both would refresh the rotating refresh token, and the
    // loser is signed out (docs/e2ee.md §7). It holds the lock at most for its push budget.
    LaunchSteps.mark(.syncLockWaiting)
    guard await acquireSyncLock() else { return }
    LaunchSteps.mark(.syncLockTaken)
    isSyncing = true
    do {
      try await core.start()
      LaunchSteps.mark(.syncStarted)
    } catch {
      // Not syncing after all: the next foreground tries again (issue #1142).
      Self.syncLog.error("sync not started: \(String(describing: error), privacy: .public)")
      isSyncing = false
      releaseProcessLock(for: .sync)
    }
  }

  /// Waits for the cross-process lock for the sync loop while the app is in the foreground; `false`
  /// once it left (the next foreground tries again), and when syncing was stopped meanwhile: then
  /// a take that succeeded late is let go again.
  private func acquireSyncLock() async -> Bool {
    let stops = syncStops
    while UIApplication.shared.applicationState != .background {
      if await takeProcessLock(for: .sync, timeout: Self.lockWaitSeconds) {
        guard stops == syncStops else {
          releaseProcessLock(for: .sync)
          return false
        }
        return true
      }
      guard stops == syncStops else { return false }
      AppLog.setup.notice("waiting for the notification extension to release the store")
    }
    return false
  }

  /// Runs `operation` holding the cross-process lock, shared with whoever in this process holds it,
  /// and lets go of exactly this hold afterwards. `nil`: the extension kept the lock.
  private func withProcessLock<T>(_ operation: () async -> T) async -> T? {
    let holder = LockHolder.job(UUID())
    guard await takeProcessLock(for: holder, timeout: 5) else { return nil }
    defer { releaseProcessLock(for: holder) }
    return await operation()
  }

  private func takeProcessLock(for holder: LockHolder, timeout: TimeInterval) async -> Bool {
    await lockHolds.take(for: holder, timeout: timeout)
  }

  /// `holder` is done; the lock goes once nobody in this process holds it.
  private func releaseProcessLock(for holder: LockHolder) {
    lockHolds.release(for: holder)
  }

  /// The store closes for a suspension, or the background time ran out: the lock goes now, whoever
  /// holds it (0xdead10cc). The sync loop takes it back in the foreground; a job still running
  /// finishes without it.
  private func dropProcessLock() {
    lockHolds.dropAll()
  }

  /// Gives the sync loop the background time to send what is pending, leaving a margin to stop
  /// syncing and close the store before it runs out.
  private func flushPendingWork() async {
    guard isSyncing, let core = try? await core() else { return }
    let remaining = UIApplication.shared.backgroundTimeRemaining
    let budget = min(remaining, Self.maxBackgroundFlushSeconds) - Self.backgroundStopMarginSeconds
    guard budget > 0 else { return }
    do {
      let left = try await core.flushPendingWork(maxWaitMs: UInt64(budget * 1000))
      if !left.isEmpty {
        AppLog.setup.notice(
          "left for the next start: \(left.sends) sends, \(left.uploads) uploads, \(left.actions) actions")
      }
    } catch {
      AppLog.failure("sending pending work in the background", error)
    }
  }

  // MARK: Suspension (#2179)

  private var isInBackground: Bool {
    UIApplication.shared.applicationState == .background
  }

  private func beginBackgroundJob(_ name: String) -> BackgroundTime {
    suspension.jobStarted()
    return BackgroundTime(name: name) { [weak self] in self?.backgroundTimeExpired() }
  }

  private func endBackgroundJob(_ time: BackgroundTime) async {
    suspension.jobEnded()
    await prepareForSuspension()
    time.end()
  }

  /// Brings the app into the state iOS may suspend it in (#2179): syncing stopped, the cross-process
  /// lock let go and the local store closed, every SQLite connection of it. A suspended app that
  /// holds a lock on a file in the App Group container is killed (0xdead10cc). Nothing happens in
  /// the foreground, while another background job runs (its end comes here again) or while a call
  /// runs (its end comes here again, `callEnded`).
  private func prepareForSuspension() async {
    guard suspension.shouldSuspend(isInBackground: isInBackground, hasActiveCall: calls.activeCall != nil) else {
      return
    }
    await stopSyncing()
    // Again: the foreground or a job may have come while syncing stopped.
    guard suspension.shouldSuspend(isInBackground: isInBackground, hasActiveCall: calls.activeCall != nil) else {
      return
    }
    dropProcessLock()
    guard let core = maybeCore else { return }
    suspension.storeSuspended()
    // blocking-ok: on a detached task, off the main thread.
    let suspended = await Task.detached { core.suspend() }.value
    Self.syncLog.info("store closed for the suspension: \(String(describing: suspended), privacy: .public)")
    // The foreground may have come while it closed: its resume found the store still open and
    // did nothing, then the suspension closed it. The store is closed now, so it opens again
    // here; otherwise every screen read nothing until the app was killed.
    if suspension.suspendEnded(isInBackground: isInBackground) {
      Self.syncLog.notice("the foreground came while the store closed; opening it again")
      await reopenAfterLateSuspension()
    }
  }

  /// The store closed after the foreground came back (`prepareForSuspension`): the foreground's
  /// start found it still open, so syncing started on the engine the suspension then closed, or
  /// failed. Opens the store again, starts syncing on the new engine and lets every screen read
  /// again, as the foreground does.
  private func reopenAfterLateSuspension() async {
    await resumeStoreAhead()
    guard !suspension.isStoreSuspended, case .ready = phase else { return }
    // The closed engine took its sync loop with it; the lock went with `dropProcessLock`.
    isSyncing = false
    storeDidChange(isFromOtherProcess: true)
    await startSyncing()
  }

  /// A call ended: in the background nothing needs the store any more (#2179).
  func callEnded() {
    guard isInBackground else { return }
    Task { await inBackgroundJob("Call ended") {} }
  }

  /// Opens a store closed for a suspension again, off the main thread, before the screens read
  /// from it: the app came to the foreground.
  private func resumeStoreAhead() async {
    guard suspension.isStoreSuspended, let core = maybeCore else { return }
    do {
      try await core.resume()
      storeResumed()
    } catch {
      // The next use of the core tries again.
      AppLog.failure("opening the store again", error)
      return
    }
    // Back in the background while it opened: closed again.
    await prepareForSuspension()
  }

  /// Opens a store closed for a suspension again when the core is used: in the foreground or for a
  /// background job. A screen reading in the background gets an error instead, so the store never
  /// stays open behind the app's back while it is suspended. Waits, off the main thread, while the
  /// store opens.
  private func resumeStore(_ core: TeamCraft) async throws {
    guard suspension.mayResume(isInBackground: isInBackground) else { throw CoreFactoryError.storeSuspended }
    try await core.resume()
    storeResumed()
  }

  private func storeResumed() {
    suspension.storeResumed()
    if isForegroundReportOwed, !isInBackground {
      isForegroundReportOwed = false
      maybeCore?.reportActivity(activity: .foreground)
    }
  }

  private func stopSyncing() async {
    // Also when not syncing yet: a start still waiting for the lock lets it go once it gets it.
    syncStops += 1
    guard isSyncing else { return }
    isSyncing = false
    if let core = try? await core() { try? await core.stop() }
    // A job still running keeps its hold; the lock goes when it is done.
    releaseProcessLock(for: .sync)
  }

  /// Waits for `operation`, but no longer than `seconds`; a slower operation keeps running.
  private static func awaitAtMost(seconds: Double, _ operation: @escaping @Sendable () async -> Void) async {
    await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
      let gate = ResumeOnce(continuation)
      Task {
        await operation()
        gate.resume()
      }
      Task {
        try? await Task.sleep(for: .seconds(seconds))
        gate.resume()
      }
    }
  }

  /// Registers the APNs token, or re-seals a registered one when that is due. The core pauses
  /// syncing for it and asks the server, so it never runs while the connection is down (it would
  /// hold up every read of the local store until the request gives up) and at most once a day
  /// otherwise; a failed attempt waits `PushUpkeepSchedule.retryPause`, not the next reconnect.
  private func pushUpkeep() async {
    guard case .ready = phase, connection?.isConnected == true, !isPushUpkeepRunning, let token = maybePushToken else {
      return
    }
    let defaults = UserDefaults.standard
    let isRegistered = defaults.string(forKey: Self.pushTokenKey) == token
    let maybeLastCheck = (defaults.object(forKey: Self.pushCheckedAtKey) as? Double).map {
      Date(timeIntervalSince1970: $0)
    }
    let now = Date.now
    guard !isRegistered || PushUpkeepSchedule.isRefreshDue(lastCheckedAt: maybeLastCheck, now: now),
      PushUpkeepSchedule.mayAttempt(lastAttemptAt: maybeLastPushAttempt, now: now),
      let core = try? await core()
    else { return }
    isPushUpkeepRunning = true
    maybeLastPushAttempt = now
    defer { isPushUpkeepRunning = false }
    do {
      if isRegistered {
        // Seals the token again when that is due (it is bound to one server and expires).
        _ = try await core.refreshPush()
      } else {
        try await core.registerPush(service: .apns, token: token)
        defaults.set(token, forKey: Self.pushTokenKey)
      }
      defaults.set(Date.now.timeIntervalSince1970, forKey: Self.pushCheckedAtKey)
    } catch {
      // Not stored: tried again after the pause, once connected.
    }
  }

  private func deliveredIdentifiers(forConversation conversationId: String) async -> [String] {
    let delivered = await UNUserNotificationCenter.current().deliveredNotifications()
    return delivered
      .filter { $0.request.content.threadIdentifier == conversationId }
      .map(\.request.identifier)
  }

  private func busy(_ work: () async -> Void) async {
    isBusy = true
    await work()
    isBusy = false
  }

  private var deviceName: String {
    UIDevice.current.name
  }
}

/// Resumes a continuation exactly once, whichever caller comes first.
private final class ResumeOnce: @unchecked Sendable {
  private let lock = NSLock()
  private var maybeContinuation: CheckedContinuation<Void, Never>?

  init(_ continuation: CheckedContinuation<Void, Never>) {
    maybeContinuation = continuation
  }

  func resume() {
    lock.lock()
    let continuation = maybeContinuation
    maybeContinuation = nil
    lock.unlock()
    continuation?.resume()
  }
}


/// A page of a channel's notes to open, at the user's mention on it (`AppModel.openedNotes`, #2361).
struct OpenedNotes: Equatable {
  let conversationId: String
  /// A further page; `nil` for the channel's first one.
  let maybePageId: String?
}

/// A conversation opened again from outside the app (`AppModel.reopenedConversation`).
struct ReopenedConversation: Equatable {
  let id: String
  let count: Int
}

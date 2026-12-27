import Foundation

/// What the token provider tells the core about the session's ID token. `TeamCraft` is the real one.
protocol IdTokenReceiver: AnyObject {
  func takeIdTokenRequest() -> Bool
  func noteIdToken(idToken: String?)
}

extension TeamCraft: IdTokenReceiver {}

/// Hands the Rust core the access token of the keychain session (it asks on a thread of its own),
/// and the ID token that came along for role signing (docs/e2ee.md §3.1.3).
final class VaultTokenProvider: TokenProvider, @unchecked Sendable {
  private let vault: SessionVault
  /// Guards `weakReceiver`: the core's token thread may ask while `attach` runs.
  private let lock = NSLock()
  /// Weak: the core owns this provider, so it must not keep the core alive.
  private weak var weakReceiver: IdTokenReceiver?

  init(vault: SessionVault) {
    self.vault = vault
  }

  /// The core this provider supplies, from now until it is gone. Tells it the current ID token.
  func attach(_ receiver: IdTokenReceiver) {
    lock.withLock { weakReceiver = receiver }
    receiver.noteIdToken(idToken: vault.currentIdToken())
  }

  /// A core that went away meanwhile only ends the ID token's part: the access token is still good.
  /// No token while the session is kept is a refresh that failed for now, not a sign-out (#1671): a
  /// refused refresh token or an expired local session leaves no OIDC session behind.
  func accessToken() -> AccessToken {
    // Taken at most once per request of the core, so one request is one forced refresh.
    let forceRefresh = receiver?.takeIdTokenRequest() == true
    // blocking-ok: the core asks on its token thread (`UiThreadGuard` in currentAccessToken).
    let token = vault.currentAccessToken(forceRefresh: forceRefresh)
    receiver?.noteIdToken(idToken: vault.currentIdToken())
    if let token { return .token(value: token) }
    return vault.load() != nil ? .unavailable : .signedOut
  }

  /// Read anew for each use, so that a refresh in progress doesn't hold the core.
  private var receiver: IdTokenReceiver? {
    lock.withLock { weakReceiver }
  }
}

/// Forwards the core's change callbacks (called on the core's threads).
final class ClosureEventListener: EventListener, @unchecked Sendable {
  private let handler: () -> Void

  init(_ handler: @escaping () -> Void) {
    self.handler = handler
  }

  func onChange() {
    handler()
  }
}

enum CoreFactoryError: Error, Equatable {
  /// Not signed in (no server, no account, or no database key yet).
  case noAccount
  /// The app's store is closed while it may be suspended (#2179); the foreground or a background
  /// job opens it again.
  case storeSuspended
}

/// Opens the Rust core for the signed-in account of the active server from the shared container
/// and keychain. The app and the notification extension both use it, so they open the same sealed
/// database.
struct CoreFactory {
  let environment: AppEnvironment
  let container: SharedContainer
  let keys: DatabaseKeyStore
  let vault: SessionVault
  let servers: ServerStore

  init(
    environment: AppEnvironment = .current,
    container: SharedContainer? = nil,
    keys: DatabaseKeyStore = DatabaseKeyStore(),
    vault: SessionVault = SessionVault(),
    servers: ServerStore = ServerStore()
  ) {
    self.environment = environment
    self.container = container ?? SharedContainer(environment: environment)
    self.keys = keys
    self.vault = vault
    self.servers = servers
  }

  /// Opens the core for `account` (the OIDC subject) on the active server. The app creates the
  /// database key on first sign-in (`createKey`); the extension never does, and opens the store
  /// with small caches (`isMemoryConstrained`, issue #155). `runsUpkeep` is the app: its core gets
  /// the ID token and can ask for a newer one; the extension leaves that work to the app.
  /// Async: the store opens on a thread of the core's, never the caller's (#2184).
  func open(
    account: String, createKey: Bool, isMemoryConstrained: Bool = false, runsUpkeep: Bool, listener: EventListener
  ) async throws -> TeamCraft {
    guard let server = servers.activeServer else { throw CoreFactoryError.noAccount }
    let keyName = Self.databaseKeyName(storageKey: server.address.storageKey, account: account)
    let key: Data
    if createKey {
      key = try keys.key(for: keyName)
    } else if let existing = try keys.existingKey(for: keyName) {
      key = existing
    } else {
      throw CoreFactoryError.noAccount
    }
    // Created with its protection class before the core writes into it.
    _ = container.downloadsDirectory
    // The first connection goes through the system proxy too, also in the notification extension,
    // which has no network monitor (issue #157).
    SystemProxy.report()
    let config = AppConfig(
      serverUrl: server.address.origin,
      dataDir: container.dataDirectory.path,
      account: account,
      databaseKey: key,
      pushGatewayUrl: environment.pushGatewayURL?.absoluteString,
      isMemoryConstrained: isMemoryConstrained)
    let tokens = VaultTokenProvider(vault: vault)
    let core = try await TeamCraft.withDeviceKey(
      config: config, tokens: tokens, deviceKey: vault.deviceKey, listener: listener)
    if runsUpkeep { tokens.attach(core) }
    return core
  }

  /// Deletes the database key of `account` on the active server (sign-out).
  func deleteDatabaseKey(account: String) {
    guard let active = servers.active else { return }
    try? keys.delete(for: Self.databaseKeyName(storageKey: active.storageKey, account: account))
  }

  /// One key per server and account, so the same subject on two servers never shares a key.
  /// Storage keys never contain `|`, so the name splits back unambiguously.
  static func databaseKeyName(storageKey: String, account: String) -> String {
    "\(storageKey)|\(account)"
  }
}

/// What the app acts on when a core call fails. The generated error enum's case spelling depends
/// on the UniFFI version, so this reads the description (`Network(message: ...)`) instead.
enum CoreFailure: Equatable {
  case network, signedOut, notEnrolled, wrongPassphrase, storage, recoveryPending
  /// A recovery key that opens no recovery kit of the account (none saved, or another key's).
  case recoveryKeyNotCurrent
  /// The organization hasn't set up recovery for this person: the IT department can only reset.
  case orgRecoveryUnavailable
  /// The key backup needs more memory than the device has, is from a newer version, or is damaged.
  case backupOutOfMemory, backupTooNew, backupDamaged
  /// A move of the call into a meeting room didn't check out (docs/meetings.md): stay in the call.
  case callMoveRefused
  /// The account is in the call on as many devices as it allows: leave on one of them first.
  case callDeviceLimit
  /// The server refused it as too large (a scheduled message over its cap): say it is too long.
  case tooLarge
  /// The conversation (or a channel of the space) is under legal hold and can't be deleted until an
  /// owner releases the hold (docs/data-export.md §4.2).
  case legalHold
  /// The changed security code the user accepted is not the one the server shows by now: compare the
  /// current one (docs/e2ee.md §3).
  case notTheShownKey
  /// An admin is resetting this person's encryption, or did after this sign-in (docs/e2ee.md §6.7).
  case encryptionResetRunning, encryptionResetSignIn
  /// The call needs the conversation's encryption group, which this device is not in yet: try again shortly.
  case callEncryptionPending
  /// The call that rang is over: answering started nothing, the call screen says the call ended.
  case callEnded
  /// Device linking: the typed code is not the one on the new device (try again), or the last try failed.
  case linkCodeRejected, linkAttemptEnded
  /// Device linking: not a link code; a code for the other side (issue #998); a code that ran out.
  case linkCodeInvalid, linkCodeForNewDevice, linkCodeForSignedInDevice, linkCodeExpired
  /// Device linking: the keys went out but never arrived, even sent again (issue #2445). Link again.
  case linkNotConfirmed
  case other

  init(_ error: Error) {
    let name = String(describing: error).lowercased()
    if name.hasPrefix("network") {
      self = .network
    } else if name.hasPrefix("signedout") {
      self = .signedOut
    } else if name.hasPrefix("notenrolled") {
      self = .notEnrolled
    } else if name.hasPrefix("recoverykeynotcurrent") {
      self = .recoveryKeyNotCurrent
    } else if name.hasPrefix("wrongpassphrase") {
      self = .wrongPassphrase
    } else if name.hasPrefix("backupoutofmemory") {
      self = .backupOutOfMemory
    } else if name.hasPrefix("backuptoonew") {
      self = .backupTooNew
    } else if name.hasPrefix("backupdamaged") {
      self = .backupDamaged
    } else if name.hasPrefix("storage") {
      self = .storage
    } else if name.hasPrefix("recoverypending") {
      self = .recoveryPending
    } else if name.hasPrefix("orgrecoveryunavailable") {
      self = .orgRecoveryUnavailable
    } else if name.hasPrefix("callmoverefused") {
      self = .callMoveRefused
    } else if name.hasPrefix("callencryptionpending") {
      self = .callEncryptionPending
    } else if name.hasPrefix("callended") {
      self = .callEnded
    } else if name.hasPrefix("calldevicelimit") {
      self = .callDeviceLimit
    } else if name.hasPrefix("toolarge") {
      self = .tooLarge
    } else if name.hasPrefix("legalhold") {
      self = .legalHold
    } else if name.hasPrefix("nottheshownkey") {
      self = .notTheShownKey
    } else if name.hasPrefix("encryptionresetrunning") {
      self = .encryptionResetRunning
    } else if name.hasPrefix("encryptionresetsignin") {
      self = .encryptionResetSignIn
    } else if name.hasPrefix("linkcoderejected") {
      self = .linkCodeRejected
    } else if name.hasPrefix("linkattemptended") {
      self = .linkAttemptEnded
    } else if name.hasPrefix("linkcodeinvalid") {
      self = .linkCodeInvalid
    } else if name.hasPrefix("linkcodefornewdevice") {
      self = .linkCodeForNewDevice
    } else if name.hasPrefix("linkcodeforsignedindevice") {
      self = .linkCodeForSignedInDevice
    } else if name.hasPrefix("linkcodeexpired") {
      self = .linkCodeExpired
    } else if name.hasPrefix("linknotconfirmed") {
      self = .linkNotConfirmed
    } else {
      self = .other
    }
  }
}

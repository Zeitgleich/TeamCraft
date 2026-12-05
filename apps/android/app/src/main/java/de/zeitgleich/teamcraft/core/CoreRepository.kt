package de.zeitgleich.teamcraft.core

import android.content.Context
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import de.zeitgleich.teamcraft.BuildConfig
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.auth.AuthRepository
import de.zeitgleich.teamcraft.security.KeystoreBox
import de.zeitgleich.teamcraft.security.SealedFile
import de.zeitgleich.teamcraft.server.StoragePaths
import uniffi.teamcraft_ffi.AccessToken
import uniffi.teamcraft_ffi.AppActivity
import uniffi.teamcraft_ffi.AppConfig
import uniffi.teamcraft_ffi.CommandFailure
import uniffi.teamcraft_ffi.ConnectionState
import uniffi.teamcraft_ffi.ConversationItem
import uniffi.teamcraft_ffi.EventListener
import uniffi.teamcraft_ffi.TeamCraft
import uniffi.teamcraft_ffi.TeamCraftException
import uniffi.teamcraft_ffi.TokenProvider
import uniffi.teamcraft_ffi.setDeletedUserName
import uniffi.teamcraft_ffi.setStoreMoveListener

/**
 * Owns the Rust client core ([TeamCraft]) of the signed-in account on the active server. The
 * database key is 32 random bytes sealed with a Keystore key (e2ee.md §9.2); tokens come from
 * [AuthRepository]. Store and key are kept per server and account ([StoragePaths]).
 */
class CoreRepository(
  private val context: Context,
  private val auth: AuthRepository,
  /** The process's background scope (off the main thread): the store's changes are followed there. */
  scope: CoroutineScope,
  /** Runs when an account's core closes (sign-out, server or account change): drop what it decrypted into memory. */
  private val onAccountClosed: () -> Unit = {},
) {
  private val lock = Mutex()

  /** The open core and whose it is, read without [lock] on the hot path ([core]). */
  @Volatile private var maybeOpen: OpenCore? = null
  @Volatile private var maybeStaging: Pair<TeamCraft, String>? = null
  private val generation = MutableStateFlow(0L)
  private val connection = MutableStateFlow<ConnectionState?>(null)
  private val conversationsLock = Mutex()
  private val keptConversations = KeptValue<List<ConversationItem>>()

  /**
   * The store's changes, scoped for each reader (#2533): the one way the app follows the store. What
   * moved is asked of the core open now, once per change, never by opening one or waiting for [lock].
   */
  val storeChanges = StoreChanges(
    movesSince = { since ->
      askOpenCore { it.viewMovesSince(since) }?.let { moves ->
        ViewMoves(moves.at, moves.isShared, moves.isPresence, moves.conversationIds)
      }
    },
    scope = scope,
  )

  private val commandFailureQueue = Channel<CommandFailure>(Channel.BUFFERED)

  init {
    scope.launch { followConnectionAndFailures() }
    // Before any core opens: the first open after the update moves the store (store plan S3).
    setStoreMoveListener(StoreMoves)
  }

  /** Queued actions the server or the network refused (#2242), each once, for the screens to show. */
  val commandFailures: Flow<CommandFailure> = commandFailureQueue.receiveAsFlow()

  /**
   * A new value every time a core opens or closes: what was read from one account's store is never
   * taken for another's ([KeptValue]), even when no change came in between.
   */
  val accountGeneration: StateFlow<Long> = generation

  /** Where the core's gateway connection stands (`null`: no core open); the banner follows it. */
  val connectionState: StateFlow<ConnectionState?> = connection

  /** The network changed: the open core checks its connection now. Opens no core. */
  fun networkChanged() {
    maybeOpen?.core?.networkChanged()
  }

  /**
   * What the user does with the app, for presence (issue #472): the open core tells the server,
   * input at most every 30 s. Opens no core and never waits, so it is fine on every touch.
   */
  fun reportActivity(activity: AppActivity) {
    // A core closed meanwhile (sign-out, another account) has nothing to report to.
    runCatching { maybeOpen?.core?.reportActivity(activity) }
  }

  /**
   * The core of the signed-in account, opened on first use (and again after a server or account
   * change). Every call into the core asks for it: while the open core is the signed-in account's,
   * it comes without the lock (#2533).
   */
  suspend fun core(): TeamCraft = openCoreNow() ?: lock.withLock { openCore() }

  /** The open core when it belongs to the signed-in account on the active server; no lock, no wait. */
  private fun openCoreNow(): TeamCraft? {
    val open = maybeOpen ?: return null
    val server = auth.server ?: return null
    val subject = auth.account ?: return null
    return open.core.takeIf { open.isFor(server.address.origin, subject) }
  }

  /** Under [lock]: the signed-in account's core, the one open or a new one in place of another's. */
  private suspend fun openCore(): TeamCraft {
    val server = auth.server ?: throw NotSignedInException("no server")
    val subject = auth.account ?: throw NotSignedInException("not signed in")
    val storageKey = server.address.storageKey
    val origin = server.address.origin
    maybeOpen?.takeIf { it.isFor(origin, subject) }?.let { return it.core }
    maybeTokens?.maybeCore = null
    maybeTokens = null
    maybeOpen?.let {
      // Gone first: nothing that asks without the lock gets a closed core.
      maybeOpen = null
      it.core.close()
      onAccountClosed()
    }
    val tokens = Tokens(auth)
    // The server's device key for DPoP proofs (e2ee.md §3.1.2): the core reads it when a bound token
    // first needs it, never for an unbound one.
    val deviceKey = auth.deviceKey() ?: throw NotSignedInException("no server")
    val core = withContext(Dispatchers.IO) {
      // The application sets it off the main thread at start; here too, so no core can name a
      // deleted account before it is set (#1066).
      setDeletedUserName(context.getString(R.string.user_deleted_name))
      TeamCraft.withDeviceKey(
        AppConfig(
          serverUrl = server.address.origin,
          dataDir = File(context.filesDir, StoragePaths.storeDir(storageKey)).absolutePath,
          account = StoragePaths.storeName(subject),
          databaseKey = databaseKey(storageKey, subject),
          pushGatewayUrl = BuildConfig.PUSH_GATEWAY_URL.ifEmpty { null },
        ),
        tokens,
        deviceKey,
        // On the core's thread: only noted here, so the engine goes on at once (#2533).
        Changes(storeChanges::noteChanged),
      )
    }
    tokens.maybeCore = core
    maybeTokens = tokens
    core.noteIdToken(auth.idToken())
    maybeOpen = OpenCore(core, origin, subject)
    newGeneration()
    connection.value = core.connectionState()
    return core
  }

  /**
   * Where the app puts copies of files to upload, asked of the core once per open core: the core
   * answers on its engine thread, which waits behind a catch-up or an upload, and a share asked once
   * per file (#1579). Made again if something deleted it since.
   */
  suspend fun uploadStagingDir(): File {
    val core = core()
    val path = maybeStaging?.takeIf { it.first === core }?.second
      ?: core.uploadStagingDir().also { maybeStaging = core to it }
    return File(path).also { withContext(Dispatchers.IO) { it.mkdirs() } }
  }

  /**
   * Every conversation as the chat list shows it, read once per change and shared by everyone who
   * asks (the list, an open conversation's rights, the read watcher, calls): each read is a pass
   * over the whole workspace, and one per asker kept the core's read thread busy for seconds after
   * every change, so opening a chat waited behind them (#1466). A change while it is read makes the
   * next caller read again.
   */
  suspend fun conversations(): List<ConversationItem> = conversationsLock.withLock {
    val account = generation.value
    val version = storeChanges.any.value
    keptConversations.at(account, version) ?: core().conversations().also { keptConversations.keep(account, version, it) }
  }

  /** A time the screens show passed (a poll's closing): they read again, as after a change. */
  fun noteTimePassed() {
    storeChanges.noteEverythingMoved()
  }

  /** Closes the core; local data stays (it belongs to the account, not the session). */
  suspend fun close() = lock.withLock {
    maybeTokens?.maybeCore = null
    maybeTokens = null
    val maybeClosing = maybeOpen
    maybeOpen = null
    maybeClosing?.core?.close()
    onAccountClosed()
    newGeneration()
    connection.value = null
  }

  /** Another account (or none) from now on; the screens re-read everything. */
  private fun newGeneration() {
    keptConversations.clear()
    generation.update { it + 1 }
    storeChanges.noteEverythingMoved()
  }

  /**
   * The connection's state and the refused queued actions, asked after changes off the main thread
   * and the core's own (#2533): changes to either come with a change report, and a few looks a second
   * are enough for the strip and the toasts during a burst.
   */
  private suspend fun followConnectionAndFailures() {
    storeChanges.paced.collect {
      connection.value = askOpenCore { it.connectionState() }
      askOpenCore { it.takeCommandFailures() }?.forEach { commandFailureQueue.trySend(it) }
    }
  }

  /**
   * [ask] of the core open now, for its getters over memory that never wait: `null` when none is
   * open or it can't answer now (the engine stopped or opening again, closed meanwhile).
   */
  private inline fun <T> askOpenCore(ask: (TeamCraft) -> T): T? {
    val core = maybeOpen?.core ?: return null
    return try {
      ask(core)
    } catch (failure: TeamCraftException) {
      // Stopped or opening again: the caller reads as if it moved.
      null
    } catch (failure: IllegalStateException) {
      // Closed after it was taken (an account change); the next core answers.
      null
    }
  }

  /** The token source of the open core, so it stops talking to that core when it closes. */
  private var maybeTokens: Tokens? = null

  private fun databaseKey(storageKey: String, subject: String): ByteArray =
    SealedFile(File(context.filesDir, StoragePaths.databaseKeyFile(storageKey, subject)), KeystoreBox(DATABASE_KEY_ALIAS))
      .readOrCreate(DATABASE_KEY_LENGTH)

  private class Tokens(private val auth: AuthRepository) : TokenProvider {
    /** The core this supplies, once it is open: it also gets the ID token that came along. */
    @Volatile var maybeCore: TeamCraft? = null

    /**
     * Called on the core's own token thread, never on one that reads. Every authenticated request
     * of the core passes here, so reading what the store holds doesn't wait for the device's CAs.
     * The ID token goes along for the owners' apps to verify (e2ee.md §3.1.3). No token while the
     * session is kept is a refresh that failed for now, not a sign-out (issue #1671).
     */
    override fun accessToken(): AccessToken {
      UiThreadGuard.shared.check("Tokens.accessToken")
      // The work runs on a JVM thread, not here: this is a native thread JNA attached for this
      // callback, and JNA detaches it after any callback on it, also a nested one. A refresh calls
      // into the core, which calls the device key back (ProviderProver): on this thread that
      // detached it under this callback and aborted the app (#2393).
      // blocking-ok: the core calls this on its own token thread; the guard reports any other.
      return runBlocking(Dispatchers.IO) { tokenNow() }
    }

    private suspend fun tokenNow(): AccessToken {
      NetworkTrust.awaitTrustedCertificates()
      // A core closed in between throws: nothing to tell it then, and the token is still good.
      if (runCatching { maybeCore?.takeIdTokenRequest() }.getOrNull() == true) auth.refreshTokensSoon()
      val maybeToken = auth.accessToken().also { runCatching { maybeCore?.noteIdToken(auth.idToken()) } }
      return when {
        maybeToken != null -> AccessToken.Token(maybeToken)
        auth.isSessionKept() -> AccessToken.Unavailable
        else -> AccessToken.SignedOut
      }
    }
  }

  /** A core and the account it was opened for: the server's origin and the account's subject. */
  private class OpenCore(val core: TeamCraft, private val origin: String, private val subject: String) {
    fun isFor(origin: String, subject: String): Boolean = this.origin == origin && this.subject == subject
  }

  private class Changes(private val onChange: () -> Unit) : EventListener {
    override fun onChange() = onChange.invoke()
  }

  private companion object {
    const val DATABASE_KEY_ALIAS = "teamcraft_database"
    const val DATABASE_KEY_LENGTH = 32
  }
}

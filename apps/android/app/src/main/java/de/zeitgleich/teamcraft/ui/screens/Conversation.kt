package de.zeitgleich.teamcraft.ui.screens

import de.zeitgleich.teamcraft.crash.CatchUpMeasure
import de.zeitgleich.teamcraft.crash.Perf
import uniffi.teamcraft_ffi.PerfMeasure
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.semantics.contentDescription
import android.content.Context
import android.text.format.DateUtils
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Call
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import uniffi.teamcraft_ffi.CallPhase
import uniffi.teamcraft_ffi.MovedCallHint
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.key
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.ui.SharedFiles
import de.zeitgleich.teamcraft.ui.TextPreviewRequest
import de.zeitgleich.teamcraft.ui.isTextPreviewable
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import java.io.File
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import de.zeitgleich.teamcraft.core.FileInfo
import de.zeitgleich.teamcraft.ui.PictureTarget
import de.zeitgleich.teamcraft.ui.forms.fieldError
import de.zeitgleich.teamcraft.ui.forms.requiredTextError
import de.zeitgleich.teamcraft.ui.forms.supportingText
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.ui.ChatDrop
import de.zeitgleich.teamcraft.ui.ChatShortcuts
import de.zeitgleich.teamcraft.TeamCraftApplication
import de.zeitgleich.teamcraft.calls.CallOptions
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.core.ChatSnapshot
import de.zeitgleich.teamcraft.core.HistoryGap
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.MessageExtras
import de.zeitgleich.teamcraft.core.MessageTail
import de.zeitgleich.teamcraft.core.ShownSends
import de.zeitgleich.teamcraft.core.UnseenReactions
import de.zeitgleich.teamcraft.ui.ServerHistory
import de.zeitgleich.teamcraft.ui.olderState
import de.zeitgleich.teamcraft.ui.ConversationRights
import de.zeitgleich.teamcraft.ui.ChannelUnreachableBanner
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.rememberChannelAnchorMarks
import de.zeitgleich.teamcraft.ui.toggled
import de.zeitgleich.teamcraft.ui.surviving
import de.zeitgleich.teamcraft.ui.selectedInOrder
import de.zeitgleich.teamcraft.ui.copiedText
import de.zeitgleich.teamcraft.ui.canDeleteAll
import de.zeitgleich.teamcraft.ui.FeedSeed
import de.zeitgleich.teamcraft.ui.FirstUnread
import de.zeitgleich.teamcraft.ui.GapRequest
import de.zeitgleich.teamcraft.ui.PagedFeed
import de.zeitgleich.teamcraft.ui.PlacedGap
import de.zeitgleich.teamcraft.ui.placeGaps
import de.zeitgleich.teamcraft.ui.TypingLine
import de.zeitgleich.teamcraft.ui.typingIn
import de.zeitgleich.teamcraft.ui.typingLine
import de.zeitgleich.teamcraft.ui.entry
import de.zeitgleich.teamcraft.ui.copyText
import de.zeitgleich.teamcraft.ui.requestsIn
import de.zeitgleich.teamcraft.ui.runConversationPasses
import de.zeitgleich.teamcraft.ui.NamesPass
import de.zeitgleich.teamcraft.ui.rememberConversationChanges
import uniffi.teamcraft_ffi.ConnectionState
import uniffi.teamcraft_ffi.JoinRequestItem
import uniffi.teamcraft_ffi.KeyCatchUpItem
import uniffi.teamcraft_ffi.NotifiedConversation
private const val PAGE = 200
/** Messages each step back through the history adds (issue #1058). */
private const val PAGE_BACK = 100
/** The most messages a feed holds while the reader pages through it (issue #2618): about 6 pages. */
private const val MAX_ROWS = 600

@Composable
fun ConversationScreen(
  viewModel: MainViewModel,
  conversationId: String,
  onOpenThread: (String) -> Unit,
  onOpenFiles: () -> Unit,
  onBack: () -> Unit,
  maybeFocusMessage: String? = null,
  onOpenPermalink: (String) -> Unit = {},
  /** Opens another conversation: the room a call moved into (issue #1290). */
  onOpenConversation: (String) -> Unit = {},
) {
  // A call runs here: joining it is likely, so the link is measured ahead (#1969).
  LaunchedEffect(conversationId) {
    if ((viewModel.runningCalls()[conversationId] ?: 0) > 0) viewModel.measureLink()
  }
  var snapshot by remember { mutableStateOf(viewModel.chat.maybeKeptSnapshot()) }
  // Names the messages until a snapshot that knows their authors is read (from the tail itself).
  var maybeStandIn by remember(conversationId) { mutableStateOf<ChatSnapshot?>(null) }
  val naming = maybeStandIn ?: snapshot
  // What it showed last or was read ahead with: the messages are there in the first frame.
  // Opened at a message, the feed waits for the read that reaches it: the seed's newest rows would
  // open it at the end before the message is there.
  val maybeSeed = remember(conversationId) { viewModel.feedSeed(conversationId).takeIf { maybeFocusMessage == null } }
  var messages by remember(conversationId) { mutableStateOf(maybeSeed?.messages ?: emptyList()) }
  // Messages sent from the composer that the core hasn't listed yet (#2530): shown at once.
  val shownSends by viewModel.shownSends.all.collectAsState()
  val shownHere = shownSends[ShownSends.Place(conversationId)]
  var extras by remember(conversationId) { mutableStateOf(maybeSeed?.extras ?: emptyMap()) }
  var pinned by remember(conversationId) { mutableStateOf<List<Message>>(emptyList()) }
  // Admins asking to join this channel, when the user owns it (admin.md §2.4.1).
  var joinRequests by remember { mutableStateOf<List<JoinRequestItem>>(emptyList()) }
  var firstUnread by remember(conversationId) { mutableStateOf(maybeSeed?.firstUnread ?: FirstUnread.Loading) }
  // Others' reactions to the user's messages not seen yet: the heart button (issue #1009).
  var unseenReactions by remember(conversationId) { mutableStateOf(UnseenReactions()) }
  // Counts sends from this screen's composer: each one brings the newest message into view.
  var sentCount by remember { mutableIntStateOf(0) }
  var maybeKeyCatchUp by remember { mutableStateOf<KeyCatchUpItem?>(null) }
  // People in the call running here now; 0 without one (issue #1352).
  var runningCallCount by remember(conversationId) { mutableIntStateOf(0) }
  // What the notification that opened it showed, until the store has it (issue #1065).
  var maybeNotified by remember(conversationId) { mutableStateOf<NotifiedConversation?>(null) }
  val feed = remember(conversationId) {
    PagedFeed(
      PAGE,
      PAGE_BACK,
      MAX_ROWS,
      maybeFocus = maybeFocusMessage,
      reach = { message, older, newer -> viewModel.readChat { windowAt(conversationId, message, older, newer) } },
    ) { read -> viewModel.readChat { span(conversationId, read) } }
  }
  // The feed holds a window away from the newest messages (issue #2618): it pages forward, new
  // messages are counted for the jump down instead of shown.
  var hasNewer by remember(conversationId) { mutableStateOf(false) }
  var arrivals by remember(conversationId) { mutableIntStateOf(0) }
  var isLoadingNewer by remember(conversationId) { mutableStateOf(false) }
  // The reader came back to the newest messages with more than a page shown: one full pass reads
  // the newest page alone again, and the rows paged back to go (#2533).
  val newestRereads = remember(conversationId) { MutableSharedFlow<Unit>(extraBufferCapacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST) }
  var hasOlder by remember(conversationId) { mutableStateOf(maybeSeed?.hasOlder ?: false) }
  // Holes in the history among the messages (issue #1438): a catch-up read the newest ones first.
  var gaps by remember(conversationId) { mutableStateOf<List<HistoryGap>>(emptyList()) }
  var isLoadingOlder by remember(conversationId) { mutableStateOf(false) }
  // Older history the store doesn't hold: read when the feed reaches the store's end.
  var serverHistory by remember(conversationId) { mutableStateOf(ServerHistory.COMPLETE) }
  var isAskingServer by remember(conversationId) { mutableStateOf(false) }
  val scope = rememberCoroutineScope()

  /** Shows a window the feed read outside the passes (paged forward, jumped), with its extras. */
  suspend fun showWindow(tail: MessageTail) {
    val maybeExtras = viewModel.readChat { extras(conversationId, tail.messages.map { it.id }) }
    messages = tail.messages
    extras = maybeExtras ?: extras
    hasOlder = tail.hasOlder
    gaps = tail.gaps
    hasNewer = feed.hasNewer
    arrivals = feed.arrivals
  }
  val rights = rememberRights(viewModel, conversationId)
  // Performance data: whether the conversation caught up with the server once open (#1521).
  val catchUp = remember(conversationId) { CatchUpMeasure(conversationId, System.currentTimeMillis()) }
  DisposableEffect(catchUp) {
    onDispose {
      catchUp.dispose()
      // Left before the page showed: says nothing about its speed.
      Perf.cancel(PerfMeasure.OLDER_HISTORY_PAGE, conversationId)
    }
  }
  LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { catchUp.resumed() }
  // Performance data: from opening the conversation until its messages are read (issue #1521).
  DisposableEffect(conversationId) {
    Perf.begin(PerfMeasure.CHANNEL_SWITCH, conversationId)
    Perf.tag(PerfMeasure.CHANNEL_SWITCH, conversationId, "source", if (maybeSeed != null) "seed" else "store")
    onDispose { Perf.cancel(PerfMeasure.CHANNEL_SWITCH, conversationId) }
  }
  LaunchedEffect(conversationId) {
    // Where the user stopped reading, before marking the conversation read.
    val maybeMessage = viewModel.readChat { query(ChatQueries.firstUnread(conversationId)).maybeMessage }
    firstUnread = maybeMessage?.let { FirstUnread.At(it) } ?: FirstUnread.None
  }
  LaunchedEffect(conversationId) {
    // One pass after another, each with the newest state: while syncing, changes come faster than a
    // pass, and restarting on each would keep cancelling the reads behind the messages. The
    // messages come first; the snapshot (names, the header) is shared with the other screens.
    // What the store holds is read only when a change concerns this conversation or what every
    // screen shows (#2533): a busy channel elsewhere made it read and decode all of it every second.
    suspend fun readOlderHistory() {
      serverHistory = viewModel.readChat { query(ChatQueries.olderHistory(conversationId)).olderHistory } ?: serverHistory
      if (Perf.isRunning(PerfMeasure.OLDER_HISTORY_PAGE, conversationId) && serverHistory != ServerHistory.LOADING) {
        // The page asked for is shown, or none came (history.older_page).
        Perf.end(PerfMeasure.OLDER_HISTORY_PAGE, conversationId, isOk = serverHistory != ServerHistory.FAILED)
      }
      isAskingServer = false
    }
    // Besides the store: the calls running, which the core keeps in memory (no version counts them).
    suspend fun readRunningCall() {
      runningCallCount = viewModel.runningCalls()[conversationId] ?: 0
    }
    runConversationPasses(
      // The conversation's moves at once; other changes paced, for the quick pass over what the core
      // keeps in memory, which no version counts.
      changes = viewModel.storeChanges.conversationPasses(conversationId),
      revisionOf = { viewModel.storeChanges.conversationVersion(conversationId) },
      rereads = newestRereads,
      // Presence or a custom status moved: only the snapshot (names, statuses, the header).
      names = NamesPass({ viewModel.storeChanges.presence.value }) {
        val maybeSnapshot = viewModel.readChat { snapshot() }
        if (maybeSnapshot != null) {
          snapshot = maybeSnapshot
          maybeStandIn = null
        }
        maybeSnapshot != null
      },
      quickPass = {
        // While they last: the server's answer for older history, the notified message, and the
        // key catch-up's progress, which moves with other conversations' records.
        if (isAskingServer || serverHistory == ServerHistory.LOADING) readOlderHistory()
        if (maybeNotified != null) viewModel.notifiedConversation(conversationId).onSuccess { maybeNotified = it }
        if (maybeKeyCatchUp != null) maybeKeyCatchUp = viewModel.keyCatchUp()
        readRunningCall()
      },
    ) {
      // The messages, their reactions, files and receipts, and the names are read first and shown
      // together (issue #1425): one of them alone draws bubbles that change height, and the feed jumps.
      val shownRead = viewModel.shownSends.read()
      val maybeTail = feed.reread()
      // A read that failed keeps what is shown (#2354): an empty feed would drop every row, the
      // notified one too, until a later read succeeds.
      val tail = maybeTail?.messages ?: messages
      val maybeExtras = viewModel.readChat { extras(conversationId, tail.map { it.id }) }
      // The snapshot is read on the main read thread, behind the chat list and the actions: while
      // the store was slow it came 20 s after the messages, and the chat stayed empty (1.0.29). The
      // messages show now, named by the kept snapshot when it knows every author, else by the tail.
      val maybeKept = snapshot
      val isKeptNaming = maybeKept != null && tail.all { maybeKept.user(it.author) != null }
      val maybeEarly = if (isKeptNaming) null else maybeTail?.let { viewModel.chat.authorsSnapshot(it) }
      if (isKeptNaming || maybeEarly != null) {
        maybeStandIn = maybeEarly
        messages = tail
        extras = maybeExtras ?: extras
        Perf.end(PerfMeasure.CHANNEL_SWITCH, conversationId)
      }
      val maybeSnapshot = viewModel.readChat { snapshot() }
      if (maybeSnapshot != null) maybeStandIn = null
      messages = tail
      // The core's rows replace the ones the composer showed ahead of it.
      if (maybeTail != null) viewModel.shownSends.settle(ShownSends.Place(conversationId), tail, maybeExtras ?: extras, shownRead)
      Perf.end(PerfMeasure.CHANNEL_SWITCH, conversationId)
      if (Perf.isRunning(PerfMeasure.MESSAGE_SEND, conversationId) && tail.none { it.isPending }) {
        Perf.end(PerfMeasure.MESSAGE_SEND, conversationId)
      }
      hasOlder = maybeTail?.hasOlder ?: hasOlder
      hasNewer = feed.hasNewer
      arrivals = feed.arrivals
      gaps = maybeTail?.gaps ?: gaps
      extras = maybeExtras ?: extras
      snapshot = maybeSnapshot ?: snapshot
      // Read now: opened again, it starts at the end without an unread line. A window away from
      // the newest messages is no end to open at.
      if (!hasNewer) viewModel.keepFeedSeed(conversationId, FeedSeed(messages, hasOlder, extras, FirstUnread.None))
      readOlderHistory()
      maybeKeyCatchUp = viewModel.keyCatchUp()
      // After the messages: once the store has the notified one, the core no longer names it. A
      // read that failed keeps the row shown, until one says the store has it (#2354).
      viewModel.notifiedConversation(conversationId).onSuccess { maybeNotified = it }
      catchUp.observe(
        isBehind = maybeNotified != null || snapshot?.conversation(conversationId)?.isCatchingUp == true,
        isFromPush = maybeNotified != null,
        hasGaps = gaps.isNotEmpty(),
      )
      val maybePinned = viewModel.readChat { query(ChatQueries.pinned(conversationId)).messages }
      val maybeUnseen = viewModel.readChat { query(ChatQueries.unseenReactions(conversationId)).unseen }
      pinned = maybePinned ?: pinned
      unseenReactions = maybeUnseen ?: unseenReactions
      // Admins asking to join: a record every screen may read, so it moves this version too.
      joinRequests = requestsIn(conversationId, viewModel.joinRequests.list())
      readRunningCall()
      // A read that failed is read again on the next change.
      maybeTail != null && maybeExtras != null && maybeSnapshot != null && maybePinned != null && maybeUnseen != null
    }
  }
  FollowTransfers(extras) { extras = viewModel.readChat { extras(conversationId, messages.map { it.id }) } ?: extras }
  LaunchedEffect(conversationId, messages.size) { viewModel.markRead(conversationId) }
  // Receipts sent while this device was offline never arrive as events: they are read when the
  // conversation opens and whenever the connection comes back (#769). Channels have none, so the
  // core doesn't ask for theirs; a failure stays quiet, the next connection asks again.
  val maybeConnection by TeamCraftApplication.graph(LocalContext.current).core.connectionState.collectAsState()
  val isConnected = maybeConnection is ConnectionState.Connected || maybeConnection is ConnectionState.Slow
  LaunchedEffect(conversationId, isConnected) {
    if (isConnected) viewModel.readChat { act(ChatActions.refreshReadReceipts(conversationId)) }
  }
  val conversation = snapshot?.conversation(conversationId)
  // The chat list's row (kept from the last run): the header's name until the snapshot is read.
  val maybeListed = remember(conversationId) { viewModel.chatList.value.maybeConversations?.firstOrNull { it.id == conversationId } }
  // Deleted or left elsewhere while open: back to the list, not a screen that keeps loading.
  var wasKnown by remember(conversationId) { mutableStateOf(false) }
  LaunchedEffect(conversationId, conversation != null, snapshot != null) {
    if (conversation != null) {
      wasKnown = true
    } else if (wasKnown && snapshot != null) {
      onBack()
    }
  }
  // A channel's anchor (e2ee.md §4.6.5, #1842): verified again as it opens, marked in the header.
  val isChannel = conversation?.kind == "Public" || conversation?.kind == "Private"
  val maybeAnchorMarks = rememberChannelAnchorMarks(viewModel, conversationId, isShown = isChannel)
  // Selection mode (issue #2070): the messages picked, null while it is off. It belongs to this
  // conversation: leaving it ends the mode, and a message deleted meanwhile drops out.
  var maybeSelection by remember(conversationId) { mutableStateOf<Set<String>?>(null) }
  var isForwardingSelection by remember(conversationId) { mutableStateOf(false) }
  LaunchedEffect(messages, extras) {
    maybeSelection?.let { picked ->
      val kept = picked.surviving(messages, extras)
      if (kept.size != picked.size) maybeSelection = kept
    }
  }
  BackHandler(enabled = maybeSelection != null) { maybeSelection = null }
  val selectionContext = LocalContext.current
  val selectionScope = rememberCoroutineScope()
  ChatScaffold(
    viewModel = viewModel,
    topBar = {
      val typingPlaces by viewModel.typingPlaces.collectAsState()
      val picked = maybeSelection
      if (picked != null) {
        val selected = selectedInOrder(messages, picked)
        MessageSelectionBar(
          count = picked.size,
          canDelete = canDeleteAll(selected, snapshot?.me?.id, rights.canPost),
          onCancel = { maybeSelection = null },
          onForward = { isForwardingSelection = true },
          onCopy = {
            copyText(
              selectionContext,
              copiedText(
                selected,
                nameOf = { snapshot?.name(it).orEmpty() },
                timeOf = { DateUtils.formatDateTime(selectionContext, it, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME) },
              ),
            )
            maybeSelection = null
          },
          onDelete = {
            // The single-message delete path, once per message.
            selected.forEach { viewModel.act(ChatActions.delete(conversationId, it.id)) }
            maybeSelection = null
          },
        )
      } else {
        ConversationTopBar(
          snapshot,
          conversation,
          maybeNotified,
          maybeListed,
          onBack,
          typing = typingIn(typingPlaces, conversationId),
          isNameStale = maybeAnchorMarks?.isNameStale == true,
        ) {
          ConversationMenu(viewModel, conversationId, conversation, rights, onOpenFiles, onOpenConversation)
        }
      }
    },
    bottomBar = {
      NotifiedMessageRow(maybeNotified, isLoading = conversation == null || messages.isEmpty())
      TypingIndicator(viewModel, conversationId, snapshot)
      if (conversation?.canPost != false) {
        Composer(viewModel, conversationId, maybeThread = null, snapshot = snapshot, canCreatePoll = rights.canCreatePoll, onSent = {
          sentCount++
          // The message sent goes below the newest ones: a window away from them makes way.
          if (feed.hasNewer) scope.launch { feed.toNewest()?.let { showWindow(it) } }
        })
      } else {
        ReadOnlyNote(isArchived = conversation?.isArchived == true)
      }
    },
  ) { listBottomInset ->
    SyncingLine(isCatchingUp = conversation?.isCatchingUp == true)
    InactivityNoticeBanner(rights.maybeInactivityNotice) {
      viewModel.act(ChatActions.snoozeChannelInactivity(conversationId))
    }
    LegalHoldBanner(snapshot?.security?.legalHold(conversationId))
    if (isChannel) ChannelUnreachableBanner(viewModel, conversationId)
    if (isChannel) StrictChannelNotice(viewModel, conversationId)
    RunningCallBanner(viewModel, conversationId, conversation?.name.orEmpty(), runningCallCount)
    if (pinned.isNotEmpty()) PinnedBanner(pinned.last())
    JoinRequestBanner(joinRequests, viewModel.joinRequests)
    // Messages here wait for their keys (a newly linked device, issue #888): they show as
    // placeholders in the list; this says how far the waiting conversations have caught up.
    val keyCatchUp = maybeKeyCatchUp
    if (keyCatchUp != null && messages.any { it.maybePlaceholder == "waiting" }) {
      val total = keyCatchUp.total.toInt()
      Text(
        pluralStringResource(R.plurals.key_catch_up_progress, total, keyCatchUp.caughtUp.toInt(), total),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
      )
    }
    if (isForwardingSelection && naming != null) {
      ForwardDialog(naming, onPick = { target ->
        // The single-message forward, once per message, oldest first.
        selectedInOrder(messages, maybeSelection.orEmpty()).forEach {
          viewModel.act(ChatActions.forward(conversationId, it.id, target, ""))
        }
        isForwardingSelection = false
        maybeSelection = null
      }, onDismiss = { isForwardingSelection = false })
    }
    MessageList(
      viewModel = viewModel,
      conversationId = conversationId,
      snapshot = naming,
      // A window away from the newest messages has no end to add sends to (issue #2618).
      messages = drawnMessages(if (hasNewer) messages else ShownSends.merged(messages, shownHere), maybeNotified, naming),
      // A shown row's quote, markers and files until the core's extras for it arrive (#2729).
      extras = ShownSends.withShown(extras, shownHere, messages),
      firstUnread = firstUnread,
      sentCount = sentCount,
      onOpenThread = onOpenThread,
      maybeOnReply = { message: Message ->
        ReplyTarget.set(conversationId, message, naming?.name(message.author).orEmpty())
      }.takeIf { rights.canPost },
      maybeOnReplyImage = { file: FileInfo ->
        ReplyTarget.setImage(file, file.maybeSender?.let { naming?.name(it) }.orEmpty())
      }.takeIf { rights.canPost },
      rights = rights,
      selection = maybeSelection,
      maybeOnSelectionChange = { maybeSelection = it },
      modifier = Modifier.weight(1f),
      bottomInset = listBottomInset,
      maybeFocusMessage = maybeFocusMessage,
      onRefresh = {
        if (!viewModel.refreshConnection()) viewModel.showFailure(R.string.refresh_failed)
      },
      isLoading = snapshot == null && messages.isEmpty(),
      onOpenPermalink = onOpenPermalink,
      onOpenConversation = onOpenConversation,
      unseenReactions = unseenReactions,
      onReactionsSeen = { seen -> viewModel.act(ChatActions.markReactionsSeen(conversationId, seen)) },
      // Placed by the messages the core counted them among, before the notified one is added.
      gaps = placeGaps(messages, gaps),
      onFillGap = { request -> viewModel.act(ChatActions.fillHistoryGap(conversationId, request.gap.after, request.edge)) },
      onNewestShown = { isShown ->
        // At the newest messages a reread is the newest page alone: a busy channel left open no
        // longer reads more with every message (#2533). Away from them, it keeps the rows looked at.
        val wasAway = !feed.isAtNewest
        feed.isAtNewest = isShown
        if (isShown && wasAway && messages.size > PAGE && !feed.hasNewer) newestRereads.tryEmit(Unit)
      },
      windowed = WindowedFeed(
        hasNewer = hasNewer,
        isLoadingNewer = isLoadingNewer,
        arrivals = arrivals,
        onNearNewest = {
          if (!isLoadingNewer) {
            isLoadingNewer = true
            scope.launch {
              // A failed read leaves the rows as they are; the next scroll near the end asks again.
              feed.newer()?.let { showWindow(it) }
              isLoadingNewer = false
            }
          }
        },
        toNewest = { feed.toNewest()?.let { showWindow(it) } },
        reach = { message -> feed.at(message)?.let { showWindow(it) } != null },
      ),
      older = OlderMessages(
        olderState(hasOlder, isLoadingOlder || isAskingServer, serverHistory),
        onRetry = { viewModel.act(ChatActions.loadOlderHistory(conversationId)) },
      ) {
        if (isLoadingOlder || isAskingServer) return@OlderMessages
        if (!hasOlder) {
          // The core answers in the store: the change that follows says how it went.
          isAskingServer = true
          Perf.begin(PerfMeasure.OLDER_HISTORY_PAGE, conversationId)
          viewModel.act(ChatActions.loadOlderHistory(conversationId))
          return@OlderMessages
        }
        isLoadingOlder = true
        scope.launch {
          // A failed read leaves the rows as they are; the next scroll near the top asks again.
          feed.older()?.let { tail ->
            messages = tail.messages
            hasOlder = tail.hasOlder
            gaps = tail.gaps
            // Past the most rows it holds, the window dropped its newest ones.
            hasNewer = feed.hasNewer
            arrivals = feed.arrivals
          }
          isLoadingOlder = false
        }
      },
    )
  }
}

@Composable
fun ThreadScreen(
  viewModel: MainViewModel,
  conversationId: String,
  threadId: String,
  onBack: () -> Unit,
  maybeFocusMessage: String? = null,
  onOpenPermalink: (String) -> Unit = {},
) {
  var snapshot by remember { mutableStateOf(viewModel.chat.maybeKeptSnapshot()) }
  var messages by remember { mutableStateOf<List<Message>>(emptyList()) }
  var extras by remember { mutableStateOf<Map<String, MessageExtras>>(emptyMap()) }
  // Replies sent from this thread's composer that the core hasn't listed yet (#2729).
  val shownSends by viewModel.shownSends.all.collectAsState()
  val shownHere = shownSends[ShownSends.Place(conversationId, threadId)]
  var isFollowed by remember { mutableStateOf(false) }
  var sentCount by remember { mutableIntStateOf(0) }
  val rights = rememberRights(viewModel, conversationId)
  LaunchedEffect(threadId) {
    // As in the conversation: one pass after another, the messages shown with their extras and
    // names, read only when a change concerns the conversation or what every screen shows (#2533).
    runConversationPasses(
      changes = viewModel.storeChanges.conversationPasses(conversationId),
      revisionOf = { viewModel.storeChanges.conversationVersion(conversationId) },
      names = NamesPass({ viewModel.storeChanges.presence.value }) {
        val maybeSnapshot = viewModel.readChat { snapshot() }
        snapshot = maybeSnapshot ?: snapshot
        maybeSnapshot != null
      },
    ) {
      val shownRead = viewModel.shownSends.read()
      val maybeRead = viewModel.readChat { query(ChatQueries.thread(conversationId, threadId)).messages }
      val read = maybeRead ?: messages
      val maybeExtras = viewModel.readChat { extras(conversationId, read.map { it.id }) }
      val maybeSnapshot = viewModel.readChat { snapshot() }
      messages = read
      extras = maybeExtras ?: extras
      // The core's rows replace the ones the composer showed ahead of it.
      if (maybeRead != null) viewModel.shownSends.settle(ShownSends.Place(conversationId, threadId), read, extras, shownRead)
      snapshot = maybeSnapshot ?: snapshot
      val maybeFollowed = viewModel.readChat { query(ChatQueries.isThreadFollowed(conversationId, threadId)).value }
      isFollowed = maybeFollowed ?: isFollowed
      maybeRead != null && maybeExtras != null && maybeSnapshot != null && maybeFollowed != null
    }
  }
  FollowTransfers(extras) { extras = viewModel.readChat { extras(conversationId, messages.map { it.id }) } ?: extras }
  LaunchedEffect(threadId, messages.size) { viewModel.act(ChatActions.markThreadRead(conversationId, threadId)) }
  val threadTitle = stringResource(R.string.thread_title)
  ChatScaffold(
    viewModel = viewModel,
    topBar = {
      ChromeTopBar(title = threadTitle, maybeSubtitle = snapshot?.conversation(conversationId)?.name, maybeOnBack = onBack) {
        TextButton(onClick = { viewModel.act(ChatActions.setThreadFollowed(conversationId, threadId, !isFollowed)) }) {
          Text(stringResource(if (isFollowed) R.string.thread_unfollow else R.string.thread_follow))
        }
      }
    },
    bottomBar = {
      TypingIndicator(viewModel, conversationId, snapshot, maybeThread = threadId)
      if (rights.canPost) {
        Composer(viewModel, conversationId, maybeThread = threadId, snapshot = snapshot, onSent = { sentCount++ })
      } else {
        ReadOnlyNote()
      }
    },
  ) { listBottomInset ->
    MessageList(
      viewModel = viewModel,
      conversationId = conversationId,
      snapshot = snapshot,
      messages = drawnMessages(ShownSends.merged(messages, shownHere), maybeNotified = null, snapshot),
      extras = ShownSends.withShown(extras, shownHere, messages),
      firstUnread = FirstUnread.None,
      sentCount = sentCount,
      onOpenThread = null,
      maybeOnReply = null,
      rights = rights,
      modifier = Modifier.weight(1f),
      bottomInset = listBottomInset,
      maybeFocusMessage = maybeFocusMessage,
      isLoading = false,
      onOpenPermalink = onOpenPermalink,
    )
  }
}

/**
 * What the user may do in the conversation, read again whenever the conversation changed (#2533):
 * a role or scheme change on the server reaches the screen without reopening it (issue #758). It
 * starts from the chat list already shown, then reads this one conversation's entry
 * ([MainViewModel.conversationItem]), never a pass over all of them (docs/unread-model.md §4.8),
 * which kept opening a chat waiting behind it (#1466). The screen redraws only when the rights
 * differ; an entry that can't be read keeps them.
 */
@Composable
private fun rememberRights(viewModel: MainViewModel, conversationId: String): ConversationRights {
  val changes = rememberConversationChanges(viewModel, conversationId)
  var rights by remember(conversationId) {
    val maybeListed = viewModel.chatList.value.maybeConversations?.firstOrNull { it.id == conversationId }
    mutableStateOf(ConversationRights.of(maybeListed))
  }
  LaunchedEffect(changes) {
    changes.collect { viewModel.conversationItem(conversationId)?.let { rights = ConversationRights.of(it) } }
  }
  return rights
}

/** In place of the composer where the user may only read. */
@Composable
private fun ReadOnlyNote(isArchived: Boolean = false) {
  Text(
    stringResource(if (isArchived) R.string.read_only_archived else R.string.read_only_channel),
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.padding(16.dp),
  )
}

/**
 * While a file uploads or downloads, re-reads every second: the core reports a transfer's end in
 * the store but not every chunk, so progress and the finished download would not show otherwise.
 */
@Composable
private fun FollowTransfers(extras: Map<String, MessageExtras>, reload: suspend () -> Unit) {
  LaunchedEffect(extras) {
    while (extras.values.any { extra -> extra.files.any { it.transfer.isMoving } }) {
      delay(TRANSFER_POLL_MS)
      reload()
    }
  }
}

/**
 * "Alice is typing…" above the composer: those typing in this place only, the conversation itself
 * or, with [maybeThread], a reply in that thread (#882). Follows the view model's reading, which is
 * made on every change and every couple of seconds while someone types.
 */
@Composable
private fun TypingIndicator(viewModel: MainViewModel, conversationId: String, snapshot: ChatSnapshot?, maybeThread: String? = null) {
  val places by viewModel.typingPlaces.collectAsState()
  val typing = typingIn(places, conversationId, maybeThread)
  val text = when (val line = typingLine(typing.map { snapshot?.name(it).orEmpty() })) {
    null -> return
    is TypingLine.One -> stringResource(R.string.typing_one, line.name)
    is TypingLine.Two -> stringResource(R.string.typing_two, line.first, line.second)
    TypingLine.Several -> stringResource(R.string.typing_several)
  }
  Text(
    text,
    style = MaterialTheme.typography.labelMedium,
    fontStyle = FontStyle.Italic,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    maxLines = 1,
    overflow = TextOverflow.Ellipsis,
    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 2.dp),
  )
}

/**
 * Top bar, failure snackbar, the column the screens fill and the composer floating over its end
 * (#1966). The column reaches the bottom of the screen; [content] gets the floating part's height
 * (keyboard and gesture bar included) as the inset its list keeps clear at the end.
 */
@Composable
internal fun ChatScaffold(
  viewModel: MainViewModel,
  topBar: @Composable () -> Unit,
  bottomBar: @Composable ColumnScope.() -> Unit,
  content: @Composable ColumnScope.(listBottomInset: Dp) -> Unit,
) {
  val snackbars = rememberFailureSnackbars(viewModel)
  var bottomBarHeight by remember { mutableStateOf(0.dp) }
  val drop = remember { ChatDrop() }
  val background = MaterialTheme.colorScheme.background
  Scaffold(
    // The bottom inset is the floating composer's: the list runs on behind the gesture bar.
    contentWindowInsets = ScreenInsets.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal),
    topBar = topBar,
    snackbarHost = { SnackbarHost(snackbars, Modifier.padding(bottom = bottomBarHeight)) },
    containerColor = background,
  ) { padding ->
    Box(Modifier.fillMaxSize().padding(padding).chatDropTarget(drop)) {
      Column(Modifier.fillMaxSize()) {
        OfflineBanner(onSignInAgain = { viewModel.signOut() })
        CompositionLocalProvider(LocalChatDrop provides drop) { content(bottomBarHeight) }
      }
      // The insets include the keyboard: the composer rides on top of it as it slides in (#309).
      FloatingComposer(
        background = background,
        onHeightChange = { bottomBarHeight = it },
        modifier = Modifier.align(Alignment.BottomCenter),
        content = { CompositionLocalProvider(LocalChatDrop provides drop) { bottomBar() } },
      )
      if (drop.isOver) DropHighlight()
    }
  }
}

@Composable
private fun PinnedBanner(message: Message) {
  Surface(color = MaterialTheme.colorScheme.secondaryContainer, modifier = Modifier.fillMaxWidth()) {
    Row(Modifier.padding(horizontal = 16.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
      Icon(
        painterResource(R.drawable.ic_push_pin),
        contentDescription = stringResource(R.string.message_pinned),
        modifier = Modifier.padding(end = 8.dp).size(16.dp),
      )
      Text(message.body, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall)
    }
  }
}

/** The feed plus the long-press action sheet of the selected message. */
@Composable
private fun MessageList(
  viewModel: MainViewModel,
  conversationId: String,
  snapshot: ChatSnapshot?,
  messages: List<Message>,
  extras: Map<String, MessageExtras>,
  firstUnread: FirstUnread,
  sentCount: Int,
  onOpenThread: ((String) -> Unit)?,
  maybeOnReply: ((Message) -> Unit)?,
  maybeOnReplyImage: ((FileInfo) -> Unit)? = null,
  rights: ConversationRights,
  modifier: Modifier,
  bottomInset: Dp,
  maybeFocusMessage: String?,
  onRefresh: (suspend () -> Unit)? = null,
  isLoading: Boolean,
  onOpenPermalink: (String) -> Unit,
  onOpenConversation: (String) -> Unit = {},
  older: OlderMessages = OlderMessages.None,
  unseenReactions: UnseenReactions = UnseenReactions(),
  onReactionsSeen: (List<String>) -> Unit = {},
  gaps: List<PlacedGap> = emptyList(),
  onFillGap: (GapRequest) -> Unit = {},
  /** Whether the feed shows its newest end ([MessageFeed]'s `onNewestShown`). */
  onNewestShown: (Boolean) -> Unit = {},
  /** A window away from the newest messages (issue #2618, [MessageFeed]'s `windowed`). */
  windowed: WindowedFeed = WindowedFeed.None,
  /** The messages picked in selection mode (issue #2070); null while it is off. */
  selection: Set<String>? = null,
  /** Changes the selection; null where selection mode isn't on offer (a thread). */
  maybeOnSelectionChange: ((Set<String>?) -> Unit)? = null,
) {
  var maybeSelected by remember { mutableStateOf<Message?>(null) }
  var maybeEditingLast by remember { mutableStateOf<Message?>(null) }
  val latestMessages by rememberUpdatedState(messages)
  val latestExtras by rememberUpdatedState(extras)
  val myId = snapshot?.me?.id
  LaunchedEffect(rights.canPost, myId) {
    // Up in the empty composer: the user's newest message that can still be edited (#2075).
    ChatShortcuts.editLast.collect {
      maybeEditingLast = latestMessages.lastOrNull {
        it.author == myId && latestExtras[it.id]?.isDeleted != true && it.maybePlaceholder == null &&
          it.maybePoll == null && it.maybeSticker == null
      }
    }
  }
  maybeEditingLast?.let { message ->
    TextDialog(
      title = R.string.action_edit,
      label = R.string.message_edit_label,
      whenEmpty = R.string.message_edit_empty,
      initial = message.body,
      onConfirm = { body ->
        viewModel.tryAct(ChatActions.edit(conversationId, message.id, body)).also { if (it == null) maybeEditingLast = null }
      },
      onDismiss = { maybeEditingLast = null },
    )
  }
  var maybeSelectedImage by remember { mutableStateOf<FileInfo?>(null) }
  val imageScope = rememberCoroutineScope()
  val imageContext = LocalContext.current
  var maybeViewingFromSheet by remember { mutableStateOf<PictureTarget?>(null) }
  maybeSelectedImage?.let { image ->
    ImageActions(
      viewModel = viewModel,
      snapshot = snapshot,
      image = image,
      maybeOnReply = maybeOnReplyImage,
      // Goes on after the sheet closed: it may have to download the picture first.
      onSave = { imageScope.launch { downloadAndSaveToGallery(viewModel, imageContext, image) } },
      onOpen = { maybeViewingFromSheet = PictureTarget.of(image) },
      onDismiss = { maybeSelectedImage = null },
    )
  }
  MessageFeed(
    viewModel = viewModel,
    snapshot = snapshot,
    messages = messages,
    extras = extras,
    firstUnread = firstUnread,
    sentCount = sentCount,
    onOpenThread = onOpenThread,
    maybeOnReply = maybeOnReply,
    maybeOnReplyImage = maybeOnReplyImage,
    // In selection mode a long press picks the row instead (the feed's overlay), so this isn't reached.
    onLongPress = { maybeSelected = it },
    onLongPressImage = { maybeSelectedImage = it },
    selection = selection,
    onToggleSelect = { message -> maybeOnSelectionChange?.invoke(selection.orEmpty().toggled(message.id)) },
    maybeOnStartSelect = maybeOnSelectionChange?.let { change -> { message: Message -> change(setOf(message.id)) } },
    maybeOpenPicture = maybeViewingFromSheet,
    onPictureOpened = { maybeViewingFromSheet = null },
    modifier = modifier,
    bottomInset = bottomInset,
    maybeFocusMessage = maybeFocusMessage,
    onRefresh = onRefresh,
    isLoading = isLoading,
    onOpenPermalink = onOpenPermalink,
    onOpenConversation = onOpenConversation,
    canReact = rights.canReact,
    older = older,
    unseenReactions = unseenReactions,
    onReactionsSeen = onReactionsSeen,
    gaps = gaps,
    onFillGap = onFillGap,
    onNewestShown = onNewestShown,
    windowed = windowed,
  )
  maybeSelected?.let { message ->
    MessageActions(
      viewModel = viewModel,
      conversationId = conversationId,
      message = message,
      maybeExtras = extras[message.id],
      snapshot = snapshot,
      rights = rights,
      onOpenThread = onOpenThread,
      onDismiss = { maybeSelected = null },
      maybeOnSelect = maybeOnSelectionChange?.let { change -> { change(setOf(message.id)) } },
    )
  }
}

/**
 * Opens a decrypted download: text and delimited files in the in-app preview (#2342), anything else
 * in another app through the FileProvider; a failure shows a message.
 */
fun openFile(context: Context, file: File, mediaType: String, fileName: String = file.name) {
  if (isTextPreviewable(fileName, mediaType)) TextPreviewRequest.show(file, mediaType, fileName) else SharedFiles.open(context, file, mediaType)
}

/**
 * A dialog that asks for one text (a channel name, an edited message). An empty text and the
 * server's refusal ([onConfirm] returns its message, null on success) are shown at the field; the
 * dialog stays open with the input until the change went through.
 */
@Composable
fun TextDialog(
  @StringRes title: Int,
  @StringRes label: Int,
  @StringRes whenEmpty: Int,
  initial: String,
  onConfirm: suspend (String) -> Int?,
  onDismiss: () -> Unit,
) {
  val scope = rememberCoroutineScope()
  var text by remember { mutableStateOf(initial) }
  var hasTried by remember { mutableStateOf(false) }
  var isSaving by remember { mutableStateOf(false) }
  var maybeFailure by remember { mutableStateOf<Int?>(null) }
  val focus = remember { FocusRequester() }
  val maybeError = requiredTextError(text, whenEmpty).takeIf { hasTried } ?: maybeFailure
  val confirm: () -> Unit = {
    hasTried = true
    if (text.isBlank()) {
      focus.requestFocus()
    } else if (!isSaving) {
      isSaving = true
      scope.launch {
        maybeFailure = onConfirm(text)
        if (maybeFailure != null) focus.requestFocus()
        isSaving = false
      }
    }
  }
  LaunchedEffect(Unit) { focus.requestFocus() }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(title)) },
    text = {
      OutlinedTextField(
        value = text,
        onValueChange = {
          text = it
          maybeFailure = null
        },
        label = { Text(stringResource(label)) },
        isError = maybeError != null,
        supportingText = supportingText(maybeError),
        keyboardOptions = textKeyboard(),
        modifier = Modifier.fillMaxWidth().focusRequester(focus).fieldError(maybeError),
      )
    },
    confirmButton = { TextButton(onClick = confirm, enabled = !isSaving) { Text(stringResource(R.string.ok)) } },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

@Composable
internal fun ForwardDialog(snapshot: ChatSnapshot, onPick: (String) -> Unit, onDismiss: () -> Unit) {
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(R.string.action_forward)) },
    text = {
      LazyColumn(Modifier.heightIn(max = 360.dp)) {
        items(snapshot.conversations.filter { it.canPost }, key = { it.id }) { conversation ->
          Text(
            conversation.name,
            modifier = Modifier.fillMaxWidth().clickable { onPick(conversation.id) }.padding(vertical = 10.dp),
          )
        }
      }
    },
    confirmButton = {},
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

/**
 * Before a call: join with the camera on or muted. `isNotetakerInCall`: the running call has the
 * notetaker in it, which the dialog says before joining (e2ee.md §8.2).
 */
@Composable
internal fun PreJoinDialog(
  name: String,
  isNotetakerInCall: Boolean,
  runningCount: Int,
  onDismiss: () -> Unit,
  onJoin: (CallOptions) -> Unit,
  maybeMovedRoom: MovedCallHint? = null,
  onOpenRoom: (String) -> Unit = {},
) {
  var isCameraOn by rememberSaveable { mutableStateOf(false) }
  var isMuted by rememberSaveable { mutableStateOf(false) }
  AlertDialog(
    onDismissRequest = onDismiss,
    // A call that runs already is joined, not started: the dialog says so, and who is in it.
    title = { Text(stringResource(if (runningCount > 0) R.string.call_prejoin_join_title else R.string.call_prejoin_title, name)) },
    text = {
      Column {
        if (runningCount > 0) {
          Text(
            pluralStringResource(R.plurals.call_running_people, runningCount, runningCount),
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.padding(bottom = 8.dp),
          )
        }
        maybeMovedRoom?.let { moved ->
          // Latecomers: the call went into a room that is running now (issue #1321).
          Text(
            stringResource(R.string.call_prejoin_moved, moved.roomName),
            style = MaterialTheme.typography.bodyMedium,
          )
          TextButton(onClick = { onOpenRoom(moved.roomId) }, modifier = Modifier.padding(bottom = 8.dp)) {
            Text(stringResource(R.string.event_call_moved_open))
          }
        }
        if (isNotetakerInCall) {
          Text(
            stringResource(R.string.call_prejoin_notetaker),
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.padding(bottom = 8.dp),
          )
        }
        // The settings' switch rows: the whole row toggles, with Material's toggle haptics.
        SettingsGroup {
          row { shapes -> SettingsSwitchRow(shapes, stringResource(R.string.call_prejoin_camera), isCameraOn) { isCameraOn = it } }
          row { shapes -> SettingsSwitchRow(shapes, stringResource(R.string.call_prejoin_muted), isMuted) { isMuted = it } }
        }
      }
    },
    confirmButton = {
      TextButton(onClick = { onJoin(CallOptions(isCameraOn = isCameraOn, isMuted = isMuted)) }) {
        Text(stringResource(R.string.call_prejoin_join))
      }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

/**
 * A call runs in this conversation: who is in it and a Join button. When this device is in it, the
 * app-wide bar leads back to it instead (#2066). Joining from here starts with the microphone on
 * and the camera off.
 */
@Composable
private fun RunningCallBanner(viewModel: MainViewModel, conversationId: String, name: String, count: Int) {
  val calls = TeamCraftApplication.graph(LocalContext.current).calls
  val maybeState by calls.callState.collectAsState()
  val isHere = maybeState?.conversationId == conversationId && maybeState?.phase != CallPhase.ENDED
  if (count == 0 || isHere) return
  Surface(color = MaterialTheme.colorScheme.secondaryContainer, modifier = Modifier.fillMaxWidth()) {
    Row(Modifier.padding(start = 16.dp, end = 8.dp, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
      Icon(Icons.Filled.Call, contentDescription = null, tint = MaterialTheme.colorScheme.onSecondaryContainer, modifier = Modifier.size(18.dp))
      Text(
        pluralStringResource(R.plurals.call_running_people, count, count),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSecondaryContainer,
        modifier = Modifier.weight(1f).padding(start = 8.dp),
      )
      Button(onClick = { viewModel.startCall(conversationId, name) }) { Text(stringResource(R.string.call_prejoin_join)) }
    }
  }
}

/** How often a running upload or download is re-read. */
private const val TRANSFER_POLL_MS = 1000L

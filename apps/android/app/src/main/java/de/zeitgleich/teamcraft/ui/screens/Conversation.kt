package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.material3.IconToggleButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import kotlinx.coroutines.NonCancellable
import androidx.compose.foundation.content.consume
import androidx.compose.foundation.content.contentReceiver
import android.net.Uri
import androidx.compose.ui.text.style.TextDecoration
import de.zeitgleich.teamcraft.ui.ComposerStyleColors
import de.zeitgleich.teamcraft.ui.ComposerStyleTransformation
import de.zeitgleich.teamcraft.ui.activeFormats
import de.zeitgleich.teamcraft.ui.formatted
import de.zeitgleich.teamcraft.ui.interceptKey
import de.zeitgleich.teamcraft.ui.styledComposerText
import uniffi.teamcraft_ffi.ComposerFormat
import uniffi.teamcraft_ffi.composerStyleSpans
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import de.zeitgleich.teamcraft.crash.CatchUpMeasure
import de.zeitgleich.teamcraft.crash.Perf
import uniffi.teamcraft_ffi.PerfMeasure
import android.widget.Toast
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.contentDescription
import android.content.Context
import android.text.format.DateUtils
import android.content.Intent
import android.graphics.Paint
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Call
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.foundation.layout.offset
import androidx.compose.material.icons.filled.Edit
import de.zeitgleich.teamcraft.ui.PictureEdits
import de.zeitgleich.teamcraft.ui.Pictures
import androidx.compose.material3.Button
import uniffi.teamcraft_ffi.CallPhase
import uniffi.teamcraft_ffi.MovedCallHint
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.disabled
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.InputChip
import androidx.compose.material3.InputChipDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.State
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.ui.SharedFiles
import de.zeitgleich.teamcraft.ui.TextPreviewRequest
import de.zeitgleich.teamcraft.ui.isTextPreviewable
import androidx.core.graphics.PaintCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import java.io.File
import kotlinx.coroutines.delay
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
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
import de.zeitgleich.teamcraft.ui.isEditLastShortcut
import de.zeitgleich.teamcraft.ui.isSendShortcut
import de.zeitgleich.teamcraft.TeamCraftApplication
import de.zeitgleich.teamcraft.ui.CustomEmoji
import de.zeitgleich.teamcraft.ui.CustomEmojiPicture
import de.zeitgleich.teamcraft.calls.CallOptions
import de.zeitgleich.teamcraft.core.Bookmark
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ComposerLinkPreview
import de.zeitgleich.teamcraft.core.LINK_PREVIEW_AS_SHOWN
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.core.ChatSnapshot
import de.zeitgleich.teamcraft.core.ReplyAttachmentPreview
import de.zeitgleich.teamcraft.core.ReplyPreview
import de.zeitgleich.teamcraft.core.Conversation
import de.zeitgleich.teamcraft.core.HistoryGap
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.MessageExtras
import de.zeitgleich.teamcraft.core.MessageTail
import de.zeitgleich.teamcraft.core.DraftFileItem
import de.zeitgleich.teamcraft.core.ComposerSendState
import de.zeitgleich.teamcraft.core.DraftFileState
import de.zeitgleich.teamcraft.core.SendContent
import de.zeitgleich.teamcraft.core.ShownSends
import de.zeitgleich.teamcraft.core.DraftFiles
import de.zeitgleich.teamcraft.core.PickedFile
import de.zeitgleich.teamcraft.core.SendOptions
import de.zeitgleich.teamcraft.core.UnseenReactions
import de.zeitgleich.teamcraft.core.VoiceMessagePolicy
import de.zeitgleich.teamcraft.ui.rememberThumbnail
import de.zeitgleich.teamcraft.ui.ServerHistory
import de.zeitgleich.teamcraft.ui.olderState
import de.zeitgleich.teamcraft.ui.Completion
import de.zeitgleich.teamcraft.ui.ComposerPrefs
import de.zeitgleich.teamcraft.ui.ConversationRights
import de.zeitgleich.teamcraft.ui.ChannelUnreachableBanner
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.channelDeleteText
import de.zeitgleich.teamcraft.ui.rememberChannelAnchorMarks
import de.zeitgleich.teamcraft.ui.media.MediaDraftKey
import de.zeitgleich.teamcraft.ui.media.MediaFlow
import de.zeitgleich.teamcraft.ui.media.MediaFlowLaunch
import de.zeitgleich.teamcraft.ui.MessageAction
import de.zeitgleich.teamcraft.ui.VoiceOwner
import de.zeitgleich.teamcraft.ui.messageActions
import de.zeitgleich.teamcraft.ui.toggled
import de.zeitgleich.teamcraft.ui.surviving
import de.zeitgleich.teamcraft.ui.selectedInOrder
import de.zeitgleich.teamcraft.ui.copiedText
import de.zeitgleich.teamcraft.ui.canDeleteAll
import de.zeitgleich.teamcraft.ui.EmojiInput
import de.zeitgleich.teamcraft.ui.FeedSeed
import de.zeitgleich.teamcraft.ui.FirstUnread
import de.zeitgleich.teamcraft.ui.Mentions
import de.zeitgleich.teamcraft.ui.findActionable
import de.zeitgleich.teamcraft.ui.GapRequest
import de.zeitgleich.teamcraft.ui.PagedFeed
import de.zeitgleich.teamcraft.ui.PlacedGap
import de.zeitgleich.teamcraft.ui.placeGaps
import de.zeitgleich.teamcraft.ui.PendingShare
import de.zeitgleich.teamcraft.ui.TypingLine
import de.zeitgleich.teamcraft.ui.shouldNotifyTyping
import de.zeitgleich.teamcraft.ui.typingIn
import de.zeitgleich.teamcraft.ui.typingLine
import de.zeitgleich.teamcraft.ui.entry
import de.zeitgleich.teamcraft.ui.copyText
import de.zeitgleich.teamcraft.ui.requestsIn
import de.zeitgleich.teamcraft.ui.runConversationPasses
import de.zeitgleich.teamcraft.ui.NamesPass
import de.zeitgleich.teamcraft.ui.rememberConversationChanges
import uniffi.teamcraft_ffi.LeaveChoice
import uniffi.teamcraft_ffi.ConnectionState
import uniffi.teamcraft_ffi.JoinRequestItem
import uniffi.teamcraft_ffi.KeyCatchUpItem
import uniffi.teamcraft_ffi.NotifiedConversation
import uniffi.teamcraft_ffi.CustomEmojiItem
import uniffi.teamcraft_ffi.emojiConvert
import uniffi.teamcraft_ffi.emojiSuggestions
import uniffi.teamcraft_ffi.needsChannelConfirmation
import uniffi.teamcraft_ffi.needsGroupConfirmation
import uniffi.teamcraft_ffi.maxMentionsPerMessage
import uniffi.teamcraft_ffi.GroupMentionReachItem
import uniffi.teamcraft_ffi.MentionableGroupItem
import android.os.Build

/** Quick reactions in the action sheet. */
private val QUICK_REACTIONS = listOf("👍", "❤️", "😂", "🎉", "😮", "🙏")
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
private fun ConversationMenu(
  viewModel: MainViewModel,
  conversationId: String,
  maybeConversation: Conversation?,
  rights: ConversationRights,
  onOpenFiles: () -> Unit,
  onOpenConversation: (String) -> Unit,
) {
  val isFavorite = maybeConversation?.isFavorite == true
  val name = maybeConversation?.name.orEmpty()
  // Archiving changes the channel itself; DMs have none to archive.
  val canArchive = maybeConversation?.isDirect == false && rights.canManageChannel
  val canDelete = maybeConversation?.isDirect == false && rights.canDeleteChannel
  var leave by remember(conversationId) { mutableStateOf(LeaveChoice.HIDDEN) }
  var isOpen by remember { mutableStateOf(false) }
  LaunchedEffect(conversationId, isOpen) { leave = viewModel.leaveChoice(conversationId) }
  var isNotifying by remember { mutableStateOf(false) }
  var isShowingBookmarks by remember { mutableStateOf(false) }
  // A channel's members with their roles (#1262); DMs and group DMs have no roles.
  val isChannel = maybeConversation?.kind == "Public" || maybeConversation?.kind == "Private"
  var isShowingMembers by remember { mutableStateOf(false) }
  // The shared notes (#1456): channels, DMs, group DMs and meeting chats (#2361); not a log channel
  // or the notes to self.
  val hasNotes = maybeConversation?.let { it.kind != "Integration" && !it.isNotesToSelf } == true
  var isShowingNotes by remember { mutableStateOf(false) }
  // Opened from a mention in them (#2361): on its page, at the mention.
  var maybeNotesRequest by remember { mutableStateOf<NotesRequest?>(null) }
  val maybePendingNotes by NotesToOpen.pending.collectAsState()
  LaunchedEffect(maybePendingNotes, hasNotes) {
    val request = maybePendingNotes?.takeIf { it.conversationId == conversationId && hasNotes } ?: return@LaunchedEffect
    NotesToOpen.pending.value = null
    maybeNotesRequest = request
    isShowingNotes = true
  }
  var maybeConfirming by remember { mutableStateOf<ChannelConfirmation?>(null) }
  // The deletion confirmation names who last named the channel (e2ee.md §4.6.5, D5).
  val maybeAnchorMarks = rememberChannelAnchorMarks(viewModel, conversationId, isShown = maybeConfirming == ChannelConfirmation.Delete)
  var isPreparingCall by remember { mutableStateOf(false) }
  IconButton(onClick = { isPreparingCall = true }) {
    Icon(Icons.Filled.Call, contentDescription = stringResource(R.string.call_start))
  }
  if (isPreparingCall) {
    // Measured while the user picks camera and microphone (#1969).
    LaunchedEffect(conversationId) { viewModel.measureLink() }
    val isNotetakerInCall by produceState(false, conversationId) {
      value = viewModel.isNotetakerInRunningCall(conversationId)
    }
    val runningCount by produceState(0, conversationId) { value = viewModel.runningCalls()[conversationId] ?: 0 }
    // The call moved into a room the user is in, and that room's call runs now (issue #1321).
    val maybeMoved by produceState<MovedCallHint?>(null, conversationId) {
      value = viewModel.movedCallHint(conversationId)
    }
    PreJoinDialog(
      name,
      isNotetakerInCall,
      runningCount,
      onDismiss = { isPreparingCall = false },
      maybeMovedRoom = maybeMoved,
      onOpenRoom = { room ->
        isPreparingCall = false
        onOpenConversation(room)
      },
      onJoin = { options ->
        isPreparingCall = false
        viewModel.startCall(conversationId, name, options)
      },
    )
  }
  IconButton(onClick = { isNotifying = true }) {
    if (maybeConversation?.isMuted == true) {
      Icon(painterResource(R.drawable.ic_notifications_off), contentDescription = stringResource(R.string.notifications_conversation))
    } else {
      Icon(Icons.Filled.Notifications, contentDescription = stringResource(R.string.notifications_conversation))
    }
  }
  IconButton(onClick = { isOpen = true }) {
    Icon(Icons.Filled.MoreVert, contentDescription = stringResource(R.string.more))
  }
  DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
    DropdownMenuItem(
      text = { Text(stringResource(if (isFavorite) R.string.favorite_remove else R.string.favorite_add)) },
      leadingIcon = { Icon(Icons.Filled.Star, contentDescription = null) },
      onClick = {
        isOpen = false
        viewModel.act(ChatActions.setFavorite(conversationId, !isFavorite))
      },
    )
    DropdownMenuItem(text = { Text(stringResource(R.string.files_title)) }, onClick = {
      isOpen = false
      onOpenFiles()
    })
    DropdownMenuItem(text = { Text(stringResource(R.string.channel_bookmarks)) }, onClick = {
      isOpen = false
      isShowingBookmarks = true
    })
    if (hasNotes) {
      DropdownMenuItem(text = { Text(stringResource(R.string.channel_notes_title)) }, onClick = {
        isOpen = false
        isShowingNotes = true
      })
    }
    if (isChannel) {
      DropdownMenuItem(text = { Text(stringResource(R.string.members_title)) }, onClick = {
        isOpen = false
        isShowingMembers = true
      })
    }
    if (canArchive) {
      DropdownMenuItem(text = { Text(stringResource(R.string.channel_archive)) }, onClick = {
        isOpen = false
        maybeConfirming = ChannelConfirmation.Archive
      })
    }
    // The core's rule, as in the list's menu: the last admin of an active channel is told why not.
    when (leave) {
      LeaveChoice.HIDDEN -> Unit
      LeaveChoice.LAST_ADMIN -> DropdownMenuItem(
        text = { Text(stringResource(if (canDelete) R.string.entry_leave_last_channel_admin_or_delete else R.string.entry_leave_last_channel_admin)) },
        enabled = false,
        onClick = {},
      )
      LeaveChoice.ALLOWED, LeaveChoice.LAST_MEMBER -> DropdownMenuItem(text = { Text(stringResource(R.string.leave_channel)) }, onClick = {
        isOpen = false
        maybeConfirming = ChannelConfirmation.Leave
      })
    }
    if (canDelete) {
      DropdownMenuItem(text = { Text(stringResource(R.string.channel_delete)) }, onClick = {
        isOpen = false
        maybeConfirming = ChannelConfirmation.Delete
      })
    }
  }
  if (isNotifying) ConversationNotificationsDialog(viewModel, conversationId) { isNotifying = false }
  if (isShowingMembers) {
    ChannelMembersSheet(viewModel, conversationId, onDismiss = { isShowingMembers = false })
  }
  if (isShowingNotes) {
    ChannelNotesSheet(
      viewModel,
      conversationId,
      maybeRequest = maybeNotesRequest,
      onDismiss = {
        isShowingNotes = false
        maybeNotesRequest = null
      },
    )
  }
  if (isShowingBookmarks) {
    BookmarksDialog(
      bookmarks = maybeConversation?.bookmarks.orEmpty(),
      onOpenFiles = onOpenFiles,
      onDismiss = { isShowingBookmarks = false },
    )
  }
  maybeConfirming?.let { confirmation ->
    ChannelConfirmationDialog(
      confirmation = confirmation,
      name = name,
      leave = leave,
      deleteText = channelDeleteText(maybeAnchorMarks),
      onConfirm = {
        when (confirmation) {
          ChannelConfirmation.Archive -> viewModel.act(ChatActions.archiveChannel(conversationId))
          ChannelConfirmation.Leave -> viewModel.act(ChatActions.leaveChannel(conversationId, leave == LeaveChoice.LAST_MEMBER))
          ChannelConfirmation.Delete -> viewModel.act(ChatActions.deleteChannel(conversationId))
        }
      },
      onDismiss = { maybeConfirming = null },
    )
  }
}

/** A channel menu action that asks before it runs. */
private enum class ChannelConfirmation { Archive, Leave, Delete }

@Composable
private fun ChannelConfirmationDialog(
  confirmation: ChannelConfirmation,
  name: String,
  leave: LeaveChoice,
  deleteText: String,
  onConfirm: () -> Unit,
  onDismiss: () -> Unit,
) {
  val (title, text, confirmLabel) = when (confirmation) {
    ChannelConfirmation.Archive -> Triple(
      stringResource(R.string.channel_archive_title, name),
      stringResource(R.string.channel_archive_text),
      stringResource(R.string.channel_archive_confirm),
    )
    ChannelConfirmation.Leave -> Triple(
      stringResource(R.string.channel_leave_title, name),
      stringResource(leaveText(leave)),
      stringResource(R.string.channel_leave_confirm),
    )
    ChannelConfirmation.Delete -> Triple(
      stringResource(R.string.channel_delete_title, name),
      deleteText,
      stringResource(R.string.channel_delete_confirm),
    )
  }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(title) },
    text = { Text(text) },
    confirmButton = {
      TextButton(onClick = {
        onConfirm()
        onDismiss()
      }) { Text(confirmLabel, color = MaterialTheme.colorScheme.error) }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

/** The conversation's bookmarks: links open in the browser, files open the Files screen. */
@Composable
private fun BookmarksDialog(bookmarks: List<Bookmark>, onOpenFiles: () -> Unit, onDismiss: () -> Unit) {
  val context = LocalContext.current
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(R.string.channel_bookmarks)) },
    text = {
      if (bookmarks.isEmpty()) {
        Text(stringResource(R.string.channel_bookmarks_empty))
      } else {
        LazyColumn(Modifier.heightIn(max = 400.dp)) {
          items(bookmarks) { bookmark ->
            BookmarkRow(bookmark) {
              onDismiss()
              if (bookmark.isLink) openLink(context, bookmark.url) else onOpenFiles()
            }
          }
        }
      }
    },
    confirmButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.ok)) } },
  )
}

@Composable
private fun BookmarkRow(bookmark: Bookmark, onClick: () -> Unit) {
  Column(Modifier.fillMaxWidth().clickable(onClick = onClick).padding(vertical = 8.dp)) {
    Text(
      listOf(bookmark.emoji, bookmark.title).filter { it.isNotBlank() }.joinToString(" "),
      style = MaterialTheme.typography.bodyLarge,
    )
    Text(
      if (bookmark.isLink) bookmark.url else stringResource(R.string.channel_bookmark_file),
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      maxLines = 1,
      overflow = TextOverflow.Ellipsis,
    )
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

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun MessageActions(
  viewModel: MainViewModel,
  conversationId: String,
  message: Message,
  maybeExtras: MessageExtras?,
  snapshot: ChatSnapshot?,
  rights: ConversationRights,
  onOpenThread: ((String) -> Unit)?,
  onDismiss: () -> Unit,
  /** Starts selection mode with this message (issue #2070); null where it isn't on offer. */
  maybeOnSelect: (() -> Unit)? = null,
) {
  val context = LocalContext.current
  val haptics = LocalHapticFeedback.current
  val scope = rememberCoroutineScope()
  val isMine = message.author == snapshot?.me?.id
  var isEditing by remember { mutableStateOf(false) }
  var isForwarding by remember { mutableStateOf(false) }
  var isSelectingText by remember { mutableStateOf(false) }
  var isConfirmingDelete by remember { mutableStateOf(false) }
  var isSettingReminder by remember { mutableStateOf(false) }
  val actions = messageActions(
    rights = rights,
    isMine = isMine,
    isDeleted = maybeExtras?.isDeleted == true,
    hasThreads = onOpenThread != null,
    wantsAcknowledgement = maybeExtras?.wantsAcknowledgement == true,
    canSelect = maybeOnSelect != null,
    hasFallbackBody = message.maybePoll != null || message.maybeSticker != null,
  )
  ModalBottomSheet(onDismissRequest = onDismiss) {
    Column(Modifier.padding(bottom = 24.dp)) {
      // One row, spread over the width: the reactions are the sheet's most used part.
      if (rights.canReact) {
        QuickReactions { emoji ->
          haptics.performHapticFeedback(HapticFeedbackType.Confirm)
          viewModel.act(ChatActions.react(conversationId, message.id, emoji))
          onDismiss()
        }
        WorkspaceReactions { emoji ->
          haptics.performHapticFeedback(HapticFeedbackType.Confirm)
          viewModel.act(ChatActions.react(conversationId, message.id, emoji))
          onDismiss()
        }
      }
      for (action in actions) {
        when (action) {
          MessageAction.Reply -> SheetItem(R.string.action_reply) {
            ReplyTarget.set(conversationId, message, snapshot?.name(message.author).orEmpty())
            onDismiss()
          }
          MessageAction.ReplyInThread -> SheetItem(R.string.reply_in_thread) {
            onOpenThread?.invoke(message.id)
            onDismiss()
          }
          MessageAction.Edit -> SheetItem(R.string.action_edit) { isEditing = true }
          MessageAction.Delete -> SheetItem(R.string.action_delete) { isConfirmingDelete = true }
          MessageAction.Forward -> SheetItem(R.string.action_forward) { isForwarding = true }
          MessageAction.Select -> SheetItem(R.string.action_select) {
            maybeOnSelect?.invoke()
            onDismiss()
          }
          MessageAction.Pin -> SheetItem(if (maybeExtras?.isPinned == true) R.string.action_unpin else R.string.action_pin) {
            viewModel.act(ChatActions.setPinned(conversationId, message.id, maybeExtras?.isPinned != true))
            onDismiss()
          }
          MessageAction.Save -> SheetItem(if (maybeExtras?.isSaved == true) R.string.action_unsave else R.string.action_save) {
            viewModel.act(ChatActions.setSaved(conversationId, message.id, maybeExtras?.isSaved != true))
            onDismiss()
          }
          MessageAction.Remind -> SheetItem(R.string.action_remind) { isSettingReminder = true }
          MessageAction.Acknowledge -> SheetItem(R.string.action_acknowledge) {
            viewModel.act(ChatActions.acknowledge(conversationId, message.id))
            onDismiss()
          }
          MessageAction.CopyLink -> SheetItem(R.string.action_copy_link) {
            scope.launch {
              viewModel.readChat { query(ChatQueries.permalink(conversationId, message.id)).maybeLink }?.let { link ->
                copyText(context, link)
              }
              onDismiss()
            }
          }
          MessageAction.CopyText -> {
            SheetItem(R.string.action_copy_text) {
              copyText(context, message.body)
              onDismiss()
            }
            SheetItem(R.string.action_select_text) { isSelectingText = true }
            DetectedRows(remember(message.body) { findActionable(message.body) }, onDone = onDismiss)
          }
          MessageAction.MarkUnread -> SheetItem(R.string.action_mark_unread) {
            viewModel.act(ChatActions.markUnread(conversationId, message.id))
            onDismiss()
          }
        }
      }
      if (!maybeExtras?.edits.isNullOrEmpty()) {
        Text(
          stringResource(R.string.edit_history),
          style = MaterialTheme.typography.titleSmall,
          modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        )
        maybeExtras.edits.forEach { edit ->
          Text(edit.body, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 16.dp))
        }
      }
    }
  }
  if (isSettingReminder) RemindMeSheet(viewModel, conversationId, message.id, onDismiss)
  if (isConfirmingDelete) {
    AlertDialog(
      onDismissRequest = { isConfirmingDelete = false },
      title = { Text(stringResource(R.string.delete_confirm_title)) },
      text = { Text(stringResource(R.string.delete_confirm_text)) },
      confirmButton = {
        TextButton(onClick = {
          viewModel.act(ChatActions.delete(conversationId, message.id))
          onDismiss()
        }) { Text(stringResource(R.string.action_delete), color = MaterialTheme.colorScheme.error) }
      },
      dismissButton = { TextButton(onClick = { isConfirmingDelete = false }) { Text(stringResource(R.string.cancel)) } },
    )
  }
  if (isEditing) {
    TextDialog(
      title = R.string.action_edit,
      label = R.string.message_edit_label,
      whenEmpty = R.string.message_edit_empty,
      initial = message.body,
      onConfirm = { body ->
        viewModel.tryAct(ChatActions.edit(conversationId, message.id, body)).also { if (it == null) onDismiss() }
      },
      onDismiss = { isEditing = false },
    )
  }
  if (isSelectingText) {
    SelectTextDialog(
      body = message.body,
      onQuote = { quoted ->
        ReplyTarget.set(conversationId, message, snapshot?.name(message.author).orEmpty(), excerpt = quoted)
        onDismiss()
      },
      onDismiss = { isSelectingText = false },
    )
  }
  if (isForwarding && snapshot != null) {
    ForwardDialog(snapshot, onPick = { target ->
      viewModel.act(ChatActions.forward(conversationId, message.id, target, ""))
      onDismiss()
    }, onDismiss = { isForwarding = false })
  }
}

/** What can be done with one picture of an album (#241): a long press on its tile. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ImageActions(
  viewModel: MainViewModel,
  snapshot: ChatSnapshot?,
  image: FileInfo,
  maybeOnReply: ((FileInfo) -> Unit)?,
  onSave: () -> Unit,
  onOpen: () -> Unit,
  onDismiss: () -> Unit,
) {
  var isForwarding by remember { mutableStateOf(false) }
  ModalBottomSheet(onDismissRequest = onDismiss) {
    Column(Modifier.padding(bottom = 24.dp)) {
      maybeOnReply?.let { reply ->
        SheetItem(R.string.image_reply) {
          reply(image)
          onDismiss()
        }
      }
      SheetItem(R.string.image_forward_one) { isForwarding = true }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        SheetItem(R.string.image_save) {
          onSave()
          onDismiss()
        }
      }
      SheetItem(R.string.file_open) {
        onOpen()
        onDismiss()
      }
    }
  }
  if (isForwarding && snapshot != null) {
    ForwardDialog(snapshot, onPick = { target ->
      viewModel.forwardFile(image, target)
      onDismiss()
    }, onDismiss = { isForwarding = false })
  }
}

/** The quick reactions at the top of a message's action sheet, spread over the width. */
@Composable
private fun QuickReactions(onReact: (String) -> Unit) {
  Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), horizontalArrangement = Arrangement.SpaceEvenly) {
    for (emoji in QUICK_REACTIONS) {
      val label = stringResource(R.string.react_quick, emoji)
      TextButton(
        onClick = { onReact(emoji) },
        contentPadding = PaddingValues(4.dp),
        // "React with 👍": TalkBack names the emoji and says what the button does.
        modifier = Modifier.weight(1f).semantics(mergeDescendants = true) { contentDescription = label },
      ) { Text(emoji, style = MaterialTheme.typography.titleLarge) }
    }
  }
}

/**
 * The workspace's own emoji (issue #207) under the quick reactions, scrolled sideways, when it has
 * any. A tap reacts with its `:shortcode:`; the core adds the picture's hash for the others.
 */
@Composable
private fun WorkspaceReactions(onReact: (String) -> Unit) {
  val emoji by rememberWorkspaceEmoji("", CustomEmoji.SHEET_LIMIT)
  if (emoji.isEmpty()) return
  Column(Modifier.padding(top = 4.dp)) {
    Text(
      stringResource(R.string.react_workspace_emoji),
      style = MaterialTheme.typography.labelMedium,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.padding(horizontal = 24.dp, vertical = 4.dp),
    )
    LazyRow(
      contentPadding = PaddingValues(horizontal = 16.dp),
      horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
      items(emoji, key = { it.sha256 + it.shortcode }) { item ->
        val name = ":${item.shortcode}:"
        val label = stringResource(R.string.react_quick, name)
        Box(
          Modifier
            .size(WORKSPACE_EMOJI_TARGET)
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClickLabel = label) { onReact(name) },
          contentAlignment = Alignment.Center,
        ) {
          CustomEmojiPicture(
            item.sha256,
            name,
            Modifier.size(WORKSPACE_EMOJI_SIZE),
            fallback = { Text(name, style = MaterialTheme.typography.labelSmall, maxLines = 1) },
          )
        }
      }
    }
  }
}

/** A tap target of a workspace emoji in the sheet, and the picture inside it. */
private val WORKSPACE_EMOJI_TARGET = 48.dp
private val WORKSPACE_EMOJI_SIZE = 32.dp

/**
 * The workspace emoji whose names match [query] (all by name when empty), from what the core
 * holds: asks it to read the set again (it paces itself) and reads again when what every screen
 * shows changed (the set is the workspace's record, #2533), so a picture or emoji that arrives
 * later shows without reopening.
 */
@Composable
private fun rememberWorkspaceEmoji(query: String, limit: Int): State<List<CustomEmojiItem>> {
  val graph = TeamCraftApplication.graph(LocalContext.current)
  return produceState(emptyList(), query, limit) {
    try {
      val core = graph.core.core()
      launch { CustomEmoji.want(core) }
      graph.core.storeChanges.shared.collect { value = core.customEmoji(query, limit.toUInt()) }
    } catch (cancelled: CancellationException) {
      throw cancelled
    } catch (_: Exception) {
      // Not signed in, or the core closed: no workspace emoji to offer.
    }
  }
}

@Composable
private fun SheetItem(label: Int, onClick: () -> Unit) {
  Text(
    stringResource(label),
    modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 24.dp, vertical = 14.dp),
  )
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

/** The message the composer of a conversation replies to (set from the action sheet). */
object ReplyTarget {
  /**
   * [maybeImage]: the one picture of an album the reply answers (#241). A target read back after
   * the app was killed (#1115) names its author by [maybeAuthorId] only and the picture by
   * [maybeAttachmentId]: the core keeps only the IDs, on this device. [maybeAuthorId] is set for
   * every target that knows it: the reply's shown row quotes by it (#2729).
   */
  data class Target(
    val conversation: String,
    val messageId: String,
    val excerpt: String,
    val authorName: String,
    val maybeImage: FileInfo? = null,
    val maybeAttachmentId: String? = null,
    val maybeAuthorId: String? = null,
  ) {
    /** The one picture the reply answers, however the target came. */
    val attachmentId: String? get() = maybeImage?.fileId ?: maybeAttachmentId

    /**
     * The quote the reply's row shows before the core answered (#2729), as the core's extras will
     * name it; null without the author's ID, and then the send waits for the core's row.
     */
    val maybeShownQuote: ReplyPreview?
      get() {
        val author = maybeAuthorId ?: return null
        val maybeAttachment = attachmentId?.let { id ->
          ReplyAttachmentPreview(fileId = id, fileName = excerpt, maybeThumbnail = maybeImage?.maybeThumbnail, canOpen = true)
        }
        return ReplyPreview(maybeMessage = messageId, author = author, excerpt = excerpt, maybeAttachment = maybeAttachment)
      }
  }

  val current = kotlinx.coroutines.flow.MutableStateFlow<Target?>(null)

  /** [excerpt]: the part of the message the reply quotes (#2050); the whole body by default. */
  fun set(conversation: String, message: Message, authorName: String, excerpt: String = message.body) {
    current.value = Target(conversation, message.id, excerpt, authorName, maybeAuthorId = message.author)
  }

  fun setImage(file: FileInfo, authorName: String) {
    current.value = Target(file.conversation, file.message, file.fileName, authorName, file, maybeAuthorId = file.maybeSender)
  }

  /** The target read back from the core (#1115); null when the quote names no message. */
  fun restored(conversation: String, stored: ReplyPreview): Target? {
    val messageId = stored.maybeMessage ?: return null
    return Target(
      conversation = conversation,
      messageId = messageId,
      excerpt = stored.maybeAttachment?.fileName ?: stored.excerpt,
      authorName = "",
      maybeAttachmentId = stored.maybeAttachment?.fileId,
      maybeAuthorId = stored.author,
    )
  }
}

/** The message field with its suggestions, reply line and attachments (internal: screenshots show it with sample data). */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun Composer(
  viewModel: MainViewModel,
  conversationId: String,
  maybeThread: String?,
  snapshot: ChatSnapshot?,
  /** The user may send a poll here (`create_poll`, #2120); the poll row is left out otherwise. */
  canCreatePoll: Boolean = true,
  onSent: () -> Unit = {},
) {
  val context = LocalContext.current
  var text by rememberSaveable(conversationId, maybeThread) { mutableStateOf("") }
  var isDraftLoaded by remember(conversationId, maybeThread) { mutableStateOf(false) }
  val draftSave = remember(conversationId, maybeThread) { DraftSave() }
  // Kept in the view model: picked files survive looking at another conversation (until sent).
  var files by viewModel.pickedFiles.entry(viewModel.pickedKey(conversationId, maybeThread), emptyList())
  // Picked files join the draft as they come in (#1220): it keeps them after the app was killed.
  // They stay on this phone and go up on Send (#1585).
  LaunchedEffect(files) {
    if (files.any { it.maybeDraft == null }) viewModel.attachPickedToDraft(conversationId, maybeThread)
  }
  // The draft's files and link preview are the conversation's records and the shared transfers:
  // read again when those moved (#2533), not on every message of a busy channel elsewhere.
  val draftChanges = rememberConversationChanges(viewModel, conversationId)
  // The draft's files that weren't picked in this composer: from another device, or from before the
  // app last started.
  val draftRead = rememberRead(viewModel, key = conversationId to maybeThread, changes = draftChanges) { draftFiles(conversationId, maybeThread) }
  // The draft's files of a send the list shows already (#2729): out of the composer until the core
  // has the message, back in it when the core refused it.
  var shownDraftIds by remember(conversationId, maybeThread) { mutableStateOf(emptySet<String>()) }
  val otherFiles = DraftFiles.others(draftRead.maybeValue.orEmpty(), files, viewModel.goneDraftFiles + shownDraftIds)
  // The draft's link preview (#2073), made by the core.
  val linkPreviewRead = rememberRead(viewModel, key = conversationId to maybeThread, changes = draftChanges) {
    composerLinkPreview(conversationId, maybeThread)
  }
  val sendableDraftFiles = otherFiles.filter { it.isSendable }
  // Where this composer's send stands (#1579): it keeps its content until the core has the message.
  val sendKey = viewModel.pickedKey(conversationId, maybeThread)
  val sendStates by viewModel.composerSend.all.collectAsState()
  val sendState = sendStates[sendKey] ?: ComposerSendState.Idle
  // A message the list shows already (#2530) doesn't make the composer wait.
  val isSending = (sendState as? ComposerSendState.Sending)?.isShown == false
  // The draft's upload state of each picked file: a picture shows it's going up, or that it didn't.
  val draftStates = draftRead.maybeValue.orEmpty().associate { it.id to it.state }
  var priority by rememberSaveable(conversationId) { mutableStateOf("normal") }
  var wantsAcknowledgement by rememberSaveable(conversationId) { mutableStateOf(false) }
  var isSilent by rememberSaveable(conversationId) { mutableStateOf(false) }
  var alsoToChannel by rememberSaveable(conversationId) { mutableStateOf(false) }
  var isAttachOpen by remember { mutableStateOf(false) }
  var isPollOpen by remember { mutableStateOf(false) }
  var isStickerOpen by remember { mutableStateOf(false) }
  // The button shows only while the workspace has stickers to offer (#2132).
  val stickerPacks by rememberStickerPacks()
  // The picked picture being edited before it is sent.
  var maybeEditing by remember { mutableStateOf<PickedFile?>(null) }
  var isSendOptionsOpen by remember { mutableStateOf(false) }
  val replyTarget by ReplyTarget.current.collectAsState()
  val maybeReply = replyTarget?.takeIf { it.conversation == conversationId && maybeThread == null }
  // The camera, gallery and review flow (#1358); saved so it comes back after the app was killed.
  var maybeMediaFlow by rememberSaveable(conversationId, maybeThread, stateSaver = MediaFlowLaunch.saver) { mutableStateOf<MediaFlowLaunch?>(null) }
  val pickers = rememberAttachmentPickers(viewModel, onMediaFlow = { maybeMediaFlow = it }) { picked -> files = files + picked }
  val focus = remember { FocusRequester() }
  val chatDrop = LocalChatDrop.current
  val dropScope = rememberCoroutineScope()
  // Pasted files being copied; sending waits so the message doesn't leave without them.
  var pastingCount by remember { mutableIntStateOf(0) }
  DisposableEffect(chatDrop, viewModel) {
    chatDrop?.maybeHandler = { event -> acceptDroppedFiles(context, event, dropScope) { uri -> viewModel.importFile(uri)?.let { files = files + it } } }
    onDispose { chatDrop?.maybeHandler = null }
  }
  val composerPrefs = remember { ComposerPrefs.prefs(context) }
  var isFormatBarOpen by remember { mutableStateOf(composerPrefs.isFormatBarOpen) }
  val isSendWithEnter = remember { ComposerPrefs.prefs(context).isSendWithEnter }
  val isSharingTyping = remember { ComposerPrefs.prefs(context).isSharingTyping }
  var maybeLastTypingAt by remember { mutableStateOf<Long?>(null) }
  LaunchedEffect(maybeReply) {
    // Replying starts typing right away.
    if (maybeReply != null) focus.requestFocus()
  }
  LaunchedEffect(conversationId, maybeThread) {
    // A draft from this or another device of the user.
    val stored = viewModel.readChat { query(ChatQueries.draft(conversationId, maybeThread)).maybeBody }.orEmpty()
    if (text.isEmpty()) text = stored
    draftSave.stored(stored)
    // What the user was answering when the app was killed comes back with the text (#1115); a target
    // chosen here since then stays.
    if (maybeThread == null && ReplyTarget.current.value?.conversation != conversationId) {
      val maybeKept = viewModel.readChat { query(ChatQueries.draftReply(conversationId)).maybeReply }
      if (maybeKept != null && ReplyTarget.current.value?.conversation != conversationId) {
        ReplyTarget.current.value = ReplyTarget.restored(conversationId, maybeKept)
      }
    }
    isDraftLoaded = true
    // A preview lost to a restart, or of a draft from another device, is made now.
    if (text.isNotBlank()) viewModel.act(ChatActions.updateComposerLink(conversationId, maybeThread, text))
    // Opened from "Drafts & sent" to go on writing (#1220).
    if (OpenedDraft.current.value == OpenedDraft.Target(conversationId, maybeThread)) {
      OpenedDraft.current.value = null
      focus.requestFocus()
    }
  }
  // The reply target is kept at once: nothing is typed for it, and the app may be killed any time
  // (#1115). Only a conversation's own composer replies, after the stored target was read.
  LaunchedEffect(isDraftLoaded, maybeReply?.messageId, maybeReply?.attachmentId) {
    if (isDraftLoaded && maybeThread == null) {
      viewModel.act(ChatActions.setDraftReply(conversationId, maybeReply?.messageId, maybeReply?.attachmentId))
    }
  }
  val maybePendingShare by PendingShare.current.collectAsState()
  LaunchedEffect(maybePendingShare, isDraftLoaded) {
    // Text and files shared from another app land in the composer; the user sends them.
    if (!isDraftLoaded || maybeThread != null) return@LaunchedEffect
    if (maybePendingShare?.conversation != conversationId) return@LaunchedEffect
    // Taken before the draft changes: a second copy of this screen (recreated during a transition)
    // finds nothing and can't append the share to the draft this one saves.
    val share = PendingShare.claim(conversationId) ?: return@LaunchedEffect
    // The claim restarts this effect; what was taken is put into the draft all the same.
    withContext(NonCancellable) {
      val (taken, failed) = share.files
        .map { it to viewModel.importSharedFile(share, it) }
        .partition { (_, maybePicked) -> maybePicked != null }
      val imported = taken.mapNotNull { (_, maybePicked) -> maybePicked }
      text = listOf(text, share.text).filter { it.isNotBlank() }.joinToString("\n")
      files = files + imported
      // At once: when files failed the picker comes back right now, and the draft's pause never ends.
      viewModel.act(ChatActions.setDraft(conversationId, maybeThread, text))
      viewModel.act(ChatActions.updateComposerLink(conversationId, maybeThread, text))
      draftSave.stored(text)
      val failedCount = failed.size
      if (failedCount > 0) {
        val failed = context.resources.getQuantityString(R.plurals.share_import_failed, failedCount, failedCount)
        Toast.makeText(context, failed, Toast.LENGTH_LONG).show()
      }
      // What failed stays in the inbox, and the picker comes back with it.
      viewModel.finishShare(share, failed.map { (file, _) -> file })
      // The screen may be gone by now.
      runCatching { focus.requestFocus() }
    }
  }
  LaunchedEffect(text) {
    if (!isDraftLoaded) return@LaunchedEffect
    val edit = draftSave.edit(text)
    delay(DRAFT_SAVE_DELAY_MS)
    draftSave.takeDue(edit)?.let {
      viewModel.act(ChatActions.setDraft(conversationId, maybeThread, it))
      // The pause in typing is the link preview's debounce too (#2073).
      viewModel.act(ChatActions.updateComposerLink(conversationId, maybeThread, it))
    }
  }
  // Leaving the app saves at once: the process may be killed before the pause is over (#158).
  LifecycleEventEffect(Lifecycle.Event.ON_STOP) {
    draftSave.takePending()?.let { viewModel.act(ChatActions.setDraft(conversationId, maybeThread, it)) }
  }
  // So does leaving the conversation or closing the thread: the pause's wait goes with it (#1220).
  DisposableEffect(draftSave) {
    val conversation = conversationId
    val thread = maybeThread
    onDispose { draftSave.takePending()?.let { viewModel.act(ChatActions.setDraft(conversation, thread, it)) } }
  }
  // Where the caret is in this text, reported by the field; a text set from outside has it at the end.
  var maybeCaretAt by remember { mutableStateOf<Pair<String, Int>?>(null) }
  val caret = maybeCaretAt?.takeIf { it.first == text }?.second ?: text.length
  val maybeQuery = Mentions.activeQuery(text, caret)
  val members = snapshot?.conversation(conversationId)?.memberIds?.mapNotNull { snapshot.user(it) } ?: emptyList()
  // The groups the user may mention here (#206), read again whenever an `@` starts.
  val groups by produceState(emptyList<MentionableGroupItem>(), conversationId, maybeQuery != null) {
    value = viewModel.mentionableGroups(conversationId)
  }
  // Who the text's group mentions reach: the hint about members outside the conversation.
  val reach by produceState(NO_REACH, conversationId, text) {
    value = if ('@' in text) viewModel.groupMentionReach(conversationId, text) else NO_REACH
  }
  val mentionScope = rememberCoroutineScope()
  fun sendOptions(sending: List<PickedFile>, fromDraft: List<DraftFileItem> = emptyList()) = SendOptions(
    maybeThread = maybeThread,
    maybeReplyTo = maybeReply?.messageId,
    maybeReplyAttachment = maybeReply?.attachmentId,
    priority = priority,
    wantsAcknowledgement = wantsAcknowledgement,
    isSilent = isSilent,
    alsoSendToChannel = alsoToChannel,
    files = sending,
    draftFiles = fromDraft,
  )

  fun resetOptions() {
    priority = "normal"
    wantsAcknowledgement = false
    isSilent = false
    ReplyTarget.current.value = null
    onSent()
  }

  /** A voice message goes alone, with the send options and the reply chosen (#204); the draft stays. */
  fun sendVoice(voice: PickedFile) {
    viewModel.act(ChatActions.send(conversationId, "", sendOptions(listOf(voice))))
    resetOptions()
  }

  fun send() {
    // A file the server held too long is gone: the user decides, nothing goes out without it unsaid.
    if (otherFiles.any { it.state == DraftFileState.EXPIRED }) {
      viewModel.showFailure(R.string.composer_draft_files_expired)
      return
    }
    // `:)` and `:tada:` become emoji, as on desktop.
    val body = emojiConvert(text.trim())
    val sentText = text
    val sending = files
    val fromDraft = sendableDraftFiles
    val isPlain = maybeThread == null && sending.isEmpty() && fromDraft.isEmpty()
    val sentReply = maybeReply
    val sentPriority = priority
    val sentAcknowledgement = wantsAcknowledgement
    val sentSilent = isSilent
    val place = ShownSends.Place(conversationId, maybeThread)
    // The message shows in the list in this frame, as on desktop (#2530), with what the core's row
    // will show besides the text (#2729): the quote, the markers, the files with the draft's
    // thumbnails. A send whose quote or files the composer can't draw yet waits for the core.
    val maybeQuote = sentReply?.maybeShownQuote
    val maybeShownItems = ShownSends.draftItemsOf(sending, fromDraft, draftRead.maybeValue.orEmpty())
    val maybeMe = snapshot?.me?.id?.takeIf { (sentReply == null || maybeQuote != null) && maybeShownItems != null }
    // Null while this composer's send runs: a second tap doesn't send twice.
    val attempt = viewModel.composerSend.start(
      sendKey,
      SendContent(body, sending.map { it.path }, fromDraft.map { it.id }),
      isShown = maybeMe != null,
    ) ?: return
    val maybeShown = maybeMe?.let { me ->
      val id = ShownSends.pendingId(attempt.clientMessageId)
      ShownSends.Row(
        Message(id = id, conversation = conversationId, author = me, sentAt = System.currentTimeMillis(), body = body, maybeThread = maybeThread),
        MessageExtras(
          message = id,
          maybeReply = maybeQuote,
          priority = sentPriority,
          wantsAcknowledgement = sentAcknowledgement,
          isSilent = sentSilent,
          files = maybeShownItems.orEmpty().map { ShownSends.fileOf(conversationId, id, it) },
          maybeLinkPreview = linkPreviewRead.maybeValue?.maybeReady,
          sendState = "queued",
        ),
      )
    }
    val sentPaths = sending.map { it.path }.toSet()
    val sentDraftIds = maybeShownItems.orEmpty().map { it.id }.toSet()
    val options = sendOptions(sending, fromDraft).copy(
      maybeClientMessageId = attempt.clientMessageId,
      linkPreview = LINK_PREVIEW_AS_SHOWN,
    )
    // The core compares the text sent with the one its preview is for: a link changed in the last
    // pause goes out without a preview, never with one nobody saw (#2073).
    viewModel.act(ChatActions.updateComposerLink(conversationId, maybeThread, body))
    maybeShown?.let {
      viewModel.shownSends.show(it)
      text = ""
      // The files go with the row; the draft keeps them until the core has the message.
      files = files.filterNot { file -> file.path in sentPaths }
      shownDraftIds = shownDraftIds + sentDraftIds
      resetOptions()
    }
    // Otherwise the composer clears once the core has the message; until then it shows it's
    // sending. A failure comes back here with "Try again" (#1579), with what a shown row took.
    viewModel.sendFromComposer(
      sendKey,
      attempt,
      ChatActions.send(conversationId, body, options),
      onFailed = {
        maybeShown?.let { shown ->
          viewModel.shownSends.withdraw(place, shown.message.id)
          if (text.isEmpty()) {
            text = sentText
            viewModel.act(ChatActions.setDraft(conversationId, maybeThread, sentText))
          }
          // The quote, the markers and the files come back with the text (#2729); what was chosen
          // here since then stays.
          if (sentReply != null && ReplyTarget.current.value == null) ReplyTarget.current.value = sentReply
          if (priority == "normal") priority = sentPriority
          if (!wantsAcknowledgement) wantsAcknowledgement = sentAcknowledgement
          if (!isSilent) isSilent = sentSilent
          files = sending + files.filterNot { file -> file.path in sentPaths }
          shownDraftIds = shownDraftIds - sentDraftIds
        }
      },
    ) {
      // Performance data: from the queued message until the server took it (the feed has no
      // pending message left, read below). Plain messages in the conversation only.
      if (isPlain) Perf.begin(PerfMeasure.MESSAGE_SEND, conversationId)
      // The core has it: the next read of the list has its row, under either ID.
      maybeShown?.let { viewModel.shownSends.confirm(place, it.message.id) }
      viewModel.pickedSent(sending, fromDraft.map { it.id })
      shownDraftIds = shownDraftIds - sentDraftIds
      files = files.filterNot { it.path in sentPaths }
      // Typed on while it was sent: that is the next message, it stays.
      if (maybeShown == null && text == sentText) {
        viewModel.act(ChatActions.setDraft(conversationId, maybeThread, ""))
        draftSave.stored("")
        text = ""
        resetOptions()
      } else if (maybeShown != null && text.isEmpty()) {
        viewModel.act(ChatActions.setDraft(conversationId, maybeThread, ""))
        draftSave.stored("")
      } else if (maybeShown == null) {
        resetOptions()
      }
    }
  }
  var isSendLaterOpen by remember { mutableStateOf(false) }
  // The time while @channel waits for its confirmation; none for a plain send.
  var maybeSendLaterAt by remember { mutableStateOf<Long?>(null) }
  // This text's message ID after a failed try, so a retry after a lost answer holds one message. Gone
  // once the server took it or the text changes: a later message with the same words is another one.
  var maybeScheduleAttempt by remember { mutableStateOf<Pair<String, String>?>(null) }
  fun schedule(dueAtMs: Long) {
    val id = maybeScheduleAttempt?.takeIf { it.first == text }?.second
      ?: java.util.UUID.randomUUID().toString().replace("-", "")
    maybeScheduleAttempt = null
    val options = SendOptions(
      maybeThread = maybeThread,
      maybeReplyTo = maybeReply?.messageId,
      maybeReplyAttachment = maybeReply?.attachmentId,
      priority = priority,
      wantsAcknowledgement = wantsAcknowledgement,
      isSilent = isSilent,
      alsoSendToChannel = alsoToChannel,
      maybeClientMessageId = id,
      linkPreview = LINK_PREVIEW_AS_SHOWN,
    )
    val body = text
    viewModel.act(ChatActions.updateComposerLink(conversationId, maybeThread, emojiConvert(body.trim())))
    // The server may refuse it: the text comes back, and the failure shows like any other.
    viewModel.act(ChatActions.schedule(conversationId, emojiConvert(body.trim()), options, dueAtMs)) {
      text = body
      maybeScheduleAttempt = body to id
    }
    viewModel.act(ChatActions.setDraft(conversationId, maybeThread, ""))
    draftSave.stored("")
    text = ""
    priority = "normal"
    wantsAcknowledgement = false
    isSilent = false
    ReplyTarget.current.value = null
    maybeSendLaterAt = null
    onSent()
  }
  var isConfirmingChannel by remember { mutableStateOf(false) }
  // Group mentions that notify more people than the @channel setting allows unasked: how many.
  var maybeConfirmingGroups by remember { mutableStateOf<UInt?>(null) }
  maybeConfirmingGroups?.let { notified ->
    val count = notified.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
    val cap = maxMentionsPerMessage().toInt()
    AlertDialog(
      onDismissRequest = {
        maybeConfirmingGroups = null
        maybeSendLaterAt = null
      },
      title = { Text(stringResource(R.string.group_mention_confirm_title)) },
      text = {
        Text(
          if (count > cap) {
            stringResource(R.string.group_mention_confirm_capped, cap, count)
          } else {
            pluralStringResource(R.plurals.group_mention_confirm, count, count)
          },
        )
      },
      confirmButton = {
        TextButton(onClick = {
          maybeConfirmingGroups = null
          val maybeAt = maybeSendLaterAt
          if (maybeAt != null) schedule(maybeAt) else send()
        }) { Text(stringResource(R.string.send)) }
      },
      dismissButton = {
        TextButton(onClick = {
          maybeConfirmingGroups = null
          maybeSendLaterAt = null
        }) { Text(stringResource(R.string.cancel)) }
      },
    )
  }

  /**
   * Sends (or schedules for [maybeAt]) after the confirmations the text needs: @channel, or group
   * mentions notifying more people than the same setting (#206). The reach is read for this text.
   */
  fun confirmThenSend(maybeAt: Long?) {
    val confirmOver = viewModel.confirmChannelOver().toUInt()
    val go = { if (maybeAt != null) schedule(maybeAt) else send() }
    if (needsChannelConfirmation(text, members.size.toUInt(), confirmOver)) {
      maybeSendLaterAt = maybeAt
      isConfirmingChannel = true
      return
    }
    if ('@' !in text) return go()
    val checked = text
    mentionScope.launch {
      val notified = viewModel.groupMentionReach(conversationId, checked).notifiedCount
      // Typed on while it was read: the next tap asks again for the new text.
      if (text != checked) return@launch
      if (needsGroupConfirmation(notified, confirmOver)) {
        maybeSendLaterAt = maybeAt
        maybeConfirmingGroups = notified
      } else {
        go()
      }
    }
  }
  if (isConfirmingChannel) {
    AlertDialog(
      onDismissRequest = { isConfirmingChannel = false },
      title = { Text(stringResource(R.string.channel_mention_confirm_title)) },
      text = { Text(pluralStringResource(R.plurals.channel_mention_confirm, members.size, members.size)) },
      confirmButton = {
        TextButton(onClick = {
          isConfirmingChannel = false
          val maybeAt = maybeSendLaterAt
          if (maybeAt != null) schedule(maybeAt) else send()
        }) { Text(stringResource(R.string.send)) }
      },
      dismissButton = {
        TextButton(onClick = {
          isConfirmingChannel = false
          maybeSendLaterAt = null
        }) { Text(stringResource(R.string.cancel)) }
      },
    )
  }
  val canSend = (text.isNotBlank() || files.isNotEmpty() || sendableDraftFiles.isNotEmpty()) && pastingCount == 0
  val voice = rememberVoiceControls(viewModel, VoiceOwner(conversationId, maybeThread))
  val voicePolicy = snapshot?.security?.voiceMessagePolicy ?: VoiceMessagePolicy()
  // The record button stands in for the send button while there is nothing to send; a recording
  // or take of this composer keeps it whatever the policy says now.
  val showsVoice = voice.isActive || (voicePolicy.enabled && !canSend && !isSending)
  fun trySend() = confirmThenSend(null)
  fun pick(done: Completion) {
    text = done.text
    maybeCaretAt = done.text to done.caret
  }
  Column(Modifier.fillMaxWidth()) {
    EmojiSuggestions(text, caret) { emoji -> pick(EmojiInput.complete(text, emoji, caret)) }
    if (maybeQuery != null) {
      val priority = Mentions.priority(
        viewModel.feedSeed(conversationId)?.messages.orEmpty(),
        snapshot?.me?.id.orEmpty(),
        members,
        composerPrefs.recentMentions,
      )
      val users = Mentions.suggestions(maybeQuery, members, priority = priority)
      val adminsName = stringResource(R.string.group_mention_admins)
      val shownGroups = Mentions.groupSuggestions(maybeQuery, groups, adminsName)
      SuggestionCount(users.size + shownGroups.size)
      if (users.isNotEmpty() || shownGroups.isNotEmpty()) {
        ComposerPanel {
          Column {
            users.forEach { user ->
              SuggestionRow("@${user.username} · ${user.displayName}") {
                composerPrefs.noteMention(user.username)
                pick(Mentions.complete(text, user, caret))
              }
            }
            shownGroups.forEach { group ->
              val notified = group.notifiedCount.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
              SuggestionRow(
                "@${group.handle} · ${Mentions.shownName(group, adminsName)} · " +
                  pluralStringResource(R.plurals.group_mention_people, notified, notified),
              ) { pick(Mentions.complete(text, group.handle, caret)) }
            }
          }
        }
      }
    }
    if (reach.outsideCount > 0u) {
      val outside = reach.outsideCount.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
      ComposerPanel {
        Text(
          pluralStringResource(R.plurals.group_mention_outside, outside, outside),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
          modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        )
      }
    }
    ComposerLinkPreviewCard(linkPreviewRead.maybeValue ?: ComposerLinkPreview()) {
      viewModel.act(ChatActions.removeComposerLinkPreview(conversationId, maybeThread))
    }
    maybeReply?.let { reply ->
      ComposerPanel {
        // Marked like a quote in a bubble: the accent bar says what the message will answer.
        Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min), verticalAlignment = Alignment.CenterVertically) {
          Box(
            Modifier
              .padding(start = 12.dp, top = 10.dp, bottom = 10.dp)
              .width(3.dp)
              .fillMaxHeight()
              .background(MaterialTheme.colorScheme.primary),
          )
          reply.maybeImage?.let { image ->
            Box(Modifier.padding(start = 8.dp).size(28.dp).clip(RoundedCornerShape(4.dp))) {
              Thumbnail(image, ContentScale.Crop)
            }
          }
          Text(
            stringResource(R.string.replying_to, reply.authorName.ifEmpty { reply.maybeAuthorId?.let { snapshot?.name(it) }.orEmpty() }) + ": " + reply.excerpt,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.weight(1f).padding(start = 8.dp),
          )
          IconButton(onClick = { ReplyTarget.current.value = null }) {
            Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.cancel))
          }
        }
      }
    }
    if (files.isNotEmpty() || otherFiles.isNotEmpty()) {
      FlowRow(
        Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
      ) {
        for (file in files) {
          if (PictureEdits.isEditable(file.mediaType)) {
            // Pictures show as themselves: a tap opens the editor, the corner removes them.
            PictureAttachment(
              file = file,
              maybeUpload = file.maybeDraft?.id?.let(draftStates::get),
              onEdit = { maybeEditing = file },
              onRemove = {
                files = files - file
                viewModel.removePicked(conversationId, maybeThread, file)
              },
            )
            continue
          }
          val removeLabel = stringResource(R.string.composer_remove_file, file.fileName)
          InputChip(
            selected = false,
            onClick = {
              files = files - file
              viewModel.removePicked(conversationId, maybeThread, file)
            },
            label = { Text(file.fileName, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            leadingIcon = { Icon(painterResource(R.drawable.ic_attach_file), contentDescription = null, modifier = Modifier.size(18.dp)) },
            trailingIcon = { Icon(Icons.Filled.Close, contentDescription = removeLabel, modifier = Modifier.size(18.dp)) },
            modifier = Modifier.widthIn(max = 240.dp),
          )
        }
        for (item in otherFiles) {
          DraftFileAttachment(item, onRemove = { viewModel.removeDraftFile(conversationId, maybeThread, item.id) })
        }
      }
    }
    val flags = listOfNotNull(
      stringResource(R.string.priority_urgent).takeIf { priority == "urgent" },
      stringResource(R.string.priority_important).takeIf { priority == "important" },
      stringResource(R.string.option_acknowledge).takeIf { wantsAcknowledgement },
      stringResource(R.string.option_silent).takeIf { isSilent },
      stringResource(R.string.option_also_to_channel).takeIf { alsoToChannel },
    )
    if (flags.isNotEmpty()) {
      // What the next send carries, as a chip that opens the options again.
      AssistChip(
        onClick = { isSendOptionsOpen = true },
        label = { Text(flags.joinToString(" · "), maxLines = 1, overflow = TextOverflow.Ellipsis) },
        leadingIcon = { Icon(painterResource(R.drawable.ic_notification), contentDescription = null, modifier = Modifier.size(16.dp)) },
        modifier = Modifier.padding(horizontal = 12.dp),
      )
    }
    (sendState as? ComposerSendState.Failed)?.let { failed ->
      SendFailure(
        reason = failed.reason,
        onRetry = ::trySend,
        onDismiss = { viewModel.composerSend.dismiss(sendKey) },
      )
    }
    ComposerField(
      text = text,
      caret = caret,
      onCaretChange = { maybeCaretAt = text to it },
      onTextChange = {
        text = it
        if (maybeScheduleAttempt?.first != it) maybeScheduleAttempt = null
        val now = System.currentTimeMillis()
        if (isSharingTyping && shouldNotifyTyping(it, now, maybeLastTypingAt)) {
          maybeLastTypingAt = now
          viewModel.act(ChatActions.typing(conversationId, maybeThread))
        }
      },
      onPasteFiles = { uris ->
        // The keyboard's permission to read these ends when the receiver returns: open them now
        // (cheap), copy in the background. Leaving the conversation cancels the copy.
        val sources = uris.mapNotNull { viewModel.openPasted(it) }
        if (sources.size < uris.size) viewModel.showFailure(R.string.composer_paste_failed)
        if (sources.isNotEmpty()) {
          pastingCount += sources.size
          dropScope.launch {
            try {
              sources.forEach { source ->
                try {
                  val maybePicked = viewModel.importPasted(source)
                  if (maybePicked != null) files = files + maybePicked else viewModel.showFailure(R.string.composer_paste_failed)
                } finally {
                  source.close()
                  pastingCount -= 1
                }
              }
            } finally {
              sources.forEach { it.close() }
            }
          }
        }
      },
      isPasting = pastingCount > 0,
      canSend = canSend,
      isSending = isSending,
      isSendWithEnter = isSendWithEnter,
      focus = focus,
      onAttach = { isAttachOpen = true },
      maybeOnStickers = { isStickerOpen = true }.takeIf { stickerPacks.isNotEmpty() },
      onCamera = pickers.openCamera,
      onSend = ::trySend,
      onSendOptions = { isSendOptionsOpen = true },
      isFormatBarOpen = isFormatBarOpen,
      onFormatBarToggle = {
        isFormatBarOpen = !isFormatBarOpen
        composerPrefs.setFormatBarOpen(isFormatBarOpen)
      },
      maybeVoiceBar = if (voice.isActive) {
        { VoiceBar(viewModel, voice) }
      } else {
        null
      },
      maybeTrailing = if (showsVoice) {
        { modifier -> VoiceButton(viewModel, voice, voicePolicy, SEND_BUTTON_SIZE, ::sendVoice, modifier) }
      } else {
        null
      },
    )
  }
  if (isAttachOpen) {
    // A poll goes to the conversation, not into a thread (#205).
    AttachSheet(pickers, onDismiss = { isAttachOpen = false }, maybeOnPoll = { isPollOpen = true }.takeIf { maybeThread == null && canCreatePoll })
  }
  if (isPollOpen) PollSheet(viewModel, conversationId, onDismiss = { isPollOpen = false })
  if (isStickerOpen) StickerSheet(viewModel, conversationId, maybeThread, stickerPacks, onDismiss = { isStickerOpen = false })
  maybeMediaFlow?.let { launch ->
    MediaFlow(
      viewModel = viewModel,
      key = MediaDraftKey(conversationId, maybeThread),
      launch = launch,
      conversationName = snapshot?.conversation(conversationId)?.name.orEmpty(),
      initialCaption = text,
      onClose = { maybeMediaFlow = null },
      onSend = { picked, caption ->
        maybeMediaFlow = null
        // The caption is the message's text: it goes with the pictures as one message.
        files = files + picked
        text = caption
        trySend()
      },
    )
  }
  maybeEditing?.let { editing ->
    PictureEditor(
      viewModel = viewModel,
      file = editing,
      onCancel = { maybeEditing = null },
      onDone = { edited ->
        // The edited picture replaces the one in the draft, which may have joined it meanwhile.
        val replaced = files.firstOrNull { it.path == editing.path } ?: editing
        files = files.map { if (it.path == editing.path) edited else it }
        viewModel.removePicked(conversationId, maybeThread, replaced)
        maybeEditing = null
      },
    )
  }
  if (isSendOptionsOpen) {
    SendOptionsSheet(onDismiss = { isSendOptionsOpen = false }) {
      SendOptionsSection(
        priority = priority,
        onPriority = { priority = it },
        wantsAcknowledgement = wantsAcknowledgement,
        onAcknowledgement = { wantsAcknowledgement = it },
        isSilent = isSilent,
        onSilent = { isSilent = it },
        maybeAlsoToChannel = alsoToChannel.takeIf { maybeThread != null },
        onAlsoToChannel = { alsoToChannel = it },
      )
      SendLaterRow(
        viewModel = viewModel,
        canSchedule = text.isNotBlank() && files.isEmpty() && sendableDraftFiles.isEmpty(),
        hasFiles = files.isNotEmpty() || sendableDraftFiles.isNotEmpty(),
        onOpen = {
          isSendOptionsOpen = false
          isSendLaterOpen = true
        },
      )
    }
  }
  if (isSendLaterOpen) {
    SendLaterSheet(
      viewModel = viewModel,
      onPick = { dueAtMs ->
        isSendLaterOpen = false
        confirmThenSend(dueAtMs)
      },
      onDismiss = { isSendLaterOpen = false },
    )
  }
}

/**
 * The message field as in the common messengers (#315, #704): a rounded pill with attach on the
 * left and the camera on the right inside it, and a round accent send button beside it. While there
 * is nothing to send, the button records a voice message (#204, [maybeTrailing]); a recording or
 * take shows in the pill instead of the field ([maybeVoiceBar]). A long-press on send opens how the
 * message is sent (priority, receipts, silent), as Telegram's and Signal's send buttons do.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ComposerField(
  text: String,
  onTextChange: (String) -> Unit,
  caret: Int,
  onCaretChange: (Int) -> Unit,
  onPasteFiles: (List<Uri>) -> Unit,
  isPasting: Boolean,
  canSend: Boolean,
  isSending: Boolean,
  isSendWithEnter: Boolean,
  focus: FocusRequester,
  onAttach: () -> Unit,
  /** Opens the sticker sheet (#2132); null while the workspace has no stickers. */
  maybeOnStickers: (() -> Unit)?,
  onCamera: () -> Unit,
  onSend: () -> Unit,
  onSendOptions: () -> Unit,
  isFormatBarOpen: Boolean,
  onFormatBarToggle: () -> Unit,
  maybeVoiceBar: (@Composable () -> Unit)? = null,
  maybeTrailing: (@Composable (Modifier) -> Unit)? = null,
) {
  // The field's own text and selection: formatting acts on the selection. A text set from outside
  // (a mention picked, a draft restored, the field cleared) puts the caret at its end.
  var field by remember { mutableStateOf(TextFieldValue(text, TextRange(text.length))) }
  val value = if (field.text == text) field else TextFieldValue(text, TextRange(caret.coerceIn(0, text.length)))
  val scheme = MaterialTheme.colorScheme
  val styleColors = ComposerStyleColors(
    marker = scheme.onSurfaceVariant,
    quote = scheme.onSurfaceVariant,
    link = scheme.primary,
    mention = scheme.primary,
    codeBackground = scheme.onSurface.copy(alpha = 0.08f),
  )
  // Presentation only: the text, the caret and the input method's composition stay as they are.
  val styleTransformation = remember(text, styleColors) {
    ComposerStyleTransformation(styledComposerText(text, composerStyleSpans(text), styleColors))
  }
  fun update(next: TextFieldValue) {
    field = next
    if (next.text != text) onTextChange(next.text)
    if (next.selection.collapsed) onCaretChange(next.selection.end)
  }
  val active = if (isFormatBarOpen) remember(value.text, value.selection) { value.activeFormats() } else emptySet()
  Column {
  if (isPasting) {
    LinearProgressIndicator(Modifier.fillMaxWidth().padding(horizontal = 12.dp))
  }
  if (isFormatBarOpen && maybeVoiceBar == null) {
    ComposerFormatBar(active = active, onFormat = { format -> update(value.formatted(format)) })
  }
  Row(
    Modifier.fillMaxWidth().padding(start = 8.dp, end = 8.dp, top = 4.dp, bottom = 6.dp),
    verticalAlignment = Alignment.Bottom,
  ) {
    Surface(
      shape = RoundedCornerShape(COMPOSER_CORNER),
      color = MaterialTheme.colorScheme.surfaceContainerHigh,
      modifier = Modifier.weight(1f),
    ) {
      if (maybeVoiceBar != null) {
        maybeVoiceBar()
        return@Surface
      }
      Row(Modifier.padding(horizontal = 4.dp), verticalAlignment = Alignment.Bottom) {
        IconButton(onClick = onAttach, modifier = Modifier.padding(vertical = 4.dp)) {
          Icon(painterResource(R.drawable.ic_attach_file), contentDescription = stringResource(R.string.attach))
        }
        val composerHint = stringResource(R.string.composer_hint)
        TextField(
          value = value,
          // Enter and Backspace at a block carry on or leave it, unless the keyboard is composing.
          onValueChange = { next -> update(interceptKey(value, next) ?: next) },
          visualTransformation = styleTransformation,
          placeholder = { Text(composerHint, style = MaterialTheme.typography.bodyLarge) },
          textStyle = MaterialTheme.typography.bodyLarge,
          modifier = Modifier
            .weight(1f)
            // The placeholder is not a name: TalkBack would read "edit box" only (A11y #2285).
            .semantics { contentDescription = composerHint }
            .focusRequester(focus)
            // Pasted pictures and what the keyboard inserts (GIFs, stickers) become attachments (#2053).
            .contentReceiver { content ->
              val uris = mutableListOf<Uri>()
              val rest = content.consume { item -> item.uri?.also { uris += it } != null }
              if (uris.isNotEmpty()) onPasteFiles(uris)
              rest
            }
            .onPreviewKeyEvent { event ->
              // Hardware keyboards: Enter sends when the user chose so, Ctrl+Enter always; Shift+Enter
              // is a new line; Up in an empty field edits the last message (#2075).
              val isSendKey = isSendShortcut(event, isSendWithEnter)
              if (isSendKey && canSend) onSend()
              val isEditLast = isEditLastShortcut(event, text.isEmpty())
              if (isEditLast) ChatShortcuts.editLast.tryEmit(Unit)
              isSendKey || isEditLast
            },
          maxLines = 6,
          colors = TextFieldDefaults.colors(
            focusedContainerColor = Color.Transparent,
            unfocusedContainerColor = Color.Transparent,
            disabledContainerColor = Color.Transparent,
            focusedIndicatorColor = Color.Transparent,
            unfocusedIndicatorColor = Color.Transparent,
            disabledIndicatorColor = Color.Transparent,
          ),
          keyboardOptions = textKeyboard(imeAction = if (isSendWithEnter) ImeAction.Send else ImeAction.Default),
          keyboardActions = KeyboardActions(onSend = { if (canSend) onSend() }),
        )
        val formatLabel = stringResource(if (isFormatBarOpen) R.string.composer_format_hide else R.string.composer_format_show)
        IconToggleButton(
          checked = isFormatBarOpen,
          onCheckedChange = { onFormatBarToggle() },
          modifier = Modifier.padding(vertical = 4.dp).semantics { contentDescription = formatLabel },
        ) {
          Text("Aa", style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
        }
        // While typing the field needs the room; stickers and the camera come back when it is empty.
        if (text.isEmpty() && maybeOnStickers != null) {
          IconButton(onClick = maybeOnStickers, modifier = Modifier.padding(vertical = 4.dp)) {
            Icon(painterResource(R.drawable.ic_sticky_note), contentDescription = stringResource(R.string.stickers))
          }
        }
        if (text.isEmpty()) {
          IconButton(onClick = onCamera, modifier = Modifier.padding(vertical = 4.dp)) {
            Icon(painterResource(R.drawable.ic_photo_camera), contentDescription = stringResource(R.string.attach_camera))
          }
        }
      }
    }
    if (maybeTrailing != null) {
      maybeTrailing(Modifier.padding(start = 6.dp, bottom = 4.dp))
      return@Row
    }
    SendButton(canSend, isSending, onSend, onSendOptions)
  }
  }
}

/** The formats of the toolbar, with the glyph each button shows and its name. */
private val FORMAT_BUTTONS = listOf(
  Triple(ComposerFormat.BOLD, "B", R.string.composer_format_bold),
  Triple(ComposerFormat.ITALIC, "I", R.string.composer_format_italic),
  Triple(ComposerFormat.STRIKE, "S", R.string.composer_format_strike),
  Triple(ComposerFormat.CODE, "<>", R.string.composer_format_code),
  Triple(ComposerFormat.CODE_BLOCK, "{ }", R.string.composer_format_code_block),
  Triple(ComposerFormat.QUOTE, ">", R.string.composer_format_quote),
  Triple(ComposerFormat.BULLETED, "\u2022", R.string.composer_format_bulleted),
  Triple(ComposerFormat.NUMBERED, "1.", R.string.composer_format_numbered),
  Triple(ComposerFormat.LINK, "[ ]", R.string.composer_format_link),
)

/**
 * The formatting toolbar above the field (#1051): bold, italic, strikethrough, code, code block,
 * quote, lists and link, as on desktop and web. A pressed button is on at the selection; pressing it
 * again takes the format off. The buttons announce their state to screen readers.
 */
@Composable
private fun ComposerFormatBar(active: Set<ComposerFormat>, onFormat: (ComposerFormat) -> Unit) {
  val on = stringResource(R.string.composer_format_state_on)
  val off = stringResource(R.string.composer_format_state_off)
  Row(
    Modifier
      .fillMaxWidth()
      .horizontalScroll(rememberScrollState())
      .padding(horizontal = 8.dp)
      .semantics { isTraversalGroup = true },
    horizontalArrangement = Arrangement.spacedBy(2.dp),
  ) {
    for ((format, glyph, label) in FORMAT_BUTTONS) {
      val name = stringResource(label)
      val isOn = format in active
      IconToggleButton(
        checked = isOn,
        onCheckedChange = { onFormat(format) },
        modifier = Modifier.semantics {
          contentDescription = name
          stateDescription = if (isOn) on else off
        },
        colors = IconButtonDefaults.iconToggleButtonColors(
          checkedContainerColor = MaterialTheme.colorScheme.secondaryContainer,
          checkedContentColor = MaterialTheme.colorScheme.onSecondaryContainer,
        ),
      ) {
        Text(
          glyph,
          style = MaterialTheme.typography.titleMedium,
          fontFamily = if (format == ComposerFormat.CODE || format == ComposerFormat.CODE_BLOCK) FontFamily.Monospace else null,
          fontWeight = if (format == ComposerFormat.BOLD) FontWeight.Bold else null,
          fontStyle = if (format == ComposerFormat.ITALIC) FontStyle.Italic else null,
          textDecoration = if (format == ComposerFormat.STRIKE) TextDecoration.LineThrough else null,
        )
      }
    }
  }
}

/**
 * A send the core didn't take (#1579): why, at the composer, with "Try again". The text and files
 * are still in the composer; the retry sends them as the same message.
 */
@Composable
private fun SendFailure(@StringRes reason: Int, onRetry: () -> Unit, onDismiss: () -> Unit) {
  Row(
    Modifier
      .fillMaxWidth()
      .padding(horizontal = 16.dp)
      .semantics { liveRegion = LiveRegionMode.Polite },
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Text(
      stringResource(R.string.composer_send_failed, stringResource(reason)),
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.error,
      modifier = Modifier.weight(1f),
    )
    TextButton(onClick = onRetry) { Text(stringResource(R.string.retry)) }
    IconButton(onClick = onDismiss) {
      Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.composer_send_failed_dismiss))
    }
  }
}

/**
 * Emoji for the `:name` being typed, from the core's catalog (all of Unicode); a tap puts the
 * emoji in. Emoji newer than the device's font are left out: they would show as empty boxes.
 */
@Composable
private fun EmojiSuggestions(text: String, caret: Int, onPick: (String) -> Unit) {
  val maybeQuery = EmojiInput.activeQuery(text, caret) ?: return
  val suggestions = remember(maybeQuery) {
    val paint = Paint()
    emojiSuggestions(maybeQuery, (MAX_EMOJI_SUGGESTIONS * 4).toUInt())
      .filter { PaintCompat.hasGlyph(paint, it.emoji) }
      .take(MAX_EMOJI_SUGGESTIONS)
  }
  // The workspace's own emoji first (issue #207): they are what somebody typing a name there means.
  val custom by rememberWorkspaceEmoji(maybeQuery, MAX_EMOJI_SUGGESTIONS)
  if (suggestions.isEmpty() && custom.isEmpty()) return
  SuggestionCount(suggestions.size + custom.size)
  // The workspace emoji arrive after the built-in ones are composed: without this the row keeps
  // the first built-in chip as its anchor and the new ones land out of view on the left.
  val listState = rememberLazyListState()
  LaunchedEffect(maybeQuery, custom) { listState.scrollToItem(0) }
  // Filled like the composer: messages run on behind it (#1966) and must not show through.
  val chipColors = AssistChipDefaults.assistChipColors(containerColor = MaterialTheme.colorScheme.surfaceContainerHigh)
  LazyRow(
    state = listState,
    modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
    horizontalArrangement = Arrangement.spacedBy(6.dp),
  ) {
    items(custom, key = { "custom:" + it.sha256 + it.shortcode }) { item ->
      val name = ":${item.shortcode}:"
      AssistChip(
        onClick = { onPick(name) },
        leadingIcon = {
          CustomEmojiPicture(item.sha256, name, Modifier.size(WORKSPACE_SUGGESTION_SIZE))
        },
        label = { Text(name) },
        colors = chipColors,
      )
    }
    items(suggestions, key = { it.emoji }) { suggestion ->
      AssistChip(
        onClick = { onPick(suggestion.emoji) },
        label = { Text("${suggestion.emoji} :${suggestion.shortcode}:") },
        colors = chipColors,
      )
    }
  }
}

/**
 * A part of the composer above the field (the reply, the mention suggestions, a hint) on a surface
 * of its own, like the field: the messages run on behind the floating composer (#1966) and its
 * scrim is nearly clear up here, so text without one would sit on top of theirs.
 */
@Composable
private fun ComposerPanel(content: @Composable () -> Unit) {
  Surface(
    shape = RoundedCornerShape(COMPOSER_PANEL_CORNER),
    color = MaterialTheme.colorScheme.surfaceContainerHigh,
    modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 2.dp),
    content = content,
  )
}

/** One row of the mention suggestions: a 48 dp button (A11y #2285). */
@Composable
private fun SuggestionRow(label: String, onClick: () -> Unit) {
  Text(
    label,
    modifier = Modifier
      .fillMaxWidth()
      .heightIn(min = 48.dp)
      .clickable(role = Role.Button, onClick = onClick)
      .padding(horizontal = 16.dp, vertical = 8.dp)
      .wrapContentHeight(Alignment.CenterVertically),
  )
}

/**
 * Says how many suggestions the list just got, politely, as the list itself appears without a
 * sound (A11y #2285). One pixel-sized node, so the count is a live region of its own.
 */
@Composable
private fun SuggestionCount(count: Int) {
  val text = pluralStringResource(R.plurals.a11y_suggestions_count, count, count)
  Box(Modifier.size(1.dp).semantics { contentDescription = text; liveRegion = LiveRegionMode.Polite })
}

/** A picked picture in the composer: its thumbnail opens the editor, the corner button removes it. */
@Composable
private fun PictureAttachment(file: PickedFile, maybeUpload: DraftFileState?, onEdit: () -> Unit, onRemove: () -> Unit) {
  val maybePicture by produceState<ImageBitmap?>(null, file.path) { value = Pictures.file(file.path, ATTACHMENT_THUMB_PX) }
  val editLabel = stringResource(R.string.composer_edit_picture, file.fileName)
  Box(Modifier.size(ATTACHMENT_THUMB + REMOVE_OVERHANG)) {
    Box(
      Modifier
        .align(Alignment.BottomStart)
        .size(ATTACHMENT_THUMB)
        .clip(RoundedCornerShape(12.dp))
        .background(MaterialTheme.colorScheme.surfaceContainerHighest)
        .clickable(onClickLabel = editLabel, onClick = onEdit),
    ) {
      maybePicture?.let { Image(it, contentDescription = file.fileName, contentScale = ContentScale.Crop, modifier = Modifier.matchParentSize()) }
      UploadMark(maybeUpload, Modifier.align(Alignment.Center))
      Icon(
        Icons.Filled.Edit,
        contentDescription = null,
        tint = Color.White,
        modifier = Modifier
          .align(Alignment.BottomStart)
          .padding(4.dp)
          .background(Color.Black.copy(alpha = 0.5f), CircleShape)
          .padding(3.dp)
          .size(14.dp),
      )
    }
    // A 48 dp target (A11y #2285) that reaches past the thumbnail, so its middle still opens the
    // editor; the 24 dp badge sits on the thumbnail's corner.
    Box(
      Modifier
        .align(Alignment.TopEnd)
        .size(48.dp)
        .clickable(role = Role.Button, onClickLabel = stringResource(R.string.composer_remove_file, file.fileName), onClick = onRemove),
    ) {
      Box(
        Modifier
          .align(Alignment.TopEnd)
          .offset(x = -(REMOVE_OVERHANG - 6.dp), y = REMOVE_OVERHANG - 6.dp)
          .size(24.dp)
          .clip(CircleShape)
          .background(MaterialTheme.colorScheme.inverseSurface),
        contentAlignment = Alignment.Center,
      ) {
        Icon(
          Icons.Filled.Close,
          contentDescription = stringResource(R.string.composer_remove_file, file.fileName),
          tint = MaterialTheme.colorScheme.inverseOnSurface,
          modifier = Modifier.size(16.dp),
        )
      }
    }
  }
}

/**
 * How a picked picture's draft upload stands (#1579): a ring while it goes up, a mark when it
 * didn't (the message then sends it again). Nothing once it is up, or while it isn't in the draft.
 */
@Composable
private fun UploadMark(maybeUpload: DraftFileState?, modifier: Modifier) {
  when (maybeUpload) {
    DraftFileState.UPLOADING -> {
      val label = stringResource(R.string.composer_file_uploading)
      CircularProgressIndicator(
        modifier = modifier
          .size(24.dp)
          .background(Color.Black.copy(alpha = 0.4f), CircleShape)
          .padding(3.dp)
          .semantics { contentDescription = label },
        color = Color.White,
        strokeWidth = 2.dp,
      )
    }
    DraftFileState.FAILED, DraftFileState.UNKNOWN -> Icon(
      painterResource(R.drawable.ic_warning),
      contentDescription = stringResource(R.string.composer_draft_file_failed),
      tint = MaterialTheme.colorScheme.onError,
      modifier = modifier
        .size(24.dp)
        .background(MaterialTheme.colorScheme.error, CircleShape)
        .padding(3.dp),
    )
    else -> {}
  }
}

/**
 * A file of the draft that wasn't picked here (#1220): attached on another device, or before the app
 * last started. A tap removes it, as with the picked files; one that won't go out says why.
 */
@Composable
private fun DraftFileAttachment(item: DraftFileItem, onRemove: () -> Unit) {
  val maybeStatus = when (item.state) {
    DraftFileState.FAILED, DraftFileState.UNKNOWN -> R.string.composer_draft_file_failed
    DraftFileState.EXPIRED -> R.string.composer_draft_file_expired
    DraftFileState.UPLOADING, DraftFileState.READY, DraftFileState.ON_THIS_DEVICE -> null
  }
  val maybePicture by rememberThumbnail(item.maybeThumbnail, ATTACHMENT_THUMB_PX)
  val removeLabel = stringResource(R.string.composer_remove_file, item.fileName)
  InputChip(
    selected = false,
    onClick = onRemove,
    label = {
      Column {
        Text(item.fileName, maxLines = 1, overflow = TextOverflow.Ellipsis)
        maybeStatus?.let {
          Text(stringResource(it), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error, maxLines = 1)
        }
      }
    },
    leadingIcon = {
      val picture = maybePicture
      if (picture != null) {
        Image(picture, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.size(24.dp).clip(RoundedCornerShape(4.dp)))
      } else {
        Icon(painterResource(R.drawable.ic_attach_file), contentDescription = null, modifier = Modifier.size(18.dp))
      }
    },
    trailingIcon = { Icon(Icons.Filled.Close, contentDescription = removeLabel, modifier = Modifier.size(18.dp)) },
    border = if (maybeStatus != null) {
      BorderStroke(1.dp, MaterialTheme.colorScheme.error)
    } else {
      InputChipDefaults.inputChipBorder(enabled = true, selected = false)
    },
    modifier = Modifier.widthIn(max = 240.dp),
  )
}

private val ATTACHMENT_THUMB = 64.dp
private val REMOVE_OVERHANG = 20.dp
private const val ATTACHMENT_THUMB_PX = 256

/** The round send button: tap sends, long-press (also with nothing typed yet) sets how. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SendButton(canSend: Boolean, isSending: Boolean, onSend: () -> Unit, onSendOptions: () -> Unit) {
  val haptics = LocalHapticFeedback.current
  val scheme = MaterialTheme.colorScheme
  Box(
    Modifier
      .padding(start = 6.dp, bottom = 4.dp)
      .size(SEND_BUTTON_SIZE)
      .clip(CircleShape)
      .background(if (canSend) scheme.primary else scheme.surfaceContainerHigh)
      .combinedClickable(
        role = Role.Button,
        onClickLabel = stringResource(R.string.send),
        onLongClickLabel = stringResource(R.string.send_options),
        onClick = {
          if (canSend && !isSending) {
            // A light tap as the message leaves; the system's touch-feedback setting decides if it is felt (#2004).
            haptics.performHapticFeedback(HapticFeedbackType.ContextClick)
            onSend()
          }
        },
        onLongClick = {
          haptics.performHapticFeedback(HapticFeedbackType.LongPress)
          onSendOptions()
        },
      )
      .semantics { if (!canSend || isSending) disabled() },
    contentAlignment = Alignment.Center,
  ) {
    if (isSending) {
      // The core hasn't taken the message yet (#1579): the button says so instead of going blank.
      val label = stringResource(R.string.composer_sending)
      CircularProgressIndicator(
        modifier = Modifier.size(22.dp).semantics { contentDescription = label },
        color = scheme.onPrimary,
        strokeWidth = 2.dp,
      )
    } else {
      Icon(
        Icons.AutoMirrored.Filled.Send,
        contentDescription = stringResource(R.string.send),
        tint = if (canSend) scheme.onPrimary else scheme.onSurfaceVariant.copy(alpha = 0.6f),
      )
    }
  }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SendOptionsSheet(onDismiss: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
  ModalBottomSheet(onDismissRequest = onDismiss) {
    Column(Modifier.padding(bottom = 24.dp), content = content)
  }
}

/** Priority, read confirmation, silent and "also send to channel": the send button's long-press. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SendOptionsSection(
  priority: String,
  onPriority: (String) -> Unit,
  wantsAcknowledgement: Boolean,
  onAcknowledgement: (Boolean) -> Unit,
  isSilent: Boolean,
  onSilent: (Boolean) -> Unit,
  maybeAlsoToChannel: Boolean?,
  onAlsoToChannel: (Boolean) -> Unit,
) {
  Text(
    stringResource(R.string.send_options),
    style = MaterialTheme.typography.titleSmall,
    modifier = Modifier.padding(horizontal = 24.dp, vertical = 4.dp),
  )
  FlowRow(Modifier.padding(horizontal = 24.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
    for ((value, label) in PRIORITIES) {
      FilterChip(selected = priority == value, onClick = { onPriority(value) }, label = { Text(stringResource(label)) })
    }
  }
  OptionSwitch(R.string.option_acknowledge, wantsAcknowledgement, onAcknowledgement)
  OptionSwitch(R.string.option_silent, isSilent, onSilent)
  maybeAlsoToChannel?.let { OptionSwitch(R.string.option_also_to_channel, it, onAlsoToChannel) }
}

@Composable
private fun OptionSwitch(label: Int, isOn: Boolean, onChange: (Boolean) -> Unit) {
  Row(
    Modifier
      .fillMaxWidth()
      .heightIn(min = 48.dp)
      .toggleable(value = isOn, role = Role.Switch, onValueChange = onChange)
      .padding(horizontal = 24.dp, vertical = 8.dp),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Text(stringResource(label), modifier = Modifier.weight(1f))
    Switch(checked = isOn, onCheckedChange = null)
  }
}

private val PRIORITIES = listOf(
  "normal" to R.string.priority_normal,
  "important" to R.string.priority_important,
  "urgent" to R.string.priority_urgent,
)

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

/** The composer pill's corner radius: fully round at one line, a soft box when it grows. */
private val COMPOSER_CORNER = 28.dp

/** A panel above the composer pill (reply, suggestions): rounder than a card, less than the pill. */
private val COMPOSER_PANEL_CORNER = 20.dp

/** The round send button beside the composer pill. */
private val SEND_BUTTON_SIZE = 48.dp

/** A workspace emoji's picture in a `:` suggestion chip. */
private val WORKSPACE_SUGGESTION_SIZE = 20.dp

/** Emoji offered for a typed `:name`. */
private const val MAX_EMOJI_SUGGESTIONS = 8

/** How often a running upload or download is re-read. */
private const val TRANSFER_POLL_MS = 1000L

/** Drafts are saved (and synced to the user's other devices) after typing pauses this long. */
private const val DRAFT_SAVE_DELAY_MS = 800L

/** No group mention in the text: nobody to hint at or confirm. */
private val NO_REACH = GroupMentionReachItem(0u, 0u)

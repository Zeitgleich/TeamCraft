package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.platform.LocalView
import android.view.accessibility.AccessibilityManager
import android.os.SystemClock
import android.view.View
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.testTagsAsResourceId
import de.zeitgleich.teamcraft.ui.theme.popOnChange
import de.zeitgleich.teamcraft.ui.theme.LocalMotion
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.text.format.DateUtils
import android.text.format.Formatter
import android.widget.Toast
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Done
import androidx.compose.material.icons.filled.FavoriteBorder
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SmallFloatingActionButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import de.zeitgleich.teamcraft.ui.ReadingPlaces
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatSnapshot
import de.zeitgleich.teamcraft.core.CustomEmojiRef
import de.zeitgleich.teamcraft.core.FileInfo
import de.zeitgleich.teamcraft.core.HistoryGap
import de.zeitgleich.teamcraft.core.LinkPreview
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.MessageExtras
import de.zeitgleich.teamcraft.core.ReplyAttachmentPreview
import de.zeitgleich.teamcraft.core.ReplyPreview
import de.zeitgleich.teamcraft.core.SendState
import de.zeitgleich.teamcraft.core.SendWait
import de.zeitgleich.teamcraft.core.StickerRef
import de.zeitgleich.teamcraft.core.UnseenReactions
import de.zeitgleich.teamcraft.core.User
import de.zeitgleich.teamcraft.ui.AUTO_FETCH_SETTLE_MS
import de.zeitgleich.teamcraft.ui.AnimationBadge
import de.zeitgleich.teamcraft.ui.AnimationButton
import de.zeitgleich.teamcraft.ui.AnimationRead
import de.zeitgleich.teamcraft.ui.AnimationView
import de.zeitgleich.teamcraft.ui.CustomEmojiPicture
import de.zeitgleich.teamcraft.ui.StickerPicture
import de.zeitgleich.teamcraft.ui.DividerOnScreen
import de.zeitgleich.teamcraft.ui.FeedItem
import de.zeitgleich.teamcraft.ui.FeedMotion
import de.zeitgleich.teamcraft.ui.FeedScrollAction
import de.zeitgleich.teamcraft.ui.FeedScrollEvent
import de.zeitgleich.teamcraft.ui.FeedScrollState
import de.zeitgleich.teamcraft.ui.FirstUnread
import de.zeitgleich.teamcraft.ui.GapRequest
import de.zeitgleich.teamcraft.ui.LocalFeedMotion
import de.zeitgleich.teamcraft.ui.MAX_AUTO_ANIMATION_BYTES
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.MarkupColors
import de.zeitgleich.teamcraft.ui.MediaPrefs
import de.zeitgleich.teamcraft.ui.MentionNames
import de.zeitgleich.teamcraft.ui.MessageLayout
import de.zeitgleich.teamcraft.ui.MessageLayoutPrefs
import de.zeitgleich.teamcraft.ui.OlderState
import de.zeitgleich.teamcraft.ui.PictureTarget
import de.zeitgleich.teamcraft.ui.Pictures
import de.zeitgleich.teamcraft.ui.PlacedGap
import de.zeitgleich.teamcraft.ui.PlayChoice
import de.zeitgleich.teamcraft.ui.PullRefreshIndicator
import de.zeitgleich.teamcraft.ui.ReactionPeople
import de.zeitgleich.teamcraft.ui.ServerHistory
import de.zeitgleich.teamcraft.ui.SourceAvatar
import de.zeitgleich.teamcraft.ui.SystemLine
import de.zeitgleich.teamcraft.ui.THUMBNAIL_DECODE_PX
import de.zeitgleich.teamcraft.ui.UploadPill
import de.zeitgleich.teamcraft.ui.UserAvatar
import de.zeitgleich.teamcraft.ui.animationFetchBudget
import de.zeitgleich.teamcraft.ui.animationLabel
import de.zeitgleich.teamcraft.ui.LiveBadge
import de.zeitgleich.teamcraft.ui.MotionClip
import de.zeitgleich.teamcraft.core.MotionInfo
import de.zeitgleich.teamcraft.ui.avatarColorOfHue
import de.zeitgleich.teamcraft.ui.bubbleCorners
import de.zeitgleich.teamcraft.ui.dayShowsYear
import de.zeitgleich.teamcraft.ui.decideFeedScroll
import de.zeitgleich.teamcraft.ui.drawsFromOriginal
import de.zeitgleich.teamcraft.ui.feedItems
import de.zeitgleich.teamcraft.ui.reactionPeople
import de.zeitgleich.teamcraft.ui.gapEdge
import de.zeitgleich.teamcraft.ui.gapToFill
import de.zeitgleich.teamcraft.ui.isAnimationType
import de.zeitgleich.teamcraft.ui.isAppResumed
import de.zeitgleich.teamcraft.ui.isNearBottom
import de.zeitgleich.teamcraft.ui.localizedText
import de.zeitgleich.teamcraft.ui.mayBeAnimated
import de.zeitgleich.teamcraft.ui.newerMessages
import de.zeitgleich.teamcraft.ui.pinnedDay
import de.zeitgleich.teamcraft.ui.pullRefresh
import de.zeitgleich.teamcraft.ui.PollCard
import de.zeitgleich.teamcraft.ui.PollColors
import de.zeitgleich.teamcraft.ui.reactionsInView
import de.zeitgleich.teamcraft.ui.rememberAnimation
import de.zeitgleich.teamcraft.ui.rememberMotionReduced
import de.zeitgleich.teamcraft.ui.rememberPullRefresh
import de.zeitgleich.teamcraft.ui.originalThumbnailKey
import de.zeitgleich.teamcraft.ui.rememberThumbnail
import de.zeitgleich.teamcraft.ui.rowOf
import de.zeitgleich.teamcraft.ui.showsAsPicture
import de.zeitgleich.teamcraft.ui.showsSenders
import de.zeitgleich.teamcraft.ui.systemLine
import de.zeitgleich.teamcraft.ui.theme.LocalTeamCraftColors
import de.zeitgleich.teamcraft.ui.voiceEntries
import de.zeitgleich.teamcraft.ui.wantsToMove
import java.io.File
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import uniffi.teamcraft_ffi.AlbumLayout
import uniffi.teamcraft_ffi.albumLayout
import uniffi.teamcraft_ffi.isOpenableLink

/** The reaction a double tap toggles, as in most chat apps. */
private const val QUICK_REACTION = "👍"

/**
 * Jumps to the message a reply quotes and flashes it; set by the feed (#2001). Without a feed
 * around (a thread view) the quote isn't tappable.
 */
private val LocalQuoteJump = compositionLocalOf<((String) -> Unit)?> { null }

/** How long a message opened from a link stays highlighted. */
private const val HIGHLIGHT_MS = 2500L

/** Scrolled less than this from the end still counts as "at the end" for the jump-down button. */
private const val AT_BOTTOM_SLOP_PX = 8

/** The pill counts new messages up to this, then says "99+". */
private const val MAX_SHOWN_UNSEEN = 99

/** How long the floating day pill stays after scrolling stopped. */
private const val DAY_PILL_LINGER_MS = 1200L

/** Where the pinned day's pill sits below the top of the feed. */
private val DAY_PIN_TOP = 8.dp

/** The vertical padding around a day divider's pill in its row. */
private val DAY_DIVIDER_PADDING = 8.dp

/** The pinned pill is a little translucent, so the text scrolling under it shows through. */
private const val PINNED_PILL_ALPHA = 0.92f

/** A bubble takes at most this share of the feed's width, and never more than [BUBBLE_MAX_WIDTH]. */
private const val BUBBLE_WIDTH_SHARE = 0.8f
private val BUBBLE_MAX_WIDTH = 520.dp

/** The tallest an image preview gets; its width is the bubble's (#315, #704). */
private val PREVIEW_MAX_HEIGHT = 340.dp

/** Panoramas and tall screenshots are cut to these shapes (width over height) rather than shrunk to a line. */
private const val MIN_PREVIEW_RATIO = 0.6f
private const val MAX_PREVIEW_RATIO = 2.2f

/** The shape of a preview whose thumbnail can't be read. */
private const val DEFAULT_PREVIEW_RATIO = 4f / 3f

/** How far a message is dragged to the right before letting go replies to it. */
private val SWIPE_REPLY_THRESHOLD = 72.dp

private val AVATAR_SIZE = 32.dp
private val AVATAR_GAP = 6.dp

/** The list layout (#1488): large avatars, generous room between senders, as on the desktop. */
private val LIST_AVATAR_SIZE = 40.dp
private val LIST_AVATAR_GAP = 12.dp
private val LIST_PADDING_H = 16.dp
private val LIST_GROUP_GAP = 12.dp
private val LIST_MAX_WIDTH = 640.dp

/** The compact list: the desktop's dense rows. */
private val COMPACT_AVATAR_SIZE = 28.dp
private val COMPACT_AVATAR_GAP = 8.dp
private val COMPACT_PADDING_H = 12.dp
private val COMPACT_GROUP_GAP = 6.dp
private val MEDIA_CORNER = 14.dp

/**
 * Rows above the oldest one on screen at which the feed asks for older messages: a few screens
 * ahead, so a reader scrolling back doesn't meet the end of what is loaded (issue #1058).
 */
private const val OLDER_AHEAD_ROWS = 40

/**
 * A conversation's messages as chat bubbles (issue #704): own messages on the end side in the
 * accent colour, others on the start side in a neutral bubble with name and avatar once per group
 * (channels and groups). Date pills, the unread line, a floating date while scrolling. It follows
 * the conversation like a messenger (#755, [decideFeedScroll]): opens at the first unread message
 * (or the end), jumps to the end on send, stays pinned there while the user reads at the end, and
 * otherwise shows an "N new" pill instead of moving.
 */
@Composable
fun MessageFeed(
  viewModel: MainViewModel,
  snapshot: ChatSnapshot?,
  messages: List<Message>,
  extras: Map<String, MessageExtras>,
  firstUnread: FirstUnread,
  sentCount: Int,
  onOpenThread: ((String) -> Unit)?,
  maybeOnReply: ((Message) -> Unit)?,
  onLongPress: (Message) -> Unit,
  /** Answers one picture of an album. */
  maybeOnReplyImage: ((FileInfo) -> Unit)? = null,
  /** A long press on a picture of an album. */
  onLongPressImage: (FileInfo) -> Unit = {},
  /** The IDs picked in selection mode (issue #2070); null while it is off. */
  selection: Set<String>? = null,
  onToggleSelect: (Message) -> Unit = {},
  /** Starts selection mode with a message: the row's accessibility action; null where there is none. */
  maybeOnStartSelect: ((Message) -> Unit)? = null,
  /** Opens the viewer from outside the feed (the picture's action sheet). */
  maybeOpenPicture: PictureTarget? = null,
  onPictureOpened: () -> Unit = {},
  modifier: Modifier = Modifier,
  /** Kept clear at the end of the list: the floating composer over it (#1966). */
  bottomInset: Dp = 0.dp,
  maybeFocusMessage: String? = null,
  /** Pull to refresh at the oldest end (#2006); null where the feed has none. */
  onRefresh: (suspend () -> Unit)? = null,
  /** The first read of the conversation hasn't come yet: placeholders stand in for the messages (#2008). */
  isLoading: Boolean = false,
  onOpenPermalink: (String) -> Unit = {},
  /** Opens another conversation: the room a call moved into (issue #1290). */
  onOpenConversation: (String) -> Unit = {},
  /** Whether the user may react here; without it the reactions stay readable but don't toggle. */
  canReact: Boolean = true,
  older: OlderMessages = OlderMessages.None,
  /** Others' reactions to the user's messages not seen yet: the heart button (issue #1009). */
  unseenReactions: UnseenReactions = UnseenReactions(),
  /** These messages' reactions were on screen, or the user jumped to them. */
  onReactionsSeen: (List<String>) -> Unit = {},
  /** Holes in the history among [messages] (issue #1438), drawn where they are. */
  gaps: List<PlacedGap> = emptyList(),
  /** The reader came near a hole, or asked again after a failure: a page of it from that side. */
  onFillGap: (GapRequest) -> Unit = {},
  /**
   * Whether the list shows its newest end, told when it starts and whenever that turns (#2533): a
   * conversation's feed reads only its newest page there ([de.zeitgleich.teamcraft.ui.PagedFeed]).
   */
  onNewestShown: (Boolean) -> Unit = {},
  /** A window away from the newest messages (issue #2618); threads and searches hold all they show. */
  windowed: WindowedFeed = WindowedFeed.None,
) {
  // Newest first in a reversed list: the bottom stays anchored when the keyboard opens or a picture
  // above grows, and the rows keep their place by key (the message ID) when new ones arrive.
  val items = remember(messages, firstUnread, gaps) {
    feedItems(messages, firstUnread.maybeMessageId, gaps = gaps).asReversed()
  }
  val listState = rememberLazyListState()
  val scope = rememberCoroutineScope()
  val readingPlaces = ReadingPlaces.of(LocalContext.current)
  // A conversation's own feed, not a thread's (threads are short and open at their end).
  val maybePlaceKey = messages.firstOrNull()?.conversation?.takeIf { onOpenThread != null }
  // What the voice player plays after a message ends, also in the background (#204).
  val voiceOwner = remember { Any() }
  LaunchedEffect(messages, extras) { viewModel.voicePlayer.setQueue(voiceOwner, voiceEntries(messages, extras)) }
  DisposableEffect(voiceOwner) { onDispose { viewModel.voicePlayer.clearQueue(voiceOwner) } }
  // Saveable: coming back from a thread or a rotation doesn't jump to the unread line again.
  var scrollState by rememberSaveable(stateSaver = FeedScrollStateSaver) { mutableStateOf(FeedScrollState()) }
  val newestSeen = remember { NewestSeen() }
  val window by rememberUpdatedState(windowed)
  // A window's rows change by paging, not by new messages: none of them is announced or scrolled to.
  var wasWindowed by remember { mutableStateOf(false) }
  // The jump to the newest messages read them: the list goes to its end once they are shown.
  var isJumpingDown by remember { mutableStateOf(false) }
  fun decide(event: FeedScrollEvent, isNearBottom: Boolean): FeedScrollAction {
    val decision = decideFeedScroll(scrollState, event, isNearBottom)
    scrollState = decision.state
    return decision.action
  }
  // Measured while composing the new rows, before the list lays them out: afterwards the list has
  // kept its place on the previous newest row, and the end would already look far away.
  val wasNearBottom = remember(items) { Snapshot.withoutReadObservation { listState.isNearBottom() } }
  // Saveable: a rotation keeps the viewer open (the conversation, message and file it opened on).
  var maybeViewing by rememberSaveable { mutableStateOf<List<String>?>(null) }
  var maybeVideo by rememberSaveable { mutableStateOf<List<String>?>(null) }
  var maybeHighlighted by remember(maybeFocusMessage) { mutableStateOf(maybeFocusMessage) }
  LaunchedEffect(maybeHighlighted) {
    if (maybeHighlighted != null) {
      delay(HIGHLIGHT_MS)
      maybeHighlighted = null
    }
  }
  val showsJumpDown by remember {
    derivedStateOf { listState.firstVisibleItemIndex > 0 || listState.firstVisibleItemScrollOffset > AT_BOTTOM_SLOP_PX }
  }
  val view = LocalView.current
  val announceNew = rememberNewMessageAnnouncer(view)
  LaunchedEffect(items, firstUnread) {
    // The opening waits for the unread position, or it would land at the end and stay there.
    if (items.isEmpty() || (!scrollState.isOpened && firstUnread == FirstUnread.Loading)) return@LaunchedEffect
    val maybePrevious = newestSeen.maybeMessage
    newestSeen.maybeMessage = messages.last()
    val isPaged = wasWindowed || window.hasNewer
    wasWindowed = window.hasNewer
    if (isJumpingDown && !window.hasNewer) {
      isJumpingDown = false
      listState.scrollToItem(0)
      decide(FeedScrollEvent.ReachedBottom, isNearBottom = true)
      return@LaunchedEffect
    }
    val action = if (!scrollState.isOpened) {
      val focusIndex = maybeFocusMessage?.let { id -> items.indexOfFirst { it is FeedItem.Entry && it.message.id == id } } ?: -1
      val unreadIndex = items.indexOf(FeedItem.Unread)
      // Only without anything unread: the unread line wins over where the user stopped.
      val placeIndex = if (unreadIndex < 0 && maybePlaceKey != null) {
        readingPlaces.messageOf(maybePlaceKey)?.let { id -> items.indexOfFirst { it is FeedItem.Entry && it.message.id == id } } ?: -1
      } else {
        -1
      }
      decide(FeedScrollEvent.Opened(focusIndex.takeIf { it >= 0 }, unreadIndex.takeIf { it >= 0 }, placeIndex.takeIf { it >= 0 }), wasNearBottom)
    } else {
      val newer = newerMessages(messages, maybePrevious)
      if (newer.isEmpty() || isPaged) return@LaunchedEffect
      val me = snapshot?.me?.id
      val event = FeedScrollEvent.NewMessages(fromOthers = newer.count { it.author != me }, hasOwn = newer.any { it.author == me })
      // At the bottom the new message just appears: TalkBack users hear it (A11y #2285).
      if (wasNearBottom) {
        newer.lastOrNull { it.author != me }?.let { last ->
          announceNew(snapshot?.name(last.author).orEmpty(), newer.count { it.author != me })
        }
      }
      decide(event, wasNearBottom)
    }
    listState.perform(action)
  }
  // Where the user stops scrolling is kept per conversation, off the end only (#2055).
  val currentItems by rememberUpdatedState(items)
  LaunchedEffect(listState, maybePlaceKey) {
    if (maybePlaceKey == null) return@LaunchedEffect
    snapshotFlow { listState.isScrollInProgress }.collect { isScrolling ->
      if (isScrolling || !scrollState.isOpened) return@collect
      val isAtEnd = listState.firstVisibleItemIndex == 0 && listState.firstVisibleItemScrollOffset <= AT_BOTTOM_SLOP_PX
      val top = listState.layoutInfo.visibleItemsInfo.lastOrNull()?.index?.let { currentItems.getOrNull(it) }
      readingPlaces.set(maybePlaceKey, if (isAtEnd) null else (top as? FeedItem.Entry)?.message?.id)
    }
  }
  LaunchedEffect(sentCount) {
    if (sentCount == 0) return@LaunchedEffect
    listState.perform(decide(FeedScrollEvent.Sent, listState.isNearBottom()))
  }
  LaunchedEffect(listState) {
    snapshotFlow { listState.firstVisibleItemIndex == 0 }.collect { isNewestVisible ->
      if (isNewestVisible) decide(FeedScrollEvent.ReachedBottom, isNearBottom = true)
    }
  }
  // Where the jump-down button shows, the reader is away from the newest messages: a message opened
  // from a link or the unread line scrolls there before the reader does. Followed without a
  // recomposition.
  val onNewest by rememberUpdatedState(onNewestShown)
  LaunchedEffect(listState) {
    snapshotFlow { !showsJumpDown }.collect { isShown -> onNewest(isShown) }
  }
  PageBack(listState, items.size, older)
  PageForward(listState, windowed) { scrollState.isOpened }
  FillGaps(listState, items, onFillGap)
  val onSeen by rememberUpdatedState(onReactionsSeen)
  // Told once per message while it waits; a message whose reactions were seen and that gets a new
  // one later waits again.
  val reported = remember { mutableSetOf<String>() }
  LaunchedEffect(listState, items, unseenReactions) {
    reported.retainAll(unseenReactions.messages.toSet())
    if (unseenReactions.messages.isEmpty()) return@LaunchedEffect
    snapshotFlow { listState.layoutInfo.visibleItemsInfo.map { it.index } }.collect { visible ->
      val seen = reactionsInView(items, visible, unseenReactions.messages, reported)
      if (seen.isNotEmpty()) {
        reported.addAll(seen)
        onSeen(seen)
      }
    }
  }
  // The message the heart button goes to, until its row is loaded.
  var maybeReactionTarget by remember { mutableStateOf<String?>(null) }
  // The original a reply's quote was tapped on (#2001): same jump, but it says when it is gone.
  var maybeQuoteTarget by remember { mutableStateOf<String?>(null) }
  val context = LocalContext.current
  LaunchedEffect(maybeReactionTarget, maybeQuoteTarget, items, older.hasOlder, older.isLoading) {
    val target = maybeReactionTarget ?: maybeQuoteTarget ?: return@LaunchedEffect
    val maybeRow = rowOf(items, target)
    when {
      maybeRow != null -> {
        maybeReactionTarget = null
        maybeQuoteTarget = null
        maybeHighlighted = target
        showAtTop(listState, maybeRow)
      }
      // A conversation's feed reads the window around it, however far away (issue #2618); the
      // rows arriving start this again, which finds it.
      window.canReach -> if (!window.reach(target)) {
        if (maybeQuoteTarget != null) Toast.makeText(context, R.string.quote_original_gone, Toast.LENGTH_SHORT).show()
        maybeReactionTarget = null
        maybeQuoteTarget = null
      }
      older.hasOlder -> if (!older.isLoading) older.onNearOldest()
      else -> {
        if (maybeQuoteTarget != null) Toast.makeText(context, R.string.quote_original_gone, Toast.LENGTH_SHORT).show()
        maybeReactionTarget = null
        maybeQuoteTarget = null
      }
    }
  }
  val onOpenFile: (FileInfo) -> Unit = remember(viewModel, context) {
    { file ->
      // Pictures open in the viewer at once (it shows the thumbnail and fetches the original).
      when {
        file.isImage && file.showsAsPicture -> maybeViewing = PictureTarget.of(file).toList()
        file.opensInVideoPlayer -> maybeVideo = PictureTarget.of(file).toList()
        else -> openOrDownload(viewModel, file, context)
      }
    }
  }
  // The person whose profile a tapped @mention or avatar opened (#2002).
  var maybeProfileUser by remember { mutableStateOf<User?>(null) }
  val openProfile = remember(snapshot) {
    OpenProfile(
      byId = { id -> maybeProfileUser = snapshot?.user(id) },
      byUsername = { name -> maybeProfileUser = snapshot?.users?.firstOrNull { it.username.equals(name, ignoreCase = true) } },
    )
  }
  val mediaPrefs = remember(context) { MediaPrefs.prefs(context) }
  val animatedImages by mediaPrefs.animatedImages.collectAsState()
  val isMotionReduced = rememberMotionReduced()
  val motion = LocalMotion.current
  val feedMotion = FeedMotion(
    mode = animatedImages.effective(isMotionReduced),
    isCovered = maybeViewing != null || maybeVideo != null,
    fetchesNow = mediaPrefs::fetchesOriginalNow,
    fetch = { file -> viewModel.act(ChatActions.downloadAttachment(file.conversation, file.message, file.fileId)) },
  )
  // Once per snapshot, not per row: mentions are matched against every user's name.
  val names = remember(snapshot) {
    MentionNames(snapshot?.users.orEmpty().map { it.username.lowercase() }.toSet(), snapshot?.me?.username.orEmpty())
  }
  val showsSenders = showsSenders(messages.firstOrNull()?.let { snapshot?.conversation(it.conversation)?.kind })
  val messageLayout by remember { MessageLayoutPrefs.of(context) }.layout.collectAsState()
  val isList = messageLayout.isList
  val isCompact = messageLayout == MessageLayout.Compact
  val pullRefresh = rememberPullRefresh(onRefresh)
  BoxWithConstraints(modifier.fillMaxSize().pullRefresh(pullRefresh)) {
    PullRefreshIndicator(pullRefresh)
    val bubbleMax = if (isList) {
      val (avatar, gap, padding) = if (isCompact) {
        Triple(COMPACT_AVATAR_SIZE, COMPACT_AVATAR_GAP, COMPACT_PADDING_H)
      } else {
        Triple(LIST_AVATAR_SIZE, LIST_AVATAR_GAP, LIST_PADDING_H)
      }
      minOf(maxWidth - avatar - gap - padding * 2, LIST_MAX_WIDTH)
    } else {
      minOf(maxWidth * BUBBLE_WIDTH_SHARE, BUBBLE_MAX_WIDTH)
    }
    val look = FeedLook(bubbleMax = bubbleMax, showsSenders = showsSenders, names = names, isList = isList, isCompact = isCompact)
    val stickyEdge = remember(listState) {
      StickyEdge {
        listState.firstVisibleItemIndex
        listState.firstVisibleItemScrollOffset
      }
    }
    if (isLoading && items.isEmpty()) ListSkeleton(Modifier.align(Alignment.BottomStart).padding(bottom = bottomInset))
    CompositionLocalProvider(
      LocalFeedMotion provides feedMotion,
      LocalStickyEdge provides stickyEdge,
      LocalOpenProfile provides openProfile,
      LocalQuoteJump provides { id -> maybeQuoteTarget = id },
    ) {
      LazyColumn(
        Modifier.fillMaxSize().onGloballyPositioned { stickyEdge.maybeFeed = it }
          // Found by the baseline profile generator (:benchmark).
          .semantics { testTagsAsResourceId = true }
          .testTag("message_feed"),
        state = listState,
        // Scrolled to the end, the newest message sits above the floating composer; older ones
        // run on behind it.
        contentPadding = PaddingValues(bottom = bottomInset),
        reverseLayout = true,
      ) {
        // Rows of one kind reuse each other's layout when they scroll in.
        items(items, key = { it.key }, contentType = { it.contentType }) { item ->
          // A new message slides the rows up and fades in; the first load and no-motion settings don't animate (#2005).
          val itemMotion = if (isMotionReduced) {
            Modifier
          } else {
            Modifier.animateItem(fadeInSpec = motion.slow(), placementSpec = motion.base(), fadeOutSpec = null)
          }
          Box(Modifier.fillMaxWidth().then(itemMotion)) {
            when (item) {
              is FeedItem.Day -> DayPill(item.date, Modifier.fillMaxWidth().padding(vertical = DAY_DIVIDER_PADDING))
              FeedItem.Unread -> UnreadDivider()
              is FeedItem.Gap -> GapRow(item.gap) {
                // From the side the reader is on now.
                val row = items.indexOf(item)
                val topVisible = listState.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: row
                onFillGap(GapRequest(item.gap, gapEdge(row, topVisible)))
              }
              // A placeholder (issue #888) has nothing to reply to or act on yet.
              is FeedItem.Entry -> SelectableRow(
                message = item.message,
                extras = extras[item.message.id],
                snapshot = snapshot,
                selection = selection,
                onToggle = onToggleSelect,
              ) { SwipeToReply(item.message, maybeOnReply.takeIf { item.message.maybePlaceholder == null && selection == null }) {
                MessageRow(
                  viewModel = viewModel,
                  entry = item,
                  maybeExtras = extras[item.message.id],
                  extras = extras,
                  snapshot = snapshot,
                  look = look,
                  onOpenThread = onOpenThread,
                  onOpenFile = onOpenFile,
                  onOpenPicture = { target -> maybeViewing = target.toList() },
                  onLongPress = { onLongPress(item.message) },
                  onLongPressImage = onLongPressImage,
                  maybeOnReply = maybeOnReply,
                  isHighlighted = item.message.id == maybeHighlighted,
                  onOpenPermalink = onOpenPermalink,
                  onOpenConversation = onOpenConversation,
                  canReact = canReact,
                  maybeOnStartSelect = maybeOnStartSelect?.let { start -> { start(item.message) } },
                )
              } }
            }
          }
        }
        // Above the oldest row: seen only when the reader is faster than the core.
        if (older.hasOlder && older.isLoading) item(key = OLDER_LOADING_KEY) { OlderLoadingRow() }
        if (older.isFailed) item(key = OLDER_FAILED_KEY) { OlderFailedRow(older.onRetry) }
      }
    }
    FloatingDay(listState, items, Modifier.align(Alignment.TopCenter))
    maybeProfileUser?.let { user ->
      ProfileSheet(viewModel, snapshot, user, onOpenConversation, onDismiss = { maybeProfileUser = null })
    }
    Column(
      // Above the floating composer and its scrim, not under them.
      Modifier.align(Alignment.BottomEnd).padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = maxOf(16.dp, bottomInset)),
      horizontalAlignment = Alignment.End,
      verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
      AnimatedVisibility(visible = unseenReactions.count > 0 && unseenReactions.messages.isNotEmpty(), enter = motion.enter, exit = motion.exitTransition) {
        ReactionJumpButton(unseenReactions.count) {
          unseenReactions.messages.firstOrNull()?.let { oldest ->
            reported.add(oldest)
            onSeen(listOf(oldest))
            maybeReactionTarget = oldest
          }
        }
      }
      AnimatedVisibility(
        visible = (showsJumpDown || scrollState.unseenCount > 0 || windowed.hasNewer) && items.isNotEmpty(),
        enter = motion.enter,
        exit = motion.exitTransition,
      ) {
        JumpDownButton(scrollState.unseenCount + windowed.arrivals) {
          if (window.hasNewer) {
            // The newest messages aren't loaded: read them, then go to the end (issue #2618).
            isJumpingDown = true
            scope.launch { window.toNewest() }
          } else {
            decide(FeedScrollEvent.ReachedBottom, isNearBottom = true)
            scope.launch { listState.animateScrollToItem(0) }
          }
        }
      }
    }
  }
  LaunchedEffect(maybeOpenPicture) {
    maybeOpenPicture?.let { target ->
      maybeViewing = target.toList()
      onPictureOpened()
    }
  }
  maybeVideo?.let(PictureTarget::fromList)?.let { target ->
    VideoViewer(viewModel, target, onDismiss = { maybeVideo = null })
  }
  maybeViewing?.let(PictureTarget::fromList)?.let { target ->
    ImageViewer(
      viewModel,
      snapshot,
      target,
      onDismiss = { maybeViewing = null },
      maybeOnReply = maybeOnReplyImage?.let { reply ->
        { file: FileInfo ->
          maybeViewing = null
          reply(file)
        }
      },
    )
  }
}

/** Whether a feed can page further back (issue #1058); threads and searches show all they have. */
class OlderMessages(state: OlderState, val onRetry: () -> Unit, val onNearOldest: () -> Unit) {
  val hasOlder = state.hasOlder
  val isLoading = state.isLoading
  val isFailed = state.isFailed

  companion object {
    val None = OlderMessages(OlderState(hasOlder = false, isLoading = false, isFailed = false), onRetry = {}) {}
  }
}

/**
 * A conversation's feed as a window (issue #2618): whether it reaches the newest messages, how many
 * arrived since it left them, and how it pages forward, jumps to the newest and reads the window
 * around a message that isn't loaded.
 */
class WindowedFeed(
  val hasNewer: Boolean,
  val isLoadingNewer: Boolean,
  /** Messages that arrived while the window is away from the newest: counted on the jump down. */
  val arrivals: Int,
  val onNearNewest: () -> Unit,
  val toNewest: suspend () -> Unit,
  /** Reads the window around a message; false when it is no row of the feed. */
  val reach: suspend (String) -> Boolean,
  /** Whether [reach] reads anything: threads and searches hold every row they show. */
  val canReach: Boolean = true,
) {
  companion object {
    val None = WindowedFeed(
      hasNewer = false,
      isLoadingNewer = false,
      arrivals = 0,
      onNearNewest = {},
      toNewest = {},
      reach = { false },
      canReach = false,
    )
  }
}

/** Asks for newer messages once the newest loaded row of a window comes within [OLDER_AHEAD_ROWS] of the screen. */
@Composable
private fun PageForward(listState: LazyListState, windowed: WindowedFeed, isOpened: () -> Boolean) {
  val onNearNewest by rememberUpdatedState(windowed.onNearNewest)
  // Restarted when a load ends: a reader still near the end asks for the next page.
  LaunchedEffect(listState, windowed.hasNewer, windowed.isLoadingNewer) {
    if (!windowed.hasNewer || windowed.isLoadingNewer) return@LaunchedEffect
    // Reversed list: the newest row has index 0. Not before the list scrolled to where it opened
    // (the message a jump went to): it starts at its end.
    snapshotFlow { isOpened() && listState.firstVisibleItemIndex <= OLDER_AHEAD_ROWS }.first { it }
    onNearNewest()
  }
}

private const val OLDER_LOADING_KEY = "older-loading"
private const val OLDER_FAILED_KEY = "older-failed"

/** Asks for older messages once the oldest loaded row comes within [OLDER_AHEAD_ROWS] of the screen. */
@Composable
private fun PageBack(listState: LazyListState, rowCount: Int, older: OlderMessages) {
  val onNearOldest by rememberUpdatedState(older.onNearOldest)
  // Restarted when rows arrive or a load ends: a reader still near the top asks for the next page.
  LaunchedEffect(listState, rowCount, older.hasOlder, older.isLoading) {
    if (!older.hasOlder || older.isLoading) return@LaunchedEffect
    snapshotFlow {
      // Reversed list: the topmost visible row has the highest index.
      val topmost = listState.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: return@snapshotFlow false
      topmost >= rowCount - 1 - OLDER_AHEAD_ROWS
    }.first { it }
    onNearOldest()
  }
}

/**
 * Asks for a page of a hole in the history once its row comes within [OLDER_AHEAD_ROWS] of the
 * screen ([gapToFill]), like older history: not at the bottom of a list that scrolls, so opening a
 * conversation costs no extra request (the catch-up reads the hole by itself), and again after every
 * answer while the reader is still near.
 */
@Composable
private fun FillGaps(listState: LazyListState, items: List<FeedItem>, onFillGap: (GapRequest) -> Unit) {
  val fill by rememberUpdatedState(onFillGap)
  val gapRows = remember(items) {
    items.withIndex().mapNotNull { (index, item) -> (item as? FeedItem.Gap)?.let { index to it.gap } }
  }
  // Restarted when the rows change: a page arrived, or the answer changed the hole's status.
  LaunchedEffect(listState, gapRows) {
    if (gapRows.none { (_, gap) -> gap.status == ServerHistory.AVAILABLE }) return@LaunchedEffect
    val request = snapshotFlow {
      val visible = listState.layoutInfo.visibleItemsInfo
      val isAtBottom = listState.firstVisibleItemIndex == 0 && listState.firstVisibleItemScrollOffset <= AT_BOTTOM_SLOP_PX
      val fits = !listState.canScrollForward && !listState.canScrollBackward
      if (visible.isEmpty() || (isAtBottom && !fits)) {
        null
      } else {
        // Reversed list: the bottommost visible row has the lowest index.
        gapToFill(gapRows, visible.first().index, visible.last().index, OLDER_AHEAD_ROWS)
      }
    }.filterNotNull().first()
    fill(request)
  }
}

/**
 * Where history this device hasn't read yet lies (issue #1438): a quiet loading line while the
 * catch-up or a request reads it, the failure with "Try again" when the last request failed.
 */
@Composable
private fun GapRow(gap: HistoryGap, onRetry: () -> Unit) {
  Row(
    Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
    horizontalArrangement = Arrangement.Center,
    verticalAlignment = Alignment.CenterVertically,
  ) {
    if (gap.status == ServerHistory.FAILED) {
      Text(
        stringResource(R.string.history_gap_failed),
        Modifier.weight(1f, fill = false),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
      )
      TextButton(onClick = onRetry) { Text(stringResource(R.string.older_history_retry)) }
    } else {
      CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp)
      Text(
        stringResource(R.string.history_gap_loading),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(start = 8.dp),
      )
    }
  }
}

@Composable
private fun OlderLoadingRow() {
  val label = stringResource(R.string.loading_older_messages)
  Box(Modifier.fillMaxWidth().padding(vertical = 12.dp).semantics { contentDescription = label }, contentAlignment = Alignment.Center) {
    CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
  }
}

/** Older messages could not be read: says so where they would be, and the next connection asks again. */
@Composable
private fun OlderFailedRow(onRetry: () -> Unit) {
  Row(
    Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
    horizontalArrangement = Arrangement.Center,
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Text(
      stringResource(R.string.older_history_failed),
      Modifier.weight(1f, fill = false),
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    TextButton(onClick = onRetry) { Text(stringResource(R.string.older_history_retry)) }
  }
}

/** What every bubble of a feed shares. */
private class FeedLook(
  val bubbleMax: Dp,
  val showsSenders: Boolean,
  val names: MentionNames,
  /** The desktop's list instead of bubbles (#598, #1488): every message on the left, under its sender. */
  val isList: Boolean = false,
  /** The compact list: smaller pictures, less room between senders. */
  val isCompact: Boolean = false,
) {
  val avatarSize: Dp get() = if (isCompact) COMPACT_AVATAR_SIZE else LIST_AVATAR_SIZE
  val avatarGap: Dp get() = if (isCompact) COMPACT_AVATAR_GAP else LIST_AVATAR_GAP
  val paddingH: Dp get() = if (isCompact) COMPACT_PADDING_H else LIST_PADDING_H
  val groupGap: Dp get() = if (isCompact) COMPACT_GROUP_GAP else LIST_GROUP_GAP
}

/**
 * Announces new messages of others to a screen reader while the feed sits at the bottom, at most
 * once every few seconds (a busy channel would talk over the user); nothing without one.
 */
@Composable
private fun rememberNewMessageAnnouncer(view: View): (name: String, count: Int) -> Unit {
  val resources = LocalContext.current.resources
  val lastAt = remember { longArrayOf(0L) }
  return remember(view, resources) {
    announce@{ name, count ->
      val manager = view.context.getSystemService(Context.ACCESSIBILITY_SERVICE) as? AccessibilityManager
      if (manager?.isEnabled != true || !manager.isTouchExplorationEnabled) return@announce
      val now = SystemClock.elapsedRealtime()
      if (now - lastAt[0] < NEW_MESSAGE_ANNOUNCE_GAP_MS) return@announce
      lastAt[0] = now
      view.announceForAccessibility(
        if (count == 1 && name.isNotEmpty()) {
          resources.getString(R.string.a11y_new_message_from, name)
        } else {
          resources.getQuantityString(R.plurals.a11y_new_messages, count, count)
        },
      )
    }
  }
}

private const val NEW_MESSAGE_ANNOUNCE_GAP_MS = 3_000L

/** The newest message the feed has handled; a plain holder, reading it never recomposes. */
private class NewestSeen(var maybeMessage: Message? = null)

private val FeedScrollStateSaver = listSaver<FeedScrollState, Any>(
  save = { listOf(it.isOpened, it.isAwaitingOwnMessage, it.unseenCount) },
  restore = { FeedScrollState(isOpened = it[0] as Boolean, isAwaitingOwnMessage = it[1] as Boolean, unseenCount = it[2] as Int) },
)

/** [isNearBottom] for the list as last laid out. */
private fun LazyListState.isNearBottom(): Boolean {
  val info = layoutInfo
  val visible = info.visibleItemsInfo
  val averageRowPx = if (visible.isEmpty()) 0 else visible.sumOf { it.size } / visible.size
  return isNearBottom(firstVisibleItemIndex, firstVisibleItemScrollOffset, averageRowPx, info.viewportEndOffset - info.viewportStartOffset)
}

private suspend fun LazyListState.perform(action: FeedScrollAction) {
  when (action) {
    FeedScrollAction.None -> {}
    is FeedScrollAction.ShowAtTop -> showAtTop(this, action.index)
    is FeedScrollAction.ToBottom -> if (action.isAnimated) animateScrollToItem(0) else scrollToItem(0)
  }
}

/** Puts the item at `index` (newest-first list) at the top of the screen, newer messages below it. */
private suspend fun showAtTop(listState: LazyListState, index: Int) {
  listState.scrollToItem(index)
  val info = listState.layoutInfo
  val itemSize = info.visibleItemsInfo.firstOrNull { it.index == index }?.size ?: 0
  // The part of the screen rows show in, without the inset kept clear under the composer.
  val shownPx = info.viewportEndOffset - info.viewportStartOffset - info.beforeContentPadding - info.afterContentPadding
  // In a reversed list a negative scroll moves toward the newest messages.
  listState.scrollBy(-(shownPx - itemSize).toFloat())
}

/** A local file opens in another app; anything else is downloaded first (a second tap opens it). */
internal fun openOrDownload(viewModel: MainViewModel, file: FileInfo, context: Context) {
  val path = file.transfer.path
  when {
    file.transfer.state == "local" && path != null -> openFile(context, File(path), file.mediaType, file.fileName)
    file.transfer.state == "downloading" -> {}
    else -> viewModel.act(ChatActions.download(file.conversation, file.message))
  }
}

/**
 * The way down: a round arrow while scrolled up, a "N new" pill once others' messages arrived
 * below; both go to the newest message.
 */
@Composable
private fun JumpDownButton(unseenCount: Int, onClick: () -> Unit) {
  if (unseenCount > 0) {
    val label = pluralStringResource(R.plurals.jump_down_new, unseenCount, unseenCount)
    Surface(
      onClick = onClick,
      shape = CircleShape,
      color = MaterialTheme.colorScheme.primaryContainer,
      contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
      shadowElevation = 3.dp,
      modifier = Modifier.semantics {
        contentDescription = label
        // New messages arrive while the feed is read: say the count, politely (A11y #2285).
        liveRegion = LiveRegionMode.Polite
      },
    ) {
      Row(Modifier.padding(start = 10.dp, end = 14.dp, top = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Filled.KeyboardArrowDown, contentDescription = null, modifier = Modifier.size(20.dp))
        val count = if (unseenCount > MAX_SHOWN_UNSEEN) "$MAX_SHOWN_UNSEEN+" else unseenCount.toString()
        Text(
          pluralStringResource(R.plurals.jump_down_unseen, unseenCount, count),
          style = MaterialTheme.typography.labelLarge,
          modifier = Modifier.padding(start = 4.dp),
        )
      }
    }
  } else {
    val label = stringResource(R.string.jump_down)
    SmallFloatingActionButton(onClick = onClick, modifier = Modifier.semantics { contentDescription = label }) {
      Icon(Icons.Filled.KeyboardArrowDown, contentDescription = null)
    }
  }
}

/**
 * The way to others' reactions to the user's messages that weren't seen yet: a heart with their
 * count, above the way down; it goes to the oldest such message.
 */
@Composable
private fun ReactionJumpButton(count: Int, onClick: () -> Unit) {
  val label = pluralStringResource(R.plurals.jump_to_reaction, count, count)
  SmallFloatingActionButton(onClick = onClick, modifier = Modifier.semantics { contentDescription = label }) {
    BadgedBox(badge = { Badge { Text(if (count > MAX_SHOWN_UNSEEN) "$MAX_SHOWN_UNSEEN+" else count.toString()) } }) {
      Icon(Icons.Filled.FavoriteBorder, contentDescription = null)
    }
  }
}

/**
 * The day of the topmost message pinned over the feed while it scrolls (#1046), so a long scroll
 * always says where in time it is; the next day's divider pushes it up and out ([pinnedDay]). It
 * fades out shortly after the scrolling stops. Not a `stickyHeader`: in this reversed list a header
 * would pin to the bottom, below the days it heads.
 */
@Composable
private fun FloatingDay(listState: LazyListState, items: List<FeedItem>, modifier: Modifier) {
  val density = LocalDensity.current
  val pinTop = with(density) { DAY_PIN_TOP.roundToPx() }
  val dividerPadding = with(density) { DAY_DIVIDER_PADDING.roundToPx() }
  var pillHeight by remember { mutableIntStateOf(0) }
  // From the list's own layout pass: nothing is measured again per frame.
  val maybePinned by remember(items) {
    derivedStateOf {
      val layout = listState.layoutInfo
      // Reversed list: offsets count from the bottom, and the topmost visible row has the highest index.
      val height = layout.viewportSize.height
      val dividers = layout.visibleItemsInfo.mapNotNull { info ->
        (items.getOrNull(info.index) as? FeedItem.Day)?.let { DividerOnScreen(it.date, height - info.offset - info.size + dividerPadding) }
      }
      val topmostDay = layout.visibleItemsInfo.lastOrNull()?.index?.let { index ->
        // A divider at the very top belongs to the rows below it; the day above is the older one.
        if (items.getOrNull(index) is FeedItem.Day) items.dayAt(index + 1) else items.dayAt(index)
      }
      pinnedDay(dividers, topmostDay, pinTop, pillHeight)
    }
  }
  val maybeDay by remember { derivedStateOf { maybePinned?.date } }
  var isShown by remember { mutableStateOf(false) }
  LaunchedEffect(listState.isScrollInProgress) {
    if (listState.isScrollInProgress) {
      isShown = true
    } else {
      delay(DAY_PILL_LINGER_MS)
      isShown = false
    }
  }
  AnimatedVisibility(
    visible = isShown && maybeDay != null,
    enter = LocalMotion.current.fadeIn,
    exit = LocalMotion.current.fadeOut,
    modifier = modifier.fillMaxWidth().clipToBounds(),
  ) {
    maybeDay?.let { day ->
      DayPill(
        day,
        Modifier
          // Read while drawing only: the push moves the layer without composing again.
          .graphicsLayer { translationY = (maybePinned?.push ?: 0).toFloat() }
          .padding(top = DAY_PIN_TOP, bottom = 4.dp)
          .onSizeChanged { pillHeight = it.height },
        isFloating = true,
      )
    }
  }
}

/** The day the row at `index` (newest-first list) belongs to. */
private fun List<FeedItem>.dayAt(index: Int): LocalDate? =
  when (val item = getOrNull(index)) {
    is FeedItem.Day -> item.date
    is FeedItem.Entry -> Instant.ofEpochMilli(item.message.sentAt).atZone(ZoneId.systemDefault()).toLocalDate()
    // The unread line sits right above a message, which is the next newer row; a hole is read with the rows below it.
    FeedItem.Unread, is FeedItem.Gap -> if (index > 0) dayAt(index - 1) else null
    null -> null
  }

/** "Today", "Yesterday" or the date, as a small centred pill. */
@Composable
private fun DayPill(date: LocalDate, modifier: Modifier, isFloating: Boolean = false) {
  val context = LocalContext.current
  val today = LocalDate.now()
  val text = when (date) {
    today -> stringResource(R.string.day_today)
    today.minusDays(1) -> stringResource(R.string.day_yesterday)
    else -> {
      val millis = date.atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli()
      val flags = DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_WEEKDAY or
        if (dayShowsYear(date, today)) DateUtils.FORMAT_SHOW_YEAR else DateUtils.FORMAT_NO_YEAR
      DateUtils.formatDateTime(context, millis, flags)
    }
  }
  Box(modifier, contentAlignment = Alignment.Center) {
    Surface(
      color = MaterialTheme.colorScheme.surfaceContainerHigh.copy(alpha = if (isFloating) PINNED_PILL_ALPHA else 1f),
      shape = CircleShape,
      shadowElevation = if (isFloating) 2.dp else 0.dp,
    ) {
      Text(
        text,
        style = MaterialTheme.typography.labelMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
      )
    }
  }
}

@Composable
private fun UnreadDivider() {
  Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
    HorizontalDivider(Modifier.weight(1f), color = MaterialTheme.colorScheme.error)
    Text(
      stringResource(R.string.new_messages),
      color = MaterialTheme.colorScheme.error,
      style = MaterialTheme.typography.labelSmall,
      modifier = Modifier.padding(horizontal = 8.dp),
    )
    HorizontalDivider(Modifier.weight(1f), color = MaterialTheme.colorScheme.error)
  }
}

/** Drag a message to the right to reply to it (where replies are possible). */
@Composable
private fun SwipeToReply(message: Message, maybeOnReply: ((Message) -> Unit)?, content: @Composable () -> Unit) {
  if (maybeOnReply == null) {
    content()
    return
  }
  val haptics = LocalHapticFeedback.current
  val thresholdPx = with(LocalDensity.current) { SWIPE_REPLY_THRESHOLD.toPx() }
  val offset = remember { Animatable(0f) }
  val scope = rememberCoroutineScope()
  var hasPassedThreshold by remember { mutableStateOf(false) }
  Box(
    Modifier.pointerInput(message.id) {
      detectHorizontalDragGestures(
        onDragEnd = {
          if (hasPassedThreshold) maybeOnReply(message)
          hasPassedThreshold = false
          scope.launch { offset.animateTo(0f) }
        },
        onDragCancel = {
          hasPassedThreshold = false
          scope.launch { offset.animateTo(0f) }
        },
      ) { change, dragAmount ->
        val next = (offset.value + dragAmount).coerceIn(0f, thresholdPx * 1.5f)
        if (next != offset.value) change.consume()
        scope.launch { offset.snapTo(next) }
        val isPast = next >= thresholdPx
        // Material haptics: crossing a gesture's commit point, not a long press.
        if (isPast && !hasPassedThreshold) haptics.performHapticFeedback(HapticFeedbackType.GestureThresholdActivate)
        hasPassedThreshold = isPast
      }
    },
  ) {
    Icon(
      painterResource(R.drawable.ic_reply),
      contentDescription = null,
      tint = MaterialTheme.colorScheme.primary,
      modifier = Modifier
        .align(Alignment.CenterStart)
        .padding(start = 16.dp)
        .graphicsLayer { alpha = (offset.value / thresholdPx).coerceIn(0f, 1f) },
    )
    Box(Modifier.offset { IntOffset(offset.value.roundToInt(), 0) }) { content() }
  }
}

/** The colours of one bubble and of the text and markup inside it. */
private class BubbleColors(
  val container: Color,
  val content: Color,
  val muted: Color,
  val accent: Color,
  /** What is drawn on a filled [accent] shape, such as the play icon of a voice message. */
  val onAccent: Color,
  val markup: MarkupColors,
) {
  fun withContainer(color: Color) = BubbleColors(color, content, muted, accent, onAccent, markup)
}

/**
 * Own bubbles in the accent (a deeper shade of it in dark mode, so white text stays readable),
 * others' in a neutral tone that stands off the feed's background in light and dark.
 */
@Composable
private fun bubbleColors(isMine: Boolean): BubbleColors {
  val scheme = MaterialTheme.colorScheme
  val extra = LocalTeamCraftColors.current
  return if (isMine) {
    val isDark = isSystemInDarkTheme()
    val container = if (isDark) lerp(scheme.primary, Color.Black, OWN_BUBBLE_DARKEN) else scheme.primary
    val content = if (isDark) Color.White else scheme.onPrimary
    BubbleColors(
      container = container,
      content = content,
      muted = content.copy(alpha = OWN_MUTED_ALPHA),
      accent = content,
      // The accent is the text colour here (white): the icon takes the bubble's own colour.
      onAccent = container,
      markup = MarkupColors(
        link = content,
        mention = content,
        mentionMe = content,
        mentionMeBackground = content.copy(alpha = OWN_HIGHLIGHT_ALPHA),
        codeBackground = content.copy(alpha = OWN_HIGHLIGHT_ALPHA),
        surface = container,
      ),
    )
  } else {
    BubbleColors(
      container = scheme.surfaceContainerHighest,
      content = scheme.onSurface,
      muted = scheme.onSurfaceVariant,
      accent = scheme.primary,
      onAccent = scheme.onPrimary,
      markup = MarkupColors(
        link = scheme.primary,
        mention = scheme.primary,
        mentionMe = extra.mentionText,
        mentionMeBackground = extra.mentionBackground,
        codeBackground = scheme.onSurface.copy(alpha = CODE_BACKGROUND_ALPHA),
        surface = scheme.surfaceContainerHighest,
      ),
    )
  }
}

private const val OWN_BUBBLE_DARKEN = 0.35f
private const val OWN_MUTED_ALPHA = 0.75f
private const val OWN_HIGHLIGHT_ALPHA = 0.18f
private const val CODE_BACKGROUND_ALPHA = 0.08f

@OptIn(ExperimentalFoundationApi::class, ExperimentalLayoutApi::class)
@Composable
private fun MessageRow(
  viewModel: MainViewModel,
  entry: FeedItem.Entry,
  maybeExtras: MessageExtras?,
  extras: Map<String, MessageExtras>,
  snapshot: ChatSnapshot?,
  look: FeedLook,
  onOpenThread: ((String) -> Unit)?,
  onOpenFile: (FileInfo) -> Unit,
  onOpenPicture: (PictureTarget) -> Unit,
  onLongPress: () -> Unit,
  onLongPressImage: (FileInfo) -> Unit,
  maybeOnReply: ((Message) -> Unit)?,
  isHighlighted: Boolean,
  onOpenPermalink: (String) -> Unit,
  onOpenConversation: (String) -> Unit,
  canReact: Boolean,
  maybeOnStartSelect: (() -> Unit)? = null,
) {
  val message = entry.message
  message.maybeCall?.let { call ->
    val conversationName = snapshot?.conversation(message.conversation)?.name.orEmpty()
    CallTileRow(
      call = call,
      starterName = snapshot?.user(message.author)?.displayName.orEmpty(),
      sentAt = message.sentAt,
      isChannel = snapshot?.conversation(message.conversation)?.let { !it.isDirect } == true,
      onJoin = { viewModel.startCall(message.conversation, conversationName) },
    )
    return
  }
  val maybeSystemLine = systemLine(message, maybeExtras) { snapshot?.user(it)?.displayName.orEmpty() }
  if (maybeSystemLine != null) {
    // Joins, renames, who added whom: a quiet centred line in the desktop and web wording (#769).
    Text(
      maybeSystemLine.localizedText(),
      style = MaterialTheme.typography.labelMedium,
      fontStyle = FontStyle.Italic,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      textAlign = TextAlign.Center,
      modifier = Modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 6.dp),
    )
    // The room a call moved into, where its summary lands (issue #1290).
    (maybeSystemLine as? SystemLine.CallMoved)?.maybeRoomId?.let { room ->
      TextButton(
        onClick = { onOpenConversation(room) },
        modifier = Modifier.fillMaxWidth().wrapContentWidth(Alignment.CenterHorizontally),
      ) {
        Text(stringResource(R.string.event_call_moved_open), style = MaterialTheme.typography.labelMedium)
      }
    }
    return
  }
  val haptics = LocalHapticFeedback.current
  val isMine = message.author == snapshot?.me?.id
  val replyLabel = stringResource(R.string.action_reply)
  val reactLabel = stringResource(R.string.react_quick, QUICK_REACTION)
  val moreLabel = stringResource(R.string.more)
  val selectLabel = stringResource(R.string.action_select)
  val showsSender = look.showsSenders && !isMine
  val maybeAuthor = snapshot?.user(message.author)
  // The bubble and the avatar share a row; reactions and the thread link go below, in line with the bubble.
  val indent = when {
    showsSender -> AVATAR_SIZE + AVATAR_GAP
    isMine -> 0.dp
    else -> 4.dp
  }
  val alignment = if (isMine) Alignment.End else Alignment.Start
  val reactQuickly: () -> Unit = {
    haptics.performHapticFeedback(HapticFeedbackType.Confirm)
    viewModel.act(ChatActions.react(message.conversation, message.id, QUICK_REACTION))
  }
  // The gesture detector below outlives a recomposition: it calls the latest of these.
  val currentReactQuickly by rememberUpdatedState(reactQuickly)
  val currentOnLongPress by rememberUpdatedState(onLongPress)
  // Not readable yet (issue #888): no reactions, replies or actions until it is.
  val isPlaceholder = message.maybePlaceholder != null
  val rowModifier = Modifier
    .fillMaxWidth()
    .background(
      animateColorAsState(
        if (isHighlighted) MaterialTheme.colorScheme.primaryContainer else Color.Transparent,
        label = "highlight",
      ).value,
    )
    // Gestures without a click action: TalkBack would offer a "double tap" that does nothing; its
    // actions are the custom ones below (A11y #2285).
    .pointerInput(isPlaceholder, canReact) {
      detectTapGestures(
        // Without the right to react, a tap doesn't wait to tell a double tap apart either.
        onDoubleTap = if (canReact && !isPlaceholder) { _ -> currentReactQuickly() } else null,
        onLongPress = if (isPlaceholder) null else { _ ->
          // A long-press on a link in the text opens the link's own menu (#2048), not the message's.
          if (!LinkPress.isActive) {
            haptics.performHapticFeedback(HapticFeedbackType.LongPress)
            currentOnLongPress()
          }
        },
      )
    }
    .semantics {
      if (isPlaceholder) return@semantics
      customActions = listOfNotNull(
        maybeOnReply?.let { reply -> CustomAccessibilityAction(replyLabel) { reply(message); true } },
        CustomAccessibilityAction(reactLabel) { reactQuickly(); true }.takeIf { canReact },
        CustomAccessibilityAction(moreLabel) { onLongPress(); true },
        maybeOnStartSelect?.let { start -> CustomAccessibilityAction(selectLabel) { start(); true } },
      )
    }
  // The long-press menu has every reaction; the pill after the reactions opens it too.
  val maybeOnAddReaction = onLongPress.takeIf { canReact && !isPlaceholder }
  if (look.isList) {
    ListMessageRow(
      viewModel, entry, maybeExtras, extras, snapshot, look, isMine, onOpenThread, onOpenFile, onOpenPicture,
      onLongPressImage, onOpenPermalink, canReact, maybeOnAddReaction, rowModifier,
    )
    return
  }
  Column(
    rowModifier.padding(start = 8.dp, end = 8.dp, top = if (entry.isContinuation) 2.dp else 8.dp, bottom = 2.dp),
    horizontalAlignment = alignment,
  ) {
    Row(verticalAlignment = Alignment.Bottom) {
      if (showsSender) {
        // The avatar sits by the group's last bubble; the others keep its room so bubbles line up.
        Box(Modifier.size(AVATAR_SIZE)) {
          if (entry.isGroupEnd) {
            SenderAvatar(maybeAuthor, message.maybeSource?.name ?: snapshot?.name(message.author).orEmpty(), message)
          }
        }
        Spacer(Modifier.width(AVATAR_GAP))
      } else if (!isMine) {
        Spacer(Modifier.width(indent))
      }
      Box(Modifier.widthIn(max = look.bubbleMax)) {
        Bubble(
          viewModel = viewModel,
          entry = entry,
          maybeExtras = maybeExtras,
          extras = extras,
          snapshot = snapshot,
          look = look,
          isMine = isMine,
          showsName = showsSender && !entry.isContinuation,
          canVote = canReact,
          onOpenFile = onOpenFile,
          onOpenPicture = onOpenPicture,
          onLongPressImage = onLongPressImage,
          onOpenPermalink = onOpenPermalink,
        )
      }
    }
    Column(Modifier.padding(start = indent).widthIn(max = look.bubbleMax), horizontalAlignment = alignment) {
      BelowBubble(viewModel, message, maybeExtras, onOpenThread, canReact, snapshot, maybeOnAddReaction)
    }
  }
}

/**
 * A message in the list layout (#1488): the sender's avatar, name and time on one line at the
 * start of a group, the message below without a bubble, everything on the left.
 */
@Composable
private fun ListMessageRow(
  viewModel: MainViewModel,
  entry: FeedItem.Entry,
  maybeExtras: MessageExtras?,
  extras: Map<String, MessageExtras>,
  snapshot: ChatSnapshot?,
  look: FeedLook,
  isMine: Boolean,
  onOpenThread: ((String) -> Unit)?,
  onOpenFile: (FileInfo) -> Unit,
  onOpenPicture: (PictureTarget) -> Unit,
  onLongPressImage: (FileInfo) -> Unit,
  onOpenPermalink: (String) -> Unit,
  canReact: Boolean,
  maybeOnAddReaction: (() -> Unit)?,
  modifier: Modifier,
) {
  val message = entry.message
  val maybeAuthor = snapshot?.user(message.author)
  // A source's name always says it's a bot.
  val name = message.maybeSource?.let { stringResource(R.string.source_sender, it.name) }
    ?: snapshot?.name(message.author).orEmpty()
  Row(
    modifier.padding(
      start = look.paddingH,
      end = look.paddingH,
      top = if (entry.isContinuation) if (look.isCompact) 0.dp else 2.dp else look.groupGap,
      bottom = 2.dp,
    ),
  ) {
    Box(Modifier.width(look.avatarSize)) {
      if (!entry.isContinuation) SenderAvatar(maybeAuthor, snapshot?.name(message.author).orEmpty(), message, look.avatarSize)
    }
    Spacer(Modifier.width(look.avatarGap))
    Column(Modifier.weight(1f)) {
      if (!entry.isContinuation) SenderLine(name, message.sentAt, nameColor(maybeAuthor))
      Box(Modifier.widthIn(max = look.bubbleMax)) {
        Bubble(
          viewModel = viewModel,
          entry = entry,
          maybeExtras = maybeExtras,
          extras = extras,
          snapshot = snapshot,
          look = look,
          isMine = isMine,
          showsName = false,
          canVote = canReact,
          onOpenFile = onOpenFile,
          onOpenPicture = onOpenPicture,
          onLongPressImage = onLongPressImage,
          onOpenPermalink = onOpenPermalink,
        )
      }
      BelowBubble(viewModel, message, maybeExtras, onOpenThread, canReact, snapshot, maybeOnAddReaction)
    }
  }
}

/** The name in bold and the time after it, on one line. */
@Composable
private fun SenderLine(name: String, sentAt: Long, color: Color) {
  val context = LocalContext.current
  Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
    Text(
      name,
      style = MaterialTheme.typography.titleSmall,
      fontWeight = FontWeight.Bold,
      color = color,
      maxLines = 1,
      overflow = TextOverflow.Ellipsis,
      modifier = Modifier.weight(1f, fill = false),
    )
    Text(
      DateUtils.formatDateTime(context, sentAt, DateUtils.FORMAT_SHOW_TIME),
      style = MaterialTheme.typography.labelSmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      maxLines = 1,
    )
  }
}

/** The bubble itself: name, forward and reply headers, body, attachments and the time. */
@Composable
private fun Bubble(
  viewModel: MainViewModel,
  entry: FeedItem.Entry,
  maybeExtras: MessageExtras?,
  extras: Map<String, MessageExtras>,
  snapshot: ChatSnapshot?,
  look: FeedLook,
  isMine: Boolean,
  showsName: Boolean,
  /** Votes in a poll are taken here (#205): the same right as reacting. */
  canVote: Boolean,
  onOpenFile: (FileInfo) -> Unit,
  onOpenPicture: (PictureTarget) -> Unit,
  onLongPressImage: (FileInfo) -> Unit,
  onOpenPermalink: (String) -> Unit,
) {
  val message = entry.message
  // The list has no bubble: the text sits on the feed in the others' colours, mine included.
  val colors = if (look.isList) bubbleColors(isMine = false).withContainer(Color.Transparent) else bubbleColors(isMine)
  val corners = bubbleCorners(isMine, entry.isContinuation, entry.isGroupEnd)
  // Without a bubble there is no corner to round: it would cut the first and last letters.
  val shape = if (look.isList) {
    RectangleShape
  } else {
    RoundedCornerShape(corners.topStart, corners.topEnd, corners.bottomEnd, corners.bottomStart)
  }
  val files = maybeExtras?.files.orEmpty()
  // A picture going up whose thumbnail isn't made yet still takes its place in the album, so the
  // message doesn't show file rows until the thumbnails come.
  val images = files.filter { it.showsAsPicture }
  val videos = files.filter { it.isVideo && it.maybeThumbnail != null }
  val others = files - images.toSet() - videos.toSet()
  val isDeleted = maybeExtras?.isDeleted == true
  val hasText = !isDeleted && message.body.isNotBlank() && !isOnlyFileLabel(message.body, maybeExtras)
  val hasTransfers = files.any { it.transfer.isCancellable || it.transfer.state == "upload_failed" }
  val isPicturesOnly = images.isNotEmpty() && !isDeleted && !hasText && !showsName && others.isEmpty() && videos.isEmpty() &&
    message.maybePlaceholder == null && !hasTransfers && maybeExtras?.maybeReply == null &&
    maybeExtras?.maybeForwarded == null && maybeExtras?.maybeLinkPreview == null
  val maybeSticker = message.maybeSticker
  val isSticker = maybeSticker != null && !isDeleted && message.maybePlaceholder == null &&
    maybeExtras?.maybeReply == null && maybeExtras?.maybeForwarded == null
  if (isSticker) {
    // A sticker needs no bubble either (#2132): the picture stands on the feed, the time below it.
    StickerOnly(maybeSticker, message, maybeExtras, snapshot, isMine, showsName, isAtEnd = isMine && !look.isList)
    return
  }
  if (isPicturesOnly) {
    // Pictures alone need no coloured frame around them: the picture is the bubble, with the time on it.
    PicturesOnly(images, look, maybeExtras, message, isMine, onOpenFile, onLongPressImage)
    return
  }
  // Short text: the time sits on the text's line instead of a line of its own (the list has it
  // next to the name).
  val isTextOnly = !look.isList && hasText && others.isEmpty() && maybeExtras?.maybeLinkPreview == null && !hasTransfers && message.maybePlaceholder == null &&
    message.maybePoll == null
  Surface(color = colors.container, contentColor = colors.content, shape = shape) {
    val mediaPadding = if (look.isList) 0.dp else BUBBLE_MEDIA_PADDING
    Column(Modifier.padding(mediaPadding)) {
      val textPadding = Modifier.padding(horizontal = if (look.isList) 0.dp else BUBBLE_TEXT_PADDING_H - BUBBLE_MEDIA_PADDING)
      if (showsName) {
        Text(
          // A source's name always says it's a bot.
          message.maybeSource?.let { stringResource(R.string.source_sender, it.name) }
            ?: snapshot?.name(message.author).orEmpty(),
          style = MaterialTheme.typography.titleSmall,
          color = nameColor(snapshot?.user(message.author)),
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = textPadding.padding(top = 4.dp),
        )
      }
      maybeExtras?.maybeForwarded?.let { forwarded ->
        Text(
          stringResource(R.string.forwarded_from, forwarded.authorName),
          style = MaterialTheme.typography.labelSmall,
          fontStyle = FontStyle.Italic,
          color = colors.muted,
          modifier = textPadding.padding(top = 4.dp),
        )
      }
      maybeExtras?.maybeReply?.let { reply ->
        ReplyQuote(reply, message.conversation, snapshot, extras, colors, onOpenPicture, Modifier.padding(top = 2.dp).fillMaxWidth())
      }
      // While the files go up, one control for all of them (Signal-style): a pill in the corner of
      // the pictures (or the first video), or a row under documents.
      val maybeUpload = if (isDeleted) null else UploadPill.of(files)
      val hasMedia = !isDeleted && (images.isNotEmpty() || videos.isNotEmpty())
      if (images.isNotEmpty() && !isDeleted) {
        Box(Modifier.padding(top = if (showsName || maybeExtras?.maybeReply != null) 4.dp else 0.dp)) {
          if (images.size >= 2) ImageGrid(images, look.bubbleMax, onOpenFile, onLongPressImage) else ImagePreview(images.first(), look.bubbleMax, onOpenFile)
          maybeUpload?.let { UploadControl(viewModel, files, it, colors, isOnMedia = true, Modifier.align(Alignment.TopStart)) }
        }
      }
      if (!isDeleted) {
        videos.forEachIndexed { index, file ->
          Box(Modifier.padding(top = 4.dp)) {
            VideoPreview(file, look.bubbleMax, onOpenFile)
            if (index == 0 && images.isEmpty()) {
              maybeUpload?.let { UploadControl(viewModel, files, it, colors, isOnMedia = true, Modifier.align(Alignment.TopStart)) }
            }
          }
        }
      }
      Column(textPadding.padding(top = if (look.isList) 2.dp else BUBBLE_TEXT_PADDING_V - BUBBLE_MEDIA_PADDING)) {
        when {
          message.maybePlaceholder != null -> PlaceholderLine(message.maybePlaceholder, colors)
          isDeleted -> Text(
            stringResource(R.string.message_deleted),
            style = MaterialTheme.typography.bodyLarge,
            fontStyle = FontStyle.Italic,
            color = colors.muted,
          )
          message.maybePoll != null -> PollCard(
            viewModel = viewModel,
            message = message,
            poll = message.maybePoll,
            canVote = canVote,
            colors = PollColors(colors.content, colors.muted, colors.accent),
            nameOf = { snapshot?.name(it).orEmpty() },
          )
          isTextOnly && images.isEmpty() && videos.isEmpty() -> TextWithTime(
            body = { MessageBody(message.body, colors.content, colors.markup, look.names.forMessage(message), onOpenPermalink, customEmoji = message.customEmoji) },
            time = { Footer(message, maybeExtras, colors, isMine) },
          )
          hasText -> MessageBody(message.body, colors.content, colors.markup, look.names.forMessage(message), onOpenPermalink, customEmoji = message.customEmoji)
        }
        if (!isDeleted) {
          others.forEach { file ->
            if (file.isVoice) {
              VoiceCard(viewModel, file, maybeExtras?.isVoiceUnplayed == true, colors.content, colors.muted, colors.accent, colors.onAccent)
            } else {
              FileCard(file, colors, onOpenFile)
            }
          }
          maybeExtras?.maybeLinkPreview?.let { LinkPreviewCard(it, colors) }
        }
        if (!hasMedia) maybeUpload?.let { UploadControl(viewModel, files, it, colors, isOnMedia = false, Modifier.padding(top = 4.dp)) }
        // A file that failed for good: the message went out without it, or waits unsent (#2820).
        if (!isDeleted) {
          files.filter { it.transfer.state == "upload_failed" }.forEach { file ->
            Text(uploadFailureText(file, isNamed = files.size > 1), color = colors.content, style = MaterialTheme.typography.labelSmall)
          }
        }
        when {
          // The time is next to the name; only markers and the own message's state are left.
          look.isList -> if (hasFooterMarks(message, maybeExtras, isMine)) Footer(message, maybeExtras, colors, isMine, showsTime = false)
          !(isTextOnly && images.isEmpty() && videos.isEmpty()) -> Footer(message, maybeExtras, colors, isMine, Modifier.align(Alignment.End))
        }
      }
    }
  }
}

/** Why an own file did not go up; one over the limit names it. [isNamed]: which of several files it is. */
@Composable
private fun uploadFailureText(file: FileInfo, isNamed: Boolean): String {
  val maybeLimit = file.transfer.maybeLimitBytes
  val reason = when (file.transfer.reason) {
    "too_large" ->
      if (maybeLimit == null) stringResource(R.string.file_upload_too_large)
      else stringResource(R.string.file_upload_too_large_limit, Formatter.formatShortFileSize(LocalContext.current, maybeLimit))
    "local_file" -> stringResource(R.string.file_upload_unreadable)
    "missing" -> stringResource(R.string.file_upload_missing)
    else -> stringResource(R.string.file_upload_failed)
  }
  return if (isNamed) stringResource(R.string.file_upload_failed_named, file.fileName, reason) else reason
}

/**
 * A one-line text with the time at the end of the same line, as in the common messengers; a text
 * of several lines, or one the time doesn't fit next to, gets the time below it, at the end.
 */
@Composable
private fun TextWithTime(body: @Composable () -> Unit, time: @Composable () -> Unit) {
  val lineHeight = with(LocalDensity.current) { MaterialTheme.typography.bodyLarge.lineHeight.toPx() }
  val gap = with(LocalDensity.current) { 8.dp.roundToPx() }
  Layout(content = {
    body()
    time()
  }) { measurables, constraints ->
    val loose = constraints.copy(minWidth = 0)
    val text = measurables[0].measure(loose)
    val footer = measurables[1].measure(loose)
    val isOneLine = text.height < lineHeight * 1.5f
    val sideBySide = text.width + gap + footer.width
    if (isOneLine && sideBySide <= constraints.maxWidth) {
      val height = maxOf(text.height, footer.height)
      layout(maxOf(sideBySide, constraints.minWidth), height) {
        text.placeRelative(0, (height - text.height) / 2)
        footer.placeRelative(sideBySide - footer.width, height - footer.height)
      }
    } else {
      val width = maxOf(text.width, footer.width, constraints.minWidth)
      layout(width, text.height + footer.height) {
        text.placeRelative(0, 0)
        footer.placeRelative(width - footer.width, text.height)
      }
    }
  }
}

/** Pictures without text: no bubble around them, the time on a dark pill in the corner. */
@Composable
private fun PicturesOnly(
  images: List<FileInfo>,
  look: FeedLook,
  maybeExtras: MessageExtras?,
  message: Message,
  isMine: Boolean,
  onOpenFile: (FileInfo) -> Unit,
  onLongPressImage: (FileInfo) -> Unit,
) {
  val onPicture = Color.White
  val overlay = BubbleColors(
    container = Color.Transparent,
    content = onPicture,
    muted = onPicture.copy(alpha = 0.85f),
    accent = onPicture,
    onAccent = Color.Black,
    markup = MarkupColors(link = onPicture, mention = onPicture, mentionMe = onPicture, mentionMeBackground = Color.Transparent, codeBackground = Color.Transparent),
  )
  Box {
    if (images.size >= 2) ImageGrid(images, look.bubbleMax, onOpenFile, onLongPressImage) else ImagePreview(images.first(), look.bubbleMax, onOpenFile)
    Footer(
      message,
      maybeExtras,
      overlay,
      isMine,
      Modifier
        .align(Alignment.BottomEnd)
        .padding(6.dp)
        .background(Color.Black.copy(alpha = PICTURE_TIME_SCRIM), RoundedCornerShape(10.dp))
        .padding(horizontal = 6.dp),
    )
  }
}

private const val PICTURE_TIME_SCRIM = 0.45f

/**
 * A sticker message (#2132): the picture at most [STICKER_MAX] on its longer side, aspect kept, its
 * alt text for TalkBack. Until this device holds the picture the fallback text stands in its place.
 */
@Composable
private fun StickerOnly(
  sticker: StickerRef,
  message: Message,
  maybeExtras: MessageExtras?,
  snapshot: ChatSnapshot?,
  isMine: Boolean,
  showsName: Boolean,
  /** Own messages in bubbles sit on the end side; the list has everything on the start side. */
  isAtEnd: Boolean,
) {
  val colors = bubbleColors(isMine = false).withContainer(Color.Transparent)
  Column(horizontalAlignment = if (isAtEnd) Alignment.End else Alignment.Start) {
    if (showsName) {
      Text(
        message.maybeSource?.let { stringResource(R.string.source_sender, it.name) }
          ?: snapshot?.name(message.author).orEmpty(),
        style = MaterialTheme.typography.titleSmall,
        color = nameColor(snapshot?.user(message.author)),
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.padding(bottom = 2.dp),
      )
    }
    StickerPicture(
      sticker.sha256,
      sticker.alt,
      Modifier.sizeIn(maxWidth = STICKER_MAX, maxHeight = STICKER_MAX),
      fallback = {
        Text(
          message.body,
          style = MaterialTheme.typography.bodyLarge,
          fontStyle = FontStyle.Italic,
          color = colors.muted,
        )
      },
    )
    Footer(message, maybeExtras, colors, isMine)
  }
}

private val STICKER_MAX = 160.dp

/**
 * What a placeholder bubble says (issue #888): waiting with a clock, not available with a lock,
 * failed with a warning, or that it has no content (#2820). The clock is still: a row may wait for days, and nothing animates while
 * the app idles.
 */
@Composable
private fun PlaceholderLine(placeholder: String, colors: BubbleColors) {
  val (text, maybeIcon) = when (placeholder) {
    "waiting" -> stringResource(R.string.message_placeholder_waiting) to painterResource(R.drawable.ic_schedule)
    "failed" -> stringResource(R.string.message_placeholder_failed) to painterResource(R.drawable.ic_warning)
    "empty" -> stringResource(R.string.message_placeholder_empty) to null
    else -> stringResource(R.string.message_placeholder_not_available) to rememberVectorPainter(Icons.Outlined.Lock)
  }
  Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
    maybeIcon?.let { Icon(it, contentDescription = null, tint = colors.muted, modifier = Modifier.size(16.dp)) }
    Text(text, style = MaterialTheme.typography.bodyLarge, fontStyle = FontStyle.Italic, color = colors.muted)
  }
}

/**
 * Reactions, read confirmations, "not sent" and the thread link, under the bubble. Without the
 * right to react, the reactions stay readable but don't toggle (issue #758).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun BelowBubble(
  viewModel: MainViewModel,
  message: Message,
  maybeExtras: MessageExtras?,
  onOpenThread: ((String) -> Unit)?,
  canReact: Boolean,
  snapshot: ChatSnapshot?,
  maybeOnAddReaction: (() -> Unit)? = null,
) {
  val haptics = LocalHapticFeedback.current
  // Refused: "not sent" with what to do. Waiting longer than a blip: why (issue #2535).
  val maybeSendWait = maybeExtras?.sendWait
  when {
    SendState.shown(message, maybeExtras) == SendState.Failed -> NotSentLine(viewModel, message)
    maybeSendWait != null && message.isPending -> SendWaitLine(maybeSendWait)
  }
  // Reactions on screen before this composition: one added while the message is shown pops in,
  // ones already there when it scrolls into view don't (#302).
  val shownReactions = remember(message.id) { ShownReactions() }
  if (message.reactions.isNotEmpty()) {
    FlowRow(
      horizontalArrangement = Arrangement.spacedBy(4.dp),
      verticalArrangement = Arrangement.spacedBy(4.dp),
      modifier = Modifier.padding(top = 2.dp),
    ) {
      for (reaction in message.reactions) {
        // Keyed, so a pill keeps its pop state when another reaction is added before it.
        key(reaction.emoji) {
          val people = reactionPeople(reaction) { snapshot?.user(it)?.displayName }
          ReactionPill(
            reaction.emoji,
            reaction.maybeCustom,
            reaction.count,
            reaction.reactedByMe,
            isEnabled = canReact,
            people = people,
            popsOnEnter = shownReactions.isComposed && reaction.emoji !in shownReactions.emojis,
          ) {
            haptics.performHapticFeedback(HapticFeedbackType.Confirm)
            viewModel.act(ChatActions.react(message.conversation, message.id, reaction.emoji))
          }
        }
      }
      maybeOnAddReaction?.let { AddReactionPill(it) }
    }
  }
  SideEffect { shownReactions.record(message.reactions.map { it.emoji }) }
  if (maybeExtras?.wantsAcknowledgement == true) {
    val count = maybeExtras.acknowledgedBy.size
    Text(
      pluralStringResource(R.plurals.acknowledged_by, count, count),
      style = MaterialTheme.typography.labelSmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.padding(horizontal = 4.dp, vertical = 2.dp),
    )
  }
  if (onOpenThread != null && message.replyCount > 0) {
    Text(
      pluralStringResource(R.plurals.replies, message.replyCount, message.replyCount),
      color = MaterialTheme.colorScheme.primary,
      style = MaterialTheme.typography.labelLarge,
      modifier = Modifier
        .minimumInteractiveComponentSize()
        .clip(RoundedCornerShape(8.dp))
        .clickable(role = Role.Button) { onOpenThread(message.id) }
        .padding(horizontal = 4.dp, vertical = 6.dp),
    )
  }
}

/** The reactions [BelowBubble] has shown for one message, read while composing only (not state). */
private class ShownReactions {
  var isComposed = false
    private set
  val emojis = HashSet<String>()

  fun record(shown: List<String>) {
    isComposed = true
    emojis.clear()
    emojis.addAll(shown)
  }
}

/** After the reactions: one more, from the message's menu with every reaction (#1488). */
@Composable
private fun AddReactionPill(onClick: () -> Unit) {
  val scheme = MaterialTheme.colorScheme
  Surface(
    onClick = onClick,
    shape = CircleShape,
    color = scheme.surfaceContainerHigh,
    border = BorderStroke(1.dp, scheme.outlineVariant),
    modifier = Modifier.minimumInteractiveComponentSize(),
  ) {
    Icon(
      painterResource(R.drawable.ic_face),
      contentDescription = stringResource(R.string.react_add),
      tint = scheme.onSurfaceVariant,
      modifier = Modifier.padding(horizontal = 10.dp, vertical = 3.dp).size(16.dp),
    )
  }
}

/**
 * One reaction: the emoji and how many, outlined in the accent when the user is among them. A tap
 * toggles it; a long press lists who reacted (issue #2176). Screen readers hear the names too.
 */
@OptIn(ExperimentalFoundationApi::class, ExperimentalMaterial3Api::class)
@Composable
private fun ReactionPill(
  emoji: String,
  maybeCustom: CustomEmojiRef?,
  count: Int,
  isMine: Boolean,
  isEnabled: Boolean,
  people: ReactionPeople,
  popsOnEnter: Boolean,
  onClick: () -> Unit,
) {
  val scheme = MaterialTheme.colorScheme
  val contentColor = if (isMine) scheme.onPrimaryContainer else scheme.onSurfaceVariant
  val haptics = LocalHapticFeedback.current
  var showsPeople by remember { mutableStateOf(false) }
  val you = stringResource(R.string.reaction_you)
  val names = listOfNotNull(you.takeIf { people.hasMe }) + people.others
  val description = if (names.isEmpty()) {
    pluralStringResource(R.plurals.reaction_description_count, count, emoji, count)
  } else {
    stringResource(R.string.reaction_description_names, emoji, android.icu.text.ListFormatter.getInstance().format(names + listOfNotNull(
      pluralStringResource(R.plurals.reaction_more_people, people.unnamed, people.unnamed).takeIf { people.unnamed > 0 },
    )))
  }
  Surface(
    shape = CircleShape,
    color = if (isMine) scheme.primaryContainer else scheme.surfaceContainerHigh,
    border = BorderStroke(1.dp, if (isMine) scheme.primary else scheme.outlineVariant),
    modifier = Modifier
      // The count or the own reaction changing pops the pill, as `motion-pop` does on the web.
      .popOnChange(count to isMine, popsOnEnter)
      // The pill stays small; its touch target is 48 dp (A11y #2285).
      .minimumInteractiveComponentSize()
      .clip(CircleShape)
      .combinedClickable(
        onClick = { if (isEnabled) onClick() },
        onLongClick = {
          haptics.performHapticFeedback(HapticFeedbackType.LongPress)
          showsPeople = true
        },
        onLongClickLabel = stringResource(R.string.reaction_show_people),
      )
      .semantics { contentDescription = description },
  ) {
    if (maybeCustom == null) {
      Text(
        "$emoji $count",
        style = MaterialTheme.typography.labelMedium,
        color = contentColor,
        modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
      )
    } else {
      // A workspace emoji (#207): its picture at text size, the name while the device lacks it.
      val name = ":${maybeCustom.shortcode}:"
      Row(
        Modifier.padding(horizontal = 8.dp, vertical = 3.dp).semantics(mergeDescendants = true) { contentDescription = "$name $count" },
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        CustomEmojiPicture(
          maybeCustom.sha256,
          name,
          Modifier.size(REACTION_PICTURE),
          fallback = { Text(name, style = MaterialTheme.typography.labelMedium, color = contentColor) },
        )
        Text(count.toString(), style = MaterialTheme.typography.labelMedium, color = contentColor)
      }
    }
  }
  if (showsPeople) {
    ModalBottomSheet(onDismissRequest = { showsPeople = false }) {
      Column(
        Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 24.dp).padding(bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        Text(description, style = MaterialTheme.typography.titleMedium)
        LazyColumn(Modifier.heightIn(max = 360.dp)) {
          items(names) { name -> Text(name, Modifier.padding(vertical = 6.dp), style = MaterialTheme.typography.bodyLarge) }
          if (people.unnamed > 0) {
            item {
              Text(
                pluralStringResource(R.plurals.reaction_more_people_line, people.unnamed, people.unnamed),
                Modifier.padding(vertical = 6.dp),
                style = MaterialTheme.typography.bodyMedium,
                color = scheme.onSurfaceVariant,
              )
            }
          }
        }
      }
    }
  }
}

/** A workspace emoji's picture in a reaction: the label's line height and a little more. */
private val REACTION_PICTURE = 18.dp

/** Bottom-right inside the bubble: markers, "edited", the time and, for own messages, the state. */
@Composable
private fun Footer(
  message: Message,
  maybeExtras: MessageExtras?,
  colors: BubbleColors,
  isMine: Boolean,
  modifier: Modifier = Modifier,
  showsTime: Boolean = true,
) {
  val context = LocalContext.current
  Row(
    modifier.padding(top = 2.dp, bottom = 2.dp),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(4.dp),
  ) {
    if (maybeExtras?.isPinned == true) {
      Icon(
        painterResource(R.drawable.ic_push_pin),
        contentDescription = stringResource(R.string.message_pinned),
        tint = colors.muted,
        modifier = Modifier.size(12.dp),
      )
    }
    when (maybeExtras?.priority) {
      "urgent" -> FooterLabel(stringResource(R.string.priority_urgent), if (isMine) colors.content else MaterialTheme.colorScheme.error, isBold = true)
      "important" -> FooterLabel(stringResource(R.string.priority_important), if (isMine) colors.content else MaterialTheme.colorScheme.tertiary, isBold = true)
    }
    if (message.isEdited) FooterLabel(stringResource(R.string.edited), colors.muted)
    if (showsTime) FooterLabel(DateUtils.formatDateTime(context, message.sentAt, DateUtils.FORMAT_SHOW_TIME), colors.muted)
    // The state the core decided (issue #2536), mapped to its icon only.
    if (isMine) {
      when (SendState.shown(message, maybeExtras)) {
        SendState.Queued -> Icon(
          painterResource(R.drawable.ic_schedule),
          contentDescription = stringResource(R.string.pending),
          tint = colors.muted,
          modifier = Modifier.size(14.dp),
        )
        // Refused: "not sent" below says what to do.
        SendState.Failed -> Icon(
          painterResource(R.drawable.ic_warning),
          contentDescription = stringResource(R.string.not_sent),
          tint = colors.content,
          modifier = Modifier.size(14.dp),
        )
        // The other member of the DM read it: two ticks at the bubble's full text colour, where the
        // single "sent" tick is muted (desktop and web: two accent ticks, #769).
        SendState.Read -> Icon(
          painterResource(R.drawable.ic_done_all),
          contentDescription = stringResource(R.string.message_read),
          tint = colors.content,
          modifier = Modifier.size(14.dp),
        )
        // A device of every other member has it: two muted ticks (issue #598).
        SendState.Delivered -> Icon(
          painterResource(R.drawable.ic_done_all),
          contentDescription = stringResource(R.string.message_delivered),
          tint = colors.muted,
          modifier = Modifier.size(14.dp),
        )
        SendState.Sent -> Icon(Icons.Filled.Done, contentDescription = stringResource(R.string.message_sent), tint = colors.muted, modifier = Modifier.size(14.dp))
      }
    }
  }
}

/**
 * Whether the list's footer has anything to say: pinned, priority, edited, or an own message that
 * is still sending, failed, was delivered or read. The plain "sent" tick alone isn't worth a line.
 */
private fun hasFooterMarks(message: Message, maybeExtras: MessageExtras?, isMine: Boolean): Boolean =
  (isMine && SendState.shown(message, maybeExtras).isWorthALine) || message.isEdited || maybeExtras?.isPinned == true || maybeExtras?.priority == "urgent" || maybeExtras?.priority == "important"

@Composable
private fun FooterLabel(text: String, color: Color, isBold: Boolean = false) {
  Text(
    text,
    style = MaterialTheme.typography.labelSmall,
    color = color,
    fontWeight = if (isBold) FontWeight.Bold else null,
    maxLines = 1,
  )
}

/** A sender's name in their own colour (the hue the core gives every user), readable in both themes. */
@Composable
private fun nameColor(maybeUser: User?): Color {
  val hue = (maybeUser?.avatarHue ?: 0).mod(360).toFloat()
  return Color.hsl(hue, NAME_SATURATION, if (isSystemInDarkTheme()) NAME_LIGHTNESS_DARK else NAME_LIGHTNESS_LIGHT)
}

/** A round avatar: the sender's picture, or their initial on their hue. */
@Composable
private fun SenderAvatar(maybeUser: User?, name: String, message: Message, size: Dp = AVATAR_SIZE) {
  val account: @Composable () -> Unit = {
    UserAvatar(maybeUser?.id, Modifier.size(size)) {
      Box(
        Modifier.size(size).background(avatarColorOfHue(maybeUser?.avatarHue ?: 0), CircleShape),
        contentAlignment = Alignment.Center,
      ) {
        Text(
          name.firstOrNull()?.uppercase() ?: "?",
          style = MaterialTheme.typography.labelLarge,
          color = Color.White,
          modifier = Modifier.clearAndSetSemantics {},
        )
      }
    }
  }
  val maybeSourcePicture = message.maybeSource?.maybePictureSha256
  val maybeOpenProfile = LocalOpenProfile.current
  val profileLabel = stringResource(R.string.profile_open, name)
  if (maybeSourcePicture != null) {
    SourceAvatar(message.conversation, maybeSourcePicture, Modifier.size(size), account)
  } else if (maybeUser != null && message.maybeSource == null && maybeOpenProfile != null) {
    // The avatar opens the person's profile (#2002); a bot's source has none.
    Box(Modifier.clip(CircleShape).clickable(role = Role.Button, onClickLabel = profileLabel) { maybeOpenProfile.byId(maybeUser.id) }) {
      account()
    }
  } else {
    account()
  }
}

private const val NAME_SATURATION = 0.55f
private const val NAME_LIGHTNESS_LIGHT = 0.38f
private const val NAME_LIGHTNESS_DARK = 0.72f

/** Inner padding of a bubble: media sit close to its edge, text has room. */
private val BUBBLE_MEDIA_PADDING = 3.dp
private val BUBBLE_TEXT_PADDING_H = 12.dp
private val BUBBLE_TEXT_PADDING_V = 6.dp

/** The core's body of a file message is the file names; with the file shown below, the body is noise. */
private fun isOnlyFileLabel(body: String, maybeExtras: MessageExtras?): Boolean {
  val files = maybeExtras?.files.orEmpty()
  return files.isNotEmpty() && body.trim() == files.joinToString(" ") { it.fileName }
}

/**
 * Why an own message waits in the outbox (issue #2535), under its bubble: muted, as the message
 * goes out by itself; only signing in again asks something of the user. Polite to TalkBack, which
 * reads it once it appears.
 */
@Composable
private fun SendWaitLine(wait: SendWait) {
  val text = stringResource(
    when (wait.reason) {
      "rate_limited" -> R.string.send_wait_rate_limited
      "server_unavailable" -> R.string.send_wait_server_unavailable
      "unreachable" -> R.string.send_wait_unreachable
      "sign_in_required" -> R.string.send_wait_sign_in
      else -> R.string.send_wait_other
    },
  )
  Row(
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(4.dp),
    modifier = Modifier
      .padding(horizontal = 4.dp, vertical = 2.dp)
      .semantics { liveRegion = LiveRegionMode.Polite },
  ) {
    Icon(
      painterResource(R.drawable.ic_schedule),
      contentDescription = null,
      tint = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.size(14.dp),
    )
    Text(
      text,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      style = MaterialTheme.typography.labelMedium,
    )
  }
}

/** An own message the server rejected: say so, and offer to send it again or drop it. */
@Composable
private fun NotSentLine(viewModel: MainViewModel, message: Message) {
  Row(verticalAlignment = Alignment.CenterVertically) {
    Text(
      stringResource(R.string.not_sent),
      color = MaterialTheme.colorScheme.error,
      style = MaterialTheme.typography.labelMedium,
      modifier = Modifier.weight(1f, fill = false),
    )
    TextButton(onClick = { viewModel.act(ChatActions.retrySend(message.conversation, message.id)) }) {
      Text(stringResource(R.string.not_sent_retry))
    }
    TextButton(onClick = { viewModel.act(ChatActions.discardUnsent(message.conversation, message.id)) }) {
      Text(stringResource(R.string.not_sent_delete), color = MaterialTheme.colorScheme.error)
    }
  }
}

/**
 * The one control of a message's upload, as on desktop and web: a ring for all its files with a
 * stop square that cancels them, and "Processing…" or "3.2 MB / 70 MB" next to it; "Try again" once
 * it stopped. Over pictures a translucent pill in their corner, under documents a row in the bubble.
 * The ring eases to each new value; with animations off in the system it jumps (Compose follows the
 * animator duration scale).
 */
@Composable
private fun UploadControl(
  viewModel: MainViewModel,
  files: List<FileInfo>,
  pill: UploadPill,
  colors: BubbleColors,
  isOnMedia: Boolean,
  modifier: Modifier,
) {
  val context = LocalContext.current
  val content = if (isOnMedia) Color.White else colors.content
  val background = if (isOnMedia) Color.Black.copy(alpha = UPLOAD_PILL_SCRIM) else colors.content.copy(alpha = QUOTE_BACKGROUND_ALPHA)
  val label = when (pill) {
    UploadPill.Processing -> stringResource(R.string.file_upload_processing)
    UploadPill.Retrying -> stringResource(R.string.file_upload_retrying)
    is UploadPill.Sending -> stringResource(
      R.string.file_upload_progress,
      Formatter.formatShortFileSize(context, pill.doneBytes),
      Formatter.formatShortFileSize(context, pill.totalBytes),
    )
    is UploadPill.Failed -> stringResource(if (pill.isStorageUnavailable) R.string.file_upload_storage_unavailable else R.string.file_upload_stalled)
  }
  Surface(color = background, contentColor = content, shape = CircleShape, modifier = modifier.padding(if (isOnMedia) 6.dp else 0.dp)) {
    Row(
      verticalAlignment = Alignment.CenterVertically,
      modifier = Modifier.heightIn(min = 36.dp).padding(start = 2.dp, end = if (pill is UploadPill.Failed) 2.dp else 12.dp),
    ) {
      if (pill is UploadPill.Failed) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          modifier = Modifier
            .clip(CircleShape)
            .clickable(role = Role.Button) { viewModel.act(ChatActions.retrySend(files.first().conversation, files.first().message)) }
            .semantics { stateDescription = label }
            .padding(start = 8.dp, end = 10.dp)
            .heightIn(min = 32.dp),
        ) {
          Icon(painterResource(R.drawable.ic_arrow_upward), contentDescription = null, modifier = Modifier.size(18.dp))
          Text(
            stringResource(R.string.retry),
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            modifier = Modifier.padding(start = 4.dp),
          )
        }
        IconButton(onClick = { viewModel.cancelMessageUpload(files.first().conversation, files.first().message) }, modifier = Modifier.size(32.dp)) {
          Icon(painterResource(R.drawable.ic_close), contentDescription = stringResource(R.string.file_cancel_upload), modifier = Modifier.size(16.dp))
        }
      } else {
        UploadStopRing(pill.maybeFraction, content) { viewModel.cancelMessageUpload(files.first().conversation, files.first().message) }
        Text(
          label,
          style = MaterialTheme.typography.labelMedium.copy(fontFeatureSettings = "tnum"),
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          modifier = Modifier.padding(start = 4.dp).semantics {
            // The bytes change many times a second and the ring has the progress: announce only
            // the changes of state (A11y #2285).
            if (pill !is UploadPill.Sending) liveRegion = LiveRegionMode.Polite
          },
        )
      }
    }
  }
}

/** The ring of an upload with a stop square in the middle; a tap cancels the message's upload. */
@Composable
private fun UploadStopRing(maybeFraction: Float?, color: Color, onCancel: () -> Unit) {
  val cancelLabel = stringResource(R.string.file_cancel_upload)
  Box(
    contentAlignment = Alignment.Center,
    modifier = Modifier
      .size(32.dp)
      .clip(CircleShape)
      .clickable(role = Role.Button, onClick = onCancel)
      .semantics { contentDescription = cancelLabel },
  ) {
    val ring = Modifier.size(26.dp)
    if (maybeFraction == null) {
      CircularProgressIndicator(ring, color = color, strokeWidth = 2.5.dp, trackColor = color.copy(alpha = UPLOAD_TRACK_ALPHA), strokeCap = StrokeCap.Round)
    } else {
      val shown by animateFloatAsState(maybeFraction, animationSpec = tween(UPLOAD_RING_MS), label = "upload ring")
      CircularProgressIndicator(
        progress = { shown },
        modifier = ring,
        color = color,
        strokeWidth = 2.5.dp,
        trackColor = color.copy(alpha = UPLOAD_TRACK_ALPHA),
        strokeCap = StrokeCap.Round,
        gapSize = 0.dp,
      )
    }
    Box(Modifier.size(9.dp).background(color, RoundedCornerShape(2.dp)))
  }
}

/** The upload pill's shade over a picture, its ring's track, and how long the ring eases to a value. */
private const val UPLOAD_PILL_SCRIM = 0.5f
private const val UPLOAD_TRACK_ALPHA = 0.3f
private const val UPLOAD_RING_MS = 300

/**
 * The quoted message at the top of a reply's bubble: an accent bar, the author in the accent, one
 * line of the text and, when the quoted message has a picture, its thumbnail.
 */
@Composable
private fun ReplyQuote(
  reply: ReplyPreview,
  conversation: String,
  snapshot: ChatSnapshot?,
  extras: Map<String, MessageExtras>,
  colors: BubbleColors,
  onOpenPicture: (PictureTarget) -> Unit,
  modifier: Modifier,
) {
  val maybeQuoted = reply.maybeAttachment
  val maybeImage = reply.maybeMessage?.takeIf { maybeQuoted == null }?.let { extras[it] }?.files?.firstOrNull { it.showsAsPicture }
  val maybeTarget = maybeQuoted?.takeIf { it.canOpen }?.let { quoted ->
    reply.maybeMessage?.let { message -> PictureTarget(conversation, message, quoted.fileId) }
  }
  val openLabel = stringResource(R.string.file_open)
  val jumpLabel = stringResource(R.string.quote_show_original)
  val maybeJump = LocalQuoteJump.current
  val maybeOriginal = reply.maybeMessage
  Row(
    modifier
      .clip(RoundedCornerShape(BUBBLE_CORNER_INNER))
      .background(colors.content.copy(alpha = QUOTE_BACKGROUND_ALPHA))
      .then(
        when {
          maybeTarget != null -> Modifier.clickable(onClickLabel = openLabel) { onOpenPicture(maybeTarget) }
          maybeJump != null && maybeOriginal != null -> Modifier.clickable(onClickLabel = jumpLabel) { maybeJump(maybeOriginal) }
          else -> Modifier
        },
      )
      .height(IntrinsicSize.Min),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Box(Modifier.width(3.dp).fillMaxHeight().background(colors.accent))
    Column(Modifier.weight(1f, fill = false).padding(horizontal = 8.dp, vertical = 6.dp)) {
      Text(
        snapshot?.name(reply.author).orEmpty(),
        style = MaterialTheme.typography.labelLarge,
        color = colors.accent,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
      )
      // An empty excerpt is never an empty line (issue #2523): same wording as desktop.
      Text(
        reply.excerpt.ifBlank { stringResource(R.string.quote_unavailable) },
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        style = MaterialTheme.typography.bodyMedium,
        color = colors.muted,
      )
    }
    maybeImage?.let { image ->
      Box(Modifier.padding(4.dp).size(40.dp).clip(RoundedCornerShape(6.dp))) {
        Thumbnail(image, ContentScale.Crop)
      }
    }
    maybeQuoted?.let { quoted -> QuotedPicture(quoted, colors) }
  }
}

/** The thumbnail a reply carries of the picture it answers; it outlives the picture (#241). */
@Composable
private fun QuotedPicture(quoted: ReplyAttachmentPreview, colors: BubbleColors) {
  val maybeBitmap by rememberThumbnail(quoted.maybeThumbnail, THUMBNAIL_DECODE_PX)
  Box(Modifier.padding(4.dp).size(40.dp).clip(RoundedCornerShape(6.dp)), contentAlignment = Alignment.Center) {
    val bitmap = maybeBitmap
    if (bitmap != null) {
      Image(bitmap, contentDescription = quoted.fileName, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
    } else {
      Icon(painterResource(R.drawable.ic_image), contentDescription = quoted.fileName, tint = colors.muted)
    }
  }
}

private val BUBBLE_CORNER_INNER = 12.dp
private val LINK_IMAGE_HEIGHT = 120.dp
private const val QUOTE_BACKGROUND_ALPHA = 0.08f

/** Opens a web link in the browser; only links the shared rule allows. */
fun openLink(context: Context, url: String) {
  if (!isOpenableLink(url)) return
  try {
    context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
  } catch (failure: ActivityNotFoundException) {
    // No app handles the link; nothing sensible to open, so leave it.
  } catch (failure: SecurityException) {
    // The handling app refused to be started from here; leave it.
  }
}

/**
 * A picture across the bubble's width at its own shape, at most [PREVIEW_MAX_HEIGHT] tall: portrait
 * photos stay whole instead of being cut to a strip (#315). Its size comes with the thumbnail's
 * reference before the pixels are fetched and decoded, so the feed doesn't jump when they arrive.
 */
@Composable
private fun ImagePreview(file: FileInfo, bubbleMax: Dp, onOpen: (FileInfo) -> Unit) {
  val ratio = (file.maybeThumbnail?.maybeSize?.maybeAspectRatio ?: DEFAULT_PREVIEW_RATIO)
    .coerceIn(MIN_PREVIEW_RATIO, MAX_PREVIEW_RATIO)
  val width = minOf(bubbleMax - BUBBLE_MEDIA_PADDING * 2, PREVIEW_MAX_HEIGHT * ratio)
  Box(
    Modifier
      .width(width)
      .aspectRatio(ratio)
      .clip(RoundedCornerShape(MEDIA_CORNER))
      .background(MaterialTheme.colorScheme.surfaceVariant)
      .clickable(onClickLabel = stringResource(R.string.file_open)) { onOpen(file) },
  ) {
    TransferOverlay(file) { TilePicture(file) }
  }
}

/** A video's poster at its own shape, with a play mark, its length and its size; a tap opens the player. */
@Composable
private fun VideoPreview(file: FileInfo, bubbleMax: Dp, onOpen: (FileInfo) -> Unit) {
  val thumbnail = file.maybeThumbnail ?: return
  val ratio = (thumbnail.maybeSize?.maybeAspectRatio ?: DEFAULT_PREVIEW_RATIO)
    .coerceIn(MIN_PREVIEW_RATIO, MAX_PREVIEW_RATIO)
  val width = minOf(bubbleMax - BUBBLE_MEDIA_PADDING * 2, PREVIEW_MAX_HEIGHT * ratio)
  Box(
    Modifier
      .width(width)
      .aspectRatio(ratio)
      .clip(RoundedCornerShape(MEDIA_CORNER))
      .background(MaterialTheme.colorScheme.surfaceVariant)
      .clickable(onClickLabel = stringResource(R.string.video_play)) { onOpen(file) },
  ) {
    TransferOverlay(file) { Thumbnail(file, ContentScale.Crop) }
    PlayMark(Modifier.align(Alignment.Center))
    VideoBadge(file, Modifier.align(Alignment.BottomStart))
  }
}

/** A file that isn't a picture: its symbol, name and size; tap to download or open. */
@Composable
private fun FileCard(file: FileInfo, colors: BubbleColors, onOpen: (FileInfo) -> Unit) {
  val context = LocalContext.current
  Column(
    Modifier
      .padding(top = 4.dp)
      .clip(RoundedCornerShape(BUBBLE_CORNER_INNER))
      .background(colors.content.copy(alpha = QUOTE_BACKGROUND_ALPHA))
      .clickable(onClickLabel = stringResource(R.string.file_open)) { onOpen(file) }
      .padding(8.dp),
  ) {
    Row(verticalAlignment = Alignment.CenterVertically) {
      Box(
        Modifier.size(40.dp).background(colors.content.copy(alpha = QUOTE_BACKGROUND_ALPHA), RoundedCornerShape(8.dp)),
        contentAlignment = Alignment.Center,
      ) {
        Icon(painterResource(if (file.isImage) R.drawable.ic_image else R.drawable.ic_description), contentDescription = null, tint = colors.accent)
      }
      Column(Modifier.padding(start = 10.dp)) {
        Text(file.fileName, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium, color = colors.content)
        Text(Formatter.formatShortFileSize(context, file.sizeBytes), style = MaterialTheme.typography.labelSmall, color = colors.muted)
      }
    }
    file.transfer.maybeProgress?.takeIf { file.transfer.state == "downloading" }?.let { progress ->
      LinearProgressIndicator(progress = { progress }, modifier = Modifier.fillMaxWidth().padding(top = 6.dp))
    }
    if (file.transfer.state == "failed") {
      Text(stringResource(R.string.file_failed), color = colors.content, style = MaterialTheme.typography.labelSmall)
    }
  }
}

/**
 * A message's pictures as an album across the bubble, laid out as on every platform (the core's
 * `albumLayout`, #240): two side by side, three with the first spanning both rows, four in two
 * rows, and "+N" on the last tile for the rest. A tap opens the viewer on that picture; it pages
 * through all of them.
 */
@Composable
private fun ImageGrid(images: List<FileInfo>, bubbleMax: Dp, onOpen: (FileInfo) -> Unit, onLongPress: (FileInfo) -> Unit) {
  val layout = remember(images.size) { albumLayout(images.size.toUInt()) }
    ?: AlbumLayout(tiles = images.size.toUInt(), hidden = 0u, isFirstTall = false)
  val shown = images.take(layout.tiles.toInt())
  val width = bubbleMax - BUBBLE_MEDIA_PADDING * 2
  val side = (width - ALBUM_GAP) / 2
  fun hiddenAt(index: Int): Int? = if (index == shown.lastIndex && layout.hidden > 0u) layout.hidden.toInt() else null
  if (layout.isFirstTall && shown.size == 3) {
    Row(Modifier.width(width), horizontalArrangement = Arrangement.spacedBy(ALBUM_GAP)) {
      AlbumTile(shown[0], null, Modifier.width(side).height(side * 2 + ALBUM_GAP), onOpen, onLongPress)
      Column(verticalArrangement = Arrangement.spacedBy(ALBUM_GAP)) {
        AlbumTile(shown[1], null, Modifier.size(side), onOpen, onLongPress)
        AlbumTile(shown[2], hiddenAt(2), Modifier.size(side), onOpen, onLongPress)
      }
    }
  } else {
    Column(Modifier.width(width), verticalArrangement = Arrangement.spacedBy(ALBUM_GAP)) {
      for ((row, pair) in shown.chunked(2).withIndex()) {
        Row(horizontalArrangement = Arrangement.spacedBy(ALBUM_GAP)) {
          pair.forEachIndexed { column, image -> AlbumTile(image, hiddenAt(row * 2 + column), Modifier.size(side), onOpen, onLongPress) }
        }
      }
    }
  }
}

/** One tile of an album; on the last one, the pictures it doesn't show ("+3"). */
@Composable
private fun AlbumTile(
  image: FileInfo,
  maybeHidden: Int?,
  modifier: Modifier,
  onOpen: (FileInfo) -> Unit,
  onLongPress: (FileInfo) -> Unit,
) {
  val more = maybeHidden?.let { pluralStringResource(R.plurals.album_more_pictures, it, it) }
  val haptics = LocalHapticFeedback.current
  Box(
    modifier
      .clip(RoundedCornerShape(MEDIA_CORNER))
      .background(MaterialTheme.colorScheme.surfaceVariant)
      .combinedClickable(
        onClickLabel = stringResource(R.string.file_open),
        onLongClickLabel = stringResource(R.string.more),
        onClick = { onOpen(image) },
        onLongClick = {
          haptics.performHapticFeedback(HapticFeedbackType.LongPress)
          onLongPress(image)
        },
      )
      .semantics { more?.let { stateDescription = it } },
  ) {
    TransferOverlay(image) { TilePicture(image) }
    maybeHidden?.let { hidden ->
      Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = ALBUM_MORE_SCRIM)), contentAlignment = Alignment.Center) {
        Text(
          "+$hidden",
          color = Color.White,
          style = MaterialTheme.typography.headlineSmall,
          fontWeight = FontWeight.SemiBold,
          modifier = Modifier.clearAndSetSemantics {},
        )
      }
    }
  }
}

/** The gap between an album's tiles, and the shade under "+N". */
private val ALBUM_GAP = 3.dp
private const val ALBUM_MORE_SCRIM = 0.45f

/**
 * A picture of the conversation: the thumbnail, or for an animated image what moves, with its
 * button and badge (#201). A tap on the button stops or starts it; a tap elsewhere opens the viewer
 * as on any picture, and a long press stays the menu.
 */
@Composable
private fun BoxScope.TilePicture(file: FileInfo) {
  file.maybeMotion?.takeIf { file.isLive }?.let { motion ->
    LiveTilePicture(file, motion)
    return
  }
  if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P || !mayBeAnimated(file.mediaType)) {
    Thumbnail(file, ContentScale.Crop)
    return
  }
  val motion = LocalFeedMotion.current
  val isResumed = isAppResumed()
  var choice by rememberSaveable(file.fileId) { mutableStateOf(PlayChoice.UNSET) }
  val isWanted = wantsToMove(motion.mode, choice)
  val isKnownAnimation = isAnimationType(file.mediaType)
  // A file that is still here only needs reading once it is to move, or when only reading says
  // whether it moves at all.
  val maybePath = file.transfer.path?.takeIf { file.transfer.state == "local" && (isWanted || choice == PlayChoice.PAUSED || !isKnownAnimation) }
  val read = rememberAnimation(maybePath, THUMBNAIL_DECODE_PX)
  val maybeAnimation = (read as? AnimationRead.Moving)?.drawable
  // A file that turned out not to move here has nothing to play.
  val canMoveHere = if (isKnownAnimation) read !is AnimationRead.Still else maybeAnimation != null
  val isOnView = isResumed && !motion.isCovered
  // Cancelled when the row leaves, so a row scrolled past fetches nothing; a fetch once started runs on.
  LaunchedEffect(file.fileId, file.transfer.state, isWanted, isOnView) {
    val isAutomatic = choice == PlayChoice.UNSET && file.sizeBytes <= MAX_AUTO_ANIMATION_BYTES
    if (!isKnownAnimation || !isWanted || !isOnView || !isAutomatic || file.transfer.state != "remote") return@LaunchedEffect
    delay(AUTO_FETCH_SETTLE_MS)
    if (motion.fetchesNow() && animationFetchBudget.take(file.sizeBytes)) motion.fetch(file)
  }
  val isMoving = maybeAnimation != null && isWanted && isOnView
  if (maybeAnimation != null) {
    AnimationView(
      maybeAnimation,
      isPlaying = isMoving,
      contentScale = ContentScale.Crop,
      modifier = Modifier.fillMaxSize(),
      onEnded = { choice = PlayChoice.PAUSED },
    )
  } else {
    Thumbnail(file, ContentScale.Crop)
  }
  if (!canMoveHere) return
  val hasFailed = file.transfer.state == "failed"
  if (!isMoving) {
    AnimationBadge(
      if (hasFailed) stringResource(R.string.animation_failed) else animationLabel(file.mediaType),
      Modifier.align(Alignment.BottomStart),
    )
  }
  val stateLabel = stringResource(if (isMoving) R.string.animation_state_playing else R.string.animation_state_paused)
  AnimationButton(
    isMoving = isMoving || (isWanted && file.transfer.isMoving),
    onClick = {
      val wasGoing = isMoving || (isWanted && file.transfer.isMoving)
      choice = if (wasGoing) PlayChoice.PAUSED else PlayChoice.PLAYING
      // Asked for by hand: on any network and at any size.
      if (!wasGoing && (file.transfer.state == "remote" || hasFailed)) motion.fetch(file)
    },
    modifier = Modifier.align(Alignment.TopStart).semantics { stateDescription = stateLabel },
  )
}

/**
 * A Live Photo or Motion Photo (#2181): the picture with its "Live" badge. A tap on the badge plays
 * the motion muted and looping over it, fetching it first (only then: never with the message); a
 * tap elsewhere opens the viewer and a long press stays the menu, as on any picture. Nothing plays by
 * itself, so reduced motion needs nothing more. A clip the phone can't decode leaves it still.
 */
@Composable
private fun BoxScope.LiveTilePicture(file: FileInfo, motion: MotionInfo) {
  val feed = LocalFeedMotion.current
  val isResumed = isAppResumed()
  var isRequested by rememberSaveable(motion.fileId) { mutableStateOf(false) }
  var isUnplayable by rememberSaveable(motion.fileId) { mutableStateOf(false) }
  val maybePath = motion.transfer.path?.takeIf { motion.transfer.state == "local" }
  val isPlaying = isRequested && !isUnplayable && maybePath != null && isResumed && !feed.isCovered
  Thumbnail(file, ContentScale.Crop)
  if (isPlaying && maybePath != null) MotionClip(maybePath, onUnplayable = { isUnplayable = true })
  if (isUnplayable) return
  LiveBadge(
    isPlaying = isPlaying,
    isComing = isRequested && motion.transfer.isMoving,
    onClick = {
      isRequested = !isRequested
      if (isRequested && (motion.transfer.state == "remote" || motion.transfer.state == "failed")) {
        feed.fetch(file.copy(fileId = motion.fileId))
      }
    },
    modifier = Modifier.align(Alignment.TopStart),
  )
}

/** A preview's picture, decoded in the background; the tile's own color stands in until then. */
@Composable
internal fun Thumbnail(file: FileInfo, contentScale: ContentScale) {
  if (file.drawsFromOriginal) {
    OriginalThumbnail(file, contentScale)
    return
  }
  val maybeBitmap by rememberThumbnail(file.maybeThumbnail, THUMBNAIL_DECODE_PX)
  maybeBitmap?.let { bitmap ->
    Image(bitmap, contentDescription = file.fileName, contentScale = contentScale, modifier = Modifier.fillMaxSize())
  }
}

/**
 * A picture the sender attached no thumbnail to (HEIC, or AVIF from an older app: the sender's
 * device couldn't draw one): drawn from the original, decoded down to the tile's size, never full size. A file not here
 * yet is fetched once the tile has stayed in view, on the networks and up to the size the animated
 * pictures use; anything else waits for a tap, which opens the viewer.
 */
@Composable
private fun OriginalThumbnail(file: FileInfo, contentScale: ContentScale) {
  val feed = LocalFeedMotion.current
  val isResumed = isAppResumed()
  val key = originalThumbnailKey(file)
  val maybePath = file.transfer.path?.takeIf { file.transfer.state == "local" }
  var isUnreadable by remember(key, maybePath) { mutableStateOf(false) }
  val maybeBitmap by produceState(Pictures.cached(key), key, maybePath) {
    if (value == null && maybePath != null) {
      value = Pictures.fileThumbnail(key, maybePath, THUMBNAIL_DECODE_PX)
      // A file that is gone says nothing about the format: the core shows it as remote again.
      isUnreadable = value == null && File(maybePath).exists()
    }
  }
  // Cancelled when the row leaves, so a row scrolled past fetches nothing; a fetch once started runs on.
  LaunchedEffect(file.fileId, file.transfer.state, isResumed, feed.isCovered) {
    if (!isResumed || feed.isCovered || file.transfer.state != "remote" || file.sizeBytes > MAX_AUTO_ANIMATION_BYTES) return@LaunchedEffect
    delay(AUTO_FETCH_SETTLE_MS)
    if (feed.fetchesNow() && animationFetchBudget.take(file.sizeBytes)) feed.fetch(file)
  }
  val bitmap = maybeBitmap
  when {
    bitmap != null -> Image(bitmap, contentDescription = file.fileName, contentScale = contentScale, modifier = Modifier.fillMaxSize())
    isUnreadable -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
      Icon(painterResource(R.drawable.ic_image), contentDescription = file.fileName, tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
  }
}

/** The picture with a download's progress along its bottom edge (an upload's is the message's pill). */
@Composable
private fun BoxScope.TransferOverlay(file: FileInfo, picture: @Composable () -> Unit) {
  picture()
  file.transfer.maybeProgress?.takeIf { file.transfer.state == "downloading" }?.let { progress ->
    LinearProgressIndicator(progress = { progress }, modifier = Modifier.fillMaxWidth().align(Alignment.BottomCenter))
  }
}

/** A link's preview inside the bubble: an accent bar, site, title, description and picture. */
@Composable
private fun LinkPreviewCard(preview: LinkPreview, colors: BubbleColors) {
  val context = LocalContext.current
  val maybeImage by rememberThumbnail(preview.maybeImage, THUMBNAIL_DECODE_PX)
  Row(
    Modifier
      .padding(top = 6.dp)
      .clip(RoundedCornerShape(BUBBLE_CORNER_INNER))
      .background(colors.content.copy(alpha = QUOTE_BACKGROUND_ALPHA))
      .clickable { openLink(context, preview.url) }
      .height(IntrinsicSize.Min),
  ) {
    Box(Modifier.width(3.dp).fillMaxHeight().background(colors.accent))
    Column(Modifier.padding(8.dp)) {
      maybeImage?.let {
        Image(
          it,
          contentDescription = null,
          modifier = Modifier.fillMaxWidth().height(LINK_IMAGE_HEIGHT).clip(RoundedCornerShape(8.dp)),
          contentScale = ContentScale.Crop,
        )
      }
      preview.maybeSiteName?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = colors.muted, maxLines = 1) }
      preview.maybeTitle?.let {
        Text(it, style = MaterialTheme.typography.titleSmall, color = colors.content, maxLines = 2, overflow = TextOverflow.Ellipsis)
      }
      preview.maybeDescription?.let {
        Text(it, style = MaterialTheme.typography.bodySmall, color = colors.muted, maxLines = 3, overflow = TextOverflow.Ellipsis)
      }
    }
  }
}

/**
 * A feed row in selection mode (issue #2070): a tap anywhere on a user message picks it, whatever
 * is under the finger (links and pictures included), with a check on the picked ones. The row
 * announces itself as a checkbox, checked or not.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SelectableRow(
  message: Message,
  extras: MessageExtras?,
  snapshot: ChatSnapshot?,
  selection: Set<String>?,
  onToggle: (Message) -> Unit,
  content: @Composable () -> Unit,
) {
  val isSelectable = selection != null && message.maybePlaceholder == null && message.maybeCall == null &&
    systemLine(message, extras) { snapshot?.user(it)?.displayName.orEmpty() } == null
  if (!isSelectable) {
    content()
    return
  }
  val isSelected = message.id in selection.orEmpty()
  val description = "${snapshot?.name(message.author).orEmpty()}, ${spokenText(message.body)}"
  Box(
    Modifier.background(
      animateColorAsState(
        if (isSelected) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent,
        label = "selected",
      ).value,
    ),
  ) {
    content()
    Box(
      Modifier
        .matchParentSize()
        .semantics(mergeDescendants = true) {
          contentDescription = description
          toggleableState = if (isSelected) ToggleableState.On else ToggleableState.Off
          role = Role.Checkbox
        }
        // A long press picks too, as a tap does.
        .combinedClickable(onClick = { onToggle(message) }, onLongClick = { onToggle(message) }),
    )
    if (isSelected) {
      Icon(
        Icons.Filled.CheckCircle,
        contentDescription = null,
        tint = MaterialTheme.colorScheme.primary,
        modifier = Modifier.align(Alignment.CenterEnd).padding(end = 8.dp).size(22.dp),
      )
    }
  }
}

private val MARKDOWN_LINK = Regex("\\[([^\\]]*)]\\([^)]*\\)")
private val MARKDOWN_MARKS = Regex("[*_~`>#]+")

/** A message body as it is read aloud: links by their text, no markdown marks (A11y #2285). */
private fun spokenText(body: String): String =
  body.replace(MARKDOWN_LINK, "$1").replace(MARKDOWN_MARKS, "").replace(Regex("\\s+"), " ").trim()

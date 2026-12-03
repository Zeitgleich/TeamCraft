package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.core.FileInfo
import de.zeitgleich.teamcraft.ui.AppState
import de.zeitgleich.teamcraft.ui.ComposerPrefs
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.ServerHistory
import de.zeitgleich.teamcraft.ui.rememberConversationChanges
import de.zeitgleich.teamcraft.ui.theme.LocalTeamCraftColors
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.collectLatest
import uniffi.teamcraft_ffi.CanvasBlockItem
import uniffi.teamcraft_ffi.CanvasBlockKind
import uniffi.teamcraft_ffi.CanvasEdit
import uniffi.teamcraft_ffi.CanvasPageItem
import uniffi.teamcraft_ffi.CanvasPresenceItem
import uniffi.teamcraft_ffi.CanvasRunItem

/** Pages of older history read per opening, as on desktop and web (e2ee.md §4.11, "A device catching up"). */
private const val MAX_HISTORY_PAGES = 20

/** How often the shown page asks who else has it open: an entry runs out without an event, and the core says "open" on its refresh. */
private const val PRESENCE_CHECK_MS = 10_000L

/** Avatars in the presence line at most; the text names everyone. */
private const val MAX_PRESENCE_AVATARS = 5

private val PRESENCE_AVATAR_SIZE = 24.dp

/** How light the code block's background is over the sheet's surface. */
private const val CODE_BACKGROUND_ALPHA = 0.06f

/**
 * A conversation's shared notes (#1456, e2ee.md §4.11): the page as desktop and web show it, built by
 * the core from the updates this device holds, and edited here as there (#2361): tap a block to type
 * in it, Enter makes the next block, the block's menu changes its kind, moves or removes it; undo,
 * redo and the version history sit above the page. Who may not post reads it. While the sheet is
 * open the conversation's older history is read a page at a time, since the page's edits are
 * messages in it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChannelNotesSheet(
  viewModel: MainViewModel,
  conversationId: String,
  maybeRequest: NotesRequest? = null,
  onDismiss: () -> Unit,
) {
  // The page, its history and files are read whenever the channel changed (#2533): its edits are
  // messages and records of the channel.
  val changes = rememberConversationChanges(viewModel, conversationId)
  var maybePageId by rememberSaveable(conversationId) { mutableStateOf(maybeRequest?.maybePageId) }
  val maybeMeId = (viewModel.appState.collectAsState().value as? AppState.Ready)?.userId
  // Opened from a mention (#2361): scrolled to the user's first mention once the page shows it.
  var isSeekingMention by remember(conversationId) { mutableStateOf(maybeRequest != null) }
  val listState = rememberLazyListState()
  var maybePage by remember(conversationId) { mutableStateOf<CanvasPageItem?>(null) }
  val editing = rememberNotesEditing(viewModel, conversationId, maybePageId) { maybePage = it }
  LaunchedEffect(maybePageId, changes, editing) {
    changes.collect {
      val read = editing.maybeEditor?.let { viewModel.canvasEditorPage(it) } ?: viewModel.canvasPage(conversationId, maybePageId)
      maybePage = read ?: maybePage
      // A page deleted meanwhile falls back to the first one, which then gets an editor of its own.
      if (read != null && read.maybePageId != maybePageId) maybePageId = read.maybePageId
    }
  }
  var isShowingHistory by rememberSaveable(conversationId, maybePageId) { mutableStateOf(false) }
  var serverHistory by remember(conversationId) { mutableStateOf(ServerHistory.COMPLETE) }
  var historyPages by remember(conversationId) { mutableIntStateOf(0) }
  LaunchedEffect(changes) {
    changes.collect {
      serverHistory = viewModel.readChat { query(ChatQueries.olderHistory(conversationId)).olderHistory } ?: serverHistory
      if (serverHistory == ServerHistory.AVAILABLE && historyPages < MAX_HISTORY_PAGES) {
        historyPages += 1
        viewModel.act(ChatActions.loadOlderHistory(conversationId))
      }
    }
  }
  val presence = rememberPagePresence(viewModel, conversationId, maybePageId)
  val files = rememberNoteFiles(viewModel, conversationId, maybePage?.blocks)
  val context = LocalContext.current
  LaunchedEffect(maybePage, isSeekingMention, maybeMeId) {
    val page = maybePage ?: return@LaunchedEffect
    if (!isSeekingMention || maybeMeId == null) return@LaunchedEffect
    val index = page.blocks.indexOfFirst { block -> block.runs.any { it.maybeMention == maybeMeId } }
    if (index < 0) return@LaunchedEffect
    isSeekingMention = false
    listState.animateScrollToItem(headerItems(page, presence, serverHistory) + index)
  }
  ModalBottomSheet(onDismissRequest = onDismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
    val page = maybePage
    if (isShowingHistory) {
      NotesHistory(
        viewModel,
        conversationId,
        maybePageId,
        changes,
        maybeMeId,
        canRestore = page?.canEdit == true,
        onRestore = { version ->
          editing.edit(CanvasEdit.Restore(version))
          isShowingHistory = false
        },
        onClose = { isShowingHistory = false },
      )
      return@ModalBottomSheet
    }
    LazyColumn(
      // Full height: a page is read, and switching pages doesn't make the sheet jump.
      Modifier.fillMaxSize().padding(horizontal = Spacing.l).padding(bottom = Spacing.xxl),
      state = listState,
      verticalArrangement = Arrangement.spacedBy(Spacing.s),
    ) {
      item {
        NotesTitleRow(
          canEdit = page?.canEdit == true,
          editing = editing,
          onHistory = {
            editing.stopEditing()
            isShowingHistory = true
          },
        )
      }
      presence?.takeIf { it.openBy.isNotEmpty() || it.editing.isNotEmpty() }?.let { shown ->
        item(key = "presence") { PresenceLine(shown) }
      }
      if (page == null) {
        item { PageLoadingIndicator(Modifier.padding(Spacing.l)) }
        return@LazyColumn
      }
      if (page.pages.isNotEmpty()) {
        item { PageChips(page, onPick = { maybePageId = it }) }
      }
      item {
        NotesHint(stringResource(if (page.canEdit) R.string.channel_notes_shared else R.string.channel_notes_read_only))
      }
      notesStatus(page, serverHistory)?.let { status -> item { NotesHint(stringResource(status), isStatus = true) } }
      if (page.isUnreadable) return@LazyColumn
      if (page.blocks.isEmpty()) {
        item { EmptyNotes(page.canEdit) }
      }
      items(page.blocks, key = { it.id }) { block ->
        val onOpenFile: (FileInfo) -> Unit = { file -> openOrDownload(viewModel, file, context) }
        if (page.canEdit) {
          EditableNotesBlock(block, page.blocks, editing, files, maybeMeId, onOpenFile)
        } else {
          NotesBlock(block, files, maybeMeId, onOpenFile = onOpenFile)
        }
      }
      if (page.canEdit) {
        item(key = "add") {
          TextButton(onClick = { editing.edit(CanvasEdit.AddBlock(page.blocks.lastOrNull()?.id, CanvasBlockKind.PARAGRAPH)) }) {
            Icon(Icons.Filled.Add, contentDescription = null, modifier = Modifier.padding(end = Spacing.xs))
            Text(stringResource(R.string.channel_notes_add_block))
          }
        }
      }
    }
  }
}

/** The rows above the page's blocks in the sheet's list, as [ChannelNotesSheet] lays them out. */
private fun headerItems(page: CanvasPageItem, presence: CanvasPresenceItem?, serverHistory: String): Int {
  val hasPresence = presence?.let { it.openBy.isNotEmpty() || it.editing.isNotEmpty() } == true
  val hasChips = page.pages.isNotEmpty()
  val hasStatus = notesStatus(page, serverHistory) != null
  return listOf(true, hasPresence, hasChips, true, hasStatus).count { it }
}

/** A page of a channel's notes to open, at the user's mention on it (#2361). */
data class NotesRequest(val conversationId: String, val maybePageId: String?)

/** The notes a notification's tap asked for, until the conversation's screen took them. */
object NotesToOpen {
  val pending = MutableStateFlow<NotesRequest?>(null)
}

/**
 * Who else has the shown page open and who edited it lately (#1456, e2ee.md §4.11, "Who has the page
 * open"), and this device's own word that it has: asked when the page opens, every
 * [PRESENCE_CHECK_MS] and after changes while the app is in the foreground (the core keeps it in
 * memory: no version counts it; paced during a burst). Going to the background, switching pages or
 * closing the sheet says "closed", so the others drop the phone at once; the core paces the rest.
 * "Show when I'm typing" off: the phone says nothing, but still shows the others.
 */
@Composable
private fun rememberPagePresence(viewModel: MainViewModel, conversationId: String, maybePageId: String?): CanvasPresenceItem? {
  val context = LocalContext.current
  val isShared = remember { ComposerPrefs.prefs(context).isSharingTyping }
  var presence by remember(conversationId, maybePageId) { mutableStateOf<CanvasPresenceItem?>(null) }
  var isStarted by remember { mutableStateOf(false) }
  LifecycleStartEffect(conversationId, maybePageId) {
    isStarted = true
    onStopOrDispose {
      isStarted = false
      // The page of this effect's keys, not the one shown by the time the word goes out.
      viewModel.leaveCanvasPage(conversationId, maybePageId, isShared)
    }
  }
  LaunchedEffect(conversationId, maybePageId, isStarted) {
    if (!isStarted) return@LaunchedEffect
    viewModel.storeChanges.paced.collectLatest {
      while (true) {
        presence = viewModel.canvasPresence(conversationId, maybePageId, isShared) ?: presence
        delay(PRESENCE_CHECK_MS)
      }
    }
  }
  return presence
}

/** The avatars and names of the others on the page: "Anna has this page open · Ben is editing". */
@Composable
private fun PresenceLine(presence: CanvasPresenceItem) {
  val resources = LocalContext.current.resources
  val text = listOfNotNull(
    presence.openBy.takeIf { it.isNotEmpty() }?.let { people ->
      resources.getQuantityString(R.plurals.channel_notes_open_by, people.size, people.joinToString { it.displayName })
    },
    presence.editing.takeIf { it.isNotEmpty() }?.let { people ->
      resources.getQuantityString(R.plurals.channel_notes_editing, people.size, people.joinToString { it.displayName })
    },
  ).joinToString(" · ")
  Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
    if (presence.openBy.isNotEmpty()) {
      // Decorative: the text names them.
      Row(Modifier.clearAndSetSemantics {}, horizontalArrangement = Arrangement.spacedBy((-6).dp)) {
        for (person in presence.openBy.take(MAX_PRESENCE_AVATARS)) {
          AccountAvatar(person.userId, person.displayName, PRESENCE_AVATAR_SIZE)
        }
      }
    }
    Text(
      text,
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite },
    )
  }
}

/** The page's line of state: unreadable, loading or missing earlier changes; `null` when all is here. */
private fun notesStatus(page: CanvasPageItem, serverHistory: String): Int? = when {
  page.isUnreadable -> R.string.channel_notes_unreadable
  serverHistory == ServerHistory.LOADING -> R.string.channel_notes_loading_history
  serverHistory == ServerHistory.FAILED -> R.string.channel_notes_history_failed
  page.isIncomplete -> R.string.channel_notes_incomplete
  else -> null
}

/** The first page and the further ones the first page lists, as chips; the shown one selected. */
@Composable
private fun PageChips(page: CanvasPageItem, onPick: (String?) -> Unit) {
  val label = stringResource(R.string.channel_notes_pages)
  Row(
    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).semantics { contentDescription = label },
    horizontalArrangement = Arrangement.spacedBy(Spacing.s),
  ) {
    FilterChip(
      selected = page.maybePageId == null,
      onClick = { onPick(null) },
      label = { Text(stringResource(R.string.channel_notes_title)) },
    )
    for (entry in page.pages) {
      FilterChip(
        selected = page.maybePageId == entry.pageId,
        onClick = { onPick(entry.pageId) },
        label = { Text(entry.title.ifBlank { stringResource(R.string.channel_notes_page_untitled) }, maxLines = 1) },
        modifier = Modifier.widthIn(max = 200.dp),
      )
    }
  }
}

@Composable
private fun EmptyNotes(canEdit: Boolean) {
  Column(Modifier.fillMaxWidth().padding(vertical = Spacing.xl), horizontalAlignment = Alignment.CenterHorizontally) {
    Text(stringResource(R.string.channel_notes_empty_title), style = MaterialTheme.typography.titleSmall)
    Text(
      stringResource(if (canEdit) R.string.channel_notes_empty_editable else R.string.channel_notes_empty),
      style = MaterialTheme.typography.bodyMedium,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      textAlign = TextAlign.Center,
      modifier = Modifier.padding(top = Spacing.xs),
    )
  }
}

/**
 * The files [blocks] name, each read on its own (#2509): a page names a few, while the channel may
 * hold thousands, so the channel's file list is never read for it. Read again whenever the channel
 * changed (#2533).
 */
@Composable
internal fun rememberNoteFiles(viewModel: MainViewModel, conversationId: String, blocks: List<CanvasBlockItem>?): List<FileInfo> {
  val refs = blocks.orEmpty().mapNotNull { it.maybeFile }.distinct()
  val changes = rememberConversationChanges(viewModel, conversationId)
  val files = rememberRead(viewModel, key = conversationId to refs, enabled = refs.isNotEmpty(), changes = changes) {
    refs.mapNotNull { ref -> query(ChatQueries.conversationFile(conversationId, ref.messageId, ref.fileId)).maybeFile }
  }
  return files.maybeValue.orEmpty()
}

/** One block: its marker (bullet, number, check box, quote bar) and its formatted text. */
@Composable
internal fun NotesBlock(block: CanvasBlockItem, files: List<FileInfo>, maybeMeId: String?, onOpenFile: (FileInfo) -> Unit) {
  CompositionLocalProvider(LocalNotesMeId provides maybeMeId) { NotesBlockContent(block, files, onOpenFile) }
}

/** The user's ID, so mentions of them stand out (#2361). */
internal val LocalNotesMeId = staticCompositionLocalOf<String?> { null }

@Composable
internal fun NotesBlockContent(block: CanvasBlockItem, files: List<FileInfo>, onOpenFile: (FileInfo) -> Unit) {
  val scheme = MaterialTheme.colorScheme
  val typography = MaterialTheme.typography
  when (block.kind) {
    CanvasBlockKind.HEADING -> BlockText(block, typography.titleLarge, Modifier.padding(top = Spacing.s).semantics { heading() })
    CanvasBlockKind.HEADING2 -> BlockText(block, typography.titleMedium, Modifier.padding(top = Spacing.xs).semantics { heading() })
    CanvasBlockKind.HEADING3 -> BlockText(block, typography.titleSmall, Modifier.semantics { heading() })
    CanvasBlockKind.BULLET -> MarkedRow("•") { BlockText(block, typography.bodyLarge) }
    CanvasBlockKind.NUMBERED -> MarkedRow("${block.number}.") { BlockText(block, typography.bodyLarge) }
    CanvasBlockKind.CHECK -> CheckRow(block)
    CanvasBlockKind.QUOTE -> Row(Modifier.height(IntrinsicSize.Min)) {
      Box(Modifier.width(3.dp).fillMaxHeight().background(scheme.outlineVariant, RoundedCornerShape(2.dp)))
      BlockText(block, typography.bodyLarge.copy(color = scheme.onSurfaceVariant), Modifier.padding(start = Spacing.m))
    }
    CanvasBlockKind.CODE -> Box(
      Modifier.fillMaxWidth()
        .background(scheme.onSurface.copy(alpha = CODE_BACKGROUND_ALPHA), RoundedCornerShape(8.dp))
        .horizontalScroll(rememberScrollState())
        .padding(Spacing.m),
    ) {
      val style = typography.bodyMedium.copy(fontFamily = FontFamily.Monospace)
      val maybeEditing = LocalBlockEditing.current
      if (maybeEditing != null) {
        maybeEditing.text(block, style, Modifier)
      } else {
        Text(block.runs.joinToString("") { it.text }, style = style, softWrap = false)
      }
    }
    CanvasBlockKind.FILE -> FileRow(block, files, onOpenFile)
    CanvasBlockKind.PARAGRAPH -> BlockText(block, typography.bodyLarge)
  }
}

@Composable
internal fun MarkedRow(marker: String, content: @Composable () -> Unit) {
  Row {
    Text(
      marker,
      style = MaterialTheme.typography.bodyLarge,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.widthIn(min = 20.dp).padding(end = Spacing.s),
    )
    content()
  }
}

/** A checklist item: the box shows the mark (and changes it where the page can be edited), a done item's text is muted. */
@Composable
private fun CheckRow(block: CanvasBlockItem) {
  val scheme = MaterialTheme.colorScheme
  val state = stringResource(if (block.isChecked) R.string.channel_notes_checked else R.string.channel_notes_unchecked)
  val maybeEditing = LocalBlockEditing.current
  Row(verticalAlignment = Alignment.Top) {
    // Read-only without editing: no change handler, so it shows the mark and takes no taps.
    Checkbox(
      checked = block.isChecked,
      onCheckedChange = maybeEditing?.let { editing -> { isChecked -> editing.onCheck(block, isChecked) } },
      // A box that takes taps keeps its full touch target.
      modifier = Modifier.padding(end = Spacing.s).then(if (maybeEditing == null) Modifier.size(20.dp) else Modifier)
        .semantics { contentDescription = state },
    )
    val style = MaterialTheme.typography.bodyLarge
    BlockText(block, if (block.isChecked) style.copy(color = scheme.onSurfaceVariant) else style)
  }
}

/**
 * A file of the channel in the page, shown from the message it was sent with: opened like from the
 * channel's files, or named as missing when this device holds no such message.
 */
@Composable
internal fun FileRow(block: CanvasBlockItem, files: List<FileInfo>, onOpenFile: (FileInfo) -> Unit) {
  val scheme = MaterialTheme.colorScheme
  val maybeFile = block.maybeFile?.let { ref -> files.firstOrNull { it.fileId == ref.fileId && it.message == ref.messageId } }
  val name = maybeFile?.fileName ?: block.runs.joinToString("") { it.text }
  val detail = when {
    maybeFile == null -> stringResource(R.string.channel_notes_file_missing)
    maybeFile.transfer.isMoving -> stringResource(R.string.channel_notes_file_downloading)
    maybeFile.transfer.state == "local" -> stringResource(R.string.channel_notes_file_open)
    else -> stringResource(R.string.channel_notes_file_download)
  }
  val rowModifier = Modifier.fillMaxWidth()
    .background(scheme.surfaceContainerHigh, RoundedCornerShape(12.dp))
  Row(
    (if (maybeFile != null) rowModifier.clickable(onClickLabel = stringResource(R.string.file_open)) { onOpenFile(maybeFile) } else rowModifier).padding(Spacing.m),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Icon(painterResource(R.drawable.ic_description), contentDescription = null, tint = scheme.onSurfaceVariant)
    Column(Modifier.padding(start = Spacing.m)) {
      Text(name, style = MaterialTheme.typography.bodyLarge, maxLines = 2)
      Text(detail, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
    }
  }
}

/** A block's text: typed into where the page can be edited ([LocalBlockEditing]), otherwise shown formatted. */
@Composable
private fun BlockText(block: CanvasBlockItem, style: TextStyle, modifier: Modifier = Modifier) {
  val maybeEditing = LocalBlockEditing.current
  if (maybeEditing != null) {
    maybeEditing.text(block, style, modifier)
  } else {
    FormattedBlockText(block, style, modifier)
  }
}

/** A block's text with its formatting; web links open in the browser. */
@Composable
internal fun FormattedBlockText(block: CanvasBlockItem, style: TextStyle, modifier: Modifier = Modifier) {
  val context = LocalContext.current
  val linkColor = MaterialTheme.colorScheme.primary
  val codeBackground = MaterialTheme.colorScheme.onSurface.copy(alpha = CODE_BACKGROUND_ALPHA)
  val extra = LocalTeamCraftColors.current
  val mentions = MentionColors(
    meId = LocalNotesMeId.current,
    other = linkColor,
    me = extra.mentionText,
    meBackground = extra.mentionBackground,
  )
  val text = remember(block.runs, linkColor, codeBackground, mentions) {
    annotated(block.runs, linkColor, codeBackground, mentions) { url -> openLink(context, url) }
  }
  Text(text, style = style, modifier = modifier)
}

/** How mentions show: bold in the accent colour, the user's own highlighted as in messages. */
private data class MentionColors(val meId: String?, val other: Color, val me: Color, val meBackground: Color)

private fun annotated(
  runs: List<CanvasRunItem>,
  linkColor: Color,
  codeBackground: Color,
  mentions: MentionColors,
  onOpen: (String) -> Unit,
): AnnotatedString =
  buildAnnotatedString {
    for (run in runs) {
      val maybeMention = run.maybeMention
      val span = SpanStyle(
        fontWeight = if (run.isBold || maybeMention != null) FontWeight.SemiBold else null,
        fontStyle = if (run.isItalic) FontStyle.Italic else null,
        textDecoration = if (run.isStrike) TextDecoration.LineThrough else null,
        fontFamily = if (run.isCode) FontFamily.Monospace else null,
        color = when {
          maybeMention == null -> Color.Unspecified
          maybeMention == mentions.meId -> mentions.me
          else -> mentions.other
        },
        background = when {
          run.isCode -> codeBackground
          maybeMention != null && maybeMention == mentions.meId -> mentions.meBackground
          else -> Color.Unspecified
        },
      )
      val maybeLink = run.maybeLink
      if (maybeLink != null) {
        val styles = TextLinkStyles(span.merge(SpanStyle(color = linkColor, textDecoration = TextDecoration.Underline)))
        withLink(LinkAnnotation.Clickable(tag = maybeLink, styles = styles) { onOpen(maybeLink) }) { append(run.text) }
      } else {
        withStyle(span) { append(run.text) }
      }
    }
  }

@Composable
internal fun NotesHint(text: String, isStatus: Boolean = false) {
  Text(
    text,
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = if (isStatus) Modifier.semantics { liveRegion = LiveRegionMode.Polite } else Modifier,
  )
}

package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.consumeWindowInsets
import android.text.format.Formatter
import androidx.annotation.StringRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.io.File
import java.util.TimeZone
import kotlinx.coroutines.delay
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.core.ChatSnapshot
import de.zeitgleich.teamcraft.core.FileInfo
import de.zeitgleich.teamcraft.core.FileSearchInput
import de.zeitgleich.teamcraft.core.ThumbnailRef
import de.zeitgleich.teamcraft.ui.ListPhase
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.PictureTarget
import de.zeitgleich.teamcraft.ui.Pictures
import de.zeitgleich.teamcraft.ui.THUMBNAIL_DECODE_PX
import de.zeitgleich.teamcraft.ui.drawsFromOriginal
import de.zeitgleich.teamcraft.ui.originalThumbnailKey
import de.zeitgleich.teamcraft.ui.rememberThumbnail
import de.zeitgleich.teamcraft.ui.showsAsPicture
import de.zeitgleich.teamcraft.ui.thumbnailKey
import de.zeitgleich.teamcraft.ui.theme.Spacing

/** A page of files the grid reads at a time, and how many tiles before its end the next one is read. */
private const val FILES_PAGE_SIZE = 60
private const val LOAD_MORE_AHEAD = 20

/** A running transfer's progress is read this often while the grid shows it. */
private const val TRANSFER_POLL_MS = 1000L

/** The pause after the last key press before the list is searched (#2513). */
private const val SEARCH_DEBOUNCE_MS = 200L

/** Every file of a conversation as a gallery: images as thumbnails, tap to download or open. */
@Composable
fun FilesScreen(viewModel: MainViewModel, conversationId: String, onBack: () -> Unit) {
  val search = rememberFileSearch(conversationId)
  val files = rememberFiles(viewModel, conversationId, search.maybeInput) { limit, maybeSearch ->
    if (maybeSearch == null) {
      ChatQueries.conversationFilesPage(conversationId, limit)
    } else {
      ChatQueries.filesSearchPage(ChatQueries.conversationScope(conversationId), maybeSearch, limit)
    }
  }
  Scaffold(topBar = { ChromeTopBar(title = stringResource(R.string.files_title), maybeOnBack = onBack) }, contentWindowInsets = ScreenInsets) { padding ->
    FilesContent(viewModel, files, search, R.string.files_empty, Modifier.fillMaxSize().consumeWindowInsets(padding), contentPadding = padding)
  }
}

/**
 * The search field over the files grid, or the placeholder, failure or empty state of a list that
 * has no files to show. The grid takes [contentPadding] so it scrolls behind the navigation bar.
 */
@Composable
internal fun FilesContent(
  viewModel: MainViewModel,
  files: PagedFiles,
  search: FileSearchState,
  @StringRes emptyText: Int,
  modifier: Modifier,
  contentPadding: PaddingValues = PaddingValues(),
) {
  val layoutDirection = LocalLayoutDirection.current
  val below = PaddingValues(
    start = contentPadding.calculateStartPadding(layoutDirection),
    end = contentPadding.calculateEndPadding(layoutDirection),
    bottom = contentPadding.calculateBottomPadding(),
  )
  val phase = files.read.phase { it.files }
  val maybeSearch = search.maybeInput
  Column(modifier.padding(top = contentPadding.calculateTopPadding())) {
    CompactSearchField(
      value = search.text,
      onChange = search.onText,
      placeholder = stringResource(R.string.files_search_placeholder),
      modifier = Modifier.padding(horizontal = Spacing.l, vertical = Spacing.s),
    )
    val page = files.read.maybeValue
    if (maybeSearch != null && page != null && phase == ListPhase.Rows) SearchCount(page)
    if (phase == ListPhase.Rows) {
      FilesGrid(viewModel, page?.files.orEmpty(), Modifier.weight(1f).fillMaxWidth(), below, page?.nameMatches.orEmpty(), onNearEnd = files.loadMore)
    } else {
      Column(Modifier.padding(below)) {
        ListPlaceholder(phase, files.read.retry) {
          if (maybeSearch != null) EmptyHint(stringResource(R.string.files_search_empty, maybeSearch.text.trim())) else EmptyText(emptyText)
        }
      }
    }
  }
}

/** How many files a search found, said to screen readers as it changes (a polite live region). */
@Composable
private fun SearchCount(page: FilePage) {
  val count = page.files.size
  val text = when (page.hasMore) {
    true -> pluralStringResource(R.plurals.files_search_count_more, count, count)
    false -> pluralStringResource(R.plurals.files_search_count, count, count)
  }
  Text(
    text,
    style = MaterialTheme.typography.labelMedium,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.padding(horizontal = Spacing.l).semantics { liveRegion = LiveRegionMode.Polite },
  )
}

/** A file list's search: the text as typed, and the search the core is asked for once typing paused. */
internal class FileSearchState(val text: String, val onText: (String) -> Unit, val maybeInput: FileSearchInput?)

/**
 * The search field's state for the list [key] (#2513). The search follows the text once the user
 * paused typing, so a fast typist starts one search, not one per key; a newer text cancels the wait
 * of the older one. The words besides names (months, "today", kinds) come from the app's language.
 */
@Composable
internal fun rememberFileSearch(key: String): FileSearchState {
  var text by rememberSaveable(key) { mutableStateOf("") }
  var maybeInput by remember(key) { mutableStateOf<FileSearchInput?>(null) }
  val today = stringResource(R.string.files_search_today)
  val yesterday = stringResource(R.string.files_search_yesterday)
  val months = stringResource(R.string.files_search_months)
  val image = stringResource(R.string.files_search_kind_image)
  val video = stringResource(R.string.files_search_kind_video)
  val audio = stringResource(R.string.files_search_kind_audio)
  val document = stringResource(R.string.files_search_kind_document)
  LaunchedEffect(text) {
    if (text.isBlank()) {
      maybeInput = null
      return@LaunchedEffect
    }
    delay(SEARCH_DEBOUNCE_MS)
    val now = System.currentTimeMillis()
    maybeInput = FileSearchInput(
      text = text,
      nowMs = now,
      utcOffsetMinutes = TimeZone.getDefault().getOffset(now) / 60_000,
      today = today,
      yesterday = yesterday,
      months = months.split(';').map { it.trim() },
      image = image,
      video = video,
      audio = audio,
      document = document,
    )
  }
  return FileSearchState(text, { text = it }, maybeInput)
}

/** The files read so far, newest first (best first while searching), and whether more exist. */
internal data class FilePage(val files: List<FileInfo>, val hasMore: Boolean, val nameMatches: List<List<List<Int>>> = emptyList())

/** A files list read a page at a time: [loadMore] reads one more page once the last one is here. */
internal class PagedFiles(val read: ReadState<FilePage>, val loadMore: () -> Unit)

/**
 * The newest files of a list, a page at a time and kept fresh (#2509): the answer carries no
 * thumbnails (each tile reads its own) and grows only as the grid scrolls, so a conversation with
 * thousands of pictures never comes back in one answer. [request] builds the query for a limit and
 * the search, if one runs ([maybeSearch], #2513): a new search reads its first page again, keeping
 * what shows until the answer is here, and a read for an older one is cancelled.
 */
@Composable
internal fun rememberFiles(
  viewModel: MainViewModel,
  key: String,
  maybeSearch: FileSearchInput?,
  request: (Int, FileSearchInput?) -> String,
): PagedFiles {
  var limit by rememberSaveable(key) { mutableIntStateOf(FILES_PAGE_SIZE) }
  val files = rememberRead(viewModel, key) {
    val answer = query(request(limit, maybeSearch))
    FilePage(answer.files, answer.hasMore, answer.nameMatches)
  }
  val current = files.maybeValue
  LaunchedEffect(limit) {
    // The first page comes with the read itself; a longer list reads again, keeping what shows.
    if (limit > FILES_PAGE_SIZE) files.refresh()
  }
  val searchedFor = remember(key) { arrayOf(maybeSearch) }
  LaunchedEffect(maybeSearch) {
    if (searchedFor[0] != maybeSearch) {
      searchedFor[0] = maybeSearch
      limit = FILES_PAGE_SIZE
      files.refresh()
    }
  }
  LaunchedEffect(current) {
    // Downloads report their end in the store, not every chunk: follow them while they run. The
    // page holds no thumbnails, so reading it again is small.
    if (current?.files.orEmpty().any { it.transfer.isMoving }) {
      delay(TRANSFER_POLL_MS)
      files.refresh()
    }
  }
  return PagedFiles(files) {
    // Once per page: the next is asked for after the one before it came.
    if (current != null && current.hasMore && current.files.size >= limit) limit += FILES_PAGE_SIZE
  }
}

/** The tiles of [files]: a picture opens in the viewer, anything else from disk or after its download. */
@Composable
internal fun FilesGrid(
  viewModel: MainViewModel,
  files: List<FileInfo>,
  modifier: Modifier,
  contentPadding: PaddingValues = PaddingValues(),
  nameMatches: List<List<List<Int>>> = emptyList(),
  onNearEnd: () -> Unit = {},
) {
  val context = LocalContext.current
  val gridState = rememberLazyGridState()
  val isNearEnd by remember {
    derivedStateOf {
      val layout = gridState.layoutInfo
      val lastVisible = layout.visibleItemsInfo.lastOrNull()?.index ?: return@derivedStateOf false
      lastVisible >= layout.totalItemsCount - LOAD_MORE_AHEAD
    }
  }
  val currentOnNearEnd by rememberUpdatedState(onNearEnd)
  LaunchedEffect(isNearEnd, files.size) {
    if (isNearEnd) currentOnNearEnd()
  }
  // Saveable: a rotation keeps the viewer open (the conversation, message and file it opened on).
  var maybeViewing by rememberSaveable { mutableStateOf<List<String>?>(null) }
  var maybeVideo by rememberSaveable { mutableStateOf<List<String>?>(null) }
  // Names for the viewer's sender line and its forward targets; read when it opens.
  var maybeSnapshot by remember { mutableStateOf<ChatSnapshot?>(null) }
  LaunchedEffect(maybeViewing != null) {
    if (maybeViewing != null && maybeSnapshot == null) maybeSnapshot = viewModel.readChat { snapshot() }
  }
  val mark = SpanStyle(background = MaterialTheme.colorScheme.primaryContainer, color = MaterialTheme.colorScheme.onPrimaryContainer)
  LazyVerticalGrid(GridCells.Adaptive(120.dp), modifier, state = gridState, contentPadding = contentPadding) {
    itemsIndexed(files, key = { _, file -> file.fileId }) { index, file ->
      Column(
        Modifier.padding(4.dp).clickable {
          val path = file.transfer.path
          if (file.isImage && file.showsAsPicture) {
            // The viewer shows the thumbnail at once and fetches the original itself.
            maybeViewing = PictureTarget.of(file).toList()
          } else if (file.opensInVideoPlayer) {
            maybeVideo = PictureTarget.of(file).toList()
          } else if (file.transfer.state == "local" && path != null) {
            openFile(context, File(path), file.mediaType, file.fileName)
          } else {
            viewModel.act(ChatActions.download(file.conversation, file.message))
          }
        },
      ) {
        Box(
          Modifier.fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(8.dp)).background(MaterialTheme.colorScheme.surfaceVariant),
          contentAlignment = Alignment.Center,
        ) {
          TileThumbnail(viewModel, file)
          if (file.isVideo) PlayMark()
        }
        Text(
          highlighted(file.fileName, nameMatches.getOrNull(index).orEmpty(), mark),
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
          style = MaterialTheme.typography.bodySmall,
        )
        Text(Formatter.formatShortFileSize(context, file.sizeBytes), style = MaterialTheme.typography.labelSmall)
        file.transfer.maybeProgress?.let { LinearProgressIndicator(progress = { it }, modifier = Modifier.fillMaxWidth()) }
      }
    }
  }
  maybeVideo?.let(PictureTarget::fromList)?.let { target ->
    VideoViewer(viewModel, target, onDismiss = { maybeVideo = null })
  }
  maybeViewing?.let(PictureTarget::fromList)?.let { target ->
    ImageViewer(viewModel, maybeSnapshot, target, onDismiss = { maybeViewing = null })
  }
}

/**
 * A tile's picture: the thumbnail, whose reference is read for this file alone when the tile first
 * shows (the list carries none, #2509) and remembered, and whose bytes come from the core and are
 * kept in the decoded cache; a picture without one drawn from its original; an icon for anything else.
 */
@Composable
private fun TileThumbnail(viewModel: MainViewModel, file: FileInfo) {
  val key = originalThumbnailKey(file)
  // Read again unless its picture is still decoded: the read is what puts a thumbnail the core let go
  // of back in its memory.
  val maybeKnown = remember(key) {
    Pictures.thumbnailOf(key)?.takeIf { Pictures.cached(thumbnailKey(it)) != null }?.let { TileFile(it) }
      ?: TileFile(null).takeIf { Pictures.cached(key) != null }
  }
  // `null` until read; a file without a thumbnail reads as an empty [TileFile].
  val maybeRead by produceState(maybeKnown, key) {
    if (value != null) return@produceState
    val maybeFile = viewModel.readChat { query(ChatQueries.conversationFile(file.conversation, file.message, file.fileId)).maybeFile }
    val maybeRef = maybeFile?.maybeThumbnail
    maybeRef?.let { Pictures.rememberThumbnailOf(key, it) }
    value = TileFile(maybeRef)
  }
  val maybeBitmap by rememberThumbnail(maybeRead?.maybeThumbnail, THUMBNAIL_DECODE_PX)
  val read = maybeRead
  val bitmap = maybeBitmap
  val shown = file.copy(maybeThumbnail = read?.maybeThumbnail)
  when {
    bitmap != null -> Image(bitmap, contentDescription = file.fileName, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
    // Still reading or decoding: the tile's background stands in.
    read == null || read.maybeThumbnail != null -> Unit
    shown.drawsFromOriginal -> Thumbnail(shown, ContentScale.Crop)
    else -> Icon(
      painterResource(if (file.isImage) R.drawable.ic_image else R.drawable.ic_description),
      contentDescription = null,
      tint = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.size(40.dp),
    )
  }
}

/** [name] with the parts a search matched ([start, end] in code points) in the [mark] style. */
private fun highlighted(name: String, matches: List<List<Int>>, mark: SpanStyle): AnnotatedString = buildAnnotatedString {
  append(name)
  val codePoints = name.codePointCount(0, name.length)
  for (match in matches) {
    if (match.size != 2) continue
    val start = match[0].coerceIn(0, codePoints)
    val end = match[1].coerceIn(start, codePoints)
    addStyle(mark, name.offsetByCodePoints(0, start), name.offsetByCodePoints(0, end))
  }
}

/** What a tile read of its file: the thumbnail, if the file has one. */
private class TileFile(val maybeThumbnail: ThumbnailRef?)

package de.zeitgleich.teamcraft.ui.screens

import de.zeitgleich.teamcraft.ui.theme.LocalMotion
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.text.format.DateUtils
import android.text.format.Formatter
import android.view.WindowManager
import android.widget.Toast
import androidx.annotation.RequiresApi
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import de.zeitgleich.teamcraft.ui.MotionClip
import de.zeitgleich.teamcraft.ui.LiveBadge
import de.zeitgleich.teamcraft.ui.SharedFiles
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatSnapshot
import de.zeitgleich.teamcraft.core.FileInfo
import de.zeitgleich.teamcraft.core.MotionInfo
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.AnimationButton
import de.zeitgleich.teamcraft.ui.AnimationRead
import de.zeitgleich.teamcraft.ui.AnimationView
import de.zeitgleich.teamcraft.ui.MediaPrefs
import de.zeitgleich.teamcraft.ui.OriginalState
import de.zeitgleich.teamcraft.ui.PlayChoice
import de.zeitgleich.teamcraft.ui.isAppResumed
import de.zeitgleich.teamcraft.ui.mayBeAnimated
import de.zeitgleich.teamcraft.ui.rememberAnimation
import de.zeitgleich.teamcraft.ui.rememberMotionReduced
import de.zeitgleich.teamcraft.ui.rememberSwipeDismissState
import de.zeitgleich.teamcraft.ui.swipeDismiss
import de.zeitgleich.teamcraft.ui.swipeDismissLayer
import de.zeitgleich.teamcraft.ui.wantsToMove
import de.zeitgleich.teamcraft.ui.PictureTarget
import de.zeitgleich.teamcraft.ui.PictureViewerState
import de.zeitgleich.teamcraft.ui.Pictures
import de.zeitgleich.teamcraft.ui.THUMBNAIL_DECODE_PX
import de.zeitgleich.teamcraft.ui.rememberThumbnail
import de.zeitgleich.teamcraft.ui.thumbnailKey
import uniffi.teamcraft_ffi.MediaScope
import uniffi.teamcraft_ffi.TeamCraftException
import kotlinx.coroutines.withTimeoutOrNull

/** The folder under Pictures that saved images go to. */
private const val GALLERY_FOLDER = "TeamCraft"

/** Full images are decoded at this multiple of the screen, so zooming in stays sharp for a while. */
private const val FULL_IMAGE_SCREENS = 2
/** ...but never larger than this on the longer side (GPU texture limits, memory). */
private const val MAX_FULL_IMAGE_PX = 4096

/** Thumbnails smaller than this are blurred while they stand in for the full image. */
private const val SHARP_THUMBNAIL_PX = 480

/** A download's progress is read this often while it runs and the viewer shows it. */
private const val DOWNLOAD_POLL_MS = 1000L

/**
 * The image viewer (#240), full screen over the conversation: the tapped picture at once from its
 * thumbnail, the original swapped in when it is here (fetched by itself or on "Load original",
 * Settings → Chats), with its progress, or "Try again" when it failed (#315). Swipe through the
 * pictures of the message, or of the whole conversation; the ends don't wrap around. Pinch, drag
 * and double tap zoom within the limits every platform shares; a tap shows or hides the bars.
 * Sender and time on top; save, share and forward at the bottom. Only the picture on screen and its
 * neighbours are decoded. System bars are hidden while it is open.
 */
@Composable
fun ImageViewer(
  viewModel: MainViewModel,
  snapshot: ChatSnapshot?,
  target: PictureTarget,
  onDismiss: () -> Unit,
  maybeOnReply: ((FileInfo) -> Unit)? = null,
) {
  val context = LocalContext.current
  val state = remember(target) { PictureViewerState(target, viewModel.chat) }
  DisposableEffect(state) {
    onDispose {
      state.close()
      Pictures.retainFullImages(emptySet())
    }
  }
  // Saved with the screen: a rotation comes back to the picture and the scope being looked at.
  var resumeKey by rememberSaveable(target.key) { mutableStateOf<String?>(null) }
  var resumeScope by rememberSaveable(target.key) { mutableStateOf<String?>(null) }
  val pager = rememberPagerState { state.items.size }
  val scope = rememberCoroutineScope()
  var isBarShown by remember { mutableStateOf(true) }
  var isZoomed by remember { mutableStateOf(false) }
  var isForwarding by remember { mutableStateOf(false) }
  // A tap on "Load original" or "Try again": the downloads are looked at again.
  var requests by remember { mutableIntStateOf(0) }
  val prefs = remember { MediaPrefs.prefs(context) }
  // Whether originals load by themselves on this network: looked at again on every page and change.
  var isAutomatic by remember { mutableStateOf(prefs.fetchesOriginalNow()) }
  val configuration = LocalConfiguration.current
  val density = LocalDensity.current
  val screenPx = with(density) { maxOf(configuration.screenWidthDp, configuration.screenHeightDp).dp.roundToPx() }
  val maxSidePx = (screenPx * FULL_IMAGE_SCREENS).coerceAtMost(MAX_FULL_IMAGE_PX)

  LaunchedEffect(state) {
    // Read before the first page turns the pager (which saves the picture it lands on).
    val maybeResumeKey = resumeKey
    val maybeResumeScope = resumeScope?.let { name -> MediaScope.entries.firstOrNull { it.name == name } }
    state.load()
    maybeResumeKey?.let { key ->
      state.resume(key, maybeResumeScope)
      state.load()
    }
  }
  // After changes, paced (the viewer's scope may span more than one conversation), collected, not
  // read as state: the viewer redraws only when what it shows differs (#2533).
  LaunchedEffect(state) {
    viewModel.storeChanges.paced.collect {
      isAutomatic = prefs.fetchesOriginalNow()
      state.refresh()
    }
  }
  LaunchedEffect(state.currentIndex) { isAutomatic = prefs.fetchesOriginalNow() }
  LaunchedEffect(state.isDownloading) {
    // Downloads report their end in the store, not every chunk: follow them while one runs here.
    while (state.isDownloading) {
      delay(DOWNLOAD_POLL_MS)
      state.refresh()
    }
  }
  LaunchedEffect(state.isGone) { if (state.isGone) onDismiss() }
  LaunchedEffect(state.items) {
    // A new list (the first one, another scope, a page further out): the pager goes to where the
    // core has the user.
    if (state.items.isNotEmpty() && pager.currentPage != state.currentIndex) pager.scrollToPage(state.currentIndex)
  }
  LaunchedEffect(pager, state) {
    snapshotFlow { pager.settledPage }.collect { page ->
      isZoomed = false
      state.show(page)
      state.items.getOrNull(page)?.let { resumeKey = it.key }
      // Not cancelled by the next swipe: a page read halfway would not be asked again.
      scope.launch { state.load() }
    }
  }
  LaunchedEffect(state.currentIndex, state.files, requests) {
    state.nextDownload(prefs.fetchesOriginalNow())?.let { file ->
      viewModel.act(ChatActions.downloadAttachment(file.conversation, file.message, file.fileId))
    }
  }
  LaunchedEffect(state.files, maxSidePx) {
    // Decoded originals of pictures further away than the neighbours are let go.
    val kept = state.files.values.mapNotNull { file -> file.transfer.path?.let { Pictures.fileKey(it, maxSidePx) } }
    Pictures.retainFullImages(kept.toSet())
  }

  Dialog(
    onDismissRequest = onDismiss,
    properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
  ) {
    ImmersiveDialogWindow()
    val dismissal = rememberSwipeDismissState()
    val isMotionReduced = rememberMotionReduced()
    // The backdrop fades with the swipe, the picture follows the finger (#1999).
    Box(Modifier.fillMaxSize().drawBehind { drawRect(Color.Black, alpha = 1f - dismissal.progress) }) {
      if (state.items.isEmpty()) {
        // The opened message is still being read: nothing to page through yet.
        LoadingBadge(null, Modifier.align(Alignment.Center))
      } else {
        HorizontalPager(
          state = pager,
          key = { page -> state.items.getOrNull(page)?.key ?: page },
          // A zoomed picture pans instead of turning the page.
          userScrollEnabled = !isZoomed,
          beyondViewportPageCount = 1,
          modifier = Modifier
            .fillMaxSize()
            .swipeDismiss(dismissal, isEnabled = !isZoomed, isMotionReduced = isMotionReduced, onDismiss = onDismiss)
            .swipeDismissLayer(dismissal),
        ) { page ->
          val key = state.items.getOrNull(page)?.key ?: return@HorizontalPager
          val isCurrent = page == pager.currentPage
          PicturePage(
            maybeFile = state.files[key],
            original = state.originalState(key, isAutomatic),
            isCurrent = isCurrent,
            maxSidePx = maxSidePx,
            maxZoom = state.maxZoom,
            doubleTapZoom = state.doubleTapZoom,
            onTap = { isBarShown = !isBarShown },
            onZoomChange = { if (isCurrent) isZoomed = it },
            onFetch = {
              state.request(key)
              requests += 1
            },
            onFetchMotion = { file, motionId -> viewModel.act(ChatActions.downloadAttachment(file.conversation, file.message, motionId)) },
          )
        }
      }
      AnimatedVisibility(visible = isBarShown, enter = LocalMotion.current.fadeIn, exit = LocalMotion.current.fadeOut, modifier = Modifier.align(Alignment.TopCenter).graphicsLayer { alpha = 1f - dismissal.progress }) {
        TopBar(
          maybeFile = state.currentFile,
          snapshot = snapshot,
          position = state.currentIndex + 1,
          count = state.items.size,
          onDismiss = onDismiss,
        )
      }
      AnimatedVisibility(visible = isBarShown, enter = LocalMotion.current.fadeIn, exit = LocalMotion.current.fadeOut, modifier = Modifier.align(Alignment.BottomCenter).graphicsLayer { alpha = 1f - dismissal.progress }) {
        BottomBar(
          maybeFile = state.currentFile,
          maybeScope = state.scope.takeIf { state.canSwitchScope },
          onScope = { chosen ->
            resumeScope = chosen.name
            state.switchScope(chosen)
            scope.launch { state.load() }
          },
          maybeOnReply = maybeOnReply,
          onForward = { isForwarding = true },
          onSaveMotion = { file, motion ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) downloadAndSaveMotion(viewModel, context, file, motion)
          },
        )
      }
    }
    val forwarded = state.currentFile
    if (isForwarding && snapshot != null && forwarded != null) {
      ForwardDialog(snapshot, onPick = { to ->
        viewModel.forwardFile(forwarded, to)
        isForwarding = false
      }, onDismiss = { isForwarding = false })
    }
  }
}

/**
 * Cutout mode of a window that hides the system bars and draws into the cutout: `ALWAYS` from API
 * 30 (`SHORT_EDGES` is deprecated there and `ALWAYS` is its replacement), `SHORT_EDGES` before.
 * Both only apply to API 28+, callers check that.
 */
internal fun fullScreenCutoutMode(): Int =
  if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
  } else {
    @Suppress("DEPRECATION")
    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
  }

/**
 * Hides the status and navigation bars while the viewer shows (a swipe from the edge brings them
 * back for a moment) and lets the picture use the cutout area. The bars return when it closes.
 */
@Composable
internal fun ImmersiveDialogWindow() {
  val view = LocalView.current
  DisposableEffect(view) {
    val window = (view.parent as? DialogWindowProvider)?.window ?: return@DisposableEffect onDispose {}
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
      window.attributes = window.attributes.apply {
        layoutInDisplayCutoutMode = fullScreenCutoutMode()
      }
    }
    val controller = WindowCompat.getInsetsController(window, view)
    controller.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
    controller.hide(WindowInsetsCompat.Type.systemBars())
    onDispose { controller.show(WindowInsetsCompat.Type.systemBars()) }
  }
}

/** Where a page's decoded original stands. */
private sealed interface FullImage {
  data object Waiting : FullImage
  data class Ready(val bitmap: ImageBitmap) : FullImage
  data object Unreadable : FullImage
}

@Composable
private fun PicturePage(
  maybeFile: FileInfo?,
  original: OriginalState,
  isCurrent: Boolean,
  maxSidePx: Int,
  maxZoom: Float,
  doubleTapZoom: Float,
  onTap: () -> Unit,
  onZoomChange: (Boolean) -> Unit,
  onFetch: () -> Unit,
  onFetchMotion: (FileInfo, String) -> Unit,
) {
  if (maybeFile == null) {
    // A page further away than the neighbours has no file yet: nothing of it is decoded.
    Box(Modifier.fillMaxSize())
    return
  }
  val file = maybeFile
  val maybePath = (original as? OriginalState.Here)?.path
  val maybeThumbnail by rememberThumbnail(thumbnailKey(file), file.maybeThumbnail?.bytes, THUMBNAIL_DECODE_PX)
  val full by produceState<FullImage>(
    maybePath?.let { path -> Pictures.cached(Pictures.fileKey(path, maxSidePx))?.let { FullImage.Ready(it) } } ?: FullImage.Waiting,
    maybePath,
    maxSidePx,
  ) {
    // The state outlives a change of path: a file that went away doesn't stay "unreadable".
    val path = maybePath ?: run {
      if (value is FullImage.Unreadable) value = FullImage.Waiting
      return@produceState
    }
    if (value is FullImage.Ready) return@produceState
    value = Pictures.file(path, maxSidePx)?.let { FullImage.Ready(it) }
      // Gone (the core trimmed its downloads): the core shows it as remote again, and the viewer
      // fetches or offers the original.
      ?: if (File(path).exists()) FullImage.Unreadable else FullImage.Waiting
  }
  val currentOnTap by rememberUpdatedState(onTap)
  // A Live Photo or Motion Photo (#2181): held down or toggled by its badge, its motion plays over
  // the picture, fetched only then.
  val maybeMotion = file.maybeMotion?.takeIf { file.isLive }
  var isMotionHeld by remember(file.fileId) { mutableStateOf(false) }
  var isMotionToggled by rememberSaveable(file.fileId) { mutableStateOf(false) }
  var isMotionUnplayable by rememberSaveable(file.fileId) { mutableStateOf(false) }
  val wantsMotion = maybeMotion != null && isCurrent && (isMotionHeld || isMotionToggled) && !isMotionUnplayable
  LaunchedEffect(wantsMotion) {
    val motion = maybeMotion ?: return@LaunchedEffect
    if (wantsMotion && (motion.transfer.state == "remote" || motion.transfer.state == "failed")) onFetchMotion(file, motion.fileId)
  }
  var scale by remember { mutableFloatStateOf(1f) }
  var offset by remember { mutableStateOf(Offset.Zero) }
  var size by remember { mutableStateOf(IntSize.Zero) }
  fun zoomTo(next: Float) {
    scale = next
    if (next == 1f) offset = Offset.Zero
    onZoomChange(next > 1f)
  }
  LaunchedEffect(isCurrent) {
    // A page swiped away comes back unzoomed.
    if (!isCurrent && scale != 1f) zoomTo(1f)
  }
  val transform = rememberTransformableState { centroid: Offset, zoomChange: Float, pan: Offset, _: Float ->
    val previous = scale
    zoomTo((previous * zoomChange).coerceIn(1f, maxZoom))
    // Zoom around the fingers: the point under them stays under them.
    val zoom = scale / previous
    val fromCenter = centroid - Offset(size.width / 2f, size.height / 2f)
    if (scale > 1f) offset = bounded(offset * zoom + fromCenter * (1f - zoom) + pan, scale, size)
  }
  Box(
    Modifier
      .fillMaxSize()
      .onSizeChanged { size = it }
      .pointerInput(file.fileId) {
        detectTapGestures(
          onTap = { currentOnTap() },
          onDoubleTap = { zoomTo(if (scale > 1f) 1f else doubleTapZoom.coerceAtMost(maxZoom)) },
          onLongPress = { if (maybeMotion != null) isMotionHeld = true },
          onPress = {
            tryAwaitRelease()
            isMotionHeld = false
          },
        )
      }
      .transformable(transform, canPan = { scale > 1f }),
    contentAlignment = Alignment.Center,
  ) {
    val decoded = full
    val maybeShown = (decoded as? FullImage.Ready)?.bitmap ?: maybeThumbnail
    // Only the page on screen reads its file as an animation (#201).
    val maybeAnimation = (rememberAnimation(maybePath?.takeIf { isCurrent && isPossiblyMoving(file.mediaType) }, maxSidePx) as? AnimationRead.Moving)?.drawable
    val context = LocalContext.current
    val mode by remember(context) { MediaPrefs.prefs(context) }.animatedImages.collectAsState()
    val startMode = mode.effective(rememberMotionReduced())
    var choice by rememberSaveable(file.fileId) { mutableStateOf(PlayChoice.UNSET) }
    val isWanted = wantsToMove(startMode, choice)
    val isResumed = isAppResumed()
    if (maybeAnimation != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
      AnimationView(
        maybeAnimation,
        isPlaying = isWanted && isCurrent && isResumed,
        contentScale = ContentScale.Fit,
        modifier = Modifier
          .fillMaxSize()
          .graphicsLayer(scaleX = scale, scaleY = scale, translationX = offset.x, translationY = offset.y),
        onEnded = { choice = PlayChoice.PAUSED },
      )
      AnimationButton(
        isMoving = isWanted,
        onClick = { choice = if (isWanted) PlayChoice.PAUSED else PlayChoice.PLAYING },
        modifier = Modifier
          .align(Alignment.BottomEnd)
          .safeDrawingPadding()
          .padding(end = 8.dp, bottom = 88.dp)
          .semantics {
            stateDescription = context.getString(if (isWanted) R.string.animation_state_playing else R.string.animation_state_paused)
          },
      )
    }
    maybeShown?.takeIf { maybeAnimation == null }?.let { bitmap ->
      val isStandIn = decoded !is FullImage.Ready
      val isBlurry = isStandIn && maxOf(bitmap.width, bitmap.height) < SHARP_THUMBNAIL_PX
      Image(
        bitmap,
        contentDescription = file.fileName,
        contentScale = ContentScale.Fit,
        modifier = Modifier
          .fillMaxSize()
          .then(if (isBlurry) Modifier.blur(12.dp) else Modifier)
          .graphicsLayer(scaleX = scale, scaleY = scale, translationX = offset.x, translationY = offset.y),
      )
    }
    maybeMotion?.takeIf { !isMotionUnplayable }?.let { motion ->
      val maybeMotionPath = motion.transfer.path?.takeIf { motion.transfer.state == "local" }
      if (wantsMotion && isResumed && maybeMotionPath != null) {
        MotionClip(
          maybeMotionPath,
          onUnplayable = { isMotionUnplayable = true },
          isFilling = false,
          modifier = Modifier.graphicsLayer(scaleX = scale, scaleY = scale, translationX = offset.x, translationY = offset.y),
        )
      }
      LiveBadge(
        isPlaying = wantsMotion && maybeMotionPath != null,
        isComing = wantsMotion && motion.transfer.isMoving,
        onClick = { isMotionToggled = !isMotionToggled },
        modifier = Modifier.align(Alignment.BottomStart).safeDrawingPadding().padding(start = 8.dp, bottom = 88.dp),
      )
    }
    val overlay = Modifier.align(Alignment.BottomCenter).safeDrawingPadding().padding(bottom = 88.dp)
    when {
      // A format neither this device nor the core can decode (SVG, HEIC before Android 9, an AVIF
      // grid or sequence before 12): another app may open it (issue #337).
      decoded is FullImage.Unreadable -> Column(
        Modifier.align(Alignment.Center).background(Color.Black.copy(alpha = 0.6f), RoundedCornerShape(14.dp)).padding(16.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
      ) {
        Text(stringResource(R.string.image_unreadable), color = Color.White)
        maybePath?.let { path ->
          val context = LocalContext.current
          TextButton(onClick = { openFile(context, File(path), file.mediaType) }) {
            Text(stringResource(R.string.image_open_with), color = Color.White)
          }
        }
      }
      original is OriginalState.Loading -> LoadingBadge(original.maybeProgress, overlay)
      original is OriginalState.Here && decoded is FullImage.Waiting -> LoadingBadge(null, overlay)
      original is OriginalState.OnRequest -> LoadOriginalButton(file, onFetch, overlay)
      original is OriginalState.Failed -> FailedNotice(onFetch, overlay)
      else -> {}
    }
  }
}

/** Formats whose file may hold an animation. Other pictures stay plain bitmaps. */
private fun isPossiblyMoving(mediaType: String): Boolean = mayBeAnimated(mediaType) || mediaType.startsWith("image/png")

/** A small ring over the stand-in while the original comes (the bytes' share once known). */
@Composable
private fun LoadingBadge(maybeProgress: Float?, modifier: Modifier) {
  val description = stringResource(R.string.image_loading)
  val percent = maybeProgress?.let { "${(it * 100).toInt()} %" }
  Box(
    modifier
      .background(Color.Black.copy(alpha = 0.5f), CircleShape)
      .padding(8.dp)
      .semantics {
        contentDescription = description
        percent?.let { stateDescription = it }
      },
  ) {
    if (maybeProgress != null) {
      CircularProgressIndicator(progress = { maybeProgress }, color = Color.White, modifier = Modifier.size(28.dp))
    } else {
      PageLoadingIndicator(color = Color.White)
    }
  }
}

/** With "never" (or "Wi-Fi only" on mobile data): the original comes on a tap, its size said. */
@Composable
private fun LoadOriginalButton(file: FileInfo, onFetch: () -> Unit, modifier: Modifier) {
  val context = LocalContext.current
  Button(onClick = onFetch, modifier = modifier) {
    Text(stringResource(R.string.image_load_original, Formatter.formatShortFileSize(context, file.sizeBytes)))
  }
}

/** The original didn't come: say so, and offer to try again. */
@Composable
private fun FailedNotice(onRetry: () -> Unit, modifier: Modifier) {
  Column(
    modifier.background(Color.Black.copy(alpha = 0.6f), RoundedCornerShape(14.dp)).padding(horizontal = 16.dp, vertical = 12.dp),
    horizontalAlignment = Alignment.CenterHorizontally,
  ) {
    Text(stringResource(R.string.image_original_failed), color = Color.White, textAlign = TextAlign.Center)
    TextButton(onClick = onRetry) { Text(stringResource(R.string.image_try_again), color = Color.White) }
  }
}

/** Keeps a zoomed picture covering the screen: no dragging its edge past the screen's edge. */
private fun bounded(offset: Offset, scale: Float, size: IntSize): Offset {
  val maxX = size.width * (scale - 1f) / 2f
  val maxY = size.height * (scale - 1f) / 2f
  return Offset(offset.x.coerceIn(-maxX, maxX), offset.y.coerceIn(-maxY, maxY))
}

/** Close, who sent the picture and when, and where it is in the list. */
@Composable
private fun TopBar(maybeFile: FileInfo?, snapshot: ChatSnapshot?, position: Int, count: Int, onDismiss: () -> Unit) {
  val context = LocalContext.current
  Row(
    Modifier.fillMaxWidth().background(Color.Black.copy(alpha = 0.5f)).safeDrawingPadding(),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    IconButton(onClick = onDismiss) {
      Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.close), tint = Color.White)
    }
    Column(Modifier.weight(1f).padding(horizontal = 8.dp).semantics(mergeDescendants = true) {}) {
      val deletedName = stringResource(R.string.user_deleted_name)
      val sender =
        maybeFile?.maybeSender?.let { snapshot?.name(it) }
          ?: maybeFile?.maybeImportedAuthor?.standInName(deletedName)
      Text(
        sender ?: maybeFile?.fileName.orEmpty(),
        color = Color.White,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        style = MaterialTheme.typography.titleSmall,
      )
      maybeFile?.maybeSentAt?.let { sentAt ->
        Text(
          DateUtils.formatDateTime(
            context,
            sentAt,
            DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME or DateUtils.FORMAT_ABBREV_MONTH,
          ),
          color = Color.White.copy(alpha = 0.7f),
          style = MaterialTheme.typography.labelSmall,
        )
      }
    }
    if (count > 1) {
      Text(
        stringResource(R.string.image_position, position, count),
        color = Color.White.copy(alpha = 0.7f),
        style = MaterialTheme.typography.labelMedium,
        modifier = Modifier.padding(end = 16.dp),
      )
    }
  }
}

/** The scope switch (an album only), save, share and forward. */
@Composable
private fun BottomBar(
  maybeFile: FileInfo?,
  maybeScope: MediaScope?,
  onScope: (MediaScope) -> Unit,
  maybeOnReply: ((FileInfo) -> Unit)?,
  onForward: () -> Unit,
  onSaveMotion: suspend (FileInfo, MotionInfo) -> Unit,
) {
  val context = LocalContext.current
  val coroutines = rememberCoroutineScope()
  val maybePath = maybeFile?.transfer?.path?.takeIf { maybeFile.transfer.state == "local" }
  Row(
    Modifier.fillMaxWidth().background(Color.Black.copy(alpha = 0.5f)).safeDrawingPadding().padding(horizontal = 8.dp),
    horizontalArrangement = Arrangement.spacedBy(4.dp),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    maybeScope?.let { scope ->
      ScopeChip(R.string.image_scope_message, scope == MediaScope.ALBUM) { onScope(MediaScope.ALBUM) }
      ScopeChip(R.string.image_scope_conversation, scope == MediaScope.CONVERSATION) { onScope(MediaScope.CONVERSATION) }
    }
    Spacer(Modifier.weight(1f))
    if (maybePath != null && maybeFile != null) {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        TextButton(
          onClick = {
            coroutines.launch {
              saveToGallery(context, maybePath, maybeFile)
              // A Live Photo or Motion Photo is saved as the picture and its motion as a video (#2181).
              maybeFile.maybeMotion?.takeIf { maybeFile.isLive }?.let { onSaveMotion(maybeFile, it) }
            }
          },
        ) {
          Text(stringResource(R.string.image_save), color = Color.White)
        }
      }
      IconButton(onClick = { shareFile(context, File(maybePath), maybeFile.mediaType) }) {
        Icon(Icons.Filled.Share, contentDescription = stringResource(R.string.share), tint = Color.White)
      }
    }
    if (maybeFile != null) {
      maybeOnReply?.let { reply ->
        IconButton(onClick = { reply(maybeFile) }) {
          Icon(painterResource(R.drawable.ic_reply), contentDescription = stringResource(R.string.action_reply), tint = Color.White)
        }
      }
      // The picture on screen: of an album only this one, a message with just it goes whole.
      IconButton(onClick = onForward) {
        Icon(painterResource(R.drawable.ic_forward), contentDescription = stringResource(R.string.action_forward), tint = Color.White)
      }
    }
  }
}

/** One side of the album/conversation switch. */
@Composable
private fun ScopeChip(label: Int, isSelected: Boolean, onClick: () -> Unit) {
  FilterChip(
    selected = isSelected,
    onClick = onClick,
    label = { Text(stringResource(label)) },
    colors = FilterChipDefaults.filterChipColors(
      labelColor = Color.White,
      selectedLabelColor = Color.Black,
      selectedContainerColor = Color.White,
    ),
  )
}

/** How long a save from a tile waits for the download. */
private const val SAVE_DOWNLOAD_TIMEOUT_MS = 300_000L

/**
 * Saves a picture from its tile: downloads it first if this device doesn't have it. The tile shows
 * the download's progress; a failed or stuck one says so like a failed save.
 */
internal suspend fun downloadAndSaveToGallery(viewModel: MainViewModel, context: Context, file: FileInfo) {
  val maybeLocal = try {
    withTimeoutOrNull(SAVE_DOWNLOAD_TIMEOUT_MS) {
      if (file.transfer.state != "local") viewModel.act(ChatActions.downloadAttachment(file.conversation, file.message, file.fileId))
      // The download's end moves the conversation's revision (its file, the transfers): looked at then.
      viewModel.storeChanges.conversation(file.conversation).mapNotNull {
        viewModel.chat.extras(file.conversation, listOf(file.message))[file.message]?.files
          ?.firstOrNull { it.fileId == file.fileId }
          ?.transfer?.takeIf { it.state == "local" || it.state == "failed" }
      }.first()
    }
  } catch (failure: TeamCraftException) {
    null
  } catch (failure: IllegalStateException) {
    // Signed out meanwhile.
    null
  }
  val maybePath = maybeLocal?.takeIf { it.state == "local" }?.path
  if (maybePath == null) {
    Toast.makeText(context, R.string.image_save_failed, Toast.LENGTH_SHORT).show()
  } else {
    saveToGallery(context, maybePath, file)
    file.maybeMotion?.takeIf { file.isLive && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q }?.let { motion ->
      downloadAndSaveMotion(viewModel, context, file, motion)
    }
  }
}

/**
 * The motion of a saved Live Photo or Motion Photo (#2181), saved beside the picture as a video in
 * Movies/TeamCraft under the picture's name. A failure only says so; the picture is saved already.
 */
@RequiresApi(Build.VERSION_CODES.Q)
internal suspend fun downloadAndSaveMotion(viewModel: MainViewModel, context: Context, file: FileInfo, motion: MotionInfo) {
  val maybeLocal = try {
    withTimeoutOrNull(SAVE_DOWNLOAD_TIMEOUT_MS) {
      if (motion.transfer.state != "local") viewModel.act(ChatActions.downloadAttachment(file.conversation, file.message, motion.fileId))
      viewModel.storeChanges.conversation(file.conversation).mapNotNull {
        viewModel.chat.extras(file.conversation, listOf(file.message))[file.message]?.files
          ?.firstOrNull { it.fileId == file.fileId }
          ?.maybeMotion?.transfer?.takeIf { it.state == "local" || it.state == "failed" }
      }.first()
    }
  } catch (failure: TeamCraftException) {
    null
  } catch (failure: IllegalStateException) {
    null
  }
  val maybePath = maybeLocal?.takeIf { it.state == "local" }?.path
  val isSaved = maybePath != null && withContext(Dispatchers.IO) {
    val resolver = context.contentResolver
    val values = ContentValues().apply {
      put(MediaStore.Video.Media.DISPLAY_NAME, "${file.fileName.substringBeforeLast('.')}.mp4")
      put(MediaStore.Video.Media.MIME_TYPE, motion.mediaType)
      put(MediaStore.Video.Media.RELATIVE_PATH, "${Environment.DIRECTORY_MOVIES}/$GALLERY_FOLDER")
      put(MediaStore.Video.Media.IS_PENDING, 1)
    }
    val uri = resolver.insert(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, values) ?: return@withContext false
    val isCopied = runCatching {
      resolver.openOutputStream(uri)?.use { output -> File(maybePath).inputStream().use { it.copyTo(output) } } != null
    }.getOrDefault(false)
    if (isCopied) {
      resolver.update(uri, ContentValues().apply { put(MediaStore.Video.Media.IS_PENDING, 0) }, null, null)
    } else {
      resolver.delete(uri, null, null)
    }
    isCopied
  }
  Toast.makeText(context, if (isSaved) R.string.live_saved_video else R.string.image_save_failed, Toast.LENGTH_SHORT).show()
}

/**
 * Copies the decrypted image into the shared Pictures/TeamCraft folder, the user's explicit choice
 * to take it out of the app. Android 10+ (no storage permission needed there).
 */
@RequiresApi(Build.VERSION_CODES.Q)
private suspend fun saveToGallery(context: Context, path: String, file: FileInfo) {
  val isSaved = withContext(Dispatchers.IO) {
    val resolver = context.contentResolver
    val values = ContentValues().apply {
      put(MediaStore.Images.Media.DISPLAY_NAME, file.fileName)
      put(MediaStore.Images.Media.MIME_TYPE, file.mediaType)
      put(MediaStore.Images.Media.RELATIVE_PATH, "${Environment.DIRECTORY_PICTURES}/$GALLERY_FOLDER")
      put(MediaStore.Images.Media.IS_PENDING, 1)
    }
    val uri = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values) ?: return@withContext false
    val isCopied = runCatching {
      resolver.openOutputStream(uri)?.use { output -> File(path).inputStream().use { it.copyTo(output) } } != null
    }.getOrDefault(false)
    if (isCopied) {
      resolver.update(uri, ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) }, null, null)
    } else {
      // A half-written entry would show as a broken picture.
      resolver.delete(uri, null, null)
    }
    isCopied
  }
  Toast.makeText(context, if (isSaved) R.string.image_saved else R.string.image_save_failed, Toast.LENGTH_SHORT).show()
}

/** Hands a decrypted file to another app (send to, save to files) through the FileProvider. */
fun shareFile(context: Context, file: File, mediaType: String) = SharedFiles.share(context, file, mediaType)

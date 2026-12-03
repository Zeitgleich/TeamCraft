package de.zeitgleich.teamcraft.ui.media

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageFormat
import android.graphics.Rect
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.text.format.DateUtils
import android.util.Log
import android.view.HapticFeedbackConstants
import android.view.Surface
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.AspectRatio
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageCapture
import androidx.camera.core.ImageCaptureException
import androidx.camera.core.ImageProxy
import androidx.camera.core.ZoomState
import androidx.camera.core.resolutionselector.AspectRatioStrategy
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.video.FileOutputOptions
import androidx.camera.video.Recording
import androidx.camera.video.VideoRecordEvent
import androidx.camera.view.CameraController
import androidx.camera.view.LifecycleCameraController
import androidx.camera.view.PreviewView
import androidx.camera.view.RotationProvider
import androidx.camera.view.video.AudioConfig
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.Observer
import androidx.lifecycle.compose.LocalLifecycleOwner
import java.io.File
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.security.SealedMedia
import de.zeitgleich.teamcraft.ui.MediaAccess
import de.zeitgleich.teamcraft.ui.MediaPrefs
import de.zeitgleich.teamcraft.ui.rememberMotionReduced
import de.zeitgleich.teamcraft.ui.screens.findActivity
import de.zeitgleich.teamcraft.ui.recentMediaThumbnail

/** Zoom steps offered as pills, where the lenses reach them. */
private val ZOOM_STEPS = listOf(0.5f, 1f, 2f, 5f)

/** Log tag of the camera; failures only, never what was photographed. */
private const val TAG = "CameraScreen"

/** While recording, the elapsed time updates this often. */
private const val RECORDING_TICK_MS = 500L

/** What the shutter does on a tap. */
private enum class CameraMode { Photo, Video }

/**
 * The app's own camera, as in the common messengers (#1358): full screen, close top left, flash top
 * right, zoom pills above the shutter, the newest gallery picture bottom left, flip on the right,
 * Photo / Video below. A tap takes a photo, holding records a video until released; in Video mode
 * a tap starts and stops. Photos and videos stay in the app's own folder until they are sent,
 * sealed ([SealedCaptures]): a photo is taken into memory and sealed before it is written, a video
 * is sealed as soon as its recording ends.
 */
@Composable
fun CameraScreen(
  capturesDirectory: File,
  selectedCount: Int,
  onCaptured: (MediaDraftItem) -> Unit,
  onGallery: () -> Unit,
  onReview: () -> Unit,
  onClose: () -> Unit,
) {
  val context = LocalContext.current
  var hasCamera by remember { mutableStateOf(isGranted(context, Manifest.permission.CAMERA)) }
  var isAsked by rememberSaveable { mutableStateOf(false) }
  val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
    hasCamera = isGranted(context, Manifest.permission.CAMERA)
    isAsked = true
  }
  LaunchedEffect(Unit) {
    // The microphone is asked along: a video without it is recorded silent.
    if (!hasCamera && !isAsked) ask.launch(arrayOf(Manifest.permission.CAMERA, Manifest.permission.RECORD_AUDIO))
  }
  Box(Modifier.fillMaxSize().background(Color.Black)) {
    if (hasCamera) {
      CameraContent(capturesDirectory, selectedCount, onCaptured, onGallery, onReview, onClose)
    } else {
      Column(
        Modifier.align(Alignment.Center).padding(32.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp),
      ) {
        Text(stringResource(R.string.media_camera_denied), color = Color.White, textAlign = TextAlign.Center)
        Button(onClick = onGallery) { Text(stringResource(R.string.media_open_gallery)) }
      }
      IconButton(onClick = onClose, modifier = Modifier.windowInsetsPadding(WindowInsets.safeDrawing).padding(8.dp)) {
        Icon(painterResource(R.drawable.ic_close), contentDescription = stringResource(R.string.media_close), tint = Color.White)
      }
    }
  }
}

@Composable
private fun CameraContent(
  capturesDirectory: File,
  selectedCount: Int,
  onCaptured: (MediaDraftItem) -> Unit,
  onGallery: () -> Unit,
  onReview: () -> Unit,
  onClose: () -> Unit,
) {
  val context = LocalContext.current
  val view = LocalView.current
  val lifecycleOwner = LocalLifecycleOwner.current
  val controller = remember {
    LifecycleCameraController(context).apply {
      setEnabledUseCases(CameraController.IMAGE_CAPTURE or CameraController.VIDEO_CAPTURE)
      // The device's full still pipeline (3A, noise reduction, the HAL's JPEG at full quality),
      // not the fastest path: a photo to send is worth the extra moment (#2527).
      imageCaptureMode = ImageCapture.CAPTURE_MODE_MAXIMIZE_QUALITY
    }
  }
  DisposableEffect(lifecycleOwner) {
    controller.bindToLifecycle(lifecycleOwner)
    onDispose { controller.unbind() }
  }
  var mode by rememberSaveable { mutableStateOf(CameraMode.Photo) }
  val prefs = remember { MediaPrefs.prefs(context) }
  var photoRatio by remember { mutableStateOf(prefs.photoRatio) }
  var videoRatio by remember { mutableStateOf(prefs.videoRatio) }
  // A video held from Photo mode is recorded in the photo's shape: the preview shows it so.
  val ratio = if (mode == CameraMode.Video) videoRatio else photoRatio
  val turn = rememberDeviceTurn()
  // The camera opens as it was left (#2527): ratio per mode, flash, front or back camera.
  var flash by remember { mutableStateOf(prefs.cameraFlash) }
  var isFront by remember { mutableStateOf(prefs.isFrontCamera) }
  var maybeRecording by remember { mutableStateOf<Recording?>(null) }
  var recordingStartedAt by remember { mutableLongStateOf(0L) }
  var isBusy by remember { mutableStateOf(false) }
  val currentOnCaptured by rememberUpdatedState(onCaptured)
  val scope = rememberCoroutineScope()
  var zoom by remember { mutableStateOf<ZoomState?>(null) }
  DisposableEffect(controller, lifecycleOwner) {
    val observer = Observer<ZoomState> { zoom = it }
    controller.zoomState.observe(lifecycleOwner, observer)
    onDispose { controller.zoomState.removeObserver(observer) }
  }

  LaunchedEffect(mode) {
    // Photos: preview and photo both stream the sensor's full 4:3 and 16:9 or full screen is the
    // preview's viewport, cut out of the photo in [capturedImage]. Devices crop their 16:9 preview
    // stream tighter than their 16:9 photos, so only the same stream shape shows exactly what is
    // taken. Videos: the preview streams like the recording (16:9), which CameraX cuts to the
    // viewport too, so a 4:3 video is what the 4:3 preview shows.
    val streamRatio = if (mode == CameraMode.Video) AspectRatio.RATIO_16_9 else AspectRatio.RATIO_4_3
    controller.previewResolutionSelector = resolutionSelector(streamRatio)
    controller.imageCaptureResolutionSelector = resolutionSelector(AspectRatio.RATIO_4_3)
  }
  LaunchedEffect(isFront) {
    controller.cameraSelector = if (isFront) CameraSelector.DEFAULT_FRONT_CAMERA else CameraSelector.DEFAULT_BACK_CAMERA
  }
  LaunchedEffect(flash, mode, maybeRecording) {
    controller.imageCaptureFlashMode = flash.captureMode
    // Video has no flash, only the light: on while recording when the flash is on.
    controller.enableTorch(flash == FlashChoice.On && (mode == CameraMode.Video || maybeRecording != null))
  }

  fun takePhoto() {
    if (isBusy) return
    isBusy = true
    val file = File(capturesDirectory, "photo-${System.currentTimeMillis()}.jpg${SealedCaptures.SUFFIX}")
    // The front camera's photo is mirrored, as its preview shows it (CameraX does so for files).
    val isMirrored = isFront
    view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
    controller.takePicture(
      ContextCompat.getMainExecutor(context),
      object : ImageCapture.OnImageCapturedCallback() {
        override fun onCaptureSuccess(image: ImageProxy) {
          // Copied out before the image goes back to the camera; it never touches the disk plain.
          val maybeCaptured = runCatching { image.use(::capturedImage) }
            .onFailure { Log.w(TAG, "captured image unreadable", it) }
            .getOrNull()
          scope.launch {
            val isSealed = maybeCaptured != null && withContext(Dispatchers.IO) {
              runCatching {
                // The folder may have gone since the camera opened (the flow's state was cleared).
                capturesDirectory.mkdirs()
                SealedMedia.sealTo(file, SealedCaptures.key(context), maybeCaptured.jpeg(isMirrored))
              }
                .onFailure { Log.w(TAG, "photo not sealed", it) }
                .isSuccess
            }
            isBusy = false
            if (isSealed) {
              currentOnCaptured(MediaDraftItem(id = UUID.randomUUID().toString(), uri = Uri.fromFile(file).toString(), isVideo = false, isCaptured = true))
            } else {
              file.delete()
              captureFailed(context)
            }
          }
        }

        override fun onError(exception: ImageCaptureException) {
          Log.w(TAG, "capture failed: ${exception.imageCaptureError}", exception)
          isBusy = false
          captureFailed(context)
        }
      },
    )
  }

  // The microphone is used only when granted (AudioConfig below), otherwise the video is silent.
  @SuppressLint("MissingPermission")
  fun startRecording() {
    if (maybeRecording != null) return
    val file = File(capturesDirectory, "video-${System.currentTimeMillis()}.mp4")
    capturesDirectory.mkdirs()
    val audio = AudioConfig.create(isGranted(context, Manifest.permission.RECORD_AUDIO))
    view.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
    recordingStartedAt = System.currentTimeMillis()
    maybeRecording = runCatching {
      controller.startRecording(FileOutputOptions.Builder(file).build(), audio, ContextCompat.getMainExecutor(context)) { event ->
        if (event is VideoRecordEvent.Finalize) {
          maybeRecording = null
          if ((event.hasError() && event.error != VideoRecordEvent.Finalize.ERROR_SOURCE_INACTIVE) || !file.exists() || file.length() == 0L) {
            file.delete()
          } else {
            // The recorder writes a seekable file, so the video is sealed once it is complete.
            isBusy = true
            scope.launch {
              val (durationMs, kept) = withContext(Dispatchers.IO) { videoDuration(file) to sealRecording(context, file) }
              isBusy = false
              currentOnCaptured(MediaDraftItem(id = UUID.randomUUID().toString(), uri = Uri.fromFile(kept).toString(), isVideo = true, durationMs = durationMs, isCaptured = true))
            }
          }
        }
      }
    }.getOrNull()
  }

  fun stopRecording() {
    maybeRecording?.stop()
  }

  Box(Modifier.fillMaxSize()) {
    CameraPreview(controller, ratio)
    Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
      Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
        IconButton(onClick = onClose, modifier = Modifier.background(SCRIM, CircleShape)) {
          Icon(painterResource(R.drawable.ic_close), contentDescription = stringResource(R.string.media_close), tint = Color.White, modifier = Modifier.rotate(turn))
        }
        Spacer(Modifier.weight(1f))
        if (maybeRecording != null) {
          RecordingTime(recordingStartedAt)
        } else {
          RatioButton(ratio, turn) {
            if (mode == CameraMode.Video) {
              videoRatio = videoRatio.next(CameraRatio.VIDEO)
              prefs.setVideoRatio(videoRatio)
            } else {
              photoRatio = photoRatio.next(CameraRatio.PHOTO)
              prefs.setPhotoRatio(photoRatio)
            }
          }
        }
        Spacer(Modifier.weight(1f))
        IconButton(onClick = {
          flash = flash.next()
          prefs.setCameraFlash(flash)
        }, modifier = Modifier.background(SCRIM, CircleShape)) {
          Icon(painterResource(flash.icon), contentDescription = stringResource(flash.label), tint = Color.White, modifier = Modifier.rotate(turn))
        }
      }
      Spacer(Modifier.weight(1f))
      zoom?.let { state ->
        ZoomPills(
          steps = ZOOM_STEPS.filter { it in state.minZoomRatio - 0.05f..state.maxZoomRatio + 0.05f },
          current = state.zoomRatio,
          onZoom = { controller.setZoomRatio(it) },
          turn = turn,
          modifier = Modifier.align(Alignment.CenterHorizontally).padding(bottom = 16.dp),
        )
      }
      Row(
        Modifier.fillMaxWidth().padding(horizontal = 24.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
      ) {
        NewestPicture(onGallery, turn)
        Shutter(
          mode = mode,
          isRecording = maybeRecording != null,
          isBusy = isBusy,
          onTap = {
            when {
              maybeRecording != null -> stopRecording()
              mode == CameraMode.Photo -> takePhoto()
              else -> startRecording()
            }
          },
          onHoldStart = ::startRecording,
          onHoldEnd = ::stopRecording,
        )
        IconButton(
          onClick = {
            isFront = !isFront
            prefs.setFrontCamera(isFront)
          },
          // Not while a photo is processed: switching would cancel it.
          enabled = maybeRecording == null && !isBusy,
          modifier = Modifier.size(52.dp).background(SCRIM, CircleShape),
        ) {
          Icon(painterResource(R.drawable.ic_cameraswitch), contentDescription = stringResource(R.string.media_camera_flip), tint = Color.White, modifier = Modifier.rotate(turn))
        }
      }
      Box(Modifier.fillMaxWidth().padding(vertical = 16.dp, horizontal = 24.dp)) {
        ModeSwitch(mode, isEnabled = maybeRecording == null, onMode = { mode = it }, modifier = Modifier.align(Alignment.Center))
        // Back to what is picked already: without it, the camera reached from the review could
        // only take another one or discard them all.
        if (selectedCount > 0 && maybeRecording == null) {
          SelectedButton(selectedCount, onReview, Modifier.align(Alignment.CenterEnd))
        }
      }
    }
  }
}

private fun resolutionSelector(streamRatio: Int): ResolutionSelector = ResolutionSelector.Builder()
  .setAspectRatioStrategy(AspectRatioStrategy(streamRatio, AspectRatioStrategy.FALLBACK_RULE_AUTO))
  .build()

/**
 * How far the camera's symbols turn so they stand upright as the phone is held, in degrees
 * clockwise, animated the short way round. The screen itself stays put while the camera is open
 * (as in the system cameras, and with auto-rotate off): photos and videos still come out the way
 * the phone was held, since CameraX sets their rotation from the same sensor.
 */
@Composable
private fun rememberDeviceTurn(): Float {
  val context = LocalContext.current
  val view = LocalView.current
  var target by remember { mutableFloatStateOf(0f) }
  DisposableEffect(context) {
    val maybeActivity = context.findActivity()
    val previous = maybeActivity?.requestedOrientation
    maybeActivity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_LOCKED
    val provider = RotationProvider(context)
    val listener = RotationProvider.Listener { deviceRotation ->
      val displayRotation = view.display?.rotation ?: Surface.ROTATION_0
      val raw = (degreesOf(deviceRotation) - degreesOf(displayRotation)).toFloat()
      // The nearest equivalent angle, so 270 to 0 turns a quarter, not three.
      val delta = ((raw - target) % 360f + 540f) % 360f - 180f
      target += delta
    }
    provider.addListener(ContextCompat.getMainExecutor(context), listener)
    onDispose {
      provider.removeListener(listener)
      if (previous != null) maybeActivity?.requestedOrientation = previous
    }
  }
  val isReduced = rememberMotionReduced()
  val turn by animateFloatAsState(target, if (isReduced) snap() else tween(TURN_MS), label = "turn")
  return turn
}

private fun degreesOf(surfaceRotation: Int): Int = when (surfaceRotation) {
  Surface.ROTATION_90 -> 90
  Surface.ROTATION_180 -> 180
  Surface.ROTATION_270 -> 270
  else -> 0
}

/** How long the symbols take to turn with the phone. */
private const val TURN_MS = 250

/**
 * The camera's picture, shaped like the photo it takes ([CameraRatio]): 4:3 and 16:9 show the whole
 * frame below the top bar, full screen fills the display. The preview's viewport is what CameraX
 * crops the photo to, so what is seen is what is sent.
 */
@Composable
private fun CameraPreview(controller: CameraController, ratio: CameraRatio) {
  val isLandscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
  Box(Modifier.fillMaxSize()) {
    val heightPerWidth = ratio.portraitHeightPerWidth
    val modifier = when {
      heightPerWidth == null -> Modifier.fillMaxSize()
      isLandscape -> Modifier.align(Alignment.Center).aspectRatio(heightPerWidth, matchHeightConstraintsFirst = true)
      else ->
        Modifier
          .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top))
          .padding(top = PREVIEW_TOP_DP.dp)
          .fillMaxWidth()
          .aspectRatio(1f / heightPerWidth)
    }
    AndroidView(
      factory = { viewContext ->
        PreviewView(viewContext).apply {
          scaleType = PreviewView.ScaleType.FILL_CENTER
          this.controller = controller
        }
      },
      modifier = modifier,
    )
  }
}

/** The ratio switch: a pill with the current ratio; a tap goes to the next one, remembered. */
@Composable
private fun RatioButton(ratio: CameraRatio, turn: Float, onClick: () -> Unit) {
  val name = stringResource(R.string.media_ratio)
  val state = stringResource(ratio.label)
  Box(
    Modifier
      .size(width = 72.dp, height = 48.dp)
      .clip(RoundedCornerShape(50))
      .clickable(role = Role.Button, onClick = onClick)
      .semantics {
        contentDescription = name
        stateDescription = state
      },
    contentAlignment = Alignment.Center,
  ) {
    Text(
      stringResource(ratio.shortLabel),
      color = Color.White,
      style = MaterialTheme.typography.labelLarge,
      modifier = Modifier
        .rotate(turn)
        .background(SCRIM, RoundedCornerShape(50))
        .border(1.dp, Color.White.copy(alpha = 0.6f), RoundedCornerShape(50))
        .padding(horizontal = 12.dp, vertical = 6.dp),
    )
  }
}

/** How many are picked, and the way back to them. */
@Composable
private fun SelectedButton(count: Int, onClick: () -> Unit, modifier: Modifier) {
  val label = pluralStringResource(R.plurals.media_next, count, count)
  Row(
    modifier
      .clip(RoundedCornerShape(50))
      .background(Color.White)
      .clickable(onClickLabel = label, onClick = onClick)
      .semantics(mergeDescendants = true) { contentDescription = label }
      .padding(horizontal = 12.dp, vertical = 8.dp),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(4.dp),
  ) {
    Text(count.toString(), color = Color.Black, style = MaterialTheme.typography.labelLarge)
    Icon(painterResource(R.drawable.ic_arrow_forward), contentDescription = null, tint = Color.Black, modifier = Modifier.size(18.dp))
  }
}

/** Flash for photos: off, automatic, on; for video "on" is the light while recording. */
enum class FlashChoice(val captureMode: Int, val icon: Int, val label: Int) {
  Off(ImageCapture.FLASH_MODE_OFF, R.drawable.ic_flash_off, R.string.media_flash_off),
  Auto(ImageCapture.FLASH_MODE_AUTO, R.drawable.ic_flash_auto, R.string.media_flash_auto),
  On(ImageCapture.FLASH_MODE_ON, R.drawable.ic_flash_on, R.string.media_flash_on);

  fun next(): FlashChoice = entries[(ordinal + 1) % entries.size]
}

@Composable
private fun RecordingTime(startedAt: Long) {
  val elapsed by produceState(0L, startedAt) {
    while (true) {
      value = System.currentTimeMillis() - startedAt
      delay(RECORDING_TICK_MS)
    }
  }
  Row(
    Modifier.background(RECORDING_RED, RoundedCornerShape(50)).padding(horizontal = 12.dp, vertical = 4.dp),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Box(Modifier.size(8.dp).background(Color.White, CircleShape))
    Text(DateUtils.formatElapsedTime(elapsed / 1000), color = Color.White, modifier = Modifier.padding(start = 6.dp))
  }
}

@Composable
private fun ZoomPills(steps: List<Float>, current: Float, onZoom: (Float) -> Unit, turn: Float, modifier: Modifier) {
  if (steps.size < 2) return
  // The pill nearest the current zoom is lit, and shows the exact zoom while pinching.
  val active = steps.minBy { kotlin.math.abs(it - current) }
  Row(modifier.background(SCRIM, RoundedCornerShape(50)).padding(4.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
    for (step in steps) {
      val isActive = step == active
      val label = if (isActive) zoomLabel(current) + "×" else zoomLabel(step)
      val description = stringResource(R.string.media_zoom, zoomLabel(step))
      // A 48 dp target around the 34 or 40 dp pill (A11y #2285).
      Box(
        Modifier
          .size(48.dp)
          .clip(CircleShape)
          .selectable(selected = isActive, role = Role.RadioButton, onClick = { onZoom(step) })
          .semantics { contentDescription = description },
        contentAlignment = Alignment.Center,
      ) {
        Box(
          Modifier
            .size(if (isActive) 40.dp else 34.dp)
            .clip(CircleShape)
            .background(if (isActive) Color.White.copy(alpha = 0.25f) else Color.Transparent),
          contentAlignment = Alignment.Center,
        ) {
          Text(label, color = if (isActive) ACCENT_YELLOW else Color.White, style = androidx.compose.material3.MaterialTheme.typography.labelMedium, modifier = Modifier.rotate(turn))
        }
      }
    }
  }
}

private fun zoomLabel(ratio: Float): String {
  val rounded = Math.round(ratio * 10) / 10f
  return if (rounded % 1f == 0f) rounded.toInt().toString() else rounded.toString()
}

/** The newest gallery picture; a tap opens the gallery. Without access: the gallery symbol. */
@Composable
private fun NewestPicture(onGallery: () -> Unit, turn: Float) {
  val context = LocalContext.current
  val sidePx = with(LocalDensity.current) { 52.dp.roundToPx() }
  val maybeThumbnail by produceState<ImageBitmap?>(null) {
    if (MediaAccess.of(context) == MediaAccess.None) return@produceState
    val newest = MediaLibrary.newest(context) ?: return@produceState
    value = recentMediaThumbnail(context, newest, sidePx)?.asImageBitmap()
  }
  val description = stringResource(R.string.media_open_gallery)
  Box(
    Modifier
      .size(52.dp)
      .rotate(turn)
      .clip(RoundedCornerShape(12.dp))
      .background(SCRIM)
      .border(2.dp, Color.White, RoundedCornerShape(12.dp))
      .clickable(onClick = onGallery)
      .semantics { contentDescription = description },
    contentAlignment = Alignment.Center,
  ) {
    val thumbnail = maybeThumbnail
    if (thumbnail != null) {
      Image(thumbnail, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.matchParentSize())
    } else {
      Icon(painterResource(R.drawable.ic_photo_library), contentDescription = null, tint = Color.White)
    }
  }
}

/**
 * The shutter: a white ring. A tap takes a photo (or starts and stops a video in Video mode); held,
 * it records until released, and turns red with a square while recording.
 */
@Composable
private fun Shutter(mode: CameraMode, isRecording: Boolean, isBusy: Boolean, onTap: () -> Unit, onHoldStart: () -> Unit, onHoldEnd: () -> Unit) {
  // The device's still pipeline can take a moment (night, HDR): the shutter shows it works and
  // takes no tap or hold until the finished photo is in the review.
  val busy by rememberUpdatedState(isBusy)
  val tap by rememberUpdatedState(onTap)
  val holdStart by rememberUpdatedState(onHoldStart)
  val holdEnd by rememberUpdatedState(onHoldEnd)
  val inner by animateDpAsState(if (isRecording) 30.dp else 62.dp, label = "shutter")
  val description = stringResource(
    when {
      isRecording -> R.string.a11y_shutter_stop
      mode == CameraMode.Photo -> R.string.media_shutter_photo
      else -> R.string.media_shutter_video
    },
  )
  val holdLabel = stringResource(R.string.media_shutter_hold)
  val processing = stringResource(R.string.media_shutter_processing)
  Box(
    Modifier
      .size(80.dp)
      // Dimmed while busy, so the white arc turning on it shows.
      .border(4.dp, Color.White.copy(alpha = if (isBusy) 0.3f else 1f), CircleShape)
      .semantics {
        contentDescription = description
        if (isBusy) stateDescription = processing
        onClick { if (!busy) tap(); true }
        onLongClick(label = holdLabel) { if (!busy) holdStart(); true }
      }
      .pointerInput(Unit) {
        awaitEachGesture {
          awaitFirstDown()
          if (busy) return@awaitEachGesture
          var isReleased = false
          withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
            waitForUpOrCancellation()
            isReleased = true
          }
          if (isReleased) {
            tap()
          } else {
            holdStart()
            waitForUpOrCancellation()
            holdEnd()
          }
        }
      },
    contentAlignment = Alignment.Center,
  ) {
    val color = if (isRecording || mode == CameraMode.Video) RECORDING_RED else Color.White
    Box(Modifier.size(inner).background(color.copy(alpha = if (isBusy) 0.4f else 1f), if (isRecording) RoundedCornerShape(8.dp) else CircleShape))
    if (isBusy) CircularProgressIndicator(Modifier.size(80.dp), color = Color.White, strokeWidth = 4.dp)
  }
}

@Composable
private fun ModeSwitch(mode: CameraMode, isEnabled: Boolean, onMode: (CameraMode) -> Unit, modifier: Modifier) {
  Row(modifier.background(SCRIM, RoundedCornerShape(50)).padding(4.dp)) {
    for ((choice, label) in listOf(CameraMode.Photo to R.string.media_mode_photo, CameraMode.Video to R.string.media_mode_video)) {
      val isSelected = mode == choice
      Text(
        stringResource(label),
        color = if (isSelected) Color.Black else Color.White,
        style = androidx.compose.material3.MaterialTheme.typography.labelLarge,
        modifier = Modifier
          .clip(RoundedCornerShape(50))
          .background(if (isSelected) Color.White else Color.Transparent)
          .selectable(selected = isSelected, enabled = isEnabled, role = Role.Tab, onClick = { onMode(choice) })
          .padding(horizontal = 16.dp, vertical = 6.dp),
      )
    }
  }
}

/** A photo that couldn't be taken says so; the shutter is ready again. */
private fun captureFailed(context: Context) {
  Toast.makeText(context, R.string.media_capture_failed, Toast.LENGTH_SHORT).show()
}

private fun isGranted(context: Context, permission: String): Boolean =
  ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED

/**
 * A photo as it came from the camera: still to be cut to the preview ([maybeCrop], in the
 * picture's own unturned pixels), turned and mirrored.
 */
private class CapturedImage(
  private val maybeJpeg: ByteArray?,
  private val maybeBitmap: Bitmap?,
  private val rotationDegrees: Int,
  private val maybeCrop: Rect?,
) {
  /** The JPEG to seal, told how to show it ([CapturedJpeg]). Off the main thread: it may decode. */
  fun jpeg(isMirrored: Boolean): ByteArray {
    val plain = if (maybeJpeg != null && maybeCrop == null) maybeJpeg else encoded(cropped(decoded()))
    return CapturedJpeg.withOrientation(plain, rotationDegrees, isMirrored)
  }

  private fun decoded(): Bitmap = maybeBitmap
    ?: maybeJpeg?.let { BitmapFactory.decodeByteArray(it, 0, it.size) }
    ?: throw java.io.IOException("captured JPEG not decodable")

  private fun cropped(full: Bitmap): Bitmap {
    val crop = maybeCrop ?: return full
    val left = crop.left.coerceIn(0, full.width - 1)
    val top = crop.top.coerceIn(0, full.height - 1)
    return Bitmap.createBitmap(full, left, top, crop.width().coerceAtMost(full.width - left), crop.height().coerceAtMost(full.height - top))
  }

  private fun encoded(bitmap: Bitmap): ByteArray = java.io.ByteArrayOutputStream().use { out ->
    bitmap.compress(Bitmap.CompressFormat.JPEG, CAPTURE_JPEG_QUALITY, out)
    out.toByteArray()
  }
}

private const val CAPTURE_JPEG_QUALITY = 95

/** A crop this close to the whole picture is rounding of the viewport, not a cut: the JPEG stays. */
private const val CROP_TOLERANCE_PX = 4

/** How far the 4:3 and 16:9 preview sits below the top of the screen: clear of the top bar. */
private const val PREVIEW_TOP_DP = 64

private fun capturedImage(image: ImageProxy): CapturedImage {
  val rotation = image.imageInfo.rotationDegrees
  // CameraX gives in-memory photos the preview's viewport as a crop rect but leaves the cut to us.
  val crop = image.cropRect
  val maybeCrop = crop.takeIf {
    it.width() > 0 && it.height() > 0 &&
      (image.width - it.width() > CROP_TOLERANCE_PX || image.height - it.height() > CROP_TOLERANCE_PX)
  }
  if (image.format != ImageFormat.JPEG) return CapturedImage(null, image.toBitmap(), rotation, maybeCrop)
  val buffer = image.planes[0].buffer.duplicate().apply { rewind() }
  return CapturedImage(ByteArray(buffer.remaining()).also(buffer::get), null, rotation, maybeCrop)
}

/**
 * The recording sealed beside and the plain file removed; the plain file itself when it can't be
 * sealed (no key): it is sealed again when the draft is next opened, or goes with the flow.
 */
private fun sealRecording(context: Context, plain: File): File {
  val target = File(plain.parentFile, "${plain.name}${SealedCaptures.SUFFIX}")
  val isSealed = runCatching { SealedMedia.sealTo(target, SealedCaptures.key(context), plain) }.isSuccess
  if (!isSealed) return plain
  plain.delete()
  return target
}

/** A recorded video's length; 0 when the file can't be read (it then shows no length). */
internal fun videoDuration(file: File): Long = runCatching {
  MediaMetadataRetriever().run {
    try {
      setDataSource(file.absolutePath)
      extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)?.toLongOrNull() ?: 0L
    } finally {
      release()
    }
  }
}.getOrDefault(0L)

private val SCRIM = Color.Black.copy(alpha = 0.35f)
private val RECORDING_RED = Color(0xFFE53935)

/** The camera's zoom highlight: yellow reads on any scene, as in the system cameras. */
private val ACCENT_YELLOW = Color(0xFFFFD54F)

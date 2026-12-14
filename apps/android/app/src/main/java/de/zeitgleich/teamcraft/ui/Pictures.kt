package de.zeitgleich.teamcraft.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.media.ExifInterface
import android.os.Build
import android.util.LruCache
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.nio.ByteBuffer
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import de.zeitgleich.teamcraft.TeamCraftApplication
import de.zeitgleich.teamcraft.core.FileInfo
import de.zeitgleich.teamcraft.core.ThumbnailRef
import uniffi.teamcraft_ffi.redrawPictureFile

/**
 * Thumbnails are decoded at up to this size: senders make them 640 px on the longer side, older
 * clients 320 px, and a link preview's picture may be larger.
 */
const val THUMBNAIL_DECODE_PX = 1024

/** Share of the app's heap that decoded thumbnails may take (the usual eighth). */
private const val MEMORY_SHARE = 8L

/**
 * Share of the heap for full images, apart from the thumbnails' budget so that a large one doesn't
 * push them all out: the one being looked at and its neighbours, so swiping back and forth doesn't
 * decode again. Bounded in bytes (a 4096 px picture alone is ~48 MB). One larger than the whole
 * budget isn't kept here, but the viewer holds it as long as it is shown.
 */
private const val FULL_IMAGES_MEMORY_SHARE = 4L

/**
 * How many files' thumbnail references the files page remembers: its list carries none (#2509), so a
 * tile shown again would otherwise read its file again before its decoded picture could show.
 */
private const val FILE_THUMBNAIL_REFS = 1024

/**
 * Decoded pictures – the senders' thumbnails and full images from the decrypted downloads – kept in
 * memory so scrolling back or reopening an image doesn't decode again (#315). Bounded in bytes, the
 * least recently used goes first. Decoding runs off the main thread and samples down to the size
 * the picture is shown at. The decrypted files themselves are the disk cache (the core's download
 * folder in app storage, which it keeps under a size limit).
 */
object Pictures {
  private val memory = object : LruCache<String, ImageBitmap>(heapShare(MEMORY_SHARE)) {
    override fun sizeOf(key: String, value: ImageBitmap): Int = value.width * value.height * BYTES_PER_PIXEL
  }

  private val fullImages = object : LruCache<String, ImageBitmap>(heapShare(FULL_IMAGES_MEMORY_SHARE)) {
    override fun sizeOf(key: String, value: ImageBitmap): Int = value.width * value.height * BYTES_PER_PIXEL
  }

  private val fileThumbnails = LruCache<String, ThumbnailRef>(FILE_THUMBNAIL_REFS)

  /** A picture decoded before, without waiting. */
  fun cached(key: String): ImageBitmap? = memory.get(key) ?: fullImages.get(key)

  /**
   * Lets go of the decoded full images except `keys` (the image viewer's picture and its
   * neighbours, #240): however far the user swipes, memory holds at most those.
   */
  fun retainFullImages(keys: Set<String>) {
    for (key in fullImages.snapshot().keys) {
      if (key !in keys) fullImages.remove(key)
    }
  }

  /** Forgets every decoded picture: the account they were decrypted for is gone from this device's session. */
  fun clear() {
    memory.evictAll()
    fullImages.evictAll()
    fileThumbnails.evictAll()
  }

  /**
   * The thumbnail [ref] names, decoded once per picture: its bytes come from [fetch] (the core's
   * `thumbnail`), off the main thread. `null` when the core no longer holds them; that isn't kept,
   * the next answer naming the picture holds it again.
   */
  suspend fun thumbnail(ref: ThumbnailRef, maxSidePx: Int, fetch: (String) -> ByteArray?): ImageBitmap? {
    val key = thumbnailKey(ref, maxSidePx)
    return cached(key) ?: withContext(Dispatchers.Default) {
      fetch(ref.key)?.let { decodeBytes(it, maxSidePx) }?.asImageBitmap()?.also { memory.put(key, it) }
    }
  }

  /** The thumbnail a file of [fileKey] ([originalThumbnailKey]) was read with before, if remembered. */
  fun thumbnailOf(fileKey: String): ThumbnailRef? = fileThumbnails.get(fileKey)

  fun rememberThumbnailOf(fileKey: String, ref: ThumbnailRef) {
    fileThumbnails.put(fileKey, ref)
  }

  /** Puts a thumbnail's decoded bytes in the cache. Only for screenshots, which have no core to fetch from. */
  fun putThumbnail(ref: ThumbnailRef, bytes: ByteArray, maxSidePx: Int = THUMBNAIL_DECODE_PX) {
    decodeBytes(bytes, maxSidePx)?.asImageBitmap()?.let { memory.put(thumbnailKey(ref, maxSidePx), it) }
  }

  /** A decrypted image file at about `maxSidePx` on its longer side, upright. */
  suspend fun file(path: String, maxSidePx: Int): ImageBitmap? {
    val key = fileKey(path, maxSidePx)
    return cached(key) ?: withContext(Dispatchers.IO) {
      // The core keeps the most recently used downloads when it trims its folder.
      File(path).setLastModified(System.currentTimeMillis())
      decodeAnyFile(path, maxSidePx)?.asImageBitmap()?.also { fullImages.put(key, it) }
    }
  }

  /**
   * A decrypted picture file as a tile's picture, for a picture the sender sent without a thumbnail
   * (a format their device couldn't draw one of): decoded down to `maxSidePx`, never full size,
   * and kept with the thumbnails. `null` when this phone can't read the file.
   */
  suspend fun fileThumbnail(key: String, path: String, maxSidePx: Int): ImageBitmap? =
    cached(key) ?: withContext(Dispatchers.IO) {
      // The core keeps the most recently used downloads when it trims its folder.
      File(path).setLastModified(System.currentTimeMillis())
      decodeAnyFile(path, maxSidePx)?.asImageBitmap()?.also { memory.put(key, it) }
    }

  fun fileKey(path: String, maxSidePx: Int): String = "file:$maxSidePx:$path"

  /** A picture file decoded upright at about `maxSidePx`, not kept: for editing before sending. */
  fun decodeUpright(path: String, maxSidePx: Int): Bitmap? = decodeFile(path, maxSidePx)

  /**
   * [decodeFile], else the core's decoder (#2588): it reads AVIF, which this phone's doesn't before
   * Android 12, and hands back a JPEG or PNG at the size asked for.
   */
  private suspend fun decodeAnyFile(path: String, maxSidePx: Int): Bitmap? =
    decodeFile(path, maxSidePx)
      ?: redrawPictureFile(path, maxSidePx.coerceAtLeast(1).toUInt())?.let { decodeBytes(it, maxSidePx) }

  private fun decodeBytes(bytes: ByteArray, maxSidePx: Int): Bitmap? =
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
      decodeSource(ImageDecoder.createSource(ByteBuffer.wrap(bytes)), maxSidePx)
    } else {
      val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
      BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
      val options = BitmapFactory.Options().apply { inSampleSize = sampleSize(bounds.outWidth, bounds.outHeight, maxSidePx) }
      BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    }

  private fun decodeFile(path: String, maxSidePx: Int): Bitmap? =
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
      // ImageDecoder applies the EXIF orientation itself.
      decodeSource(ImageDecoder.createSource(File(path)), maxSidePx)
    } else {
      val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
      BitmapFactory.decodeFile(path, bounds)
      val options = BitmapFactory.Options().apply { inSampleSize = sampleSize(bounds.outWidth, bounds.outHeight, maxSidePx) }
      BitmapFactory.decodeFile(path, options)?.let { uprighted(it, path) }
    }

  private fun decodeSource(source: ImageDecoder.Source, maxSidePx: Int): Bitmap? =
    runCatching {
      ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
        decoder.setTargetSampleSize(sampleSize(info.size.width, info.size.height, maxSidePx))
      }
    }.getOrNull()
}

/** `1/share` of the app's heap in bytes. */
private fun heapShare(share: Long): Int = (Runtime.getRuntime().maxMemory() / share).coerceAtMost(Int.MAX_VALUE.toLong()).toInt()

/** Decoded pictures cost about four bytes a pixel (ARGB_8888, in the heap or on the GPU). */
private const val BYTES_PER_PIXEL = 4

/** The largest power of two that keeps the longer side at `maxSidePx` or more. */
internal fun sampleSize(width: Int, height: Int, maxSidePx: Int): Int {
  var sample = 1
  while (maxOf(width, height) / (sample * 2) >= maxSidePx) sample *= 2
  return sample
}

/** Camera photos are often stored sideways with an EXIF orientation; turn them upright. */
private fun uprighted(bitmap: Bitmap, path: String): Bitmap {
  val orientation = runCatching {
    ExifInterface(path).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)
  }.getOrDefault(ExifInterface.ORIENTATION_NORMAL)
  val degrees = when (orientation) {
    ExifInterface.ORIENTATION_ROTATE_90 -> 90f
    ExifInterface.ORIENTATION_ROTATE_180 -> 180f
    ExifInterface.ORIENTATION_ROTATE_270 -> 270f
    else -> return bitmap
  }
  val matrix = Matrix().apply { postRotate(degrees) }
  return Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, matrix, true)
}

/** First Android release whose [ImageDecoder] reads HEIC and HEIF. */
private const val HEIF_MIN_SDK = 28

/**
 * Whether this phone can read a picture of `mediaType`: what a tile can show from the original when
 * the sender attached no thumbnail (the Rust core can't decode HEIC, and older apps made none of
 * AVIF). AVIF before Android 12 goes through the core's decoder ([Pictures.file]). Anything else
 * stays a file card.
 */
fun canDecodeHere(mediaType: String, sdk: Int = Build.VERSION.SDK_INT): Boolean =
  when (mediaTypeEssence(mediaType)) {
    "image/jpeg", "image/jpg", "image/png", "image/gif", "image/webp", "image/bmp" -> true
    "image/avif" -> true
    "image/heic", "image/heif", "image/heic-sequence", "image/heif-sequence" -> sdk >= HEIF_MIN_SDK
    else -> false
  }

/**
 * Whether a picture takes its place in the conversation as a picture rather than a file card: it
 * has the sender's thumbnail, is going up from here, or has none but this phone can draw it from
 * the original.
 */
fun showsAsPicture(mediaType: String, hasThumbnail: Boolean, isUploading: Boolean, sdk: Int = Build.VERSION.SDK_INT): Boolean =
  mediaType.startsWith("image/") && (hasThumbnail || isUploading || canDecodeHere(mediaType, sdk))

/** [showsAsPicture] for a file of a conversation. */
val FileInfo.showsAsPicture: Boolean
  get() = showsAsPicture(mediaType, maybeThumbnail != null, transfer.isCancellable)

/** A picture without a thumbnail that the tile draws from the original, once it is here. */
val FileInfo.drawsFromOriginal: Boolean
  get() = isImage && maybeThumbnail == null && !transfer.isCancellable && canDecodeHere(mediaType)

/**
 * The memory cache's key of a thumbnail: by its content (#2674), so the same picture in a message,
 * a quote and the files page is decoded once per size.
 */
fun thumbnailKey(ref: ThumbnailRef, maxSidePx: Int = THUMBNAIL_DECODE_PX): String = "thumb:$maxSidePx:${ref.key}"

/** The memory cache's key of a file's picture drawn from its original, which has no thumbnail. */
fun originalThumbnailKey(file: FileInfo): String = "original:${file.message}:${file.fileId}"

/**
 * A thumbnail for the composition: at once when it was decoded before, otherwise fetched from the
 * core and decoded in the background (the slot shows a placeholder meanwhile, also when the core no
 * longer holds it; the next composition with the reference tries again).
 */
@Composable
fun rememberThumbnail(maybeRef: ThumbnailRef?, maxSidePx: Int): State<ImageBitmap?> {
  val graph = TeamCraftApplication.graph(LocalContext.current)
  val initial = remember(maybeRef, maxSidePx) { maybeRef?.let { Pictures.cached(thumbnailKey(it, maxSidePx)) } }
  return produceState(initial, maybeRef, maxSidePx) {
    val ref = maybeRef ?: run {
      value = null
      return@produceState
    }
    value = Pictures.cached(thumbnailKey(ref, maxSidePx)) ?: try {
      val core = graph.core.core()
      Pictures.thumbnail(ref, maxSidePx) { key -> core.thumbnail(key) }
    } catch (cancelled: CancellationException) {
      throw cancelled
    } catch (_: Exception) {
      // Not signed in, or the core closed: the placeholder stays.
      null
    }
  }
}

package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.ui.Pictures
import de.zeitgleich.teamcraft.ui.StagedShareFile
import de.zeitgleich.teamcraft.ui.readPoster
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

private val TILE = 64.dp
private val NAMED_TILE_MAX = 200.dp
private val TILE_SHAPE = RoundedCornerShape(12.dp)

/** What a shared file shows as in the share picker. */
enum class SharedFilePreview {
  Picture,
  Video,

  /** Its icon and name. */
  Name,
  ;

  companion object {
    /** By the media type the other app named: a wrong one ends as a name, when nothing decodes. */
    fun of(mediaType: String): SharedFilePreview = when {
      // An SVG is no raster picture; neither the phone nor the core draws one.
      mediaType.startsWith("image/") && !mediaType.startsWith("image/svg") -> Picture
      mediaType.startsWith("video/") -> Video
      else -> Name
    }
  }
}

/**
 * What is about to be shared, above the list of conversations (#208): pictures and videos as small
 * tiles, other files by name. Drawn from the app's own copies; only the tiles on screen decode.
 */
@Composable
fun SharedFileStrip(files: List<StagedShareFile>, pathOf: (StagedShareFile) -> String) {
  LazyRow(
    modifier = Modifier.fillMaxWidth(),
    contentPadding = PaddingValues(horizontal = Spacing.l, vertical = Spacing.s),
    horizontalArrangement = Arrangement.spacedBy(Spacing.s),
  ) {
    items(files, key = { it.storedAs }) { file -> SharedFileTile(file, pathOf(file)) }
  }
}

@Composable
private fun SharedFileTile(file: StagedShareFile, path: String) {
  val preview = SharedFilePreview.of(file.mediaType)
  val sidePx = with(LocalDensity.current) { TILE.roundToPx() }
  val state by produceState<TileState>(if (preview == SharedFilePreview.Name) TileState.Undrawable else TileState.Loading, path) {
    if (preview != SharedFilePreview.Name) {
      value = thumbnail(preview, path, sidePx)?.let(TileState::Drawn) ?: TileState.Undrawable
    }
  }
  val shape = Modifier.clip(TILE_SHAPE).background(MaterialTheme.colorScheme.surfaceContainerHighest)
  when (val current = state) {
    TileState.Loading -> Box(shape.size(TILE).semantics { contentDescription = file.name })
    is TileState.Drawn -> Box(shape.size(TILE), contentAlignment = Alignment.Center) {
      Image(current.picture, contentDescription = file.name, contentScale = ContentScale.Crop, modifier = Modifier.matchParentSize())
      if (preview == SharedFilePreview.Video) {
        Icon(
          painterResource(R.drawable.ic_play_arrow),
          contentDescription = null,
          tint = Color.White,
          modifier = Modifier.size(28.dp).background(Color.Black.copy(alpha = 0.5f), CircleShape).padding(4.dp),
        )
      }
    }
    TileState.Undrawable -> Row(
      shape.heightIn(min = TILE).widthIn(max = NAMED_TILE_MAX).padding(horizontal = Spacing.m),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(Spacing.s),
    ) {
      Icon(painterResource(R.drawable.ic_attach_file), contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
      Text(file.name, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
  }
}

private sealed interface TileState {
  data object Loading : TileState
  class Drawn(val picture: ImageBitmap) : TileState
  data object Undrawable : TileState
}

/** The tile's picture at the size it is drawn; `null` when neither the phone nor the core can read the file. */
private suspend fun thumbnail(preview: SharedFilePreview, path: String, sidePx: Int): ImageBitmap? = when (preview) {
  SharedFilePreview.Picture -> Pictures.fileThumbnail(Pictures.fileKey(path, sidePx), path, sidePx)
  SharedFilePreview.Video -> withContext(Dispatchers.IO) { readPoster(path, sidePx)?.maybeFrame?.asImageBitmap() }
  SharedFilePreview.Name -> null
}

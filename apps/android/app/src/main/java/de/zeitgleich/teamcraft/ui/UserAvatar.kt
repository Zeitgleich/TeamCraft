package de.zeitgleich.teamcraft.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import uniffi.teamcraft_ffi.ConversationItem
import uniffi.teamcraft_ffi.ConversationKind
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.TeamCraftApplication
import kotlinx.coroutines.flow.collectLatest

/**
 * A person's round profile picture (issue #846), with [placeholder] (their initials) while it loads
 * and for people without one. The picture comes from the app's shared avatar cache; it is fetched when
 * missing or stale, and again in the next shared retry round after a failed fetch (issue #1616). [modifier]
 * sizes and shapes the avatar, as it would the placeholder alone.
 */
@Composable
fun UserAvatar(maybeUserId: String?, modifier: Modifier = Modifier, placeholder: @Composable () -> Unit) {
  val graph = TeamCraftApplication.graph(LocalContext.current)
  val avatars = graph.avatars
  val userId = maybeUserId?.takeIf { it.isNotEmpty() }
  // Two coroutines per avatar, and the cache's changes read in them rather than in composition:
  // a list's first frame composes many avatars at once (#2627).
  val maybePicture by produceState<ImageBitmap?>(userId?.let(avatars::maybeDecoded)?.asImageBitmap(), userId) {
    if (userId == null) return@produceState
    avatars.changes.collectLatest { value = avatars.loadBitmap(userId)?.asImageBitmap() }
  }
  LaunchedEffect(userId) {
    if (userId == null) return@LaunchedEffect
    pictureFetchRounds(graph.network.isOnline, graph.pictureRetries.round).collectLatest { isOnline ->
      if (isOnline) avatars.refresh(userId)
    }
  }
  val picture = maybePicture
  if (picture == null) {
    placeholder()
  } else {
    Box(modifier, contentAlignment = Alignment.Center) {
      Image(picture, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.matchParentSize().clip(CircleShape))
    }
  }
}

/** A person's picture at [size], with their initial on their colour ([maybeHue], else by their ID) without one. */
@Composable
fun PersonAvatar(userId: String, name: String, maybeHue: Int?, size: Dp = 40.dp) {
  UserAvatar(userId, Modifier.size(size)) {
    Box(Modifier.size(size).background(maybeHue?.let(::avatarColorOfHue) ?: avatarColor(userId, name), CircleShape), contentAlignment = Alignment.Center) {
      Text(name.firstOrNull()?.uppercase().orEmpty(), color = Color.White, style = MaterialTheme.typography.titleMedium)
    }
  }
}

/**
 * A person's colour behind their initial: the hue the core gives every user (their ID modulo 360,
 * `avatar_hue`), so list, header and messages show the same person in the same colour. Without a
 * user (a group, an integration) the name decides.
 */
fun avatarColor(maybeUserId: String?, name: String): Color {
  val hue = maybeUserId?.toLongOrNull()?.mod(360L)?.toInt() ?: name.hashCode().mod(360)
  return avatarColorOfHue(hue)
}

/**
 * The colour of a conversation's avatar: the hue the core gave the other person of a one-to-one DM
 * (`maybePeer`, the desktop's colour), else [avatarColor].
 */
fun conversationAvatarColor(conversation: ConversationItem): Color =
  conversation.maybePeer?.let { avatarColorOfHue(it.avatarHue.toInt()) }
    ?: avatarColor(conversation.maybePeerId, conversation.name)

/** The conversation is a one-to-one DM with a bot or integration account (the BOT marker). */
fun ConversationItem.isWithBot(): Boolean = kind == ConversationKind.DIRECT && maybePeer?.isBot == true

/** The same from a hue the core named ([avatarColor]). */
fun avatarColorOfHue(hue: Int): Color = Color.hsl(hue.mod(360).toFloat(), AVATAR_SATURATION, AVATAR_LIGHTNESS)

private const val AVATAR_SATURATION = 0.45f
private const val AVATAR_LIGHTNESS = 0.45f

package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import de.zeitgleich.teamcraft.ui.Mentions
import de.zeitgleich.teamcraft.ui.theme.LocalTeamCraftColors
import uniffi.teamcraft_ffi.CanvasRunItem
import uniffi.teamcraft_ffi.canvasCaretAfter

/** How a page's formatted text looks (#2361), read and while typing. */
internal data class RunStyles(
  /** The user's ID: mentions of them are highlighted as in messages. */
  val maybeMeId: String?,
  /** Links and mentions of others. */
  val accent: Color,
  val codeBackground: Color,
  val ownMention: Color,
  val ownMentionBackground: Color,
) {
  fun of(run: CanvasRunItem): SpanStyle {
    val maybeMention = run.maybeMention
    val isOwnMention = maybeMention != null && maybeMention == maybeMeId
    return SpanStyle(
      fontWeight = if (run.isBold || maybeMention != null) FontWeight.SemiBold else null,
      fontStyle = if (run.isItalic) FontStyle.Italic else null,
      textDecoration = if (run.isStrike) TextDecoration.LineThrough else null,
      fontFamily = if (run.isCode) FontFamily.Monospace else null,
      color = when {
        isOwnMention -> ownMention
        maybeMention != null -> accent
        else -> Color.Unspecified
      },
      background = when {
        run.isCode -> codeBackground
        isOwnMention -> ownMentionBackground
        else -> Color.Unspecified
      },
    )
  }

  fun ofLink(run: CanvasRunItem): SpanStyle = of(run).merge(SpanStyle(color = accent, textDecoration = TextDecoration.Underline))
}

@Composable
internal fun rememberRunStyles(): RunStyles {
  val scheme = MaterialTheme.colorScheme
  val extra = LocalTeamCraftColors.current
  return RunStyles(
    maybeMeId = LocalNotesMeId.current,
    accent = scheme.primary,
    codeBackground = scheme.onSurface.copy(alpha = NOTES_CODE_BACKGROUND_ALPHA),
    ownMention = extra.mentionText,
    ownMentionBackground = extra.mentionBackground,
  )
}

/** A block's text with its formatting; web links open in the browser. */
@Composable
internal fun FormattedBlockText(runs: List<CanvasRunItem>, style: TextStyle, modifier: Modifier = Modifier) {
  val context = LocalContext.current
  val styles = rememberRunStyles()
  val text = remember(runs, styles) { formattedText(runs, styles) { url -> openLink(context, url) } }
  Text(text, style = style, modifier = modifier)
}

private fun formattedText(runs: List<CanvasRunItem>, styles: RunStyles, onOpen: (String) -> Unit): AnnotatedString =
  buildAnnotatedString {
    for (run in runs) {
      val maybeLink = run.maybeLink
      if (maybeLink != null) {
        val link = LinkAnnotation.Clickable(tag = maybeLink, styles = TextLinkStyles(styles.ofLink(run))) { onOpen(maybeLink) }
        withLink(link) { append(run.text) }
      } else {
        withStyle(styles.of(run)) { append(run.text) }
      }
    }
  }

/** A formatted piece of a block and where it is in the field's text (UTF-16 units, [end] exclusive). */
internal data class PlacedRun(val run: CanvasRunItem, val start: Int, val end: Int)

/**
 * Where the block's [runs] are in [text], what the field holds: the page follows a keystroke a
 * moment later, and until then its pieces move with the typing ([caretAfter], the core's rule for
 * the caret).
 */
internal fun placedRuns(
  runs: List<CanvasRunItem>,
  text: String,
  caretAfter: (String, String, Int) -> Int = { old, new, caret -> canvasCaretAfter(old, new, caret.toUInt()).toInt() },
): List<PlacedRun> {
  val shown = runs.joinToString("") { it.text }
  val place = { at: Int -> if (shown == text) at else caretAfter(shown, text, at).coerceIn(0, text.length) }
  var at = 0
  return runs.map { run ->
    val start = at
    at += run.text.length
    PlacedRun(run, place(start), place(at))
  }
}

/** The field's text with the formatting of its pieces; the characters stay as typed. */
internal fun styledTyping(text: String, runs: List<PlacedRun>, styles: RunStyles): AnnotatedString {
  val builder = AnnotatedString.Builder(text)
  for ((run, start, end) in runs) {
    if (start < end) builder.addStyle(if (run.maybeLink != null) styles.ofLink(run) else styles.of(run), start, end)
  }
  return builder.toAnnotatedString()
}

/** The name being typed after an `@` at the caret, as in the composer; `null` in a mention that is already there. */
internal fun mentionQuery(text: String, caret: Int, runs: List<PlacedRun>): String? {
  val query = Mentions.activeQuery(text, caret) ?: return null
  val at = mentionStart(caret, query)
  return query.takeIf { runs.none { it.run.maybeMention != null && at in it.start until it.end } }
}

/** Where the `@` before the typed [query] is. */
internal fun mentionStart(caret: Int, query: String): Int = caret - query.length - 1

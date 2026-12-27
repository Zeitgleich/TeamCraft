package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.teamcraft_ffi.CanvasRunItem

class NotesTextTest {
  private val styles = RunStyles(
    maybeMeId = "1",
    accent = Color.Blue,
    codeBackground = Color.LightGray,
    ownMention = Color.Red,
    ownMentionBackground = Color.Yellow,
  )

  @Test
  fun aNameIsLookedUpAfterAnAtButNotInsideAMention() {
    val runs = listOf(run("ask "), run("@Bob Example", maybeMention = "2"), run(" or @an"))
    val text = runs.joinToString("") { it.text }
    val placed = placedRuns(runs, text)

    assertEquals("an", mentionQuery(text, text.length, placed))
    assertNull(mentionQuery(text, "ask @Bo".length, placed))
    assertNull(mentionQuery(text, "ask".length, placed))
    assertEquals(text.length - 3, mentionStart(text.length, "an"))
  }

  @Test
  fun formattingMovesWithTheTypingUntilThePageFollows() {
    val runs = listOf(run("ask "), run("@Bob", maybeMention = "2"))
    // Two characters typed at the start; the page doesn't have them yet.
    val placed = placedRuns(runs, "I ask @Bob") { _, _, caret -> caret + 2 }

    assertEquals(listOf(2 to 6, 6 to 10), placed.map { it.start to it.end })
    val styled = styledTyping("I ask @Bob", placed, styles)
    assertEquals("I ask @Bob", styled.text)
    val mention = styled.spanStyles.single { it.item.fontWeight == FontWeight.SemiBold }
    assertEquals(6 to 10, mention.start to mention.end)
    assertEquals(Color.Blue, mention.item.color)
  }

  @Test
  fun placesNeverLeaveTheText() {
    val placed = placedRuns(listOf(run("long text")), "") { _, _, caret -> caret }

    assertEquals(listOf(0 to 0), placed.map { it.start to it.end })
    assertEquals("", styledTyping("", placed, styles).text)
  }

  @Test
  fun aMentionOfTheUserIsHighlighted() {
    assertEquals(Color.Yellow, styles.of(run("@Ann", maybeMention = "1")).background)
    assertEquals(Color.Unspecified, styles.of(run("@Bob", maybeMention = "2")).background)
    assertEquals(Color.Unspecified, styles.of(run("plain")).color)
  }

  private fun run(text: String, maybeMention: String? = null) = CanvasRunItem(
    text = text,
    isBold = false,
    isItalic = false,
    isStrike = false,
    isCode = false,
    maybeLink = null,
    maybeMention = maybeMention,
  )
}

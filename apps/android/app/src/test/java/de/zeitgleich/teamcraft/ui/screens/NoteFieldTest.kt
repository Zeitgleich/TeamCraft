package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.teamcraft_ffi.CanvasEdit
import uniffi.teamcraft_ffi.CanvasInlineMark
import uniffi.teamcraft_ffi.CanvasMarkChange

class NoteFieldTest {
  private val edits = mutableListOf<CanvasEdit>()

  @Test
  fun aFormattingPickedAtTheCaretGoesWithTheNextTypingOnly() {
    val field = field("one ")
    field.toggle(CanvasInlineMark.BOLD, emptyList())
    assertEquals(setOf(CanvasInlineMark.BOLD), field.active(emptyList()))

    field.type("one t")
    field.type("one tw")

    assertEquals(
      listOf(
        CanvasEdit.Type("b", "one ", "one t", listOf(CanvasMarkChange(CanvasInlineMark.BOLD, true))),
        CanvasEdit.Type("b", "one t", "one tw", emptyList()),
      ),
      edits,
    )
  }

  @Test
  fun aPickedFormattingIsGoneOnceTheCaretMoves() {
    val field = field("one")
    field.toggle(CanvasInlineMark.CODE, emptyList())
    // The keyboard marks the word it completes; the caret stays.
    field.change(field.value.copy(composition = TextRange(0, 3)), isCode = false)
    assertEquals(setOf(CanvasInlineMark.CODE), field.active(emptyList()))

    field.select(1, 1)
    assertTrue(field.active(emptyList()).isEmpty())
  }

  @Test
  fun formattingOfTheTextIsPickedOffAndBack() {
    val field = field("bold")
    val inText = listOf(CanvasInlineMark.BOLD)
    field.toggle(CanvasInlineMark.BOLD, inText)
    assertTrue(field.active(inText).isEmpty())
    assertEquals(mapOf(CanvasInlineMark.BOLD to false), field.picked)
    field.toggle(CanvasInlineMark.BOLD, inText)
    assertTrue(field.picked.isEmpty())
    assertTrue(edits.isEmpty())
  }

  @Test
  fun aSelectionIsFormattedWhicheverWayItWasMade() {
    val field = field("one two")
    field.select(7, 4)
    field.toggle(CanvasInlineMark.ITALIC, emptyList())

    assertEquals(listOf(CanvasEdit.ToggleMark("b", "one two", "one two", 4u, 7u, CanvasInlineMark.ITALIC)), edits)
    assertTrue(field.picked.isEmpty())
  }

  @Test
  fun theCaretGoesBehindAnInsertedLinkAndStaysWithASelection() {
    val field = field("see ")
    field.setLink("https://example.com", "docs", hasLink = false)
    assertTrue(field.awaitsCaret)
    field.follow("see docs", caret = 8)
    assertEquals(TextFieldValue("see docs", TextRange(8)), field.value)
    assertFalse(field.awaitsCaret)

    field.select(4, 8)
    field.setLink("https://example.com/a", "", hasLink = true)
    assertFalse(field.awaitsCaret)
    field.follow("see docs", caret = 0)
    assertEquals(TextRange(4, 8), field.value.selection)
  }

  @Test
  fun enterSplitsTheBlockAndIsALineBreakInCode() {
    val field = field("onetwo")
    field.type("one\ntwo\nthree")
    assertEquals(CanvasEdit.Enter("b", "onetwo", "onetwo three", 3u), edits.single())

    edits.clear()
    val code = field("a")
    code.change(TextFieldValue("a\n", TextRange(2)), isCode = true)
    assertEquals(CanvasEdit.Type("b", "a", "a\n", emptyList()), edits.single())
  }

  private fun field(text: String) = NoteField("b", text, text.length, { edits += it }) { _, _, caret -> caret }

  private fun NoteField.type(text: String) = change(TextFieldValue(text, TextRange(text.length)), isCode = false)

  private fun NoteField.select(start: Int, end: Int) = change(value.copy(selection = TextRange(start, end)), isCode = false)
}

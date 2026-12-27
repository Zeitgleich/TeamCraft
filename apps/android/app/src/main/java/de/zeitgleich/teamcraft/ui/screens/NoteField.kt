package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import uniffi.teamcraft_ffi.CanvasEdit
import uniffi.teamcraft_ffi.CanvasInlineMark
import uniffi.teamcraft_ffi.CanvasMarkChange
import uniffi.teamcraft_ffi.canvasCaretAfter

/**
 * What the user types in a block of the notes (#2361): the field's text and selection, which edits
 * of the page its changes are, and the formatting picked for what is typed next. The text is the
 * user's while they type; what the page has comes in through [follow].
 */
@Stable
internal class NoteField(
  val blockId: String,
  shown: String,
  caret: Int,
  private val edit: (CanvasEdit) -> Unit,
  private val caretAfter: (String, String, Int) -> Int = { old, new, at -> canvasCaretAfter(old, new, at.toUInt()).toInt() },
) {
  var value by mutableStateOf(TextFieldValue(shown, TextRange(caret.coerceIn(0, shown.length))))
    private set

  /** Formatting switched on or off at the caret, for the text typed next; gone once the caret moves. */
  var picked by mutableStateOf(emptyMap<CanvasInlineMark, Boolean>())
    private set

  /** The core puts text in (a mention, a link) and its answer says where the caret goes. */
  var awaitsCaret by mutableStateOf(false)
    private set

  /** The block's text as the own edits left it: what the next one starts from. */
  private var synced = shown

  /** The block as the page has it once every own edit got its answer, another member's changes included. */
  fun follow(shown: String, caret: Int) {
    if (shown != synced && value.text == synced) {
      val old = synced
      val place = { at: Int -> (if (awaitsCaret) caret else caretAfter(old, shown, at)).coerceIn(0, shown.length) }
      value = TextFieldValue(shown, TextRange(place(value.selection.start), place(value.selection.end)))
      synced = shown
    }
    awaitsCaret = false
  }

  /** The keyboard changed the field. Enter splits the block; in code it is a line break. */
  fun change(next: TextFieldValue, isCode: Boolean) {
    if (next.text == value.text) {
      if (next.selection != value.selection) picked = emptyMap()
      value = next
      return
    }
    awaitsCaret = false
    val lineBreak = if (isCode) -1 else next.text.indexOf('\n')
    if (lineBreak >= 0) {
      // The first line break splits the block; further ones (a paste) become spaces.
      val text = next.text.removeRange(lineBreak, lineBreak + 1).replace('\n', ' ')
      edit(CanvasEdit.Enter(blockId, synced, text, lineBreak.toUInt()))
      synced = text
      value = TextFieldValue(text, TextRange(lineBreak))
    } else {
      edit(CanvasEdit.Type(blockId, synced, next.text, picked.map { (mark, isOn) -> CanvasMarkChange(mark, isOn) }))
      synced = next.text
      value = next
    }
    picked = emptyMap()
  }

  /** The user picks [userId] for the name typed from [start] up to the caret. */
  fun mention(userId: String, start: Int) {
    awaitsCaret = true
    edit(CanvasEdit.Mention(blockId, synced, value.text, start.toUInt(), value.selection.start.toUInt(), userId))
  }

  /** What the buttons show as on: the formatting of the text there ([inText]) and what was picked over it. */
  fun active(inText: Collection<CanvasInlineMark>): Set<CanvasInlineMark> =
    CanvasInlineMark.entries.filterTo(mutableSetOf()) { picked[it] ?: (it in inText) }

  /** A formatting button: formats the selection, or with only a caret what is typed next. */
  fun toggle(mark: CanvasInlineMark, inText: Collection<CanvasInlineMark>) {
    val selection = value.selection
    if (!selection.collapsed) {
      edit(CanvasEdit.ToggleMark(blockId, synced, value.text, selection.min.toUInt(), selection.max.toUInt(), mark))
      return
    }
    val isOn = !(picked[mark] ?: (mark in inText))
    // Back to what the text there has anyway: nothing picked.
    picked = if (isOn == (mark in inText)) picked - mark else picked + (mark to isOn)
  }

  /** Links the selection, or puts [label] in at the caret; without one the link there gets the new address. */
  fun setLink(url: String, label: String, hasLink: Boolean) {
    val selection = value.selection
    awaitsCaret = selection.collapsed && !hasLink
    edit(CanvasEdit.SetLink(blockId, synced, value.text, selection.min.toUInt(), selection.max.toUInt(), url, label))
  }

  fun removeLink() {
    val selection = value.selection
    edit(CanvasEdit.RemoveLink(blockId, synced, value.text, selection.min.toUInt(), selection.max.toUInt()))
  }
}

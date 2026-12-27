package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.ui.forms.fieldError
import de.zeitgleich.teamcraft.ui.forms.supportingText
import de.zeitgleich.teamcraft.ui.theme.Spacing
import uniffi.teamcraft_ffi.CanvasInlineMark
import uniffi.teamcraft_ffi.CanvasRunItem
import uniffi.teamcraft_ffi.ComposerFormat
import uniffi.teamcraft_ffi.canvasFormatAt
import uniffi.teamcraft_ffi.canvasLinkAddress

/** The composer's formats a page has too, as the page names them. */
private val NOTE_MARKS = mapOf(
  ComposerFormat.BOLD to CanvasInlineMark.BOLD,
  ComposerFormat.ITALIC to CanvasInlineMark.ITALIC,
  ComposerFormat.STRIKE to CanvasInlineMark.STRIKE,
  ComposerFormat.CODE to CanvasInlineMark.CODE,
)

private val NOTE_FORMATS = NOTE_MARKS.keys + ComposerFormat.LINK

/**
 * The formatting of the block the user types in (#2361): bold, italic, strikethrough, code and a
 * link, with the composer's buttons. [runs] is the block's text as the page has it.
 */
@Composable
internal fun NoteFormatBar(field: NoteField, runs: List<CanvasRunItem>) {
  val text = field.value.text
  val selection = field.value.selection
  val format = remember(runs, text, selection) { canvasFormatAt(runs, text, selection.min.toUInt(), selection.max.toUInt()) }
  var isLinking by remember(field) { mutableStateOf(false) }
  val marks = field.active(format.marks)
  val active = NOTE_FORMATS.filterTo(mutableSetOf()) { shown ->
    NOTE_MARKS[shown]?.let { it in marks } ?: (format.maybeLink != null)
  }
  FormatBar(NOTE_FORMATS, active) { chosen ->
    NOTE_MARKS[chosen]?.let { field.toggle(it, format.marks) } ?: run { isLinking = true }
  }
  if (isLinking) {
    NoteLinkDialog(
      maybeCurrent = format.maybeLink,
      asksForText = selection.collapsed && format.maybeLink == null,
      onSave = { url, label ->
        isLinking = false
        field.setLink(url, label, hasLink = format.maybeLink != null)
      },
      onRemove = {
        isLinking = false
        field.removeLink()
      },
      onDismiss = { isLinking = false },
    )
  }
}

/** The address of a link, with its text where none is selected; an address no page may link to is refused at its field. */
@Composable
private fun NoteLinkDialog(
  maybeCurrent: String?,
  asksForText: Boolean,
  onSave: (url: String, label: String) -> Unit,
  onRemove: () -> Unit,
  onDismiss: () -> Unit,
) {
  var label by remember { mutableStateOf("") }
  // The caret behind the address there, ready to change it.
  var address by remember { mutableStateOf(TextFieldValue(maybeCurrent.orEmpty(), TextRange(maybeCurrent.orEmpty().length))) }
  var wasRefused by remember { mutableStateOf(false) }
  val maybeError = if (wasRefused && canvasLinkAddress(address.text) == null) R.string.channel_notes_link_invalid else null
  val addressFocus = remember { FocusRequester() }
  val firstFocus = remember { FocusRequester() }
  LaunchedEffect(Unit) { (if (asksForText) firstFocus else addressFocus).requestFocus() }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(R.string.composer_format_link)) },
    text = {
      Column(verticalArrangement = Arrangement.spacedBy(Spacing.s)) {
        if (asksForText) {
          OutlinedTextField(
            value = label,
            onValueChange = { label = it },
            label = { Text(stringResource(R.string.channel_notes_link_text)) },
            singleLine = true,
            keyboardOptions = textKeyboard(),
            modifier = Modifier.fillMaxWidth().focusRequester(firstFocus),
          )
        }
        OutlinedTextField(
          value = address,
          onValueChange = { address = it },
          label = { Text(stringResource(R.string.channel_notes_link_address)) },
          singleLine = true,
          isError = maybeError != null,
          supportingText = supportingText(maybeError),
          keyboardOptions = textKeyboard(KeyboardCapitalization.None).copy(keyboardType = KeyboardType.Uri),
          modifier = Modifier.fillMaxWidth().focusRequester(addressFocus).fieldError(maybeError),
        )
        if (maybeCurrent != null) {
          TextButton(onClick = onRemove) { Text(stringResource(R.string.channel_notes_link_remove)) }
        }
      }
    },
    confirmButton = {
      TextButton(onClick = {
        val maybeUrl = canvasLinkAddress(address.text)
        if (maybeUrl != null) {
          onSave(maybeUrl, label)
        } else {
          wasRefused = true
          addressFocus.requestFocus()
        }
      }) { Text(stringResource(R.string.channel_notes_link_save)) }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

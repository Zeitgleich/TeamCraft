package de.zeitgleich.teamcraft.ui

import android.content.Context
import android.graphics.Paint
import android.graphics.Typeface
import android.graphics.text.LineBreakConfig
import android.os.Build
import android.text.StaticLayout
import android.text.TextPaint
import android.text.format.DateUtils
import android.util.Log
import android.util.TypedValue
import androidx.annotation.RequiresApi
import de.zeitgleich.teamcraft.ui.screens.FirstRunPrefs
import de.zeitgleich.teamcraft.ui.theme.AppearancePrefs
import kotlin.concurrent.thread

/**
 * One-time costs of the chat list's first frame, paid on a background thread while the process
 * starts (#2627): its text and its settings.
 *
 * Text: the first line of text a process lays out loads the font files and the line
 * breaker; from Android 13, Compose's line-break styles name the locale with Unicode keywords
 * (`-u-lb-strict`), and the first such locale initialises ICU's keyword tables: ~20 ms on a
 * mid-range phone, on the main thread, inside the chat list's first frame. The first date of the
 * list's rows loads ICU's date patterns. These caches are process-wide and thread-safe, so
 * warming them here makes the first frame find them ready.
 *
 * Settings: the list's preference files are read from disk on first use, and the main thread
 * waits for that read; here they are read before the list asks.
 */
object StartWarmup {
  private const val TAG = "TeamCraftStartWarmup"

  /** Not shown anywhere: letters, digits and punctuation, so the line breaker does real work. */
  private const val SAMPLE = "Warm up 0123456789, the quick brown fox: jumps over the lazy dog."
  private const val TEXT_SIZE_SP = 14f
  private const val MEDIUM_WEIGHT = 500

  /** Starts the warm-up; returns at once. Call it only for a start that shows a screen. */
  fun start(context: Context) {
    val appContext = context.applicationContext
    thread(name = "start-warmup") {
      // Only a head start: if it fails, the first frame pays the cost as before.
      runCatching { readListSettings(appContext) }.onFailure { Log.w(TAG, "settings warm-up failed: ${it.javaClass.simpleName}") }
      runCatching { warmText(appContext) }.onFailure { Log.w(TAG, "text warm-up failed: ${it.javaClass.simpleName}") }
    }
  }

  /** The settings the chat list reads while it is composed (ChatList.kt), each loaded once. */
  private fun readListSettings(context: Context) {
    AppearancePrefs.prefs(context).chatListLayout
    ChatSwipePrefs.of(context)
    CollapsedSections.of(context)
    SelectedSpace.of(context)
    ChannelOrders.of(context)
    FavoriteOrder.of(context)
    FirstRunPrefs.prefs(context).hasAnsweredNotificationPrompt
  }

  private fun warmText(context: Context) {
    val metrics = context.resources.displayMetrics
    val paint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { textSize = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, TEXT_SIZE_SP, metrics) }
    for (typeface in typefaces()) {
      paint.typeface = typeface
      StaticLayout.Builder.obtain(SAMPLE, 0, SAMPLE.length, paint, metrics.widthPixels).build()
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) warmLineBreakStyles(paint, metrics.widthPixels)
    // The chat list's times (ChatList.kt `listTime`): today, this week, older.
    val now = System.currentTimeMillis()
    DateUtils.formatDateTime(context, now, DateUtils.FORMAT_SHOW_TIME)
    DateUtils.formatDateTime(context, now, DateUtils.FORMAT_SHOW_WEEKDAY or DateUtils.FORMAT_ABBREV_WEEKDAY)
    DateUtils.formatDateTime(context, now, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_ABBREV_MONTH)
  }

  /** The line breakers of the styles Compose's `LineBreak` presets map to (strict, normal, loose, phrases). */
  @RequiresApi(Build.VERSION_CODES.TIRAMISU)
  private fun warmLineBreakStyles(paint: TextPaint, widthPx: Int) {
    val configs = listOf(
      LineBreakConfig.Builder().setLineBreakStyle(LineBreakConfig.LINE_BREAK_STYLE_STRICT).build(),
      LineBreakConfig.Builder().setLineBreakStyle(LineBreakConfig.LINE_BREAK_STYLE_NORMAL).build(),
      LineBreakConfig.Builder().setLineBreakStyle(LineBreakConfig.LINE_BREAK_STYLE_LOOSE).build(),
      LineBreakConfig.Builder().setLineBreakWordStyle(LineBreakConfig.LINE_BREAK_WORD_STYLE_PHRASE).build(),
    )
    for (config in configs) {
      StaticLayout.Builder.obtain(SAMPLE, 0, SAMPLE.length, paint, widthPx).setLineBreakConfig(config).build()
    }
  }

  /** The system font in the weights the lists use (names, unread names, labels). */
  private fun typefaces(): List<Typeface> = buildList {
    add(Typeface.DEFAULT)
    add(Typeface.DEFAULT_BOLD)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) add(Typeface.create(Typeface.DEFAULT, MEDIUM_WEIGHT, false))
  }
}

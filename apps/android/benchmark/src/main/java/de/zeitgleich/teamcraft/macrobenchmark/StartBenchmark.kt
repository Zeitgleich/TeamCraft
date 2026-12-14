package de.zeitgleich.teamcraft.macrobenchmark

import androidx.benchmark.macro.CompilationMode
import androidx.benchmark.macro.ExperimentalMetricApi
import androidx.benchmark.macro.Metric
import androidx.benchmark.macro.StartupMode
import androidx.benchmark.macro.StartupTimingMetric
import androidx.benchmark.macro.TraceSectionMetric
import androidx.benchmark.macro.junit4.MacrobenchmarkRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Cold start of the app on release code (docs/performance.md, "Android start on release code").
 *
 * `coldStart*` times the platform's start until the first frame (`timeToInitialDisplay`); it works
 * signed in or out. `coldStartToChatList*` times until the chat list shows the core's rows (the app's
 * `start.channel_list` trace section): the device must already be signed in to the `benchmark`
 * build, whose data is its own. A signed-out start never shows a chat list, the section never ends
 * and the run fails instead of reporting a start that measured nothing.
 */
@RunWith(AndroidJUnit4::class)
class StartBenchmark {
  @get:Rule val rule = MacrobenchmarkRule()

  /** The shipped profile, compiled as the store's installer would (`speed-profile`). */
  @Test
  fun coldStartWithProfile() = coldStart(CompilationMode.Partial(), listOf(StartupTimingMetric()))

  /** No ahead-of-time code: the worst start, e.g. right after an update before dexopt ran. */
  @Test
  fun coldStartWithoutCompilation() = coldStart(CompilationMode.None(), listOf(StartupTimingMetric()))

  @Test
  fun coldStartToChatListWithProfile() = coldStart(CompilationMode.Partial(), chatListMetrics())

  @Test
  fun coldStartToChatListWithoutCompilation() = coldStart(CompilationMode.None(), chatListMetrics())

  /** Perf.beginStart ... Perf.chatListShown: the signed-in start until the chat list is usable. */
  @OptIn(ExperimentalMetricApi::class)
  private fun chatListMetrics() = listOf(
    StartupTimingMetric(),
    TraceSectionMetric(START_SECTION, TraceSectionMetric.Mode.First),
  )

  private fun coldStart(compilation: CompilationMode, metrics: List<Metric>) = rule.measureRepeated(
    packageName = PACKAGE,
    metrics = metrics,
    compilationMode = compilation,
    iterations = ITERATIONS,
    startupMode = StartupMode.COLD,
    setupBlock = { pressHome() },
  ) {
    startActivityAndWait()
  }

  private companion object {
    const val PACKAGE = "de.zeitgleich.teamcraft.benchmark"
    const val START_SECTION = "start.channel_list"
    const val ITERATIONS = 10
  }
}

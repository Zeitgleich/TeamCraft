package de.zeitgleich.teamcraft.crash

import android.content.Context

/**
 * The platform crash SDK (docs/crash-reports.md, "The Android SDK"): sentry-android in the `full`
 * flavor, nothing in `libre` ([CrashSdks]). [CrashReports] decides when it runs.
 */
interface CrashSdk {
  /** Whether this build can send crash reports at all; the settings show the switch only then. */
  val isAvailable: Boolean

  /** Whether the SDK runs now, so [startTransaction] can start one. Cheap; any thread. */
  val isRunning: Boolean get() = false

  /** Starts capturing with [settings], or restarts with them when they changed. */
  fun start(context: Context, settings: CrashSdkSettings)

  /** Stops capturing and sending; reports not sent yet stay on the device until the next start. */
  fun stop()

  /**
   * Starts a transaction ([Perf]); `null` while the SDK isn't running or the trace rate left this
   * one out. [name] and [op] come from the core's list of measures.
   */
  fun startTransaction(name: String, op: String, startedAtMs: Long): PerfHandle? = null

  /**
   * Reports a handled failure the user saw as an error message instead of a crash. [what] names the
   * place, [cause] the exception's class; never a message, which may hold a file name. Does nothing
   * while the SDK isn't running. The core's log ring comes along as breadcrumbs, like for a crash.
   */
  fun captureHandled(what: String, cause: String) = Unit

  /**
   * Reports something the app did that it shouldn't, as a warning: [what] names the kind, [where]
   * the call site (a function name); never content. Once per call site is the caller's business.
   * Does nothing while the SDK isn't running.
   */
  fun captureWarning(what: String, where: String) = Unit
}

/** What the SDK is started with: the instance's setting, this build's release and the installation. */
data class CrashSdkSettings(
  val config: CrashConfig,
  /** `teamcraft@<version>`, as the other apps report it. */
  val release: String,
  /** The random installation ID, the report's only `user` field. */
  val installationId: String,
)

/** A build without a crash SDK (`libre`): never captures, never sends. */
object NoCrashSdk : CrashSdk {
  override val isAvailable = false

  override fun start(context: Context, settings: CrashSdkSettings) = Unit

  override fun stop() = Unit
}

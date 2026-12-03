package de.zeitgleich.teamcraft.core

/**
 * Where an own message stands (issue #2536): the clock while queued, one tick once the server has
 * it, two grey ticks once a device of every other member has it, two blue ticks once read, and
 * "not sent" when refused. The core decides it (teamcraft-client-api `send_state`); the app only
 * maps it to an icon, so the order of the checks is the same as on desktop, web and iOS.
 */
enum class SendState {
  Queued,
  Sent,
  Delivered,
  Read,
  Failed,
  ;

  /** Two ticks: delivered or read. */
  val hasDoubleTick: Boolean get() = this == Delivered || this == Read

  /** Whether the list's footer has something to say beyond the plain "sent" tick. */
  val isWorthALine: Boolean get() = this != Sent

  companion object {
    /**
     * The state of [message], an own message: the core's answer in [maybeExtras], or, while those
     * are on their way (a row shown before the core answered), what the pending bit of its ID says.
     * A state of a newer core shows like [Sent].
     */
    fun shown(message: Message, maybeExtras: MessageExtras?): SendState {
      val maybeWire = maybeExtras?.takeIf { it.message == message.id }?.sendState
        ?: return if (message.isPending) Queued else Sent
      return when (maybeWire) {
        "queued" -> Queued
        "sent" -> Sent
        "delivered" -> Delivered
        "read" -> Read
        "failed" -> Failed
        else -> Sent
      }
    }
  }
}

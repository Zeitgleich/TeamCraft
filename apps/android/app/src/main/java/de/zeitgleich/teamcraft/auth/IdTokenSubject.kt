package de.zeitgleich.teamcraft.auth

/**
 * The subject a session's ID token names, parsed once per token (issue #2533): the app asks for the
 * account with every call into the core, and parsing the token each time (Base64 and JSON) cost more
 * than many of the calls. A refreshed token is parsed once more; no token names no subject. Not
 * thread-safe: the session's lock guards it.
 */
internal class IdTokenSubject {
  private var maybeToken: String? = null
  private var maybeSubject: String? = null

  /** The subject [maybeIdToken] names; [parse] runs only for a token other than the last one. */
  fun of(maybeIdToken: String?, parse: () -> String?): String? {
    if (maybeIdToken == null) return null
    // The same token is the same object: equals answers at once, and a new one is kept below.
    if (maybeIdToken != maybeToken) maybeSubject = parse()
    maybeToken = maybeIdToken
    return maybeSubject
  }
}

package de.zeitgleich.teamcraft.auth

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The account is asked with every call into the core: its ID token is parsed once (issue #2533). */
class IdTokenSubjectTest {
  @Test
  fun theSameTokenIsParsedOnce() {
    val subjects = IdTokenSubject()
    var parses = 0
    repeat(1_000) {
      assertEquals(SUBJECT, subjects.of(TOKEN) { SUBJECT.also { parses += 1 } })
    }
    assertEquals(1, parses)
  }

  @Test
  fun aRefreshedTokenIsParsedAgain() {
    val subjects = IdTokenSubject()
    var parses = 0
    subjects.of(TOKEN) { SUBJECT.also { parses += 1 } }
    assertEquals(OTHER_SUBJECT, subjects.of("$TOKEN.refreshed") { OTHER_SUBJECT.also { parses += 1 } })
    // An equal token from another read (a session loaded again) is the one parsed before.
    assertEquals(OTHER_SUBJECT, subjects.of(String("$TOKEN.refreshed".toCharArray())) { SUBJECT.also { parses += 1 } })
    assertEquals(2, parses)
  }

  @Test
  fun noTokenNamesNoSubject() {
    val subjects = IdTokenSubject()
    subjects.of(TOKEN) { SUBJECT }
    assertNull(subjects.of(null) { SUBJECT })
  }

  @Test
  fun aTokenThatDoesNotParseNamesNoSubjectUntilAnotherComes() {
    val subjects = IdTokenSubject()
    var parses = 0
    assertNull(subjects.of(TOKEN) { null.also { parses += 1 } })
    assertNull(subjects.of(TOKEN) { SUBJECT.also { parses += 1 } })
    assertEquals(1, parses)
  }

  private companion object {
    const val TOKEN = "header.payload.signature"
    const val SUBJECT = "subject-a"
    const val OTHER_SUBJECT = "subject-b"
  }
}

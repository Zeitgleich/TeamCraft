package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.runtime.mutableStateOf
import kotlinx.coroutines.Job
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ComposerSend
import de.zeitgleich.teamcraft.core.ComposerSendState
import de.zeitgleich.teamcraft.core.DraftCopy
import de.zeitgleich.teamcraft.core.DraftFileItem
import de.zeitgleich.teamcraft.core.DraftFileStateWire
import de.zeitgleich.teamcraft.core.PickedFile
import de.zeitgleich.teamcraft.core.SendAttempt
import de.zeitgleich.teamcraft.core.SendAttemptStore
import de.zeitgleich.teamcraft.core.ShownSends

/** Sending, scheduling and what comes back, without a screen or a core (#2844). */
class ComposerStateTest {
  private val host = FakeHost()
  private var sentCount = 0
  private val composer = composer()

  @After
  fun forgetTheReply() {
    ReplyTarget.current.value = null
  }

  @Test
  fun aSentMessageShowsAtOnceAndLeavesAnEmptyComposer() {
    composer.type(" lunch :) ")
    composer.options.priority = "urgent"
    composer.options.alsoToChannel = true
    ReplyTarget.current.value = reply()

    composer.send(shown())

    val row = host.shownSends.all.value.getValue(PLACE).single()
    assertEquals("lunch EMOJI", row.message.body)
    assertEquals("urgent", row.extras.priority)
    assertEquals("77", row.extras.maybeReply?.maybeMessage)
    assertEquals("", composer.text)
    assertEquals("normal", composer.options.priority)
    assertTrue("a thread's choice stays", composer.options.alsoToChannel)
    assertNull(ReplyTarget.current.value)
    assertEquals(1, sentCount)
    val message = host.sends.single().message
    assertEquals("lunch EMOJI", message.text("body"))
    assertEquals("urgent", message.text("priority"))
    assertEquals("77", message.text("maybe_reply_to"))

    host.sends.single().succeed()
    assertEquals("", host.drafts().last())
    assertEquals(1, sentCount)
  }

  @Test
  fun aSecondTapSendsNothing() {
    composer.type("lunch")
    composer.send(shown(maybeMe = null))
    composer.send(shown(maybeMe = null))
    assertEquals(1, host.sends.size)
  }

  @Test
  fun aFailedSendGivesEverythingBack() {
    val photo = picked("a.txt", draftId = "d1")
    composer.type("lunch")
    composer.files = listOf(photo)
    composer.options.priority = "important"
    composer.options.isSilent = true
    ReplyTarget.current.value = reply()
    val draft = listOf(item("d1"), item("d2"))

    composer.send(shown(draft = draft))
    assertTrue(composer.files.isEmpty())
    assertTrue(composer.otherFiles(draft).isEmpty())

    host.sends.single().fail()
    assertTrue(host.shownSends.all.value.isEmpty())
    assertEquals("lunch", composer.text)
    assertEquals("lunch", host.drafts().last())
    assertEquals(listOf(photo), composer.files)
    assertEquals(listOf("d2"), composer.otherFiles(draft).map { it.id })
    assertEquals("important", composer.options.priority)
    assertTrue(composer.options.isSilent)
    assertEquals(reply(), ReplyTarget.current.value)
    assertTrue(host.composerSend.state(KEY) is ComposerSendState.Failed)
  }

  @Test
  fun whatWasTypedSinceAFailedSendStays() {
    composer.type("lunch")
    composer.options.priority = "important"
    composer.send(shown())
    composer.type("the next one")
    composer.options.priority = "urgent"
    val other = reply().copy(messageId = "88")
    ReplyTarget.current.value = other

    host.sends.single().fail()

    assertEquals("the next one", composer.text)
    assertEquals("urgent", composer.options.priority)
    assertEquals(other, ReplyTarget.current.value)
    assertTrue(host.drafts().isEmpty())
  }

  /** The list can't draw the row yet (a file the draft doesn't list): the composer waits, full. */
  @Test
  fun aSendTheListCannotShowKeepsTheComposerUntilTheCoreHasIt() {
    val file = picked("a.txt")
    composer.type("lunch")
    composer.files = listOf(file)

    composer.send(shown())
    assertTrue(host.shownSends.all.value.isEmpty())
    assertEquals("lunch", composer.text)
    assertEquals(listOf(file), composer.files)
    assertEquals(0, sentCount)

    host.sends.single().succeed()
    assertEquals("", composer.text)
    assertTrue(composer.files.isEmpty())
    assertEquals(listOf(file), host.sentFiles)
    assertEquals(1, sentCount)
  }

  @Test
  fun aSendTakesItsFilesAndTheDraftsAndLeavesLaterOnes() {
    val file = picked("a.txt", draftId = "d1")
    val later = picked("later.txt")
    composer.files = listOf(file)

    composer.send(shown(draft = listOf(item("d1"), item("d2"), item("d3", state = "failed"))))
    composer.files = composer.files + later
    host.sends.single().succeed()

    val sources = host.sends.single().message.getValue("files").jsonArray.map { it.jsonObject.getValue("source").jsonObject }
    assertEquals(listOf("path", "draft"), sources.map { it.text("kind") })
    assertEquals("d2", sources.last().text("id"))
    assertEquals(listOf(later), composer.files)
    assertEquals(listOf("d2"), host.sentDraftIds)
  }

  @Test
  fun anExpiredDraftFileStopsTheSend() {
    composer.type("lunch")
    composer.send(shown(draft = listOf(item("d1", state = "expired"))))
    assertTrue(host.sends.isEmpty())
    assertEquals("lunch", composer.text)
    assertEquals(listOf(R.string.composer_draft_files_expired), host.failures)
  }

  @Test
  fun aVoiceMessageLeavesTheTextAlone() {
    composer.type("half a thought")
    composer.sendVoice(picked("voice.ogg"))
    assertEquals("half a thought", composer.text)
    assertEquals("", host.messages("send_message").single().text("body"))
    assertEquals(1, sentCount)
  }

  @Test
  fun aScheduledMessageClearsTheComposer() {
    composer.type("lunch :)")
    composer.options.wantsAcknowledgement = true
    ReplyTarget.current.value = reply()

    composer.schedule(DUE_AT)

    val scheduled = host.actions("schedule_message").single()
    assertEquals(DUE_AT.toString(), scheduled.text("due_at"))
    val message = scheduled.getValue("message").jsonObject
    assertEquals("lunch EMOJI", message.text("body"))
    assertEquals("true", message.text("wants_acknowledgement"))
    assertEquals("77", message.text("maybe_reply_to"))
    assertTrue(message.getValue("files").jsonArray.isEmpty())
    assertEquals("", composer.text)
    assertEquals("", host.drafts().last())
    assertNull(ReplyTarget.current.value)
    assertEquals(1, sentCount)
  }

  @Test
  fun aRefusedScheduleComesBackAndItsRetryIsTheSameMessage() {
    composer.type("lunch")
    composer.schedule(DUE_AT)
    host.refuseLast()
    assertEquals("lunch", composer.text)

    composer.schedule(DUE_AT)
    val (first, retry) = scheduledIds()
    assertEquals(first, retry)

    // The server took it: the same words again are another message.
    composer.type("lunch")
    composer.schedule(DUE_AT)
    assertNotEquals(retry, scheduledIds().last())
  }

  @Test
  fun anotherTextAfterARefusedScheduleIsAnotherMessage() {
    composer.type("lunch")
    composer.schedule(DUE_AT)
    host.refuseLast()
    composer.type("dinner")
    composer.type("lunch")
    composer.schedule(DUE_AT)
    val (first, second) = scheduledIds()
    assertNotEquals(first, second)
  }

  /** Leaving stores the last words once, and only when the pause hadn't. */
  @Test
  fun leavingStoresTheWaitingDraft() {
    composer.type("half a thou")
    composer.draftSave.edit(composer.text)
    composer.saveWaitingDraft()
    composer.saveWaitingDraft()
    assertEquals(listOf("half a thou"), host.drafts())
  }

  /** The user left while it was sent; the core refuses it: the draft has the text for the next visit. */
  @Test
  fun aSendThatFailsAfterLeavingIsBackInTheDraft() {
    composer.type("lunch")
    composer.send(shown())
    val next = composer()

    host.sends.single().fail()

    assertEquals("", next.text)
    assertEquals("lunch", host.drafts().last())
    assertTrue(host.composerSend.state(next.key) is ComposerSendState.Failed)
  }

  @Test
  fun aThreadsComposerTakesNoReplyOfTheConversation() {
    ReplyTarget.current.value = reply()
    val inThread = composer(maybeThread = "55")
    inThread.type("lunch")
    inThread.send(shown())
    val message = host.sends.single().message
    assertEquals("55", message.text("maybe_thread"))
    assertEquals("null", message.text("maybe_reply_to"))
  }

  private fun composer(maybeThread: String? = null) = ComposerState(
    host = host,
    conversationId = CONVERSATION,
    maybeThread = maybeThread,
    textState = mutableStateOf(""),
    options = ComposerOptions(),
    onSent = { sentCount += 1 },
    convertEmoji = { it.replace(":)", "EMOJI") },
  )

  private fun scheduledIds() =
    host.actions("schedule_message").map { it.getValue("message").jsonObject.text("maybe_client_message_id") }

  private fun shown(maybeMe: String? = "me", draft: List<DraftFileItem> = emptyList()) =
    ShownInComposer(maybeMe = maybeMe, draftFiles = draft, maybeLinkPreview = null)

  private fun reply() = ReplyTarget.Target(CONVERSATION, messageId = "77", excerpt = "where?", authorName = "Alice", maybeAuthorId = "300")

  private fun picked(name: String, draftId: String? = null) =
    PickedFile(fileName = name, mediaType = "text/plain", path = "/staging/$name", maybeDraft = draftId?.let { DraftCopy(it, "/staging/draft-$it") })

  private fun item(id: String, state: String = "ready") =
    DraftFileItem(id = id, fileName = "$id.txt", mediaType = "text/plain", wireState = DraftFileStateWire(state))

  /** The app around the composer: keeps what it was asked for; a send ends when the test says so. */
  private class FakeHost : ComposerHost {
    override val pickedFiles = mutableMapOf<String, List<PickedFile>>()
    override val goneDraftFiles = mutableListOf<String>()
    override val composerSend = ComposerSend(MemoryStore())
    override val shownSends = ShownSends()
    val sends = mutableListOf<Send>()
    val sentFiles = mutableListOf<PickedFile>()
    val sentDraftIds = mutableListOf<String>()
    val failures = mutableListOf<Int>()
    private val acted = mutableListOf<JsonObject>()
    private var lastRefused: () -> Unit = {}

    override fun pickedKey(conversation: String, maybeThread: String?) = "$conversation/${maybeThread.orEmpty()}"

    override fun act(action: String, onRefused: () -> Unit): Job {
      val parsed = Json.parseToJsonElement(action).jsonObject
      acted += parsed
      if (parsed.name == "schedule_message") lastRefused = onRefused
      return Job()
    }

    override fun sendFromComposer(key: String, attempt: SendAttempt, action: String, onFailed: () -> Unit, onSent: () -> Unit): Job {
      sends += Send(
        message = Json.parseToJsonElement(action).jsonObject.getValue("message").jsonObject,
        succeed = {
          composerSend.succeeded(key, attempt)
          onSent()
        },
        fail = {
          composerSend.failed(key, attempt, R.string.error_generic)
          onFailed()
        },
      )
      return Job()
    }

    override fun removePicked(conversation: String, maybeThread: String?, file: PickedFile) = Unit

    override fun pickedSent(sent: List<PickedFile>, draftIds: List<String>) {
      sentFiles += sent
      sentDraftIds += draftIds
    }

    override fun showFailure(message: Int) {
      failures += message
    }

    fun refuseLast() = lastRefused()

    fun actions(name: String) = acted.filter { it.name == name }

    fun messages(name: String) = actions(name).map { it.getValue("message").jsonObject }

    /** The texts stored as the draft, in order. */
    fun drafts() = actions("set_draft").map { it.text("body") }

    private val JsonObject.name get() = text("action")
  }

  private class Send(val message: JsonObject, val succeed: () -> Unit, val fail: () -> Unit)

  private class MemoryStore : SendAttemptStore {
    private val attempts = mutableMapOf<String, SendAttempt>()

    override fun load(key: String) = attempts[key]

    override fun save(key: String, attempt: SendAttempt) {
      attempts[key] = attempt
    }

    override fun clear(key: String) {
      attempts.remove(key)
    }
  }

  private companion object {
    const val CONVERSATION = "4242"
    const val KEY = "4242/"
    const val DUE_AT = 1_900_000_000_000L
    val PLACE = ShownSends.Place(CONVERSATION)

    fun JsonObject.text(name: String) = getValue(name).jsonPrimitive.content
  }
}

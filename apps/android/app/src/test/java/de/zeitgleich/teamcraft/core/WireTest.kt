package de.zeitgleich.teamcraft.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A thumbnail's key as the core names it: the SHA-256 of its bytes, in hex. */
private const val THUMBNAIL_KEY = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

/** Decodes samples in the shape teamcraft-client-api serializes them. */
class WireTest {
  @Test
  fun snapshotAndMessagesDecode() {
    val snapshot = WireJson.decodeFromString(
      ChatSnapshot.serializer(),
      """
      {"me":{"id":"1","username":"alice","display_name":"Alice","presence":"Online","maybe_custom_status":null,
             "avatar_hue":10,"is_guest":false,"is_bot":false},
       "users":[],"spaces":[{"id":"5","name":"Company","hue":3,"unread_count":2,"mention_count":0}],
       "conversations":[{"id":"7","maybe_space":"5","kind":"Public","category":"Channels","name":"general","topic":"",
                         "member_ids":["1"],"unread_count":2,"mention_count":0,"is_favorite":false,"is_muted":false,
                         "can_post":true,"bookmarks":[]}],
       "message_counts":[["7",3]],"security":{"my_fingerprint":"ab","contacts":[]}}
      """,
    )
    assertEquals("Alice", snapshot.name("1"))
    assertEquals("general", snapshot.conversation("7")?.name)
    assertFalse(snapshot.conversation("7")!!.isDirect)

    val window = WireJson.decodeFromString(
      MessageWindow.serializer(),
      """
      {"conversation":"7","start":0,"total":2,"messages":[
        {"id":"10","conversation":"7","author":"1","kind":"User","sent_at":1700000000000,"body":"hi","is_edited":false,
         "reactions":[{"emoji":"👍","count":1,"reacted_by_me":true}],"reply_count":0,"maybe_thread":null},
        {"id":"4611686018427387905","conversation":"7","author":"1","kind":{"System":"Joined"},"sent_at":1,"body":"",
         "is_edited":false,"reactions":[],"reply_count":0,"maybe_thread":null}]}
      """,
    )
    assertFalse(window.messages[0].isPending)
    assertTrue(window.messages[1].isPending)
    assertNotNull(window.messages[1].maybeSystemEvent)
    assertEquals(null, snapshot.security.backup)
  }

  @Test
  fun theNotesFlagDecodesAndDefaultsToFalse() {
    val notes = WireJson.decodeFromString(
      Conversation.serializer(),
      """{"id":"9","kind":"Direct","name":"","is_notes_to_self":true}""",
    )
    assertTrue(notes.isNotesToSelf)
    val older = WireJson.decodeFromString(Conversation.serializer(), """{"id":"9","kind":"Direct","name":"Amy"}""")
    assertFalse(older.isNotesToSelf)
  }

  @Test
  fun theKeyBackupStateDecodesAndToleratesNewMethods() {
    val security = WireJson.decodeFromString(
      SecuritySnapshot.serializer(),
      """
      {"my_fingerprint":"ab","contacts":[],
       "backup":{"is_stored":true,"has_pending_upload":false,"recovery":["passphrase","organization","hardware_key"],
                 "passphrase_set_at":1700000000000}}
      """,
    )
    val backup = security.backup!!
    assertTrue(backup.isStored)
    assertTrue(backup.hasPassphrase)
    assertTrue(backup.hasOrganization)
    assertEquals(1_700_000_000_000L, backup.passphraseSetAt)
  }

  @Test
  fun theOwnAccountMismatchDecodesFromTheRosterAndDefaultsToFalse() {
    // The roster status as the core serializes it, with the fields the phone doesn't read (issue #1880).
    val mismatched = WireJson.decodeFromString(
      SecuritySnapshot.serializer(),
      """
      {"my_fingerprint":"ab","contacts":[],
       "owners":{"version":3,"owners":[{"user":"1"}],"recommended_minimum":2,"warning_lead_ms":1,
                 "is_own_account_mismatched":true,"signing_problem":{"issue":"contradictory","users":["2"]}}}
      """,
    )
    assertTrue(mismatched.owners!!.isOwnAccountMismatched)
    val fine = WireJson.decodeFromString(
      SecuritySnapshot.serializer(),
      """{"my_fingerprint":"ab","owners":{"version":3,"owners":[],"recommended_minimum":2,"warning_lead_ms":1}}""",
    )
    assertFalse(fine.owners!!.isOwnAccountMismatched)
    assertEquals(null, WireJson.decodeFromString(SecuritySnapshot.serializer(), """{"my_fingerprint":"ab"}""").owners)
  }

  @Test
  fun legalHoldsDecodeAndAConversationIsLookedUpByItsId() {
    val security = WireJson.decodeFromString(
      SecuritySnapshot.serializer(),
      """
      {"my_fingerprint":"ab","legal_holds":[
        {"conversation_id":"5","reference":"Case 2026-14","placed_at":1700000000000},
        {"conversation_id":"9","reference":"Matter B","placed_at":1700000100000}]}
      """,
    )
    assertEquals(2, security.legalHolds.size)
    assertEquals("Case 2026-14", security.legalHold("5")?.reference)
    assertEquals(1_700_000_100_000L, security.legalHold("9")?.placedAt)
    assertEquals(null, security.legalHold("6"))
  }

  @Test
  fun noLegalHoldsBeforeAPolicyWasVerified() {
    val security = WireJson.decodeFromString(SecuritySnapshot.serializer(), """{"my_fingerprint":"ab"}""")
    assertTrue(security.legalHolds.isEmpty())
    assertEquals(null, security.legalHold("5"))
  }

  @Test
  fun formerAccountsNameOldMessagesAndDeletedOnesGetTheAppsName() {
    val snapshot = WireJson.decodeFromString(
      ChatSnapshot.serializer(),
      """
      {"me":{"id":"1","username":"alice","display_name":"Alice"},
       "users":[{"id":"2","username":"sam","display_name":"Sam Doe"}],
       "former_users":[{"id":"3","username":"bea","display_name":"Bea Former","is_deactivated":true},
                       {"id":"4","username":"","display_name":"Deleted user","is_deactivated":true,"is_deleted":true}]}
      """,
    ).namingDeletedUsers("Gelöschter Nutzer")
    assertEquals(listOf("2"), snapshot.users.map { it.id })
    assertEquals("Bea Former", snapshot.name("3"))
    assertEquals("Gelöschter Nutzer", snapshot.name("4"))
    assertEquals("", snapshot.user("4")?.username)
    assertFalse(snapshot.user("3")!!.isOffered)
    assertTrue(snapshot.user("2")!!.isOffered)
  }

  @Test
  fun answersDecodeWithTransfersAndUnknownFields() {
    val answer = decodeAnswer(
      """
      {"answer":"message_extras","extras":[{"message":"10","priority":"urgent","is_pinned":true,"future_field":1,
        "files":[{"conversation":"7","message":"10","file_id":"f","file_name":"a.pdf","media_type":"application/pdf",
                  "size_bytes":200,"transfer":{"state":"uploading","done_bytes":50,"total_bytes":200}}]}]}
      """,
    )
    val extras = answer.extras.single()
    assertTrue(extras.isPinned)
    assertEquals(0.25f, extras.files.single().transfer.maybeProgress!!, 0.001f)
    assertTrue(!extras.isSendFailed)
  }

  @Test
  fun aRejectedMessageDecodesAsFailed() {
    val answer = decodeAnswer("""{"answer":"message_extras","extras":[{"message":"10","is_send_failed":true}]}""")
    assertTrue(answer.extras.single().isSendFailed)
  }

  @Test
  fun aFilesThumbnailIsAReferenceWithItsSize() {
    val file = """
      {"conversation":"7","message":"10","file_id":"3","file_name":"a.jpg","media_type":"image/jpeg","size_bytes":9,
       "thumbnail":{"key":"$THUMBNAIL_KEY","size":{"width":640,"height":480}},"transfer":{"state":"remote"}}
    """
    val decoded = WireJson.decodeFromString(FileInfo.serializer(), file)
    assertEquals(ThumbnailRef(THUMBNAIL_KEY, PixelSize(640, 480)), decoded.maybeThumbnail)
    assertEquals(640f / 480f, decoded.maybeThumbnail!!.maybeSize!!.maybeAspectRatio)
    // A re-read of the same message is equal, so its row doesn't recompose.
    assertEquals(decoded, WireJson.decodeFromString(FileInfo.serializer(), file))
    // The size is left out when the core couldn't read the picture's header.
    val unsized = file.replace(""","size":{"width":640,"height":480}""", "")
    assertEquals(ThumbnailRef(THUMBNAIL_KEY), WireJson.decodeFromString(FileInfo.serializer(), unsized).maybeThumbnail)
  }

  @Test
  fun aSizeWithoutAreaHasNoAspectRatio() {
    assertEquals(null, PixelSize(0, 480).maybeAspectRatio)
    assertEquals(null, PixelSize(640, 0).maybeAspectRatio)
  }

  @Test
  fun aLinkPreviewsPictureIsAReference() {
    val preview = WireJson.decodeFromString<LinkPreview>(
      """{"url":"https://example.com","maybe_title":"Example","maybe_image":{"key":"$THUMBNAIL_KEY","size":{"width":1200,"height":630}}}""",
    )
    assertEquals(ThumbnailRef(THUMBNAIL_KEY, PixelSize(1200, 630)), preview.maybeImage)
    assertEquals(null, WireJson.decodeFromString<LinkPreview>("""{"url":"https://example.com"}""").maybeImage)
  }

  @Test
  fun aFileNamesItsSenderAndTimeForTheViewer() {
    val decoded = WireJson.decodeFromString(
      FileInfo.serializer(),
      """{"conversation":"7","message":"10","file_id":"3","file_name":"a.jpg","media_type":"image/jpeg",
          "size_bytes":9,"transfer":{"state":"remote"},"maybe_sender":"42","maybe_sent_at":1700000000000}""",
    )
    assertEquals("42", decoded.maybeSender)
    assertEquals(1_700_000_000_000L, decoded.maybeSentAt)
    val older = WireJson.decodeFromString(
      FileInfo.serializer(),
      """{"conversation":"7","message":"10","file_id":"3","file_name":"a.jpg","media_type":"image/jpeg",
          "size_bytes":9,"transfer":{"state":"remote"}}""",
    )
    assertEquals(null, older.maybeSender)
    assertEquals(null, older.maybeSentAt)
  }

  @Test
  fun aFileWithoutThumbnailHasNone() {
    val decoded = WireJson.decodeFromString(
      FileInfo.serializer(),
      """{"conversation":"7","message":"10","file_id":"3","file_name":"a.pdf","media_type":"application/pdf",
          "size_bytes":9,"thumbnail":null,"transfer":{"state":"remote"}}""",
    )
    assertEquals(null, decoded.maybeThumbnail)
  }

  @Test
  fun uploadRetriesAndStallsSayWhy() {
    fun transfer(json: String) = WireJson.decodeFromString(FileTransfer.serializer(), json)
    assertTrue(transfer("""{"state":"uploading","done_bytes":0,"total_bytes":9,"failed_attempts":2}""").isRetrying)
    assertFalse(transfer("""{"state":"uploading","done_bytes":3,"total_bytes":9}""").isRetrying)
    val down = transfer("""{"state":"upload_stalled","reason":"storage_unavailable"}""")
    assertTrue(down.isStorageUnavailable)
    assertTrue(down.isCancellable)
    assertFalse(transfer("""{"state":"upload_stalled","reason":"network"}""").isStorageUnavailable)
  }

  @Test
  fun theOwnProfileKeepsItsFieldsWhenOnlyTheNameChanges() {
    val profile = OwnProfile.parse(
      """{"user_id":"1","title":"Lead","phone":"+49 30 1","has_avatar":true,"avatar_version":"7",
          "display_name_override":"Ada","can_override_display_name":true}""",
    )
    assertTrue(profile.canOverrideDisplayName)
    assertEquals("Ada", profile.maybeDisplayNameOverride)
    assertEquals("""{"title":"Lead","phone":"+49 30 1","display_name":"Grace"}""", profile.updateBody("Grace"))
    assertEquals("""{"title":"Lead","phone":"+49 30 1"}""", profile.updateBody(null))
  }

  @Test
  fun anOlderServerOffersNoNameChange() {
    val profile = OwnProfile.parse("""{"user_id":"1","has_avatar":false}""")
    assertFalse(profile.canOverrideDisplayName)
    assertEquals(null, profile.maybeDisplayNameOverride)
  }

  @Test
  fun aReplyToOnePictureDecodesAndAnOlderOneStillDoes() {
    val reply = WireJson.decodeFromString<ReplyPreview>(
      """{"maybe_message":"9","author":"5","excerpt":"c.jpg","attachment":{"file_id":"4","file_name":"c.jpg","thumbnail":{"key":"$THUMBNAIL_KEY"},"can_open":true}}""",
    )
    val image = reply.maybeAttachment!!
    assertEquals("4", image.fileId)
    assertEquals(true, image.canOpen)
    assertEquals(ThumbnailRef(THUMBNAIL_KEY), image.maybeThumbnail)
    val older = WireJson.decodeFromString<ReplyPreview>("""{"author":"5","excerpt":"hi"}""")
    assertEquals(null, older.maybeAttachment)
  }

  @Test
  fun draftsAnswerListsEachDraftWithItsPlace() {
    val answer = WireJson.decodeFromString(
      ChatAnswer.serializer(),
      """
      {"answer":"drafts","drafts":[
        {"conversation":"7","maybe_thread":"9","conversation_name":"general","maybe_thread_root":"The plan","body":"half","edited_at":2000},
        {"conversation":"8","conversation_name":"random","body":"text","edited_at":1000}
      ]}
      """,
    )
    assertEquals("9", answer.drafts[0].maybeThread)
    assertEquals("The plan", answer.drafts[0].maybeThreadRoot)
    assertEquals(null, answer.drafts[1].maybeThread)
    assertEquals(1000L, answer.drafts[1].editedAt)
    assertEquals(false, answer.drafts[1].isNotesToSelf)
  }

  @Test
  fun draftsSentAndScheduledInTheNotesCarryTheNotesFlag() {
    val drafts = WireJson.decodeFromString(
      ChatAnswer.serializer(),
      """{"answer":"drafts","drafts":[{"conversation":"7","conversation_name":"","is_notes_to_self":true,"body":"x","edited_at":1}]}""",
    )
    assertEquals(true, drafts.drafts[0].isNotesToSelf)
    val sent = WireJson.decodeFromString(
      ChatAnswer.serializer(),
      """{"answer":"sent_messages","sent":[{"conversation":"7","conversation_name":"","is_notes_to_self":true,"message":"1","sent_at":1}]}""",
    )
    assertEquals(true, sent.sent[0].isNotesToSelf)
    val scheduled = WireJson.decodeFromString<ScheduledMessage>(
      """{"id":"ab","conversation":"7","conversation_name":"","is_notes_to_self":true,"body":"later","due_at":1,"status":"waiting"}""",
    )
    assertEquals(true, scheduled.isNotesToSelf)
    assertEquals(false, WireJson.decodeFromString<ScheduledMessage>("""{"id":"ab","conversation":"7","due_at":1}""").isNotesToSelf)
  }

  @Test
  fun sentMessageOfOnlyFilesHasAnEmptyExcerptAndACount() {
    val answer = WireJson.decodeFromString(
      ChatAnswer.serializer(),
      """
      {"answer":"sent_messages","sent":[
        {"conversation":"7","conversation_name":"general","message":"11","excerpt":"","file_count":2,"sent_at":1000},
        {"conversation":"7","conversation_name":"general","message":"10","excerpt":"hello","sent_at":900}
      ]}
      """,
    )
    assertEquals(2, answer.sent[0].fileCount)
    assertEquals("", answer.sent[0].excerpt)
    assertEquals(0, answer.sent[1].fileCount)
  }

  @Test
  fun theHolidayRegionIsAbsentWhileTheWorkspacesApplies() {
    fun region(json: String) = WireJson.decodeFromString(HolidayRegion.serializer(), json)
    val own = region("""{"region":"DE-BY","instance_region":"DE","has_instance_feed":true,"newer":1}""")
    assertEquals("DE-BY", own.maybeRegion)
    assertEquals("DE", own.instanceRegion)
    assertTrue(own.hasInstanceFeed)
    val instance = region("""{"instance_region":"CH-ZH"}""")
    assertEquals(null, instance.maybeRegion)
    assertEquals("CH-ZH", instance.instanceRegion)
    assertFalse(instance.hasInstanceFeed)
    assertEquals(HolidayRegion(), region("{}"))
  }

  @Test
  fun theHolidayRegionRequestLeavesTheRegionOutToGoBack() {
    fun body(maybeRegion: String?) =
      WireJson.encodeToString(SetHolidayRegion.serializer(), SetHolidayRegion(maybeRegion))
    assertEquals("""{"region":"CH-ZH"}""", body("CH-ZH"))
    assertEquals("{}", body(null))
  }

  @Test
  fun theHolidayRegionsAreTheServers() {
    assertEquals(45, HOLIDAY_REGIONS.size)
    assertEquals(HOLIDAY_REGIONS.size, HOLIDAY_REGIONS.toSet().size)
    assertTrue(HOLIDAY_REGIONS.all { it.matches(Regex("[A-Z]{2}(-[A-Z]{2})?")) })
  }

  @Test
  fun aPollDecodesWithItsClosingTimeAndHiddenCounts() {
    val message = WireJson.decodeFromString(
      Message.serializer(),
      """{"id":"70","conversation":"7","author":"1","sent_at":1,"body":"**Poll:** Lunch?",
        "poll":{"question":"Lunch?","options":[{"text":"Pizza","count":0,"is_chosen":true},{"text":"Salad","count":0}],
        "choice":"single","voters":"shown","results":"after_close","are_results_shown":false,
        "closes_at":1800000000000,"voter_count":2,"is_closed":false,"is_mine":true}}""",
    )
    val poll = message.maybePoll!!
    assertEquals("after_close", poll.results)
    assertEquals(false, poll.areResultsShown)
    assertEquals(1_800_000_000_000L, poll.maybeClosesAt)
    assertEquals(listOf(0), poll.myChoices)
    assertEquals(true, poll.isKnownChoice)
  }

  @Test
  fun aPollOfAnOlderCoreShowsItsCounts() {
    val poll = WireJson.decodeFromString(
      Poll.serializer(),
      """{"question":"Q","options":[],"choice":"ranked","voters":"blinded","voter_count":0,"is_closed":false,"is_mine":false}""",
    )
    assertEquals(true, poll.areResultsShown)
    assertEquals(null, poll.maybeClosesAt)
    assertEquals(false, poll.isKnownChoice)
    assertEquals(false, poll.areVotersShown)
  }
}

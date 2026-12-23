//! Runs the requests the UI adapter queued ([`CoreCommand`]) against the server.

use teamcraft_client_api::list_load::{ListLoad, LoadingList};
use teamcraft_client_api::model::{ConversationId, MessageId, PresenceStatus};
use teamcraft_proto::{ManualPresence, SetPresenceRequest, UnixMillis, UpdateConversationMemberRequest};

use super::{Client, PendingAction, list_outcomes};
use crate::api::ServerApi;
use crate::error::CoreError;
use crate::read_position;
use crate::records;
use crate::store::{LocalStore, Table};
use crate::ui_backend::{CommandPart, CoreCommand, history_jump_key};

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Runs a command, whatever its part ([`CommandPart`]): the hosts that are one program (desktop,
  /// mobile, the bridge, tests).
  pub async fn run_ui_command(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    match command.part() {
      CommandPart::Shared => self.run_shared_command(command).await,
      CommandPart::Workspace => self.run_workspace_command(command).await,
      CommandPart::Admin => self.run_admin_command(command).await,
      CommandPart::Settings => self.run_settings_command(command).await,
      CommandPart::Dialogs => self.run_dialogs_command(command).await,
      CommandPart::Member => self.run_member_command(command).await,
      CommandPart::Calendar => self.run_calendar_part_command(command).await,
    }
  }

  /// Marks the conversation read: the badge clears at once and the read position is queued at the
  /// newest row in the local store, or at `maybe_notified` when that is newer (a notification
  /// shows messages the sync has not brought yet, #2079). Reads no message
  /// ([`read_position::mark_read_here`]).
  async fn mark_read_through_newest(
    &mut self,
    conversation: ConversationId,
    maybe_notified: Option<MessageId>,
  ) -> Result<(), CoreError> {
    self.update_account_data(|data, now| data.clear_unread_mark(conversation, now))?;
    let maybe_position = read_position::mark_read_here(&self.store, conversation, maybe_notified)?;
    // The badge clears now, also where the server's count stood in for rows not held; the server's
    // `unread_update` confirms it.
    crate::count_hint::note_read_here(&self.store, conversation, maybe_position)?;
    match maybe_position {
      // Queued: offline, it reaches the server (and the other devices) once back.
      Some(message) => {
        self
          .queue_action(PendingAction::ReadPosition {
            conversation,
            message,
          })
          .await
      },
      None => Ok(()),
    }
  }

  /// Runs a command of [`CommandPart::Shared`]; refuses the others. The web app calls the runner of
  /// each part from where that part's code is (teamcraft-ui `web_core.rs`, `areas.rs`).
  pub async fn run_shared_command(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    let maybe_list = command.loading_list();
    let result = self.run_shared(command).await;
    self.note_list(maybe_list, result)
  }

  /// Runs a command of [`CommandPart::Workspace`]; refuses the others.
  pub async fn run_workspace_command(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    let maybe_list = command.loading_list();
    let result = self.run_workspace(command).await;
    self.note_list(maybe_list, result)
  }

  /// Runs a command of [`CommandPart::Admin`]; refuses the others.
  pub async fn run_admin_command(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    let maybe_list = command.loading_list();
    let result = self.run_admin(command).await;
    self.note_list(maybe_list, result)
  }

  /// Runs a command of [`CommandPart::Settings`]; refuses the others.
  pub async fn run_settings_command(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    let maybe_list = command.loading_list();
    let result = self.run_settings(command).await;
    self.note_list(maybe_list, result)
  }

  /// Runs a command of [`CommandPart::Dialogs`]; refuses the others.
  pub async fn run_dialogs_command(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    let maybe_list = command.loading_list();
    let result = self.run_dialogs(command).await;
    self.note_list(maybe_list, result)
  }

  /// Runs a command of [`CommandPart::Member`]; refuses the others.
  pub async fn run_member_command(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    let maybe_list = command.loading_list();
    let result = self.run_member(command).await;
    self.note_list(maybe_list, result)
  }

  /// Runs a command of [`CommandPart::Calendar`]; refuses the others.
  pub async fn run_calendar_part_command(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    match command {
      CoreCommand::Calendar(command) => Box::pin(self.run_calendar_command(*command)).await,
      other => Err(runs_elsewhere(&other)),
    }
  }

  /// How a command that answers a list ended goes to that list.
  fn note_list(
    &self,
    maybe_list: Option<LoadingList>,
    result: Result<(), CoreError>,
  ) -> Result<(), CoreError> {
    let Some(list) = maybe_list else {
      return result;
    };
    let load = match result {
      Ok(()) => ListLoad::Ready,
      // The list says so itself with a retry (issue #297), or shows its cached rows: no toast too.
      Err(error) => {
        tracing::warn!(%error, "a list could not be read");
        list_outcomes::failed(&error)
      },
    };
    list_outcomes::note(&self.store, list, load)
  }

  async fn run_shared(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    match command {
      CoreCommand::FlushOutbox => self.flush_outbox().await.map(|_| ()),
      // Only the sync loop has the gateway to announce it on; without one there is no one to tell.
      CoreCommand::Typing { .. } | CoreCommand::AnnounceCanvas { .. } => Ok(()),
      CoreCommand::LoadHistoryAt { conversation, at_ms } => {
        let loaded = self.load_messages_from(conversation, at_ms).await;
        // Answered even when loading failed (offline): the UI then shows what is local.
        records::put_json(
          &self.store,
          Table::SyncState,
          &history_jump_key(conversation),
          &at_ms,
        )?;
        loaded.map(|_| ())
      },
      CoreCommand::LoadOlderHistory {
        conversation,
        request,
      } => self.load_older_history(conversation, request).await,
      CoreCommand::FillHistoryGap {
        conversation,
        after,
        edge,
        request,
      } => self.fill_history_gap(conversation, after, edge, request).await,
      CoreCommand::MarkRead { conversation } => self.mark_read_through_newest(conversation, None).await,
      CoreCommand::MarkReadNotified {
        conversation,
        message,
      } => self.mark_read_through_newest(conversation, Some(message)).await,
      #[cfg(not(target_arch = "wasm32"))]
      CoreCommand::FetchSearchHits { hits } => self.fetch_search_hits(&hits).await.map(|_| ()),
      CoreCommand::SetSaved {
        conversation,
        client_message_id,
        is_saved,
      } => self.update_account_data(|data, now| {
        data.set_saved(conversation, client_message_id, is_saved, now);
        true
      }),
      CoreCommand::MarkVoicePlayed { message } => {
        self.update_account_data(|data, _now| data.note_voice_played(message))
      },
      CoreCommand::SetDraft {
        conversation,
        maybe_thread,
        body,
      } => self.update_account_data(|data, now| data.set_draft(conversation, maybe_thread, &body, now)),
      CoreCommand::TakeDraftFiles { ids } => self.take_draft_files(&ids),
      CoreCommand::RemoveDraftFile { id } => {
        self.remove_draft_file(&id)?;
        // Gives it up at the server now.
        self.upload_pending().await.map(|_| ())
      },
      // On the heap like the scheduled sends: delivery opens a group DM, a big future.
      CoreCommand::QueueBugReport { report } => Box::pin(self.queue_bug_report(report)).await,
      CoreCommand::WriteSettings { writes } => self.write_synced_settings(&writes),
      CoreCommand::AddBackground { name, picture } => self.add_background(name, picture).await.map(|_| ()),
      CoreCommand::DeleteBackground { id } => self.delete_background(id).await,
      CoreCommand::SetServerPin {
        conversation,
        target,
        is_pinned,
      } => self.set_server_pin(conversation, target, is_pinned).await,
      CoreCommand::Ballot(command) => self.ballot_command(command).await,
      CoreCommand::Acknowledge {
        conversation,
        message,
      } => self.acknowledge(conversation, message).await,
      CoreCommand::MarkUnread { conversation, from } => self.mark_unread(conversation, from),
      CoreCommand::MarkReadThrough {
        conversation,
        message,
      } => {
        // The position moves here now, forward only, so the badge goes without the round trip.
        read_position::note_local(&self.store, conversation, message)?;
        // Queued: offline, it reaches the server (and the other devices) once back.
        self
          .queue_action(PendingAction::ReadPosition {
            conversation,
            message,
          })
          .await
      },
      CoreCommand::MarkReactionsSeen {
        conversation,
        reactions,
      } => {
        self
          .queue_action(PendingAction::ReactionsSeen {
            conversation,
            reactions,
          })
          .await
      },
      CoreCommand::MarkThreadRead {
        conversation,
        thread,
        message,
      } => {
        // Like a conversation's: the thread's count goes now, the position follows to the server.
        crate::thread_read::note_local(&self.store, conversation, thread, message)?;
        self
          .queue_action(PendingAction::ThreadReadPosition {
            conversation,
            thread,
            message,
          })
          .await
      },
      CoreCommand::RefreshPresence { users } => self.refresh_presence(&users).await,
      CoreCommand::RefreshReadReceipts { conversation } => self.refresh_read_receipts(conversation).await,
      CoreCommand::UploadFiles => self.upload_pending().await.map(|_| ()),
      CoreCommand::GeneratePreviews => self.generate_pending_previews().await.map(|_| ()),
      // The host fetches the composer's previews beside its loop (`ComposerFetches`), never here.
      CoreCommand::ComposerLinkChanged { .. } => Ok(()),
      CoreCommand::DownloadFile {
        conversation,
        attachment,
      } => self
        .download_attachment_to_disk(conversation, attachment)
        .await
        .map(|_| ()),
      // Downloads run inline here: there is no transfer in flight to control.
      CoreCommand::ControlDownload { attachment, control } => {
        tracing::debug!(attachment_id = %attachment, ?control, "no download list without a host");
        Ok(())
      },
      CoreCommand::RefreshMembers { conversation } => self.refresh_members(conversation).await,
      CoreCommand::RefreshChannelAnchor { conversation } => self.refresh_channel_anchor(conversation).await,
      other => Err(runs_elsewhere(&other)),
    }
  }

  async fn run_workspace(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    match command {
      CoreCommand::CreateSpace { request } => self.create_space(&request).await.map(|_| ()),
      CoreCommand::UpdateSpace { space, request } => self.update_space(space, &request).await.map(|_| ()),
      CoreCommand::CreateChannelWith { space, options } => {
        self.create_channel_with(space, *options).await.map(|_| ())
      },
      CoreCommand::UpdateChannel {
        conversation,
        request,
      } => self.update_channel(conversation, &request).await,
      CoreCommand::MoveChannel {
        conversation,
        request,
      } => self.move_channel(conversation, &request).await,
      CoreCommand::SnoozeChannelInactivity { conversation } => {
        self.snooze_channel_inactivity(conversation).await
      },
      CoreCommand::RefreshChannelBrowser { space } => self.refresh_channel_browser(space).await.map(|_| ()),
      CoreCommand::JoinChannel { conversation } => self.join_channel(conversation).await,
      CoreCommand::ExtendGuest {
        space,
        user,
        expires_at_ms,
      } => {
        self
          .extend_guest(space, user, teamcraft_proto::UnixMillis(expires_at_ms))
          .await
      },
      CoreCommand::AcknowledgeSponsorships { through_ms } => {
        self
          .acknowledge_sponsorships(teamcraft_proto::UnixMillis(through_ms))
          .await
      },
      CoreCommand::RequestAdminJoin { conversation } => self.request_admin_join(conversation).await,
      CoreCommand::WithdrawAdminJoin { conversation } => self.withdraw_admin_join(conversation).await,
      CoreCommand::ApproveAdminJoin {
        conversation,
        user,
        history,
      } => self.approve_admin_join_sharing(conversation, user, history).await,
      CoreCommand::DeclineAdminJoin { conversation, user } => {
        self.decline_admin_join(conversation, user).await
      },
      CoreCommand::JoinSpace { space } => self.join_space(space).await,
      CoreCommand::LeaveChannel {
        conversation,
        deletes_if_last,
      } => self.leave_channel(conversation, deletes_if_last).await,
      CoreCommand::DeleteChannel { conversation } => self.delete_channel(conversation).await,
      CoreCommand::DeleteSpace { space } => self.delete_space(space).await,
      CoreCommand::PrepareSpaceDeletion { space } => self.prepare_space_deletion(space).await,
      CoreCommand::RefreshCategories { space } => self.refresh_categories(space).await.map(|_| ()),
      CoreCommand::CreateCategory { space, name } => self.create_category(space, &name).await,
      CoreCommand::RenameCategory {
        space,
        category,
        name,
      } => self.rename_category(space, category, &name).await,
      CoreCommand::DeleteCategory { space, category } => self.delete_category(space, category).await,
      CoreCommand::AddMemberWithHistory {
        conversation,
        user,
        history,
      } => {
        self
          .add_member_with_history(conversation, user, Some(history))
          .await
      },
      CoreCommand::RemoveMember { conversation, user } => self.remove_member(conversation, user).await,
      CoreCommand::RetryRemoval { conversation, user } => self.retry_removal(conversation, user).await,
      CoreCommand::DiscardRemoval { conversation, user } => self.discard_removal(conversation, user).await,
      CoreCommand::InviteToSpace {
        space,
        email,
        is_guest,
        channels,
        maybe_expires_at,
        maybe_message,
      } => {
        self
          .invite_to_space(space, &email, is_guest, channels, maybe_expires_at, maybe_message)
          .await
      },
      CoreCommand::AddPeopleToChannel {
        conversation,
        people,
        history,
        joins_space,
      } => {
        self
          .add_people_to_channel(conversation, &people, history, joins_space)
          .await
      },
      CoreCommand::RefreshSpaceRoster { space } => {
        self.refresh_space_roster(space).await?;
        self.refresh_space_invites(space).await
      },
      CoreCommand::SetSpaceRole { space, user, role } => self.set_space_role(space, user, role).await,
      CoreCommand::SetChannelRole {
        conversation,
        user,
        role,
      } => match self.set_channel_role(conversation, user, role).await? {
        // Somebody who signs roles here hears when their device can't; the server's change stands.
        super::RoleSigning::Unsigned if self.could_sign_channel_roles(conversation)? => {
          Err(CoreError::RoleChangeNotConfirmed)
        },
        _ => Ok(()),
      },
      CoreCommand::SignReviewedChannelRoles {
        conversation,
        roles,
        at_cursor,
      } => match self
        .sign_reviewed_channel_roles(conversation, &roles, at_cursor)
        .await?
      {
        super::RoleSigning::Signed => Ok(()),
        // The panel shows the new list and says it changed (`ChannelRolesReview`).
        super::RoleSigning::ReviewOutdated => Err(CoreError::InvalidRequest(
          "the channel's roles changed while they were reviewed".into(),
        )),
        super::RoleSigning::Unsigned => Err(CoreError::InvalidRequest(
          "these roles can't be signed in a way the channel's members accept".into(),
        )),
      },
      CoreCommand::RefreshChannelRoles { conversation } => {
        self.refresh_members(conversation).await?;
        self.sync_channel_roles(conversation).await?;
        self.note_role_key_standings(conversation).await
      },
      CoreCommand::RemoveSpaceMember { space, user } => self.remove_space_member(space, user).await,
      CoreCommand::RevokeSpaceInvite { space, invite } => self.revoke_space_invite(space, invite).await,
      CoreCommand::ResendSpaceInvite { space, invite } => self.resend_space_invite(space, invite).await,
      CoreCommand::AddSpaceMembers {
        space,
        users,
        is_guest,
      } => self.add_space_members(space, &users, is_guest).await,
      CoreCommand::RefreshCustomEmoji => Box::pin(self.refresh_custom_emoji()).await,
      CoreCommand::RefreshStickerPacks => Box::pin(self.refresh_sticker_packs()).await,
      CoreCommand::Strict { conversation, step } => Box::pin(self.run_strict_step(conversation, step)).await,
      other => Err(runs_elsewhere(&other)),
    }
  }

  async fn run_admin(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    match command {
      CoreCommand::AddOrgBackground { name, picture } => {
        self.add_org_background(name, picture).await.map(|_| ())
      },
      CoreCommand::DeleteOrgBackground { id } => self.delete_org_background(id).await,
      CoreCommand::SetOrgBackgroundRule { rule } => {
        self
          .set_org_background_rule(rule.mode, rule.maybe_default, rule.guests_exempt, rule.order)
          .await
      },
      CoreCommand::AddCustomEmoji { shortcode, picture } => {
        Box::pin(self.add_custom_emoji(shortcode, picture)).await
      },
      CoreCommand::RenameCustomEmoji { id, shortcode } => {
        Box::pin(self.rename_custom_emoji(id, shortcode)).await
      },
      CoreCommand::DeleteCustomEmoji { id } => Box::pin(self.delete_custom_emoji(id)).await,
      CoreCommand::CreateStickerPack { name } => Box::pin(self.create_sticker_pack(name)).await.map(|_| ()),
      CoreCommand::AddSticker {
        pack,
        name,
        alt,
        picture,
      } => Box::pin(self.add_sticker(pack, name, alt, picture)).await,
      CoreCommand::ChangeStickerPack { pack, change } => {
        Box::pin(self.change_sticker_pack(pack, change)).await
      },
      CoreCommand::DeleteStickerPack { pack } => Box::pin(self.delete_sticker_pack(pack)).await,
      other => Err(runs_elsewhere(&other)),
    }
  }

  async fn run_member(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    match command {
      CoreCommand::SetFavorite {
        conversation,
        is_favorite,
      } => {
        let request = UpdateConversationMemberRequest {
          maybe_is_favorite: Some(is_favorite),
          ..Default::default()
        };
        self
          .api
          .update_member(conversation, self.account.user_id, &request)
          .await?;
        self.refresh_conversation(conversation).await
      },
      CoreCommand::SetPresence {
        presence,
        maybe_until,
      } => {
        let manual = match presence {
          PresenceStatus::Online => ManualPresence::Auto,
          PresenceStatus::Busy => ManualPresence::Busy,
          PresenceStatus::DoNotDisturb => ManualPresence::DoNotDisturb,
          PresenceStatus::BeRightBack => ManualPresence::BeRightBack,
          PresenceStatus::Away => ManualPresence::Away,
          PresenceStatus::Offline => ManualPresence::Invisible,
        };
        let request = SetPresenceRequest {
          // Every manual status may end by itself ("Reset after", issue #1578); automatic can't.
          maybe_until: maybe_until
            .filter(|_| manual != ManualPresence::Auto)
            .map(UnixMillis),
          manual,
        };
        self.queue_action(PendingAction::Presence { request }).await
      },
      CoreCommand::Reminder(command) => self.run_reminder_command(command),
      // On the heap: sealing catches the group up, a big future that would otherwise sit in the frame
      // of every caller of this dispatch (the desktop core thread, 1 MiB on Windows).
      CoreCommand::ScheduleMessage { message, due_at_ms } => {
        Box::pin(self.schedule_message(message, due_at_ms)).await
      },
      CoreCommand::UpdateScheduled { id, body, due_at_ms } => {
        Box::pin(self.update_scheduled(id, body, due_at_ms)).await
      },
      CoreCommand::CancelScheduled { id } => Box::pin(self.cancel_scheduled(id)).await,
      CoreCommand::SendScheduledNow { id } => Box::pin(self.send_scheduled_now(id)).await,
      CoreCommand::SaveSearch { id, name, query } => self.update_account_data(|data, now| {
        data.save_search(id, &name, &query, now);
        true
      }),
      CoreCommand::DeleteSavedSearch { id } => self.update_account_data(|data, now| {
        data.delete_saved_search(id, now);
        true
      }),
      CoreCommand::SearchDirectory { query } => self.search_directory(&query).await.map(|_| ()),
      CoreCommand::RefreshPrivacy => self.refresh_privacy().await.map(|_| ()),
      CoreCommand::RefreshCallHistory => self.refresh_call_history().await,
      CoreCommand::DismissSuspectDeletions => self.dismiss_suspect_deletions(),
      CoreCommand::RetryDmSetup { conversation } => self.retry_dm_setup(conversation).await,
      CoreCommand::SetUpMeetingChat {
        conversation,
        meeting,
        invitees,
      } => {
        self
          .set_up_meeting_chat_from(conversation, Some(meeting), &invitees)
          .await?;
        self.clear_meeting_setup_owed(conversation)?;
        // docs/calendar.md §6.5: a space-wide meeting's space members go into the group as soon as
        // it is founded, not only with the next read of the meetings.
        if let Err(error) = self.sync_calendar_meetings().await {
          tracing::debug!(conversation_id = %conversation, %error, "the space's members wait for the next read of the meetings");
          return Ok(());
        }
        self.add_space_meeting_joiners().await
      },
      CoreCommand::UpdateMeetingChatMembers {
        conversation,
        meeting,
        invitees,
        removed,
      } => self
        .update_meeting_chat_members_from(conversation, Some(meeting), &invitees, &removed)
        .await
        .map(|_| ()),
      CoreCommand::AddPeopleToCall {
        from,
        in_call,
        added,
        maybe_title,
        key,
      } => self
        .add_people_to_call(from, &in_call, &added, maybe_title, key)
        .await
        .map(|_| ()),
      CoreCommand::AcceptCallMove { from, to } => self.accept_call_move(from, to).await,
      CoreCommand::LetIntoMeetingChat { conversation, user } => {
        self.let_into_meeting_chat(conversation, user).await
      },
      CoreCommand::PrepareGuestLink {
        conversation,
        meeting,
      } => self.prepare_guest_link(conversation, meeting).await,
      CoreCommand::LetGuestIntoMeetingChat {
        conversation,
        guest,
        knock_fingerprint,
        access_ends_at_ms,
      } => {
        self
          .let_guest_into_meeting_chat(conversation, guest, &knock_fingerprint, access_ends_at_ms)
          .await
      },
      CoreCommand::PrepareGuestKeyCode { guest } => self.prepare_guest_key_code(guest).await,
      CoreCommand::NoteMeetingLobby { meeting, has_lobby } => self.note_meeting_lobby(meeting, has_lobby),
      CoreCommand::NoteMeetingSchedule { meeting, note } => self.note_meeting_schedule(meeting, note),
      CoreCommand::ForgetMeetingRecords { meeting } => self.forget_meeting_records(meeting),
      CoreCommand::ReopenMeetingRecords { meeting, organizer } => {
        self.reopen_meeting_records(meeting, organizer).map(|_| ())
      },
      CoreCommand::SyncMeetingAdmitters {
        meeting,
        conversation,
        server_times,
      } => self
        .sync_scheduled_meeting_admitters(meeting, conversation, server_times)
        .await
        .map(drop),
      CoreCommand::CheckMeetingAdmission { conversation } => self.check_meeting_admission(conversation).await,
      CoreCommand::ChangeMeetingHosts {
        meeting,
        conversation,
        co_hosts,
        maybe_new_organizer,
      } => {
        let change = super::HostsChange {
          meeting,
          conversation,
          co_hosts,
          maybe_new_organizer,
        };
        self.change_meeting_hosts(&change).await
      },
      CoreCommand::SetCustomStatus { maybe_status } => {
        let now = self.now_ms();
        self
          .set_custom_status(maybe_status.and_then(|status| status.to_wire(now)))
          .await
      },
      other => Err(runs_elsewhere(&other)),
    }
  }

  async fn run_settings(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    match command {
      CoreCommand::SetLastSeenVisibility { visibility } => self.set_last_seen_visibility(visibility).await,
      CoreCommand::RefreshOwnDevices => self.refresh_own_devices().await,
      CoreCommand::RevokeOwnDevice { device } => {
        self.revoke_device(device).await?;
        self.refresh_own_devices().await
      },
      CoreCommand::RenameOwnDevice { device, name } => self.rename_own_device(device, &name).await,
      CoreCommand::TestPushOwnDevice { device } => self.test_push_own_device(device).await,
      other => Err(runs_elsewhere(&other)),
    }
  }

  async fn run_dialogs(&mut self, command: CoreCommand) -> Result<(), CoreError> {
    match command {
      CoreCommand::CreateShareLink {
        conversation,
        attachment,
        maybe_expires_in_seconds,
        maybe_max_downloads,
        maybe_password,
      } => {
        let settings = crate::client::files::ShareLinkSettings {
          maybe_expires_in_seconds,
          maybe_max_downloads,
          maybe_password: maybe_password.map(|mut password| {
            // The text is wiped when `password` drops; the secret owns the bytes from here.
            teamcraft_crypto::secret::SecretBytes::new(std::mem::take(&mut password.0).into_bytes())
          }),
        };
        self
          .create_share_link(conversation, attachment, settings)
          .await
          .map(|_| ())
      },
      CoreCommand::RevokeShareLink {
        attachment, share_id, ..
      } => self.revoke_share_link(attachment, &share_id).await,
      CoreCommand::RefreshShareLinks { attachment } => self.refresh_share_links(attachment).await,
      other => Err(runs_elsewhere(&other)),
    }
  }
}

/// A command given to another part's runner: a mistake of the host, refused before anything runs.
fn runs_elsewhere(command: &CoreCommand) -> CoreError {
  CoreError::InvalidRequest(format!(
    "a command of {:?} given to the wrong part",
    command.part()
  ))
}

impl CoreCommand {
  /// The list this request answers, whose status follows how it ends.
  fn loading_list(&self) -> Option<LoadingList> {
    match self {
      Self::RefreshCallHistory => Some(LoadingList::CallHistory),
      Self::SearchDirectory { query } => Some(LoadingList::directory(query)),
      Self::RefreshMembers { conversation } => Some(LoadingList::Members {
        conversation: *conversation,
      }),
      _ => None,
    }
  }
}

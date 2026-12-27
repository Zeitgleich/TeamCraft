use crate::wire_enum::wire_enum;

wire_enum! {
  /// What a conversation is (ARCHITECTURE.md §4.1).
  pub enum ConversationKind {
    Dm => "dm",
    Group => "group",
    Channel => "channel",
    /// The chat of a meeting; created with the meeting, outside spaces.
    Meeting => "meeting",
    /// A space's one encryption group of its members who aren't guests, shared by its team
    /// calendars (docs/calendar.md §5.2, e2ee.md §4.15). Never shown as a chat.
    SpaceMembers => "space_members",
    /// The workspace's one encryption group of its members who aren't guests, shared by its
    /// whole-team calendars (docs/calendar.md §4.2a). Never shown as a chat; in no space.
    WorkspaceMembers => "workspace_members",
    /// The encryption group of one personal calendar its owner shares with single people
    /// (docs/calendar.md §5.4). Never shown as a chat; in no space.
    CalendarShare => "calendar_share",
  }
}

impl ConversationKind {
  /// An encryption group of calendars, never shown as a chat: a space's or the workspace's members
  /// group, whose members follow the space or the accounts, or a shared personal calendar's, whose
  /// members follow its owner's list.
  pub fn is_members_group(&self) -> bool {
    matches!(
      self,
      Self::SpaceMembers | Self::WorkspaceMembers | Self::CalendarShare
    )
  }
}

wire_enum! {
  /// Who can find and join a channel.
  pub enum ConversationVisibility {
    Public => "public",
    Private => "private",
  }
}

wire_enum! {
  /// Which history a newly added member can read (e2ee.md).
  pub enum HistoryPolicy {
    /// Only messages from the moment of joining.
    FromJoin => "from_join",
    /// The complete history, shared with the new member's devices.
    Full => "full",
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn kind_wire_format_is_stable() {
    assert_eq!(serde_json::to_string(&ConversationKind::Dm).unwrap(), "\"dm\"");
    assert_eq!(
      serde_json::to_string(&ConversationKind::Group).unwrap(),
      "\"group\""
    );
    assert_eq!(
      serde_json::to_string(&ConversationKind::Channel).unwrap(),
      "\"channel\""
    );
    assert_eq!(
      serde_json::to_string(&ConversationKind::SpaceMembers).unwrap(),
      "\"space_members\""
    );
    assert_eq!(
      serde_json::to_string(&ConversationKind::WorkspaceMembers).unwrap(),
      "\"workspace_members\""
    );
    assert_eq!(
      serde_json::to_string(&ConversationKind::CalendarShare).unwrap(),
      "\"calendar_share\""
    );
  }

  #[test]
  fn history_policy_wire_format_is_stable() {
    assert_eq!(
      serde_json::to_string(&HistoryPolicy::FromJoin).unwrap(),
      "\"from_join\""
    );
    assert_eq!(
      serde_json::from_str::<HistoryPolicy>("\"full\"").unwrap(),
      HistoryPolicy::Full
    );
  }

  #[test]
  fn unknown_variants_are_preserved() {
    let kind: ConversationKind = serde_json::from_str("\"broadcast\"").unwrap();
    assert_eq!(kind, ConversationKind::Unknown("broadcast".into()));
    assert_eq!(serde_json::to_string(&kind).unwrap(), "\"broadcast\"");
    let policy: HistoryPolicy = serde_json::from_str("\"last_30_days\"").unwrap();
    assert_eq!(policy.as_str(), "last_30_days");
  }

  #[test]
  fn non_string_input_is_rejected() {
    assert!(serde_json::from_str::<ConversationVisibility>("5").is_err());
  }
}

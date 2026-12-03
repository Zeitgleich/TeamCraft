-- Whole-team calendars (docs/calendar.md §4.2a): calendars of the whole workspace, read and written
-- by every member who isn't a guest, sealed in the instance's one `workspace_members` group. And the
-- edit rule of team and whole-team calendars (§4.2b, D6), a mirror of what their signed anchor says.

ALTER TABLE calendars DROP CONSTRAINT calendars_kind_check;
ALTER TABLE calendars
  ADD CONSTRAINT calendars_kind_check CHECK (kind IN ('personal', 'team', 'workspace'));
-- A whole-team calendar has neither an owner nor a space: the existing checks already say so for
-- every kind but `personal` and `team`, and a name, like a team calendar's.
ALTER TABLE calendars
  ADD CONSTRAINT calendars_workspace_scope
  CHECK (kind <> 'workspace' OR (owner_user_id IS NULL AND space_id IS NULL));
ALTER TABLE calendars
  ADD COLUMN edit_rule text NOT NULL DEFAULT 'everyone'
  CHECK (edit_rule IN ('everyone', 'creator_and_admins'));
CREATE INDEX calendars_workspace_idx ON calendars (id) WHERE kind = 'workspace';

-- The workspace's one members group: a conversation without a space, never shown as a chat.
ALTER TABLE conversations DROP CONSTRAINT conversations_kind_check;
ALTER TABLE conversations
  ADD CONSTRAINT conversations_kind_check
  CHECK (kind IN ('dm', 'group', 'channel', 'meeting', 'space_members', 'workspace_members'));
CREATE UNIQUE INDEX conversations_workspace_members_idx ON conversations ((true))
  WHERE kind = 'workspace_members' AND deleted_at IS NULL;

-- Its member list follows the accounts: a new member account is added, an account made a guest (or
-- a bot) is taken out. Deactivation leaves the row: the leaver run removes the person from the
-- encryption group with signed removals, as from channels (docs/calendar.md §9.3). The encryption
-- group follows by the members' apps (self-adds, signed removals), never by this list alone.
CREATE FUNCTION workspace_members_group_follows() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.kind = 'member' THEN
    INSERT INTO memberships (conversation_id, user_id, role)
      SELECT c.id, NEW.id, 'member' FROM conversations c
      WHERE c.kind = 'workspace_members' AND c.deleted_at IS NULL
      ON CONFLICT DO NOTHING;
  ELSE
    DELETE FROM memberships m USING conversations c
      WHERE m.conversation_id = c.id AND c.kind = 'workspace_members' AND m.user_id = NEW.id;
  END IF;
  RETURN NULL;
END
$$;

CREATE TRIGGER workspace_members_group_follows
  AFTER INSERT OR UPDATE OF kind ON users
  FOR EACH ROW EXECUTE FUNCTION workspace_members_group_follows();

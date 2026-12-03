-- A space's one `space_members` group (docs/calendar.md §5.2, e2ee.md §4.15): the encryption group
-- of the space's members who aren't guests, shared by all its team calendars. A conversation the
-- apps never show as a chat; it lives in its space like a channel.
ALTER TABLE conversations DROP CONSTRAINT conversations_kind_check;
ALTER TABLE conversations
  ADD CONSTRAINT conversations_kind_check
  CHECK (kind IN ('dm', 'group', 'channel', 'meeting', 'space_members'));
ALTER TABLE conversations DROP CONSTRAINT conversations_space_by_kind;
ALTER TABLE conversations
  ADD CONSTRAINT conversations_space_by_kind
  CHECK ((kind IN ('channel', 'space_members')) = (space_id IS NOT NULL));
-- One per space.
CREATE UNIQUE INDEX conversations_space_members_idx ON conversations (space_id)
  WHERE kind = 'space_members' AND deleted_at IS NULL;

-- Its member list follows the space's: whoever joins the space as a member or space admin is added,
-- whoever becomes a guest is taken out (leaving the space takes them out of all its conversations
-- already). Every path that writes `space_members` (adds, invites, group mappings, role changes)
-- goes through here, so none of them can forget it. The encryption group follows by the members'
-- apps (self-adds, signed removals), never by this list alone.
CREATE FUNCTION space_members_group_follows() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.role = 'guest' THEN
    DELETE FROM memberships m USING conversations c
      WHERE m.conversation_id = c.id AND c.space_id = NEW.space_id AND c.kind = 'space_members'
        AND m.user_id = NEW.user_id;
  ELSE
    INSERT INTO memberships (conversation_id, user_id, role)
      SELECT c.id, NEW.user_id, 'member' FROM conversations c
      WHERE c.space_id = NEW.space_id AND c.kind = 'space_members' AND c.deleted_at IS NULL
      ON CONFLICT DO NOTHING;
  END IF;
  RETURN NULL;
END
$$;

CREATE TRIGGER space_members_group_follows
  AFTER INSERT OR UPDATE OF role ON space_members
  FOR EACH ROW EXECUTE FUNCTION space_members_group_follows();

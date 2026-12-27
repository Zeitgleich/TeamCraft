-- Personal calendars shared with single people (docs/calendar.md §5.4). The encryption group of a
-- shared calendar is a conversation of its own, `calendars.conversation_id`; its members are the
-- owner (role `admin`) and the people it is shared with. The rows here say what the server hands out
-- and takes. The apps don't trust them: who may read and edit is the owner's signed list in the group.
ALTER TABLE conversations DROP CONSTRAINT conversations_kind_check;
ALTER TABLE conversations
  ADD CONSTRAINT conversations_kind_check
  CHECK (kind IN ('dm', 'group', 'channel', 'meeting', 'space_members', 'workspace_members', 'calendar_share'));

CREATE TABLE calendar_shares (
  calendar_id  bigint      NOT NULL REFERENCES calendars (id) ON DELETE CASCADE,
  user_id      bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  level        text        NOT NULL CHECK (level IN ('read', 'edit')),
  created_at   timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (calendar_id, user_id)
);
CREATE INDEX calendar_shares_user_idx ON calendar_shares (user_id);

-- One group per shared calendar, and no plaintext in one: shared or CalDAV, not both.
CREATE UNIQUE INDEX calendars_share_group_idx ON calendars (conversation_id)
  WHERE kind = 'personal' AND conversation_id IS NOT NULL;
ALTER TABLE calendars
  ADD CONSTRAINT calendars_shared_is_encrypted
  CHECK (kind <> 'personal' OR conversation_id IS NULL OR protection = 'encrypted');

-- Whoever leaves the group (taken out by the owner or an admin) has no access to the calendar any more.
CREATE FUNCTION calendar_share_ends_with_membership() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  DELETE FROM calendar_shares s USING calendars c
    WHERE c.conversation_id = OLD.conversation_id AND c.kind = 'personal'
      AND s.calendar_id = c.id AND s.user_id = OLD.user_id;
  RETURN NULL;
END
$$;
CREATE TRIGGER calendar_share_ends_with_membership
  AFTER DELETE ON memberships
  FOR EACH ROW EXECUTE FUNCTION calendar_share_ends_with_membership();

-- Somebody deactivated, or no member account any more, loses every calendar shared with them, for
-- good: only the owner gives access again. A deactivated person stays on the groups' lists, so the
-- leaver run finds and removes them there; a guest is taken off at once.
CREATE FUNCTION calendar_shares_end_with_account() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.kind <> 'member' THEN
    DELETE FROM memberships m USING conversations c
      WHERE m.conversation_id = c.id AND c.kind = 'calendar_share' AND m.user_id = NEW.id
        AND m.role <> 'admin';
  END IF;
  IF NEW.kind <> 'member' OR NEW.deactivated_at IS NOT NULL THEN
    DELETE FROM calendar_shares WHERE user_id = NEW.id;
  END IF;
  RETURN NULL;
END
$$;
CREATE TRIGGER calendar_shares_end_with_account
  AFTER UPDATE OF kind, deactivated_at ON users
  FOR EACH ROW EXECUTE FUNCTION calendar_shares_end_with_account();

-- The group goes with its calendar, however that is deleted (by the owner, with the account).
CREATE FUNCTION calendar_share_group_ends_with_calendar() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  UPDATE conversations SET deleted_at = now()
    WHERE id = OLD.conversation_id AND kind = 'calendar_share' AND deleted_at IS NULL;
  INSERT INTO deleted_conversations (user_id, conversation_id)
    SELECT m.user_id, m.conversation_id FROM memberships m JOIN conversations c ON c.id = m.conversation_id
      WHERE m.conversation_id = OLD.conversation_id AND c.kind = 'calendar_share'
    ON CONFLICT DO NOTHING;
  DELETE FROM memberships m USING conversations c
    WHERE m.conversation_id = OLD.conversation_id AND c.id = m.conversation_id AND c.kind = 'calendar_share';
  RETURN NULL;
END
$$;
CREATE TRIGGER calendar_share_group_ends_with_calendar
  AFTER DELETE ON calendars
  FOR EACH ROW WHEN (OLD.kind = 'personal' AND OLD.conversation_id IS NOT NULL)
  EXECUTE FUNCTION calendar_share_group_ends_with_calendar();

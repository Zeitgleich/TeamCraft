-- Somebody an admin took out of a members group stays out (docs/calendar.md §9.3, issue #2800).
-- "Delete account" and "Remove from all chats" remove the person from the groups first, while they
-- are still in the space and their account is a member's. Every sign-in and provider sync writes the
-- same role and kind again, and the triggers of 0118 and 0122 listed the person again each time, so
-- the members' apps would have let them back in. Now only a real change lists or removes somebody.
CREATE OR REPLACE FUNCTION space_members_group_follows() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'UPDATE' AND NEW.role = OLD.role THEN
    RETURN NULL;
  END IF;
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

-- A removal from all chats leaves a deactivated account; reactivated, it is a member again whom
-- nothing else would list.
CREATE OR REPLACE FUNCTION workspace_members_group_follows() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'UPDATE' AND NEW.kind = OLD.kind
    AND NOT (OLD.deactivated_at IS NOT NULL AND NEW.deactivated_at IS NULL) THEN
    RETURN NULL;
  END IF;
  IF NEW.kind = 'member' AND NEW.deleted_at IS NULL THEN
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

DROP TRIGGER workspace_members_group_follows ON users;
CREATE TRIGGER workspace_members_group_follows
  AFTER INSERT OR UPDATE OF kind, deactivated_at ON users
  FOR EACH ROW EXECUTE FUNCTION workspace_members_group_follows();

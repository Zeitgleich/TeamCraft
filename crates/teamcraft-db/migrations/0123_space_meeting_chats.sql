-- A space-wide meeting ("Everyone in Space A", docs/calendar.md §6.2) has its own chat and call
-- like every meeting, instead of sharing the space's members group (migration 0121).

-- Space-wide meetings made by development builds before this migration share the members group
-- as their chat; none was ever released. They go, so every meeting has a conversation of its own
-- again.
DELETE FROM meetings m USING conversations c
  WHERE m.conversation_id = c.id AND m.invited_space_id IS NOT NULL AND c.kind = 'space_members';
DROP INDEX meetings_conversation_idx;
ALTER TABLE meetings ADD CONSTRAINT meetings_conversation_id_key UNIQUE (conversation_id);

-- The chat's member list on the server follows the space for its upcoming space-wide meetings
-- (scheduled, and not over: a series, or one that hasn't ended): whoever joins the space as a
-- member or space admin is listed, whoever leaves it or becomes a guest is taken off, unless they
-- organize the meeting or are invited by name. The encryption group follows by the organizer's or
-- a host's device adding joiners the signed roster vouches for, and by the leftover check taking
-- leavers out (docs/calendar.md §6.5), never by this list alone.
CREATE FUNCTION space_meeting_chats_follow() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
  changed_space bigint;
  changed_user  bigint;
BEGIN
  IF TG_OP = 'DELETE' THEN
    changed_space := OLD.space_id;
    changed_user := OLD.user_id;
  ELSE
    changed_space := NEW.space_id;
    changed_user := NEW.user_id;
  END IF;
  IF TG_OP <> 'DELETE' AND NEW.role <> 'guest' THEN
    INSERT INTO memberships (conversation_id, user_id, role)
      SELECT m.conversation_id, changed_user, 'member' FROM meetings m
      WHERE m.invited_space_id = changed_space AND m.status = 'scheduled'
        AND (m.recurrence_rule IS NOT NULL OR m.ends_at > now())
      ON CONFLICT DO NOTHING;
  ELSE
    DELETE FROM memberships ms USING meetings m
      WHERE ms.conversation_id = m.conversation_id AND ms.user_id = changed_user
        AND m.invited_space_id = changed_space AND m.status = 'scheduled'
        AND (m.recurrence_rule IS NOT NULL OR m.ends_at > now())
        AND m.organizer_user_id <> changed_user
        AND NOT EXISTS (SELECT 1 FROM meeting_attendees a
                        WHERE a.meeting_id = m.id AND a.user_id = changed_user AND NOT a.is_from_space);
  END IF;
  RETURN NULL;
END
$$;

CREATE TRIGGER space_meeting_chats_follow
  AFTER INSERT OR UPDATE OF role OR DELETE ON space_members
  FOR EACH ROW EXECUTE FUNCTION space_meeting_chats_follow();

-- A member's read position starts at their join (docs/unread-model.md §4.2, "Read position"): a
-- conversation never read counts nothing from before the member came, also where the history is
-- shared. The device keeps the position it gets from here (`maybe_last_read_message_id`), so its
-- own counts start at the join as well and no longer scan the whole shared history.
--
-- A trigger, not a value in each insert: members join through a dozen paths (channels, DMs,
-- invitations, meetings, group mappings, imports), and every one of them gets it.
CREATE FUNCTION tc_membership_join_read_position() RETURNS trigger
  LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.last_read_message_id IS NULL THEN
    NEW.last_read_message_id := (
      SELECT max(m.id) FROM messages m WHERE m.conversation_id = NEW.conversation_id
    );
  END IF;
  RETURN NEW;
END;
$$;

CREATE TRIGGER memberships_join_read_position
  BEFORE INSERT ON memberships
  FOR EACH ROW EXECUTE FUNCTION tc_membership_join_read_position();

-- Members who never read: their position is the newest message before they joined, if any.
UPDATE memberships ms
   SET last_read_message_id = (
     SELECT max(m.id) FROM messages m
      WHERE m.conversation_id = ms.conversation_id AND m.id < tc_snowflake_floor(ms.joined_at)
   )
 WHERE ms.last_read_message_id IS NULL;

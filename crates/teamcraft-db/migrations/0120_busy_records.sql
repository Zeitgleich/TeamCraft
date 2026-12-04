-- Free/busy (docs/calendar.md §6.3): busy records the user's apps publish from the user's calendars,
-- without titles and without calendar IDs. One replace-set per source, a key the apps derive and the
-- server can't map to a calendar.
CREATE TABLE busy_records (
  user_id     bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  source      text        NOT NULL CHECK (char_length(source) BETWEEN 1 AND 64),
  record      text        NOT NULL CHECK (char_length(record) BETWEEN 1 AND 64),
  -- The record as the app sent it (`teamcraft_proto::BusyRecord`), checked by the server.
  body        jsonb       NOT NULL,
  -- The earliest start and the latest end of any occurrence, for range questions; NULL: a series
  -- without end.
  starts_at   timestamptz NOT NULL,
  ends_at     timestamptz,
  PRIMARY KEY (user_id, source, record)
);
CREATE INDEX busy_records_window_idx ON busy_records (user_id, starts_at);

-- A deactivated account's busy records go at once (§9.3), not with the account.
CREATE FUNCTION busy_records_follow_users() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.deactivated_at IS NOT NULL AND OLD.deactivated_at IS NULL THEN
    DELETE FROM busy_records WHERE user_id = NEW.id;
  END IF;
  RETURN NULL;
END
$$;
CREATE TRIGGER busy_records_follow_users
  AFTER UPDATE OF deactivated_at ON users
  FOR EACH ROW EXECUTE FUNCTION busy_records_follow_users();

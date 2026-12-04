-- E-mail reminders of calendar entries (docs/calendar.md §8.2): what a user's device registered for
-- one entry, one row per occurrence and reminder, with the plain text the mail says. The server mails
-- them at `fire_at` to the account's own address, as the user's devices may all be off.
--
-- A device replaces the set of one entry at once; a row that fired stays (`sent`, `failed`) for a few
-- days, so the same registration written again doesn't mail twice.
CREATE TABLE calendar_email_reminders (
  user_id          bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  calendar_id      bigint      NOT NULL REFERENCES calendars (id) ON DELETE CASCADE,
  -- The entry's client-made UUID, as in `calendar_objects`.
  event_id         bytea       NOT NULL CHECK (octet_length(event_id) = 16),
  -- The device's key of one reminder of one occurrence.
  reminder_key     text        NOT NULL CHECK (char_length(reminder_key) BETWEEN 1 AND 128),
  fire_at          timestamptz NOT NULL,
  -- The end of the occurrence: a reminder still waiting then is dropped.
  ends_at          timestamptz NOT NULL,
  -- What the mail says (`teamcraft_proto::EmailReminderContent`), checked by the server.
  content          jsonb       NOT NULL,
  state            text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'sent', 'failed')),
  -- Tries so far, counted when a server takes the row.
  attempts         integer     NOT NULL DEFAULT 0 CHECK (attempts >= 0),
  -- A pending row's next look: its time, the next try, or the end of a server's claim on it.
  next_attempt_at  timestamptz NOT NULL,
  sent_at          timestamptz,
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (user_id, calendar_id, event_id, reminder_key),
  CHECK ((state = 'sent') = (sent_at IS NOT NULL))
);
-- What is due: pending rows only.
CREATE INDEX calendar_email_reminders_due_idx ON calendar_email_reminders (next_attempt_at)
  WHERE state = 'pending';
-- An entry's rows go with the entry, whoever registered them.
CREATE INDEX calendar_email_reminders_event_idx ON calendar_email_reminders (calendar_id, event_id);
-- Fired rows are forgotten after a while.
CREATE INDEX calendar_email_reminders_done_idx ON calendar_email_reminders (updated_at)
  WHERE state <> 'pending';

-- A deactivated account's reminders go at once (§9.3): no more mail to a leaver.
CREATE FUNCTION calendar_email_reminders_follow_users() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.deactivated_at IS NOT NULL AND OLD.deactivated_at IS NULL THEN
    DELETE FROM calendar_email_reminders WHERE user_id = NEW.id;
  END IF;
  RETURN NULL;
END
$$;
CREATE TRIGGER calendar_email_reminders_follow_users
  AFTER UPDATE OF deactivated_at ON users
  FOR EACH ROW EXECUTE FUNCTION calendar_email_reminders_follow_users();

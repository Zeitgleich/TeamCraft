-- Meetings become calendar events (docs/calendar.md §6, #2552).

-- "Everyone in Space A" as an invitee: the space's members who aren't guests, as they are at each
-- meeting. The meeting's chat is then the space's one members group (kind `space_members`), shared
-- with its team calendars and its other space-wide meetings, so a conversation can belong to more
-- than one meeting: the conversation is unique only among meetings without a space invitee.
ALTER TABLE meetings ADD COLUMN invited_space_id bigint REFERENCES spaces (id) ON DELETE CASCADE;
ALTER TABLE meetings DROP CONSTRAINT meetings_conversation_id_key;
CREATE UNIQUE INDEX meetings_conversation_idx ON meetings (conversation_id) WHERE invited_space_id IS NULL;
CREATE INDEX meetings_invited_space_idx ON meetings (invited_space_id) WHERE invited_space_id IS NOT NULL;

-- A space member's answer to a space-wide meeting: a row of their own, so the organizer sees the
-- answers and counts. It doesn't make them an invitee of their own: it stops counting once they
-- leave the space or become a guest.
ALTER TABLE meeting_attendees ADD COLUMN is_from_space boolean NOT NULL DEFAULT false;

-- One occurrence of a series moved to another time (an occurrence override, docs/calendar.md §6.1),
-- by its start in the series.
CREATE TABLE meeting_moved_occurrences (
  meeting_id     bigint      NOT NULL REFERENCES meetings (id) ON DELETE CASCADE,
  original_start timestamptz NOT NULL,
  starts_at      timestamptz NOT NULL,
  ends_at        timestamptz NOT NULL,
  PRIMARY KEY (meeting_id, original_start),
  CONSTRAINT meeting_moved_occurrences_time_order CHECK (ends_at > starts_at)
);

-- Whether a space-wide meeting is mailed to the user as an invitation (docs/calendar.md §6.2):
-- absent means never chosen, which is off.
ALTER TABLE user_notification_settings ADD COLUMN space_meeting_notifies boolean;

-- The CalDAV mirror and its holiday job are gone (docs/calendar.md §6.4).
ALTER TABLE meetings DROP COLUMN calendar_holidays;

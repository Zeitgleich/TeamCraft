-- Invitations from the organizer's own mail program (docs/meetings.md, "Invitations from your own
-- mail"): the server mails such an e-mail invitee nothing, neither the invitation nor updates nor
-- the cancellation. Once set, the mark stays.
ALTER TABLE meeting_attendees ADD COLUMN sent_by_organizer BOOLEAN NOT NULL DEFAULT false;

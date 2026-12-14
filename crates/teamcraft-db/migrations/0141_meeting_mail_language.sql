-- The language of the mails the server sends for a meeting (invitation, update, cancellation), set
-- by the organizer's app when it schedules or changes the meeting (issue #2574). It is the app's
-- interface language, not content. Meetings from before stay English, as their mails were.
ALTER TABLE meetings ADD COLUMN mail_language text NOT NULL DEFAULT 'en';

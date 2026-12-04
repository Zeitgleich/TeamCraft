-- Calendars (docs/calendar.md §4, §5, §11): personal calendars of one user and team calendars of a
-- space, and their objects (events, tasks, overrides of one occurrence).
--
-- Every write of an object takes the calendar's next change number, which becomes the object's
-- revision: revisions only grow, and a device syncs by the last number it saw (its sync token).
-- Deleted objects stay as tombstones for `calendar_tombstone_retention_days`; pruning them raises
-- `pruned_seq`, and a token below it can't be served any more (the device lists the calendar fully).

CREATE TABLE calendars (
  id                  bigint      PRIMARY KEY,
  kind                text        NOT NULL CHECK (kind IN ('personal', 'team')),
  -- A personal calendar's owner; a team calendar's space. Exactly one of them.
  owner_user_id       bigint      REFERENCES users (id) ON DELETE CASCADE,
  space_id            bigint      REFERENCES spaces (id) ON DELETE CASCADE,
  -- A team calendar's encryption group: the space's one `space_members` group, shared by all team
  -- calendars of the space (§5.2). NULL until a device founds it (the crypto step of the milestone).
  conversation_id     bigint      REFERENCES conversations (id) ON DELETE SET NULL,
  -- For a team calendar a mirror of the group context (a hint); for a personal one what the
  -- owner's last signed protection record says.
  protection          text        NOT NULL CHECK (protection IN ('encrypted', 'server_readable')),
  -- A personal calendar's protection switch (§5.1): a record signed by one of the owner's devices,
  -- opaque here, with a counter that only grows. Team calendars count their mirrored changes.
  protection_counter  bigint      NOT NULL DEFAULT 0 CHECK (protection_counter >= 0),
  protection_record   bytea,
  -- Plain details: always for a team calendar (its name is in the signed anchor, §5.3).
  name                text,
  color               text,
  -- Sealed details of a personal calendar: only the owner's devices read name and colour.
  details_key_id      bytea,
  details_epoch       bigint,
  details_ciphertext  bytea,
  -- A team calendar's signed anchor (creator, space, name); the format is the crypto step's.
  anchor              bytea,
  is_default          boolean     NOT NULL DEFAULT false,
  created_by          bigint      REFERENCES users (id) ON DELETE SET NULL,
  archived_at         timestamptz,
  -- Grows with every change of the calendar itself (details, anchor, archive).
  version             bigint      NOT NULL DEFAULT 1 CHECK (version > 0),
  -- The last change number given to an object write.
  change_seq          bigint      NOT NULL DEFAULT 0 CHECK (change_seq >= 0),
  -- Tombstones up to this change number are gone: older sync tokens are expired.
  pruned_seq          bigint      NOT NULL DEFAULT 0 CHECK (pruned_seq >= 0),
  -- Live objects, kept with every write so the limit costs no count.
  object_count        integer     NOT NULL DEFAULT 0 CHECK (object_count >= 0),
  created_at          timestamptz NOT NULL DEFAULT now(),
  updated_at          timestamptz NOT NULL DEFAULT now(),
  CHECK ((kind = 'personal') = (owner_user_id IS NOT NULL AND space_id IS NULL)),
  CHECK ((kind = 'team') = (space_id IS NOT NULL AND owner_user_id IS NULL)),
  CHECK (NOT is_default OR kind = 'personal'),
  CHECK (kind = 'personal' OR name IS NOT NULL),
  CHECK ((name IS NULL) = (details_ciphertext IS NOT NULL)),
  CHECK ((details_ciphertext IS NULL) = (details_key_id IS NULL))
);
CREATE INDEX calendars_owner_idx ON calendars (owner_user_id) WHERE owner_user_id IS NOT NULL;
CREATE INDEX calendars_space_idx ON calendars (space_id) WHERE space_id IS NOT NULL;
-- One default personal calendar per user, so two first devices can't both create one.
CREATE UNIQUE INDEX calendars_default_idx ON calendars (owner_user_id) WHERE is_default;

CREATE TABLE calendar_objects (
  id                bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  calendar_id       bigint      NOT NULL REFERENCES calendars (id) ON DELETE CASCADE,
  -- The client-made UUID (also the iCalendar UID), 16 bytes.
  event_id          bytea       NOT NULL CHECK (octet_length(event_id) = 16),
  -- '' for the series, else the key of the overridden occurrence.
  occurrence        text        NOT NULL DEFAULT '' CHECK (octet_length(occurrence) <= 128),
  entry_kind        text        NOT NULL CHECK (entry_kind IN ('event', 'task')),
  -- The calendar's change number of the last write; the sync feed is ordered by it.
  revision          bigint      NOT NULL CHECK (revision > 0),
  -- The revision this write replaced (0: none), to answer a retried write with what it stored.
  based_on          bigint      NOT NULL CHECK (based_on >= 0),
  -- The payload: sealed (key, epoch, ciphertext; padded by the device) or plain iCalendar text. A
  -- tombstone of an encrypted calendar carries the signed deletion (sealed); one of a server-readable
  -- calendar may carry none.
  payload_form      text        CHECK (payload_form IN ('sealed', 'plain')),
  content_key_id    bytea,
  mls_epoch         bigint,
  ciphertext        bytea,
  ical              text,
  -- No foreign keys: an object outlives its writer's account and device (events stay with the team).
  writer_user_id    bigint      NOT NULL,
  writer_device_id  bigint      NOT NULL,
  updated_at        timestamptz NOT NULL DEFAULT now(),
  deleted_at        timestamptz,
  UNIQUE (calendar_id, event_id, occurrence),
  CHECK (deleted_at IS NOT NULL OR payload_form IS NOT NULL),
  CHECK (payload_form IS DISTINCT FROM 'sealed' OR (ciphertext IS NOT NULL AND content_key_id IS NOT NULL)),
  CHECK (payload_form IS DISTINCT FROM 'plain' OR ical IS NOT NULL)
);
CREATE UNIQUE INDEX calendar_objects_changes_idx ON calendar_objects (calendar_id, revision);
CREATE INDEX calendar_objects_listing_idx ON calendar_objects (calendar_id, id) WHERE deleted_at IS NULL;
CREATE INDEX calendar_objects_tombstones_idx ON calendar_objects (deleted_at) WHERE deleted_at IS NOT NULL;

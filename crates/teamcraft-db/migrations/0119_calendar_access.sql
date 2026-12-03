-- CalDAV access to server-readable calendars (docs/calendar.md §7): app passwords and read-only
-- subscribe links a user makes for their own calendars, and the resource names and UIDs CalDAV
-- tools gave the objects they wrote.

-- A user's app password (HTTP Basic on /dav/) or subscribe link (a secret in the path). Only the
-- SHA-256 of the secret is kept.
CREATE TABLE calendar_access_tokens (
  id            bigint      PRIMARY KEY,
  user_id       bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  kind          text        NOT NULL CHECK (kind IN ('app_password', 'subscribe_link')),
  name          text        NOT NULL CHECK (char_length(name) BETWEEN 1 AND 200),
  access        text        NOT NULL CHECK (access IN ('read', 'read_write')),
  token_hash    bytea       NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
  created_at    timestamptz NOT NULL DEFAULT now(),
  last_used_at  timestamptz,
  -- A subscribe link only reads.
  CHECK (kind = 'app_password' OR access = 'read')
);
CREATE INDEX calendar_access_tokens_user_idx ON calendar_access_tokens (user_id);

-- The calendars a token reaches, with the name the user's app showed for it (a personal calendar's
-- name is sealed: the server can't read it, so the app that made the token passes it along).
CREATE TABLE calendar_access_scopes (
  token_id      bigint      NOT NULL REFERENCES calendar_access_tokens (id) ON DELETE CASCADE,
  calendar_id   bigint      NOT NULL REFERENCES calendars (id) ON DELETE CASCADE,
  display_name  text        CHECK (char_length(display_name) BETWEEN 1 AND 200),
  PRIMARY KEY (token_id, calendar_id)
);
CREATE INDEX calendar_access_scopes_calendar_idx ON calendar_access_scopes (calendar_id);

-- A token that reaches no calendar any more is gone (§7.2: it dies with its calendars).
CREATE FUNCTION calendar_access_scope_gone() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  DELETE FROM calendar_access_tokens t
    WHERE t.id = OLD.token_id
      AND NOT EXISTS (SELECT 1 FROM calendar_access_scopes s WHERE s.token_id = t.id);
  RETURN NULL;
END
$$;
CREATE TRIGGER calendar_access_scope_gone
  AFTER DELETE ON calendar_access_scopes
  FOR EACH ROW EXECUTE FUNCTION calendar_access_scope_gone();

-- Switching a calendar back to `encrypted` takes it out of every token at once; switching it to
-- readable again doesn't bring old tokens back.
CREATE FUNCTION calendar_access_follows_protection() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.protection = 'encrypted' AND OLD.protection <> 'encrypted' THEN
    DELETE FROM calendar_access_scopes WHERE calendar_id = NEW.id;
  END IF;
  RETURN NULL;
END
$$;
CREATE TRIGGER calendar_access_follows_protection
  AFTER UPDATE OF protection ON calendars
  FOR EACH ROW EXECUTE FUNCTION calendar_access_follows_protection();

-- Losing a space (leaving it, or becoming its guest) takes its team calendars out of the person's
-- tokens. Every path that writes `space_members` goes through here.
CREATE FUNCTION calendar_access_follows_space_members() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'DELETE' OR NEW.role = 'guest' THEN
    DELETE FROM calendar_access_scopes s USING calendar_access_tokens t, calendars c
      WHERE s.token_id = t.id AND s.calendar_id = c.id
        AND t.user_id = OLD.user_id AND c.space_id = OLD.space_id;
  END IF;
  RETURN NULL;
END
$$;
CREATE TRIGGER calendar_access_follows_space_members
  AFTER DELETE OR UPDATE OF role ON space_members
  FOR EACH ROW EXECUTE FUNCTION calendar_access_follows_space_members();

-- A deactivated account's tokens die at once (§9.3); an account made a guest keeps only its
-- personal calendars.
CREATE FUNCTION calendar_access_follows_users() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.deactivated_at IS NOT NULL THEN
    DELETE FROM calendar_access_tokens WHERE user_id = NEW.id;
  ELSIF NEW.kind <> 'member' THEN
    DELETE FROM calendar_access_scopes s USING calendar_access_tokens t, calendars c
      WHERE s.token_id = t.id AND s.calendar_id = c.id AND t.user_id = NEW.id AND c.kind = 'team';
  END IF;
  RETURN NULL;
END
$$;
CREATE TRIGGER calendar_access_follows_users
  AFTER UPDATE OF deactivated_at, kind ON users
  FOR EACH ROW EXECUTE FUNCTION calendar_access_follows_users();

-- The resource name and UID of an object a CalDAV tool wrote, when they aren't the defaults
-- (`<event id>.ics` and the event ID itself). Kept after the object is deleted, so a sync still
-- reports the name the tool knows; pruned with the object's last tombstone.
CREATE TABLE calendar_object_names (
  calendar_id  bigint NOT NULL REFERENCES calendars (id) ON DELETE CASCADE,
  event_id     bytea  NOT NULL CHECK (octet_length(event_id) = 16),
  name         text   NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 255),
  uid          text   NOT NULL CHECK (octet_length(uid) BETWEEN 1 AND 255),
  PRIMARY KEY (calendar_id, event_id),
  UNIQUE (calendar_id, name),
  UNIQUE (calendar_id, uid)
);

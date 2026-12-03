-- An app password reaches every calendar the user can use that is shared with other apps
-- (`server_readable`), including ones shared later, unless it was made for chosen calendars only
-- (docs/calendar.md §7.2, D5 step). Calendar apps show a personal calendar by the plain name the
-- switching device stored for them (its own name is sealed).

-- `all_shared`: whatever the user shares now; `selected`: the rows in `calendar_access_scopes`.
ALTER TABLE calendar_access_tokens
  ADD COLUMN reach text NOT NULL DEFAULT 'all_shared' CHECK (reach IN ('all_shared', 'selected'));
-- Subscribe links stay with their one calendar.
UPDATE calendar_access_tokens SET reach = 'selected' WHERE kind = 'subscribe_link';
ALTER TABLE calendar_access_tokens
  ADD CONSTRAINT calendar_access_tokens_link_reach CHECK (kind = 'app_password' OR reach = 'selected');

-- The name calendar apps show for a personal calendar shared with them; empty while encrypted.
ALTER TABLE calendars
  ADD COLUMN dav_name text CHECK (char_length(dav_name) BETWEEN 1 AND 200);

-- The names the apps passed per token become the calendars' own (the first one per calendar).
UPDATE calendars c SET dav_name = named.display_name
  FROM (
    SELECT DISTINCT ON (s.calendar_id) s.calendar_id, s.display_name
      FROM calendar_access_scopes s
      WHERE s.display_name IS NOT NULL
      ORDER BY s.calendar_id, s.token_id DESC
  ) named
  WHERE c.id = named.calendar_id AND c.kind = 'personal' AND c.protection = 'server_readable';

-- Only a token for chosen calendars dies with its last one: one for every shared calendar lives on
-- while nothing is shared.
CREATE OR REPLACE FUNCTION calendar_access_scope_gone() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  DELETE FROM calendar_access_tokens t
    WHERE t.id = OLD.token_id
      AND t.reach = 'selected'
      AND NOT EXISTS (SELECT 1 FROM calendar_access_scopes s WHERE s.token_id = t.id);
  RETURN NULL;
END
$$;

-- Existing app passwords reach every shared calendar now; their lists go.
DELETE FROM calendar_access_scopes s USING calendar_access_tokens t
  WHERE s.token_id = t.id AND t.reach = 'all_shared';

ALTER TABLE calendar_access_scopes DROP COLUMN display_name;

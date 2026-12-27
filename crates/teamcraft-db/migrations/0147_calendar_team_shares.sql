-- Personal calendars offered to everyone in the team (docs/calendar.md §5.4). Whoever adds one asks
-- for it here; one of the owner's devices lets them into the group and signs their access. As with
-- calendar_shares, this is only what the server hands out: the apps decide by what the owner signed.
ALTER TABLE calendars
  ADD COLUMN team_share_level text CHECK (team_share_level IN ('read', 'edit')),
  ADD COLUMN team_shared_at   timestamptz,
  ADD CONSTRAINT calendars_team_share_has_group
    CHECK (team_share_level IS NULL
           OR (kind = 'personal' AND conversation_id IS NOT NULL AND team_shared_at IS NOT NULL));
CREATE INDEX calendars_team_share_idx ON calendars (owner_user_id) WHERE team_share_level IS NOT NULL;

-- Who has access because they added an offered calendar: it ends with the offer.
ALTER TABLE calendar_shares ADD COLUMN is_through_team boolean NOT NULL DEFAULT false;

CREATE TABLE calendar_share_requests (
  calendar_id  bigint      NOT NULL REFERENCES calendars (id) ON DELETE CASCADE,
  user_id      bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  created_at   timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (calendar_id, user_id)
);
CREATE INDEX calendar_share_requests_user_idx ON calendar_share_requests (user_id);

-- As in 0146, and what somebody asked for goes with their account, too.
CREATE OR REPLACE FUNCTION calendar_shares_end_with_account() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.kind <> 'member' THEN
    DELETE FROM memberships m USING conversations c
      WHERE m.conversation_id = c.id AND c.kind = 'calendar_share' AND m.user_id = NEW.id
        AND m.role <> 'admin';
  END IF;
  IF NEW.kind <> 'member' OR NEW.deactivated_at IS NOT NULL THEN
    DELETE FROM calendar_shares WHERE user_id = NEW.id;
    DELETE FROM calendar_share_requests WHERE user_id = NEW.id;
  END IF;
  RETURN NULL;
END
$$;

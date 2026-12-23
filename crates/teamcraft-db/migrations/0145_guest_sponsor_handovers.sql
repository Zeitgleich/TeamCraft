-- Guests and open guest invitations given to a new sponsor (admin.md §3.2.2, issue #212). Tells the
-- new sponsor, also when they were offline, and tells a repeated request from one that came too late.

CREATE TABLE guest_sponsor_handovers (
  id                bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  space_id          bigint      NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
  sponsor_user_id   bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  -- Everything of one sponsor (from_user_id, NULL: guests without one), or chosen guests only.
  is_everything     boolean     NOT NULL,
  from_user_id      bigint      REFERENCES users (id) ON DELETE CASCADE,
  guest_count       bigint      NOT NULL,
  invitation_count  bigint      NOT NULL,
  -- Whole milliseconds, as the API names it.
  created_at        timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
  -- The new sponsor closed the notice; NULL: it still stands.
  seen_at           timestamptz
);
CREATE INDEX guest_sponsor_handovers_unseen_idx ON guest_sponsor_handovers (sponsor_user_id)
  WHERE seen_at IS NULL;
CREATE INDEX guest_sponsor_handovers_space_idx ON guest_sponsor_handovers (space_id, from_user_id);

-- Finding what a leaving sponsor is responsible for.
CREATE INDEX space_members_sponsor_idx ON space_members (sponsor_user_id) WHERE role = 'guest';
CREATE INDEX invites_sponsor_idx ON invites (sponsor_user_id) WHERE accepted_at IS NULL;

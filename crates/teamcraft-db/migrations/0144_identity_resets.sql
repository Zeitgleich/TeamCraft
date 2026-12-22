-- Resets of a person's encryption (e2ee.md §6.7, issue #2803): the account stays and gets a new
-- identity key. Kept as long as the account, so a client that was away finds out how a key changed.

CREATE TABLE identity_resets (
  -- Chosen by the admin's client, so a repeated request is the same reset.
  reset_id          bytea       PRIMARY KEY CHECK (octet_length(reset_id) = 16),
  user_id           bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  status            text        NOT NULL CHECK (status IN ('removing', 'waiting', 'enrolled', 'withdrawn')),
  -- Moves with every change of any reset; clients read on from the newest they have.
  revision          bigint      NOT NULL UNIQUE,
  old_key           bytea       NOT NULL,
  -- Signed by the admin's device; opaque here.
  notice_payload    bytea       NOT NULL,
  notice_signature  bytea       NOT NULL,
  started_at        timestamptz NOT NULL DEFAULT now(),
  -- The key the person enrolled with, and the identity provider's token for it.
  new_key           bytea,
  new_attestation   text,
  CHECK ((status = 'enrolled') = (new_key IS NOT NULL))
);
-- One reset under way per person.
CREATE UNIQUE INDEX identity_resets_open_idx ON identity_resets (user_id)
  WHERE status IN ('removing', 'waiting');
CREATE INDEX identity_resets_user_idx ON identity_resets (user_id);

CREATE TABLE identity_reset_confirmations (
  reset_id      bytea       NOT NULL REFERENCES identity_resets (reset_id) ON DELETE CASCADE,
  -- One per admin, whatever number of devices signed.
  admin_id      bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  payload       bytea       NOT NULL,
  signature     bytea       NOT NULL,
  confirmed_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (reset_id, admin_id)
);

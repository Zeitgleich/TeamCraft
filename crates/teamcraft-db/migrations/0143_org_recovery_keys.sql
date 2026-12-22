-- Organization recovery per org key (e2ee.md §6.3.1): shares of the key in use stay until no backup
-- key is wrapped to it any more, so a rotation leaves nobody without recovery in between.

-- No client ever stored a share or could finish a request before this version.
DELETE FROM org_recovery_requests;
DELETE FROM org_recovery_shares;

ALTER TABLE org_recovery_shares
  DROP CONSTRAINT org_recovery_shares_pkey,
  -- The org public key these shares recover, as published in the signed roster.
  ADD COLUMN org_key bytea NOT NULL,
  -- How many shares are needed.
  ADD COLUMN threshold integer NOT NULL CHECK (threshold >= 2),
  ADD PRIMARY KEY (device_id, key_version);
CREATE INDEX org_recovery_shares_key_idx ON org_recovery_shares (org_key);

ALTER TABLE org_recovery_requests
  -- The org key the person's backup key was wrapped to when they asked.
  ADD COLUMN org_key bytea NOT NULL,
  -- When the combining admin fetched the material: from then on they may know the org secret, and
  -- the org key is due for rotation.
  ADD COLUMN opened_at timestamptz;
CREATE INDEX org_recovery_requests_opened_idx ON org_recovery_requests (org_key) WHERE opened_at IS NOT NULL;

-- The org key named by the bag's wrap list (public), NULL without an organization wrap. No bag had
-- one before this version.
ALTER TABLE key_bags ADD COLUMN org_wrap_key bytea;
CREATE INDEX key_bags_org_wrap_idx ON key_bags (org_wrap_key) WHERE org_wrap_key IS NOT NULL;

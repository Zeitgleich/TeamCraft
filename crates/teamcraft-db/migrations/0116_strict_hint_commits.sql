-- The strict hint each roles commit told the server (e2ee.md §4.6.2, issue #2482), tied to the
-- commit like its change in `mls_strict_changes`, with or without one (an older app sends none). A
-- rewind drops the commits it rewinds and, by the cascade, their hints here; it then sets the
-- conversation's hint (`conversations.is_strict`, `strict_roles_version`, `strict_roles_hash`) to the
-- newest one left, or back to "not strict" when none is, so the hint never names a version the chain
-- no longer has. Hints of commits from before this table aren't here: a rewind that drops none of
-- the hints kept here leaves the conversation's as it was.
CREATE TABLE mls_strict_hints (
  mls_message_id  bigint  PRIMARY KEY REFERENCES mls_messages (id) ON DELETE CASCADE,
  conversation_id bigint  NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
  is_strict       boolean NOT NULL,
  version         bigint  NOT NULL CHECK (version >= 0),
  hash            bytea   NOT NULL
);
-- A rewind reads the newest hint left in the conversation.
CREATE INDEX mls_strict_hints_conversation_idx ON mls_strict_hints (conversation_id);

-- A reply tells every follower of its thread their new counts (`thread_update`,
-- docs/unread-model.md §5 step 9): the followers are looked up by thread, not by user.
CREATE INDEX threads_followed_thread_idx ON threads_followed (conversation_id, thread_id)
  WHERE state = 'following';

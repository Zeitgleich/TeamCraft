-- The device counts its icon badge (docs/unread-model.md §4.6, step 10): wake-ups carry no badge any
-- more, so the retry queue keeps none.
ALTER TABLE push_retries DROP COLUMN badge;

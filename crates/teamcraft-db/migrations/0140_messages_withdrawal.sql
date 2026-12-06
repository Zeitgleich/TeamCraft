-- Rows that withdraw an earlier message (`deletes` of the send request, issue #2135) are control
-- rows: the server's unread counts leave them out (docs/unread-model.md §4.6, step 10). The server
-- learns this from the request anyway; the column only keeps it. Rows from before stay false and
-- count as before. A constant default needs no table rewrite.
ALTER TABLE messages ADD COLUMN is_withdrawal boolean NOT NULL DEFAULT false;

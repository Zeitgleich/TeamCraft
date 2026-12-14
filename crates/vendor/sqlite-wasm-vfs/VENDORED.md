# Vendored: sqlite-wasm-vfs

| Item         | Value                                                                                  |
|--------------|----------------------------------------------------------------------------------------|
| Upstream     | https://github.com/Spxg/sqlite-wasm-rs, `crates/sqlite-wasm-vfs` (crate on crates.io)  |
| Version      | 0.2.0, upstream commit `6ea82fa491abcb9e89965e4e84f342a2c0a1f7b6`                      |
| License      | MIT (`LICENSE`, from the published crate)                                              |
| Used by      | `teamcraft-web-sqlite` (re-export), `teamcraft-core` feature `web-sqlite`              |
| Why vendored | A durable flush on `relaxed-idb` (store plan S7); batched `sahpool` WAL writes (#2637) |
| Upstream issue | Not filed yet: drafted in the PR that added this directory; link it here once filed  |

## Why

A meeting guest's core runs in the page, where OPFS has no sync access handles, so its encrypted
SQLite store keeps the database in memory and mirrors it to IndexedDB with the `relaxed-idb` VFS
(docs/e2ee.md §9.1). That VFS writes a commit's pages to IndexedDB after the commit, through one
ordered queue, and accepts only `synchronous = OFF`. A tab that crashes before the queue ran loses
the last commits. For most data the sync repairs that; for MLS state, keys and the outbox it
doesn't: a commit sent to the server from a state the disk never got forks the device off its group.

Upstream 0.2.0 has no way to wait for the queue, and a write that fails is dropped from it (the
blocks are taken out of the changed set before the transaction, and not put back on failure), so
even waiting would not prove anything.

## Changes against upstream 0.2.0

The first commit adding this directory is the unmodified crate (its normalized `Cargo.toml`, without
`Cargo.toml.orig` and cargo's bookkeeping files); `git log -p -- crates/vendor/sqlite-wasm-vfs`
shows every change since.

1. `Cargo.toml`: an empty `[workspace]` table, so the copy builds on its own (our workspace excludes
   `crates/vendor`).
2. `src/relaxed_idb.rs`:
   - `RelaxedIdbUtil::flush(filename)`: queues a sync of the file with a notification and returns
     its `WaitCommit`. The queue runs in order, so when it resolves every sync queued before it ran.
   - A sync whose IndexedDB transaction fails puts its blocks back into the changed set and keeps a
     pending truncation (`IdbPageFile::is_trim_pending`), so the next sync (or flush) writes them.
     `Ok` from a flush therefore means everything committed before the call is in IndexedDB.
   - `sync_db_impl` split into `take_changes` and `write_changes`; the borrow of the file map is
     no longer held up to the `await` (it was dropped by hand before).
3. `src/relaxed_idb.rs`: `RelaxedIdbUtil::forget_db(filename)` drops a file from memory without
   touching IndexedDB, so the next `preload_db` reads it again (`preload_db` skips files it holds).
   A page that stops using its store forgets it: another tab may own and write the store next, and
   the page must never open its older copy again and write its pages over the other tab's (members
   in the page, unread-model.md §9).
4. `src/sahpool.rs`: `import_db` / `import_db_unchecked` flush the file's handle after writing, so
   the import is on disk before the caller removes its source (a member's store moved from the
   page's mirror into the worker's pool).
5. `src/wal_batch.rs` and `src/sahpool.rs` (#2637): a pool file that holds a write-ahead log
   (`SQLITE_OPEN_WAL` in its header flags) gathers SQLite's frame writes (a 24-byte header and a
   page per call) in memory and writes each contiguous range with one call, instead of two calls
   per frame. The batch goes to the file when the commit frame's page is written (its header's
   commit field is not 0), so a commit is in the file when SQLite's write of it returns, as before;
   also before any read, size, truncation, sync or close of the file, when the file goes back to the
   pool, and at 1 MiB (a large transaction's spilled frames). `export_db` reads the file as it is:
   frames of an open transaction aren't in it. The tests of the batch logic have no dependencies
   and run without the crate (`rustc --test src/wal_batch.rs`, CI's `vendored-and-fuzz`); the
   crash tests are in `teamcraft-core` (`tests/web_sqlite.rs`, a torn commit keeps the ones before).
6. Added `VENDORED.md`.

The tests of change 2 are in `teamcraft-core` (`tests/web_sqlite_page.rs`, the browser): what a
flush waited for is in IndexedDB, what a page loses without one isn't.

## Updating

When `sqlite-wasm-rs` moves to a newer `sqlite-wasm-vfs`, the patch stops applying (the version no
longer matches) and `teamcraft-core` stops compiling (no `flush`). If upstream took the flush,
drop this directory and the `[patch.crates-io]` line; else repeat change 2 on the new version.

# Unread counts, read positions and badges: audit and target model

Status: **approved, in migration** (§5). Storage decision 2026-12-05: SQLCipher on every platform (§9). The audit describes `main` at
release 1.0.50 (`af709c128`); line numbers refer to that commit. Once the user agrees, the migration
in §5 runs one pull request per step, and each step deletes the path it replaces.

Related: [notifications.md](notifications.md) (server counts, where the counts show),
[e2ee.md](e2ee.md) (what the server may know), [performance.md](performance.md) ("Clients"),
[robustness.md](../.claude/rules/robustness.md), open issues #2477 and #2518.

## Contents

1. [Summary](#1-summary)
2. [Inventory](#2-inventory)
3. [Root causes](#3-root-causes)
4. [Target model](#4-target-model)
5. [Migration plan](#5-migration-plan)
6. [Robustness](#6-robustness)
7. [Decisions](#7-decisions)
8. [How Signal and Threema do it](#8-how-signal-and-threema-do-it)
9. [Storage: SQLCipher on every platform](#9-storage-sqlcipher-on-every-platform)

## 1. Summary

Since mid-November about fifteen pull requests fixed one path of the unread counts, the read marker
or the lanes that compute them. Each made one path faster or correct; another stayed slow or started
to disagree. The audit finds that this is structural, not a run of unrelated bugs:

- **The counts are derived on read, never maintained on write.** `entry_tally.rs` says so in its
  header: the tally "is a cache, never the truth … nothing updates it when a message is written".
  Every read re-derives the number from sealed rows against a boundary built from four inputs
  (server position, mark unread, `lines_read`, import account). Five mechanisms now speed this up
  (kept tally, journal following, `UnreadScan`, count ahead, `HiddenEvents`), each with its own
  validity key and its own fallback to a rescan.
- **There are two owners of the same number.** The core counts locally (full mention rules, import
  and integration rules). The server counts too (`GET /unread`, `unread_update`), by other rules.
  Desktop and web overwrite the core's counts with the server's in the UI (`apply_counts`); Android
  and iOS show the core's. So the same conversation can show different numbers on two devices, and
  desktop and web pay for a local count they throw away.
- **Whether a row counts is decided by an order-dependent pass**, not by the row. The import
  account's additions (`ImportAdditions`) hide a join or addition only if an earlier row explains
  it, so any count that meets an event row reads every event of the conversation.
- **The read position has no register of its own.** It is a field inside the server's
  conversation record, which a sync replaces wholesale. It can move backwards locally, every move is
  a `Change::Everything`, and "mark read" reads the whole conversation to find its newest message.
- **Policy is spread over every surface.** Badge totals have at least six formulas (core,
  `sections.rs` ×3, Kotlin, Swift, server push), units differ (messages on desktop, conversations
  on phones), mute comes from three sources, "is unread" has five predicates.
- **Every consumer pays for the whole chat list.** Badge, widget, read watcher, notification
  reconcile and rights checks on the phones each run a full `conversations()` pass, on their own
  debounce, partly in the background.

The target (§4): one **conversation summary** per conversation in the store, maintained in the
same write group as the rows and the read position, O(1) to read. The per-row decision (counts as
unread? mentions me?) is taken once, when the row is written or decrypted, and kept in the index.
One core module turns summaries plus preferences into every badge. Every surface on every platform
reads only that. The server's counts fill in for rows the device does not hold, so nothing has to
be downloaded to count it.

## 2. Inventory

Cost notation: *O(1)* a record or index lookup; *O(new)* rows written since the last read;
*O(unread)* rows after the read position (often capped at 2,000); *O(events)* every event row of a
conversation, decrypted; *O(history)* every row of a conversation, decrypted; *O(N)* per
conversation of the workspace. A sealed row costs about 1.1 ms of job time on a mid-range phone
(#2477; the decode itself is about 30 µs, the rest is the work around it, §9).

### 2.1 Unread and mention counts

| Place                                                                                        | What                                                    | Source                                                                        | Cost                                                                                                                        | Runs on                      | Used by                                |
|----------------------------------------------------------------------------------------------|---------------------------------------------------------|-------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------|------------------------------|----------------------------------------|
| `entry_tally::counted` (`entry_tally.rs:407`)                                                | Message count, last activity, unread, mentions          | Kept `EntryTallies` record, then rows after it                                | O(1) holding; O(new) appended; O(unread) on a read/edit/rules change; **O(history)** when older rows came in (`Everything`) | Read lane (main)             | All, via `entry_counts`                |
| `CoreChatBackend::entry_counts` (`ui_backend.rs:1524`)                                       | Entry counts for one conversation                       | Journal (`live_unread`), else tally, else scan                                | as above                                                                                                                    | Read lane                    | Chat list, snapshot, `to_conversation` |
| `followed_unread` / `LiveUnread` (`entry_tally.rs:736`)                                      | Unread rows followed through the write journal          | In-memory journal (8,192 entries, `store/tracked.rs:213`)                     | O(new); gives up on any event row, journal gap or foreign write                                                             | Read lane                    | Mobile chat list                       |
| `UnreadScan` (`entry_tally.rs:556`, `ui_backend.rs:1606`)                                    | Stepwise unread scan, 64 rows a step, restarts ≤ 3      | Rows after the read position, newest 2,000                                    | O(unread) in slices                                                                                                         | Read lane, chat list pass    | Mobile (#2597)                         |
| `ahead_start` / `ahead_step` (`entry_tally.rs:469,505`)                                      | Stepwise full count, 256 rows a step, restarts ≤ 3      | All rows                                                                      | O(history) in slices                                                                                                        | Page thread                  | Web snapshot (#2462)                   |
| `first_unread_row` (`entry_tally.rs:1023`)                                                   | "New messages" line                                     | Feed index from the read boundary; never read: newest 2,000                   | O(unread); O(history) without a feed index                                                                                  | Read lane                    | `ui_first_unread`, all                 |
| `with_entry_pass` / `unread_check_given` (`ui_backend.rs:1825,2302`)                         | Per-row unread and mention decision                     | Row, read boundary, `lines_read`, import account, mention rules               | O(1) per row, plus a layout derive (O(events)) with an import account                                                       | Read lane                    | All counts                             |
| `MentionMemo` (`ui_backend.rs:5216`)                                                         | Mention decision per row and edit                       | Decrypted body, `MentionRules`                                                | memo of ≤ 200k entries, cleared on a rules change                                                                           | Read lane                    | Counts                                 |
| `shown_unread_messages` (`ui_backend.rs:5144`)                                               | Integration channel shows 0 unless level "all"          | Notification level                                                            | O(1)                                                                                                                        | Read lane                    | `conversation_view_of`                 |
| `read_state::save_unread` / `note_unread` / `note_new_message` (`read_state.rs:288,294,320`) | Server counts, one JSON record for all conversations    | `GET /unread`, `unread_update`, live `message_create`                         | O(N) JSON rewrite **per incoming message**                                                                                  | Engine                       | Desktop/web UI, activity               |
| `live::apply_counts` (`teamcraft-ui/src/live.rs:659`, `hybrid.rs:122`)                       | **Replaces** the core's counts with the server's        | Snapshot's `maybe_unread`; without a core, polls `/api/v1/unread` every 5 min | O(N) per change                                                                                                             | UI thread                    | Desktop, web                           |
| `live::clear_unread` (`live.rs:410`, `hybrid.rs:419`)                                        | Optimistic zero on mark read                            | UI map                                                                        | O(1)                                                                                                                        | UI thread                    | Desktop, web                           |
| `space_conversations` → `mark_space_read` (`ffi/reads.rs:1459`)                              | Counts of every channel in a space                      | `entry_counts` per channel                                                    | O(channels × count)                                                                                                         | Act lane (writer connection) | Apps                                   |
| Server `conversation_unread_counts` (`teamcraft-db/src/thread.rs:249`)                       | Top-level, others', since join, not imported, cap 1,000 | `messages`, `memberships.last_read_message_id`                                | SQL                                                                                                                         | Server                       | `GET /unread`, `unread_update`         |

### 2.2 Thread unread

| Place                                                         | What                                 | Source                                      | Cost                                                                                | Used by                             |
|---------------------------------------------------------------|--------------------------------------|---------------------------------------------|-------------------------------------------------------------------------------------|-------------------------------------|
| `Table::Threads` (`ThreadSummary`)                            | Unread and mention counts per thread | Server only (`GET /threads`)                | Every `thread_update` refetches all threads and `/unread` (`client/gateway.rs:827`) | Activity, threads inbox             |
| `UnreadResponse.unread_thread_count` / `thread_mention_count` | Totals                               | Server                                      | –                                                                                   | Nobody (`read_state.rs:802` sets 0) |
| `ReadCheck::new` (`ui_activity.rs:542`)                       | First unread reply of a thread       | Inferred: Nth-newest stored reply of others | O(replies)                                                                          | Activity                            |
| `MarkThreadRead` (`ui_backend.rs:3304`)                       | Thread read position                 | Reads the whole thread for its newest reply | O(thread); no local write, badge waits for the server                               | All                                 |

### 2.3 Read position and mark unread

| Place                                                               | What                                              | Cost / hazard                                                                                                                                                                                |
|---------------------------------------------------------------------|---------------------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `membership.maybe_last_read_message_id` in `Table::Conversations`   | The read position, inside the server's record     | `store_conversation_from` (`client/server_changes.rs:105`) replaces the record wholesale: an older server record moves the local position **back** while a queued position is still unsent   |
| `mark_read_through_newest` (`client/ui_commands.rs:34`)             | Mark read                                         | Reads **all messages** of the conversation (`MessageFilter::All`) on the engine, for `lines_read` and the newest id; that id may be an unreadable placeholder that `edge_server_id` excludes |
| `show_read_now` (`ui_backend.rs:1320`)                              | Same local half for a busy client                 | Same whole read                                                                                                                                                                              |
| `MarkReadThrough` (`ui_commands.rs:199`)                            | Read up to a message (activity "mark read")       | Queues only; no local position, no zero, badge waits for the round trip                                                                                                                      |
| `PendingAction::ReadPosition` (`client/pending_actions.rs:286`)     | Offline queue, merged with `max`                  | Monotonic; `after_sent` refetches the conversation and its members (2 requests)                                                                                                              |
| `note_read_position` (`ui_backend.rs:5679`)                         | Optimistic local move                             | Monotonic, but lives in the record the next sync replaces                                                                                                                                    |
| `unread_mark` in account data (`account_data.rs:702`)               | Mark as unread                                    | Synced, per conversation; the server never sees it, so server counts ignore it                                                                                                               |
| `lines_read/` in `SyncState`                                        | Per-device read position of locally derived lines | Per device; not synced                                                                                                                                                                       |
| Server `set_read_position` (`teamcraft-db/src/conversation.rs:643`) | Per account, `GREATEST`                           | Monotonic. Sends `ConversationUpdate` and `unread_update` even when nothing moved                                                                                                            |

### 2.4 Badges and totals

| Place                                                          | Rule                                                                                                                 | Unit                   | Platforms                                                                                                 |
|----------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------------|------------------------|-----------------------------------------------------------------------------------------------------------|
| `row_badge` (`teamcraft-core/src/row_badge.rs:37`)             | Per row: tone and number from (unread, mentions, muted)                                                              | messages               | All (FFI export)                                                                                          |
| `badge_count` (`teamcraft-ui/src/sections.rs:528`)             | DMs: `max(unread, mentions)` unless muted; else mentions                                                             | messages               | Desktop, web rail, bottom nav                                                                             |
| `app_badge_count` (`sections.rs:552`)                          | Re-implements notification level resolution (#1997)                                                                  | messages               | Desktop dock/taskbar/tray, tab title, favicon (3 separate O(N) walks per change, `app.rs:1030,1046,1097`) |
| `RailBadge::of` (`sections.rs:499`)                            | Sum of red row badges, plus a mention sum                                                                            | messages               | Desktop, web space tiles                                                                                  |
| `unread_hidden` (`sidebar.rs:760`)                             | Sum of `unread − mentions` of unmuted channels                                                                       | messages               | Desktop, web                                                                                              |
| `home.rs:512`                                                  | Own copy of the row rule                                                                                             | messages               | Desktop, web                                                                                              |
| `tabBadge()` (`apps/android/…/ConversationSections.kt:415`)    | Kotlin rule                                                                                                          | messages               | Android                                                                                                   |
| `TabBadge` (`apps/ios/…/ConversationSections.swift:536`)       | Swift rule                                                                                                           | messages               | iOS                                                                                                       |
| `BadgeCount.local` (`apps/ios/…/PushDelivery.swift:238`)       | Conversations with a mention or an unread DM                                                                         | conversations          | iOS app icon, foreground                                                                                  |
| `push_badge_count` (`teamcraft-db/src/push.rs:144`)            | Conversations with unread DM messages or @user mentions, plus followed threads with mentions; ignores mute and level | conversations          | iOS icon in background, Android notification number and launcher                                          |
| `MessageNotificationSpec.kt:288`                               | `maybeBadge ?: conversations.size`                                                                                   | conversations          | Android launcher                                                                                          |
| `account_switcher.rs:139`                                      | Other accounts: raw `/unread` polled every 2 min                                                                     | messages/dot           | Desktop                                                                                                   |
| `ActivityFeed::badge_count` (`client-api/src/activity.rs:118`) | Unread activity entries plus join requests                                                                           | entries                | All                                                                                                       |
| `brand.rs:359`                                                 | Tab title "(N)" and favicon dot                                                                                      | from `app_badge_count` | Desktop, web                                                                                              |

The web has no Badging API (`setAppBadge`) use; the service worker has no unread code.

### 2.5 Predicates and other derived values

- **"Is unread"** has five variants: `unread > 0` (`quick_switcher.rs:536`), `unread > 0 && !muted`
  (`sidebar.rs:1011`), `mention > 0 || (unread > 0 && !muted)` (`state.rs:1394`, jump to next
  unread), `unread > 0 || mention > 0` (`state.rs:1410`, `entry_actions.rs:58`, ignores mute), and
  the core's `has_unread()`.
- **Mute** has three sources: the server membership (`ui_backend.rs:2156`), the synced preferences
  OR-ed on in the UI (`AppState::with_mutes`, `state.rs:1812`, applied at about 11 call sites, not
  all), and `app_badge_count`'s own lookup.
- **Last activity** has three implementations: the tally's (`EntryCounts.maybe_last_activity`),
  `ChatBackend::last_activity` (`ui_backend.rs:3129`, does not hide import additions) and the
  snapshot's map (`ui_snapshot.rs:444`). Imported messages use the import time; the activity feed
  uses the original one.
- **"New messages" divider fallback** (`teamcraft-ui/src/navigation.rs:16`): `count −
  unread_count` subtracts a server count (top-level, others', capped) from feed rows (own messages
  and system lines included), so the line lands wrong when `first_unread` is outside the tail.
- **Feed layout** (`FeedLayout`, `ui_backend.rs:2732`, `HiddenEvents` :5303): with an import account
  a derive reads every event of the conversation; kept per conversation (≤ 512, ≤ 200k hidden rows)
  and dropped by any write to it (#2520, #2601).

### 2.6 Mention definitions

| Where                                                         | Explicit `mentions ∋ me`                | `@username` | `@channel` / `@here` / `@all`     | First name | Keywords |
|---------------------------------------------------------------|-----------------------------------------|-------------|-----------------------------------|------------|----------|
| Core counts (`MentionMemo::is_mention`, `notify.rs:26`)       | yes                                     | yes         | yes, if `channel_mentions_notify` | yes        | yes      |
| Core live increment (`read_state::note_new_message`)          | yes                                     | no          | no                                | no         | no       |
| Server counts and push badge                                  | yes                                     | no          | no                                | no         | no       |
| Activity feed (`ui_activity.rs:271,607,627`)                  | yes                                     | no          | no                                | no         | no       |
| UI notifier (`teamcraft-ui/src/notifier.rs:103`)              | own call, own `channel_mentions` filter | –           | –                                 | –          | –        |
| Push preview, canvas (`push_preview.rs:600`, `canvas.rs:197`) | yes                                     | no          | no                                | no         | no       |

Because desktop and web show the server's counts, a keyword or `@here` mention notifies there but
shows no red mention count. On a phone the same message shows a red count.

### 2.7 Counting rules as coded

| Row                                      | Core (phones)                                                            | Server (desktop, web)                   |
|------------------------------------------|--------------------------------------------------------------------------|-----------------------------------------|
| Own message                              | not unread; **unread** after a mark unread (no sender check)             | not counted                             |
| Pending, outbox                          | not unread                                                               | –                                       |
| Undecrypted placeholder                  | not unread; counts once decrypted                                        | counted                                 |
| Call lines                               | never                                                                    | not counted                             |
| Joins, additions, admin and server lines | **count** (feed rows); local derived lines read once `lines_read` passes | counted as messages                     |
| Edits                                    | the edit row is hidden; may change the target's mention                  | counted (raises the server's count)     |
| Reactions, votes, pins                   | never                                                                    | counted (notifications.md, #641)        |
| Imported history                         | never                                                                    | not counted                             |
| Thread replies                           | no; "also sent to channel" replies count                                 | no (counted in threads)                 |
| Muted                                    | counted in full, tone by `row_badge`                                     | counted                                 |
| Integration channel                      | 0 unless level "all", mentions pass                                      | counted (and the UI drops the core's 0) |
| Before joining                           | counted if shared history is stored and never read (2,000 window)        | not counted                             |
| Cap                                      | 2,000 rows window                                                        | 1,000                                   |

### 2.8 Lanes (Android and iOS, `teamcraft-ffi`)

| Lane (thread) | Store view          | Count-related jobs                                                                                                                                       |
|---------------|---------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------|
| Engine        | writer              | Sync loop (50 ms turns, #2594), `mark_read_through_newest` (whole read), `note_new_message` (O(N) JSON)                                                  |
| Read, main    | own read connection | `conversations` (sliced, 40 ms, but begins with an unsliced read of every record), `snapshot` (**not sliced**), `chat_previews`, `chat_list_after_start` |
| Read, query   | own read connection | Open chat: `message_window`, `message_tail`, extras                                                                                                      |
| Act           | writer's connection | `mark_read` (queues a command), `mark_space_read` (counts every channel)                                                                                 |
| Cache         | writer's connection | `keep_caches`: entry tallies, kept chat list (#2595)                                                                                                     |
| Push          | own read connection | Notification texts, badge from the push                                                                                                                  |

Callers of the full `conversations()` pass besides the chat list: Android `ReadWatcher.kt:29`
(debounced 500 ms, **in the background too**), `HomeWidgets.refresh` (1 s, not lifecycle-gated),
`Conversation.kt:719` (every change of the open chat, for one conversation's rights), call screens;
iOS `reconcileNotifications` (`AppModel.swift:1585`, 500 ms), the widget updater, the notification
action handler. `snapshot()` is called from five more places on Android. iOS re-runs the chat list
on every change, unpaced.

"Read lane blocked" in the reports covers main, query, act and cache together; only the span op
(`queue.read|query|act|cache`) tells them apart.

## 3. Root causes

| Bug, PR                             | Symptom                                                                     | Structural cause                                                                                |
|-------------------------------------|-----------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------|
| #1147                               | Start decrypted every message for the sidebar                               | **C1** counts derived on read: the kept tally was added as a read cache                         |
| #1657 (TEAMCRAFT-1D)                | "New messages" line read the whole conversation, 4.1 s                      | **C1**: first unread is derived, not kept                                                       |
| #1800                               | Desktop idle at 70–90 % CPU: activity rebuilt from all messages per message | **C1** plus **C6**: every consumer re-derives on every change                                   |
| #1815, #1834, #1785                 | Threads, mentions, pins, files read whole conversations                     | **C1**: indexes added one consumer at a time                                                    |
| #1756 / #1764, #1962 / #1968, #2595 | Reads wait for the write lock: tally flushes from read threads              | **C1**: a read produces a cache that must be written somewhere                                  |
| #1997, #1995                        | Badge ignored channels at "all messages"                                    | **C5** policy spread over surfaces                                                              |
| #1606                               | Space badges counted DMs                                                    | **C5**                                                                                          |
| #2079 / #2083                       | Mark read from a notification left messages unread                          | **C4** read position is "newest stored row", not a register; **C2** server count brings it back |
| #2270                               | Read cleared the badge only after the server's record came back             | **C4** position lives in the server's record                                                    |
| #2437 / #2462 (TEAMCRAFT-4G/4H)     | Web held the page 3 s counting one long conversation                        | **C1**: older rows invalidate the tally, recount is O(history)                                  |
| #2496 / #2497                       | Count exceeded feed length by one                                           | **C3** two implementations of the import rule                                                   |
| #2477 / #2520                       | `chat_previews` re-derived 300 layouts, each reading all events             | **C3** order-dependent import pass                                                              |
| #2518 / #2601                       | Counts and the line read all events when one event was unread               | **C3**                                                                                          |
| #2477 / #2597 (TEAMCRAFT-F)         | `conversations` 2.3 s: one `entry_counts` after a backlog page              | **C1**: a backlog page before the read position still invalidates the count                     |
| #2477 (TEAMCRAFT-O, -2A)            | `snapshot` 1.8 s at a cold start, unsliced                                  | **C6** one heavy read serves every consumer; **C1**                                             |
| #2149, #1812, #2530 findings        | "Read lane blocked: unknown"                                                | **C1** cache writes as untimed jobs; reporting lumps four lanes                                 |
| #2225, #2440, #2441                 | Engine lane held by catch-up and backlog work, reads behind it              | **C7** lanes have no stated budget per kind of work                                             |
| #641, #534, #541                    | Reaction or activity item stayed unread                                     | **C2** server counts reactions, the core does not                                               |
| (not filed)                         | Keyword and `@here` mentions show no red count on desktop and web           | **C2** UI overwrites core counts                                                                |
| (not filed)                         | Local read position moves back when an older record syncs in                | **C4**                                                                                          |
| (not filed)                         | iOS icon badge switches between server and local numbers                    | **C2**, **C5**                                                                                  |

The causes:

- **C1 Derived on read.** No write path maintains a count. Every read re-derives from decrypted
  rows, so each slow path got its own cache, and each cache its own invalidation key and fallback.
  Anything that reshapes the feed (older history, gap repair, a rebuilt index, a rewrite of an
  identical row, which bumps `edited`) throws the work away, even when it happened before the read
  position and cannot change the count.
- **C2 Two owners.** Server and core both count, with different rules for mentions, reactions,
  threads, imports, integration channels, placeholders and caps, and the platforms pick different
  owners.
- **C3 Row visibility depends on other rows.** `ImportAdditions` decides a row by the rows before it
  in display order, so no row can be decided alone, incremental paths bail out on events, and the
  feed and the counts needed one shared rule (#2497) and still read all events to apply it.
- **C4 No read-position register.** The position is a field of a server record, replaced
  wholesale; mark read derives "newest" by reading everything; partial and thread reads have no
  local effect.
- **C5 Policy at the edges.** Mute, notification level, integration rule and the badge sums live in
  the UI and in both shells, each with its own copy.
- **C6 One expensive read for every consumer.** The chat list pass is the only way to learn
  anything about unread state, so badges, widgets, watchers and rights checks run it.
- **C7 Lanes without budgets per kind of work.** Lane rules were added after each stall (no
  network on the engine, no writes on read threads, 50 ms turns), but there is no rule that a read
  lane job is bounded by the size of its answer.

## 4. Target model

### 4.1 Principles

1. **Maintained, not derived.** Every number a surface shows is a stored value updated by the
   write that changes it, in the same write group. Reading it is O(1) per conversation.
2. **Decide each row once.** Whether a row counts and whether it mentions me is decided when it is
   written, decrypted or edited, and stored as flags in the message index. Nothing later re-decides
   it except an explicit reclassification (rules changed).
3. **One owner.** `teamcraft-core` owns the counts, the read positions and the badge rules. The UI,
   the shells, the widget and the notification code only read.
4. **Server counts fill what the device does not hold.** The device never has to download a
   conversation to count it: where rows after the read position are not on the device, the
   server's count stands in for them (§4.6).
5. **The count's cost does not depend on history.** Older history, gap repair, resync or an index
   rebuild that lands before the read position changes nothing.
6. **Counting never downloads and never keeps more.** The app stays small: it holds what the
   user looks at and what the sync brings, not every message of every conversation (unlike chat
   apps that mirror everything on the phone). No count, badge or thread number may need more
   history on the device than that.

### 4.2 Semantics

A row **counts** (is unread when after the read position) when all hold:

| Rule                                                                                                                                                                                                                     | Change from today                                                                                                           |
|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------|
| It is a top-level feed row, or a thread reply also sent to the channel                                                                                                                                                   | –                                                                                                                           |
| Somebody else sent it                                                                                                                                                                                                    | Mark unread no longer makes own messages count (only the marked row itself counts, see below)                               |
| It is a message: text, files, poll, forwarded, bot or integration post                                                                                                                                                   | –                                                                                                                           |
| It is **not** an event or system line (join, addition, removal, admin or server change, call line, locally derived line)                                                                                                 | **Changed**: joins and additions count today. With this, import additions never matter for counts (C3 goes away for counts) |
| It is not a control row (edit, reaction, vote, pin, delete)                                                                                                                                                              | The server can't see them (ciphertext); it leaves out only withdrawals (§4.6, step 10)                                      |
| It is not imported history                                                                                                                                                                                               | –                                                                                                                           |
| An undecrypted placeholder counts (it is somebody's message); it mentions nobody until decrypted. Only placeholders after the read position matter: older history loaded by scrolling up lies before it and never counts | **Changed**: the core skips placeholders today, the server counts them                                                      |

A counting row **mentions me** when, by the one rule in `teamcraft-client-api::notify` (moved into a
`MentionRule` used everywhere): explicit `mentions ∋ me`, `@username`, `@channel`/`@here`/`@all` when
`channel_mentions_notify`, first name, or a keyword. An edit re-decides it for its target.

**Read position** of a conversation: the newest of the server's position, this device's local
position, and positions from other devices (they arrive as the server's). Never moves back. A
conversation never read starts at the member's join (the newest message id at or before
`joined_at`), so shared history from before joining is not unread and the 2,000-row window goes
away.

**Mark unread** (account data) sets a separate boundary: the marked row and every counting row after
it are unread. Reading the conversation clears the mark, as today.

**Thread unread** comes from the server (`GET /threads`, `thread_update`), not from local rows: a
device does not download every reply of every followed thread to count it (principle 6). The core
keeps the server's thread counts and a local thread read position (`ThreadReadState`) that moves at
once when the user reads a thread, so a read clears its count before the server confirms. Thread
counts are kept apart from the conversation's, as on the server today.

**Muted, levels, integration channels, archived** do not change the stored counts. They are
applied in one place, the attention policy (§4.5), so a changed preference changes badges at once
without a recount.

**Last activity** is the `sent_at` (original time for imported rows) of the newest row that is a
message (any sender), events excluded.

**First unread**: the feed position (sort key) of the first counting row after the boundary.

**Cap**: counts are exact up to 9,999 and saturate there; display caps stay where they are ("99+").

### 4.3 Data model

New store data, in SQL tables and columns of the SQLCipher store, which every platform moves to
(§9); all written only by the writer:

| Record                                 | Key                    | Fields                                                                                                                                                                                                                                                                              |
|----------------------------------------|------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Row flags (SQL columns, partial index) | per message            | `counts: bool`, `mentions_me: bool`, `is_event: bool` (exists), `classified_by: i64` (rules revision, 63-bit hash)                                                                                                                                                                  |
| `ReadState`                            | conversation           | `server_position`, `local_position`, `maybe_mark`, `lines_read`, `maybe_join_position` → `effective()`                                                                                                                                                                              |
| `ThreadReadState`                      | (conversation, thread) | `server_position`, `local_position`                                                                                                                                                                                                                                                 |
| `ConversationSummary`                  | conversation           | `unread`, `mentions`, `maybe_first_unread` (sort key), `maybe_last_activity`, `maybe_newest_readable` (server id), `maybe_newest_line`, `thread_unread`, `thread_mentions`, `maybe_server_hint` (counts, `counted_through`), `basis` (rules revision, store generation), `revision` |
| `AttentionTotals`                      | one record             | Derived totals per space, Chats, app badge, activity; rebuilt in memory from summaries, not persisted (§4.5)                                                                                                                                                                        |

`ConversationSummary` replaces `EntryTallies`, the in-memory `live_unread`, `unread_scans`, the
count-ahead state, `MentionMemo` and the server counts record `Table::Unread` (its numbers move into
`maybe_server_hint`). `ReadState` takes the read position out of the `Conversations` record:
`store_conversation_from` merges the server's position into `ReadState.server_position` with `max`
and no longer touches anything else of it.

The feed length is kept on write per conversation (store PR S1, §9) and becomes a column of the
summary. The feed layout is the feed index itself once import visibility is a row flag (step 4), so
`FeedLayout`'s derive and `HiddenEvents` go away.

### 4.4 Maintenance (writer only, same write group)

| Write                                                           | Summary change                                                                                                                  | Cost                              |
|-----------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------|-----------------------------------|
| Row inserted after the boundary, `counts`                       | `unread += 1`, `mentions += mentions_me`, first unread = min, last activity = max                                               | O(1)                              |
| Row inserted before the boundary (backlog, gap repair)          | last activity only if newer (it never is)                                                                                       | O(1)                              |
| Placeholder decrypted                                           | Flags re-decided; mention added if after the boundary                                                                           | O(1)                              |
| Edit                                                            | Target's `mentions_me` re-decided; `mentions ± 1` if after the boundary                                                         | O(1)                              |
| Row deleted or tombstoned                                       | `unread −= 1` (and mention) if it counted and was after the boundary; first unread re-found by an index seek if it was this row | O(1), seek O(log n)               |
| Own row sent (placed)                                           | Read position moves to it (as today): summary set to zero                                                                       | O(1)                              |
| Read position moves to the newest (mark read)                   | Zero; first unread none                                                                                                         | O(1)                              |
| Read position moves part-way (reading along, `MarkReadThrough`) | Subtract the counting rows passed: index range count over flags, no decrypt                                                     | O(rows passed) from the index     |
| Server position arrives (sync, other device)                    | Same as above, only when it is newer than the effective position                                                                | as above                          |
| Mark unread set                                                 | Range count from the mark over flags; rows between a mark and the decided point decoded                                         | O(rows after mark), index + decode|
| Mention rules or display name change                            | Bump `rules_revision`; reclassification job (§4.7)                                                                              | background                        |
| Conversation dropped, history wiped                             | Summary deleted / rebuilt (§4.7)                                                                                                | –                                 |

The index range count needs counting rows to be countable without decoding: the `messages` table
gets `counts`, `mentions_me` and `classified_by` columns and a partial index `(conversation_id,
sort_group, sort_value, client_message_id, mentions_me) WHERE counts = 1` (the mention in it makes
the count covering), so a range count is `SELECT count(*), sum(mentions_me) … WHERE counts = 1 AND
key > boundary`: O(rows passed), no decode. The sealed store never gets these flags; it goes away
(§9).

The store does not know the rules: the core hands it a classifier (`row_flags::UnreadRules`, the
mention rule and the import account, with their hash as the revision), and every write of a row
(new, decrypted placeholder, edited target) decides its flags by it. A table `classified_feeds`
says per conversation from which server ID on every row carries flags of which revision; a range
the flags don't cover (a conversation not decided yet, other rules, a mark before that point) is
counted by decoding its rows with the same classifier, so the answer never depends on the job's
progress. A new revision drops the other revisions' rows of that table in one statement; a row
written by other rules than its conversation's (another process, none) drops its conversation's,
and a conversation is noted as decided only when no row of the range carries other rules. A
mark before the decided point decodes the rows between the mark and that point; the rest of the
range comes from the index. The marked row itself, when it is the user's own, is not a counting
row: `UnreadRules::unread_tally` adds it by one lookup, deciding it by `UnreadBoundary`, the one
boundary rule (`UnreadStart` is derived from it). The revision is a CRC-32 of a fixed encoding of
the rules, so a new toolchain doesn't decide every row again.

### 4.5 Attention policy and totals

One core module, `attention.rs`, is the only place that turns summaries into what people see:

- `RowAttention::of(summary, prefs) -> { tone, number, is_unread }` (today's `row_badge` plus the
  integration rule, the mute merge and the one "is unread" predicate).
- `Totals { per_space, chats, app_badge, tab_title, activity }` with **one** app badge rule (the
  #1997 rule: what the notification settings let through, counted in messages). The phones use the
  same unit as the desktop.
- Mute comes from one merged source in the core (server membership and synced preferences), not
  from `AppState::with_mutes`.
- Totals are kept in memory and updated per changed summary (O(changed)), not by walking every
  conversation per change. They are announced through the existing change notification with their
  own revision.

FFI exports: `attention_totals()` and `summaries_since(revision)` (cheap getters, no pass). The
apps' tab badge, launcher/icon badge, widget, read watcher and notification reconcile read these
instead of calling `conversations()`.

### 4.6 Server counts

- `GET /unread` and `unread_update` keep coming in and land in `maybe_server_hint`.
- The summary keeps `is_complete`: the device holds every row from the read position to the
  conversation's head with no gap (`client/segments.rs` knows the gaps, `client/heads.rs` the head).
  - **Complete:** the local count is shown. Local rules apply (keyword mentions, no events).
  - **Not complete** (a busy channel the sync did not fully bring, a long absence, a push ahead of
    the sync, #2079): `unread = hint.unread + local counting rows newer than hint.counted_through`;
    `mentions = hint.mentions + local mentions among held rows that the server cannot see`
    (keywords, `@here`, first name). The device downloads nothing to complete the count; it becomes
    complete when the user opens the conversation or the sync fills the gap, as today.
- The core stops incrementing server counts per live message (`note_new_message` goes away): the
  row itself updates the summary.
- The UI overlay (`apply_counts`, `clear_unread`, the 5-minute poll) goes away. A UI without a core
  does not exist any more besides the desktop's background accounts, which keep the raw server
  numbers and say so (notifications.md).
- **The app icon badge is always computed on the device**, also when the app does not run, as
  Signal and Threema do (§8). The push wakes the app's push path (iOS Notification Service
  Extension, Android push lane), which stores the new rows (their summaries move in the same write
  group) and sets the badge from `Totals.app_badge`: on iOS on the notification's content, on
  Android as the summary notification's number. A push the device could not process (timeout, no
  key yet) leaves the badge as it was plus the server's hint for that conversation. The server
  sends no badge any more (`push_badge_count` and `PushWakeUp.maybe_badge` go away), so the mutes
  kept only in the encrypted account data are honoured everywhere.
- **What the server counts** (step 10): only what it sees as metadata, and it learns nothing new for
  it. A top-level row of somebody else after the read position (which starts at the join), not
  imported, not a withdrawal (`deletes`, and a message withdrawn under a legal hold); a mention is
  one in `mentioned_user_ids`. Events and system lines are not message rows on the server and never
  counted. Reactions, edits, votes and pins are ciphertext like a message, so the server still
  counts them (e2ee.md §4.4: "not even reaction counts are visible"). The hint can therefore run high
  by those quiet rows, but only where the device does not hold the conversation complete; there
  `max(local, hint + …)` shows at most that many extra until the device is complete, and then the
  device's count is the count.
- No drift check against the server's counts: the two differ by design (events, keyword mentions),
  so a second counter would mostly report expected differences. Correctness comes from the property
  test (§5 step 5) and the rebuild triggers in §4.7.

### 4.7 Rebuild and repair

A summary is rebuilt from the index flags (no decrypt) when:

| Trigger                                                   | What                                                                                             |
|-----------------------------------------------------------|--------------------------------------------------------------------------------------------------|
| Store migration that introduces it                        | Flags are classified (decrypt once per row after each read position); summaries built from flags |
| Unknown record format, decode failure                     | Rebuild that conversation                                                                        |
| Store generation changed (catalog rebuilt, index rebuilt) | Rebuild all, in slices                                                                           |
| Rules revision changed                                    | Reclassify rows after each read position (decrypt), then rebuild                                 |
| Full resync that rewrote a conversation's rows            | Rebuild that conversation                                                                        |

Step 3b's job (`row_flags::RowFlagsJob`) decides the rows after each read position on the
upgrade and after a change of the rules: from the upkeep tick and, while rows wait, from the
desktop core's loop between other work, one slice of at most 40 ms at a time, the newest
conversations first. Rows the current rules decided already (everything written since) are passed
over without decoding, so a restart begins at the conversation again at little cost.

While a conversation rebuilds, it shows the server hint (as before catch-up) and is marked
`rebuilding` in the summary, so the UI never shows a wrong zero. A rebuild runs on the cache lane
in slices of at most 40 ms, newest conversations in the chat list first, and survives a restart
(the `rebuilding` mark is persisted; work restarts from the conversation, not the row).

Classification needs decrypting rows after the read position only. A conversation that was never
read starts at its join (§4.2), so an import does not decrypt its history for counts.

### 4.8 Lane rules

| Lane        | May do                                                                             | Must not                                                              | Budget                                                                                    |
|-------------|------------------------------------------------------------------------------------|-----------------------------------------------------------------------|-------------------------------------------------------------------------------------------|
| Engine      | Write rows and their summaries in one group; apply server positions                | Decrypt history to count; await the network in a job                  | O(1) summary work per row; ≤ 50 ms turns                                                  |
| Act         | Read-position moves, mark unread, mark space read: write `ReadState` and summaries | Read rows to find "newest"                                            | ≤ 5 ms per action outside the write lock wait                                             |
| Read (main) | Read summaries, totals, feed index pages for previews                              | Decrypt rows to count; write anything                                 | Chat list pass ≤ 40 ms per slice, O(conversations) record reads, zero decrypts for counts |
| Query       | Open chat windows; first unread via `maybe_first_unread` and an index seek         | Scan for the first unread                                             | O(window)                                                                                 |
| Cache       | Rebuild and reclassify in slices; the kept chat list                               | Hold the writer for more than one slice                               | ≤ 40 ms per slice                                                                         |
| Push        | Read summaries for texts and the badge                                             | –                                                                     | as today                                                                                  |
| UI / shells | Read `Totals`, `RowAttention`, summaries                                           | Compute or cache counts, sum badges, call the full pass for side uses | –                                                                                         |

A read lane job's cost is bounded by the size of its answer, not by history: this is the rule C7
lacked. Slow-job reports name the lane (`Read lane` becomes `main`, `query`, `act`, `cache`).

A read lane never waits for the writing connection (issue #2711). Its look for another process's
commits (`LocalStore::recent_write_tally`) takes the writer's last look while another thread holds
that connection: the engine holds it through a `BEGIN` that waits for the log purge's truncation, as
long as the phone's syncs take, and `attention_totals` waited 3.7 s for it with 17 ms of CPU. On the
sealed store, the entries an answer reads again are counted ahead over the slices of
`SnapshotCache::advance` (`UpdateAhead`), not in the answer (3.3 s in `entry_counts` after older
history came in).

## 5. Migration plan

Each step is one pull request that replaces a path and deletes the old one. No step keeps two
implementations alive; where a step changes semantics, the PR says so in its title for the release
notes. Each step runs `scripts/check-feature-combos.sh` on the crates it touches; the checks below
are in addition.

| Step | What                                                                                                                                                                                                                                                                                                                                                          | Deletes                                                                                                                                                           | Test / perf check                                                                                                                                                                                                                                                                                | Issues                                 |
|------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|----------------------------------------|
| 1    | **Measure.** A store counter of rows decrypted per job, reported in `PerfJobSpan`; slow-job names per lane (`main`, `query`, `act`, `cache`). A large-workspace test fixture (300 conversations, 100k messages, import account) shared by later steps                                                                                                         | The lumped "Read lane" label                                                                                                                                      | Fixture test asserts today's decrypt counts so later steps can lower the bound                                                                                                                                                                                                                   | Refs #2477, #2518                      |
| 2    | **`ReadState` register.** Monotonic merge of server, local, other devices; join position for never-read conversations; mark read and `show_read_now` take the newest readable id from the feed index (O(1)); `MarkReadThrough` and thread reads move local positions at once                                                                                  | `mark_read_through_newest`'s whole read, `newest_server_id(&messages)`, the read position inside `store_conversation_from`                                        | Older server record during a queued position does not move it back; two devices; offline then restart; placeholder newest. Mark read does no row decrypt                                                                                                                                         | Refs #2530                             |
| 3a   | **One mention rule, row classifier.** `MentionRule` used by counts, activity, notifier, push preview; one pure classifier of §4.2; semantic change: events and system lines stop counting, placeholders count; counting paths drop the import additions                                                                                                       | `MentionMemo` (or kept only as the classifier's cache), the other mention checks, `unread_check_given`'s own rules, `ImportAdditions` in the counts               | Table test per row kind (§4.2); keyword and `@here` mentions in counts, activity and notifier                                                                                                                                                                                                    | –                                      |
| 3b   | **Row flags in SQL.** `counts` / `mentions_me` / `classified_by` columns written with every row, decrypt and edit; layout step classifies the rows after each read position; reclassification when the rules change (§4.7)                                                                                                                                    | The per-row decision on read                                                                                                                                      | Migration test from a 1.0.50 store; edit and decrypt reclassify; range count matches a recount                                                                                                                                                                                                   | –                                      |
| 4    | **Import visibility as a row flag.** When an import-account addition is written, the matching later join/addition lines of that user are flagged hidden (relations index lookup), also when it arrives out of order; a `hidden_by_import` column, `is_feed_row` excludes hidden rows                                                                          | `ImportAdditions` pass, `note_earlier_events`, `HiddenEvents`, `FeedLayout` derive and its cache bounds                                                           | `every_kind_of_message_counts_as_the_feed_shows_it` stays; backlog in reverse order gives the same feed; previews of the fixture derive nothing                                                                                                                                                  | Closes #2518 (event reads)             |
| 5    | **`ConversationSummary`.** A SQL table maintained in the row's transaction (§4.4), the feed length of S1 one of its columns; rebuild on the cache lane (§4.7); chat list, snapshot, previews and `first_unread` read it                                                                                                                                       | `entry_tally.rs` (tally, `UnreadScan`, count ahead, followed unread), `live_unread`, `unread_scans`, `CacheWrites` tally path, `flush_entry_tallies`, `EntryNeed` | Property test: random writes, backlog, deletes, decrypts, positions on SQLCipher; summary equals a full recount after each step. Fixture: chat list pass decrypts 0 rows; backlog page before the position leaves summaries untouched. `start_budget` and `perf.rs` within robustness.md budgets | Closes #2477 (conversations, previews) |
| 6    | **Server counts as hint.** `maybe_server_hint`, caught-up rule (§4.6); drop live increments                                                                                                                                                                                                                                                                   | `note_new_message`, `Table::Unread` as a count source, UI `apply_counts` / `clear_unread` / 5-min poll                                                            | Push before sync shows the count; after catch-up local wins; keyword mention shows red on web; #2079 test still passes                                                                                                                                                                           | –                                      |
| 7    | **Attention policy and totals in core**, FFI `attention_totals()`; UI uses it everywhere                                                                                                                                                                                                                                                                      | `badge_count`, `app_badge_count`, `RailBadge::of` sums, `unread_hidden`, `home.rs` row rule, UI predicates, `with_mutes`, `shown_unread_messages`                 | Table test of every (kind × level × mute × integration × archived); totals update O(changed)                                                                                                                                                                                                     | –                                      |
| 8    | **Apps read totals and summaries.** Kotlin `tabBadge`, Swift `TabBadge` and `BadgeCount.local`, widget filters, `ReadWatcher`, iOS `reconcileNotifications`, `Conversation.kt` rights read stop calling `conversations()`; widget and watcher lifecycle-gated; the push path (iOS extension, Android push lane) sets the icon badge from `attention_totals()` | The shell rules and their copies (`StartCache` counts, watcher maps)                                                                                              | Android compile check and phone run (entry paths); iOS by Jan. No full pass while backgrounded on Android                                                                                                                                                                                        | –                                      |
| 9    | **Threads in the summary.** Server thread counts folded into the summary; local `ThreadReadState` clears a read thread at once; `thread_update` carries the thread's counts instead of a refetch of all threads and `/unread` (server change)                                                                                                                 | `refresh_read_state` refetch per thread update, `ReadCheck` inference                                                                                             | Two devices reading a thread; offline thread read                                                                                                                                                                                                                                                | –                                      |
| 10   | **Server alignment.** Server counts by the §4.2 rules as far as it sees them (withdrawals out; reactions and edits it can't see, §4.6); the push badge is removed (the device sets it, §4.6); `unread_update` only when the position moved                                                                                                                    | –                                                                                                                                                                 | Server tests for counts and push badge                                                                                                                                                                                                                                                           | –                                      |
| 11   | **Snapshot slice.** The snapshot reads summaries (no counting left), sliced like the chat list                                                                                                                                                                                                                                                                | Unsliced `snapshot` read                                                                                                                                          | Cold-start `snapshot` p95 on the fixture                                                                                                                                                                                                                                                         | Closes #2477 (snapshot), #2518         |

Step 4 as built: the core tells the store the import account (`LocalStore::set_import_account`,
at client open and on every upkeep tick); SQLCipher writes each row's part of the rule
(`imported::ImportRole`: a quiet line, whom it adds, whom it lets in) beside it and re-decides one
person's rows through their indexes when an addition of them is written or removed, in the
write's transaction with the feed length. A store from before, or another account, waits for the
row-flags job, which decides a conversation's events in one go. The UI's `FeedLayout` is then the
index's length; the derive from the events stays as the path of the sealed store (until S8 deletes
it) and of a conversation not decided yet: one switch, `LocalStore::feed_hides_imports`.

Step 5 as built (5a): the summary is columns of S1's `conversation_summary` (layout v11:
`unread`, `mentions`, the first unread row, `last_activity`, and what they hold for:
`counted_by`, the rules revision, 0 for "not decided", and `counted_from`, the read position's
start). SQLCipher keeps them in the transaction of every message write (from what the row was and
is, O(1); the first unread row sought again by one index seek when the write took it), of every
read-state write (`put` of `ReadStates` counts the range from the new start again from
`messages_counting`, decoding only rows the flags don't cover yet: O(rows still unread) from the
covering index rather than §4.4's "subtract the rows passed", which needs no second code path for
the same answer) and of a wipe; a conversation's first message decides its
summary at once. A process that must not write when it opens (the iOS notification extension)
gets the rules in memory when the store holds nothing decided under others
(`row_flags::install_without_writing`), so its rows keep the summaries decided. New rules, a write
without rules and an update leave summaries undecided; the
row-flags job decides them after the flags and the import's rows (`LocalStore::rebuild_summary`,
same 40 ms slices). The newest activity is unknown after a write took the newest row (or the
import's decision changed which rows show) until the job looks again. Readers use one switch,
`LocalStore::keeps_summary`: on SQLCipher the chat list, the snapshot's counts and `first_unread`
read the summary where it holds for the user's rules and read position without a mark, and
otherwise count from the index (`UnreadRules::unread_tally`); they never run `entry_tally`. A mark
is always counted (one range count from the mark). The sealed store keeps `entry_tally.rs`, the
kept tallies, `UnreadScan`, the count ahead and `live_unread` until **S8 deletes them with it**;
`LaneStore` now forwards the row-flag and summary calls, so the phones' lanes use them too.

Step 5b as built (#2610): a received message is one group of writes, its unread note
(`read_state::note_new_message`), the message with its flags and the summary, the content head
and the gateway cursor (`Client::receive_live_messages`); the received messages waiting on the
connection right behind it share the group (`client::batch_ready`, up to 64 frames; the group ends
after 50 ms, or after 16 ms when a read waits at the store, or at the resume replay's last event so
its resync comes before what was sent live). A crash leaves all or nothing of each group, cursor
included, so the resumed session sends the events again and nothing is counted twice. Per received
message on SQLCipher: 5 commits and 62 KiB of log before, 1 commit and 46 KiB live, 0.03 commits
and 2.4 KiB in a burst (performance.md). Step 6 deletes the unread note from
`Client::receive_live_message`, where it is the first write.

Step 6 as built (#2639): the server's counts are one record per conversation in `Table::CountHints`
(`count_hint::CountBasis`: the hint, `unread`, `mentions`, `counted_through`, and whether the last
full sync caught the conversation up), written by `GET /unread` (zero for every conversation it
doesn't list, so "the server says read" stays known for the activity), by `unread_update` (it
covers the rows held) and by a mark read here (zero before the server confirms). Not a column of
the SQL summary: the hint changes with server events, the summary with rows and positions, and a
hint written into the read state would count the range again on every `GET /unread`. "Complete"
is read at the reader, O(1): the record's caught-up flag (set by `finish_heads` for the followed
conversations, cleared by `stop_following`), no full sync under way (`begin_heads` writes one
`syncing` mark, so a fresh session after an expired resume window shows hints until its sync ends,
also on an older server without heads), and no hole of `history_gaps` after the read position.
`CoreChatBackend::entry_counts` is the one place that combines them: the local count where complete
or under a mark, else `max(local, hint + rows after counted_through)` for both numbers. On the
sealed store (the web until S6) the rows after the hint aren't counted (that would decode the
conversation): it shows `max(local, hint)`, one switch on `keeps_summary` that **S8 deletes**.
Deleted: `read_state::note_new_message` (with it the double count of a message applied in part and
received again), the `UnreadResponse` record in `Table::Unread` (removed once by the first `GET
/unread`), `LiveSnapshot.maybe_unread`, the UI's `apply_counts` / `with_counts` / `clear_unread`, its
REST read of `/unread` and the 5-minute poll; the UI without a core (`RestChat`, a browser without
the in-page core) shows no counts. The desktop's other accounts keep their raw server numbers
(notifications.md).

Step 7 as built: `teamcraft_core::attention` holds the rule. `RowAttention::of(AttentionInput)`
reads a conversation's counts, the server's mute and its own and its space's choice (`LevelChoice`);
`AttentionPolicy` holds what applies to all (the default level, "Count muted conversations").
`AttentionLedger` keeps each conversation's part of `AttentionTotals { per_space, chats, app_badge,
tab_title }` and takes a changed conversation in O(1); a changed policy decides every held row
again without a read; `rows_since(revision)` answers what changed. Two hosts feed it, with the same
rule: the UI (`AppState::attention_totals`, `attention_totals.rs`) from the conversations the
backend says changed (`ChatBackend::conversation_changes`, a bounded `ChangeLog` in the desktop and
web mirror) and its own preferences, which may be ahead of the server's (a mute just set); and
the core's `SnapshotCache` for the FFI (`attention_totals()`, `summaries_since(revision)`) from
membership, space records and the synced settings. The core's entries carry the rule's mute and
shown unread, so the apps keep the integration rule until step 8. Activity keeps its own rule
(`ActivityFeed::badge_count`, entries rather than messages) and is not part of the totals. Step 6
(#2639) ended the server-count overlay of `Hybrid` and with it the ledger's read of every listed
conversation when the server's counts changed: a hint moves only its own conversation. Deleted: `badge_count`,
`app_badge_count`, `RailBadge`, `unread_hidden`, the `home.rs` row rule, the UI's "is unread"
predicates, `AppState::with_mutes`, `shown_unread_messages`. Changed numbers: archived channels no
longer add to a space's rail entry; a muted conversation with a mention counts as unread in the
lists (the one predicate), as it already did for "jump to next unread" and the Unread chip.

Step 8 as built: the apps count nothing. Android's `Attention` (core package) and iOS's
`AppModel.readAttention` read `attention_totals()` and `summaries_since(revision)`: in the foreground
at the store's paced changes, and on Android once per handled push; never `conversations()`. The
tab bars take the totals (`AttentionTotals` gained `everywhere`, `space_mentions`, `mentions` and
`quiet`, the core's sums of the Activity tab and the "something new" dot); the widgets list the
rows that are unread and read only those entries (`conversation_items(ids)`, also the Android
conversation screen's rights); the read watchers dismiss rows whose number went. Deleted: Kotlin
`tabBadge`/`TabBadge` sums, Swift `TabBadge`, `BadgeCount.local`, `UnreadSummary`, the watcher's
count map, `StartCache`'s counts, the widgets' `activityConversations` over the chat list. The push
path's badge is the core's (`TeamCraft::with_device_badge` on every push entry): the app badge plus
the messages pushes announced that the store doesn't hold yet (`notified::pending_counts`, counted by
the rule as if stored, `AttentionLedger::app_badge_with`), since the preview never stores a message;
a `dismiss` drops those read elsewhere, and on Android also refreshes the read position on the
engine when the sync doesn't run. A push the core can't count leaves the badge (`None`). The setting
"Count muted conversations" is in both apps (`MobileSettings::counts_muted_conversations`, key
`notifications.counts_muted_conversations`). Known gaps: the first totals read of a process is the
snapshot's full read (step 11 slices it), also in a push-woken process; on iOS a `dismiss` can't move
the read position in the extension, so messages the store holds stay on the badge until the app
syncs; other `conversations()` callers (calls, share, bubbles, the Android `HomeFilter.Unread` chip)
are not counts and stay.

Step 9 as built: the server's `thread_update` carries the user's standing in the thread
(`ThreadFollowState`: `following` with `ThreadCounts`, the reply and unread counts, mentions, the
newest reply and the thread read position, or `unfollowed`; `Unknown` for a form a client doesn't
know). Every follower gets it with each reply (before, only who started following), and the user's
devices when they follow, unfollow or read; one query counts the thread once and each follower's
unread replies by an index range (`Database::thread_standings`, index `threads_followed_thread_idx`),
for a reply in a task of its own after the reply is stored, so the sender's send doesn't wait on it.
`GET /threads` lists the read position too. The server learns nothing new: it counted the threads
and kept the positions before. On the device each followed thread is one record in `Table::Threads`
(`teamcraft_core::thread_read::FollowedThread`): the server's counts and a `ThreadReadState` (the
server's position and this device's, merged by `max`). A read here (`MarkThreadRead`, also from the
desktop and web UI, which went straight to the server before) moves the local position at once and
queues the server's; a thread read through its newest reply shows no unread replies until a newer
reply's counts arrive. Counts older than the kept ones (an older newest reply or read position: a
`GET /threads` answer that crossed an update) are not taken. Records from before read as threads
with no position. The thread counts stay per thread and apart from the conversation's: no surface
shows a conversation's thread totals yet, so the per-conversation sum is not kept (it would be
written and never read); the threads list (`LiveSnapshot.threads`) and the activity read the records.
Deleted: the `refresh_read_state` per `thread_update` (it stays once per connection) and the
`ReadCheck` inference of a thread's first unread reply from its count (the activity reads the
thread's position). The core's `followed_threads` (the phones' thread list) is still empty, as
before; that is not this step (#2647).

Step 10 as built: the server learns nothing new (decided with the orchestrator, option "B"). A row
that withdraws a message (`deletes` of the send request) is stored with `is_withdrawal` (migration
0140; the server learned it from the request before, the column keeps it), and the counts of `GET
/unread`, `unread_update` and the followed threads leave out withdrawals and messages withdrawn under
a legal hold (`deleted_at`). Reactions, edits, votes and pins still count there, as they must without
a server-visible bit: what a user may see is in notifications.md. The push badge is gone:
`PushWakeUp.maybe_badge`, `Database::push_badge_count` and the retry queue's `badge` column (migration
0139); the FFI's `PushNotification.maybe_badge` stays, filled only by `with_device_badge`. A wake-up
from an older server that still names a badge is read without it; an older app reads one without a
badge as "no badge" and leaves its icon as it was. `set_read_position` reports whether the position
moved; only then go `conversation_update` and `unread_update` (the push dismissal and the read
receipt keep their own deduplication). The push gateway's contract is unchanged: the badge only ever
travelled inside the sealed wake-up. Pushes for quiet rows stay as they were: the server can't tell
them either, and the device decides what to show.

Step 11 as built: `SnapshotCache` keeps its read of every entry (the first read of a process, and
after everything changed) as a `FullRead` that goes on over calls, and `SnapshotCache::advance`
reads one slice of it: the first slice what every entry shares (the spaces, the conversations'
and people's records, their order, the server's counts), then the entries in the order the lists
show them, at most 40 ms or a slice's count at a time (`chat_list_pass::SliceLimit`, as the chat
list), then the people's views (presence, status) a slice at a time. A conversation a
view opens (the catch-up's focus: a deep link, a notification, an open chat) is read in the next
slice, ahead of the rest. The apps' `snapshot`, `attention_totals`, `summaries_since` and the push
badge are sliced reads on the main read lane (`Reads::snapshot_slice`): the reads queued meanwhile
run between two slices. The web's `changes_since_sliced` hands the page back between them; the
desktop's core thread and the tests read in one go, through the same slices. What the store writes
between two slices is taken by the next one: an entry read before its write is read again once the
read is done, and the feeds written before it began are noted for the readers. A change of everything
during a read doesn't begin it again: the read ends, the host answers from it, and the next ask reads
again, so changes that keep coming can't hold an answer back. A restart begins the read again;
nothing of it is kept. The apps' `former_users` come from the snapshot's people instead of a second
read of the users table per call. Deleted: the unsliced `Parts::read`, the web's own loop over the
entries. Left as they are: the counting rule every entry shares with the chat list
(`CoreChatBackend::entry_counts`: the summary, or one range count from the counting rows' index
under a mark, for rows after the server's hint, or while the row-flags job hasn't decided the
summary), and the sealed store's count ahead and kept tallies in the read's slices, behind the one
switch `LocalStore::keeps_summary`, until **S8 deletes them**.

Order: 1 first (numbers before and after), then 2, 3a. Steps 3b–5 build on SQL columns and need
store PR S1 (§9); the phones get them with S3 (iOS S4), the web with S6, and until then those
platforms keep the derived counts (a short, deliberate window: §9, "Risks"). 6 and 7 can run in
parallel after 5, 8 after 7, 9–11 after 5. Steps 3b and 5 are the big ones; step 5 removes most of
the code (about 2,700 lines of `entry_tally.rs` and the count parts of `ui_backend.rs`).

Merged: steps 1 (#2605), 2 (#2606), 3a (#2616), 3b (#2620), 4 (#2622), 5a (#2630), 5b (#2635),
6 (#2639), 7 (#2634), 8 (#2641), 9 (#2646), S1 (#2614), S2 (#2619). Running: step 10.

Docs updated per step: notifications.md ("Unread and mention counts", "Where the counts show"),
performance.md ("Clients"), robustness-audit.md, e2ee.md only if the server learns more (it does
not: step 10 changes the server's own counting and drops the badge from the wake-up).

## 6. Robustness

Per [robustness.md](../.claude/rules/robustness.md):

- **Network loss and change.** Counts are local and need no network. While a conversation is not
  complete on the device, the server hint covers messages not yet synced; after reconnect `GET /unread` refreshes
  the hint once, as today. A gap repair inserts rows through the normal write path, so counts stay
  right without a rescan.
- **Offline and queued actions.** Read positions and marks still go through the pending-action queue
  (monotonic, idempotent by `max`). The local `ReadState` moves at once and survives a restart; the
  server's position can only raise it.
- **Lifecycle.** Summaries are written in the message's write group, so a crash leaves both or
  neither. A rebuild in progress is persisted and restarts per conversation. The iOS notification
  extension writes rows through the same write path, so its summaries are right when the app opens;
  no in-memory journal is needed any more.
- **App update.** Step 3's migration classifies rows in background slices; until a conversation is
  classified it shows the server hint. Forward-only: an older app ignores the new records and its
  tally records are gone (it counts again, as with any unknown tally today).
- **Multi-device.** Positions converge by `max` on the server and locally; mark unread syncs through
  account data as today. Two devices may show different counts only while one has not caught up.
- **Long absence.** A device offline for weeks catches up through the normal write path; older rows
  never trigger a recount. A device that must re-link starts with an empty store and builds
  summaries as rows arrive.
- **Server restart.** Nothing new on the server.
- **Large data.** Per-row cost is O(1) on write; reads are O(conversations) small records. Memory:
  one summary per conversation in a store record; totals in memory are O(spaces). The memo, journal
  following and layout caches (≤ 200k entries each) go away.
- **Time.** No client clock is used for ordering: positions and boundaries are server ids
  (snowflakes). Last activity uses `sent_at` from the server.
- **Performance budgets** (robustness.md table):

  | Budget                                 | Effect                                                                                   |
  |----------------------------------------|------------------------------------------------------------------------------------------|
  | Start until the channel list is usable | Chat list reads summaries; no decrypt for counts (today: tally checks and partial scans) |
  | Channel switch p95                     | First unread from the summary plus an index seek, no scan                                |
  | Memory, large workspace                | Lower: in-memory count caches removed                                                    |
  | Memory growth over 100 switches        | Unchanged or lower                                                                       |
  | Idle CPU                               | Lower: no per-change O(N) badge walks in UI and shells                                   |
  | Idle network                           | Unchanged                                                                                |
  | Mobile background                      | No full passes from watchers and widgets in the background                               |
  | Web download size                      | Slightly smaller (count-ahead and UI badge code removed)                                 |

- **User-visible status.** A rebuilding conversation shows the server's number, never a wrong
  zero. A failed action (mark read) goes through `feedback::report_failure` as today.

## 7. Decisions

Reviewed with the maintainer on 2026-12-05:

1. **Events and system lines stop counting as unread** (joins, additions, admin lines): agreed.
2. **Placeholders count as unread**: agreed. They count only after the read position, so older
   history loaded by scrolling up never counts, decrypted or not.
3. **Never-read conversations start at the member's join**: agreed.
4. **Badge unit: messages**, on every platform, by the desktop's rule (#1997): every unread
   message of a conversation at "all messages", DMs and group DMs at any level, mentions elsewhere;
   muted and integration channels count only their mentions; archived nothing. Phones change from
   counting conversations to this. The badge is computed on the device also from a push (§4.6),
   so mutes kept only in the encrypted account data count correctly; the server's push badge
   goes away.
5. **Mark unread does not make own messages count**, except the marked row itself: as proposed.
6. **Threads**: the server's thread counts stay the source, with a local read position for an
   instant clear (§4.2). Reason: the app must not download every reply of every thread to count
   them (principle 6). The same principle makes the server's count fill any range the device does
   not hold (§4.6).
7. **Drift check**: none (§4.6).
8. **Setting "Count muted conversations"** (as Signal has it), default off: off counts only the
   mentions of a muted conversation (the rule above), on counts it like any other. A per-user
   preference in the synced account data, applied in `attention.rs`.
9. **Storage: SQLCipher on every platform** (2026-12-05), after a measured spike (§9): the phones
   first, then the web; the unread steps 3b–5 use SQL columns, the sealed store is deleted at the end.
   The web size budget may grow by what the store adds.
10. **Web store** (2026-12-06): go for members (numbers in #2631); guests (S7) after the splitter
    fix and a durable flush on the page path.

## 8. How Signal and Threema do it

Read from their source (Signal-iOS `bfac545b`, Signal-Android `a9e65a59`, Signal-Server `413b1506`,
threema-ios `ab390387`, threema-android `895c101e`), for comparison:

| Question                     | Signal                                                                                                                                                                            | Threema                                                                                                                | This design                                                                   |
|------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------|
| Who computes the badge       | The device. The push carries no badge or content; the iOS extension fetches, decrypts, stores, then sets the badge from a local query                                             | The device, the same way (iOS extension, up to about 25 s)                                                             | The device, from summaries (§4.6)                                             |
| Badge unit                   | Messages by default (a setting switches to chats); a chat marked unread counts at least 1                                                                                         | Messages; a chat marked unread counts 1                                                                                | Messages                                                                      |
| Muted                        | Not counted by default; setting "count muted chats" (iOS). Android: the notification count, muted chats post none                                                                 | iOS counts them; Android: the notification count, muted chats post none                                                | Mentions only; setting to count them (§7.8)                                   |
| Stored count                 | Android: counter columns per chat (unread, mentions), +1 on insert, recount on read through a partial index of unread rows. iOS: `COUNT` per chat on an index leading with `read` | iOS: a counter per chat, recounted (indexed) only for chats a write touched. Android: `COUNT` per chat, kept in memory | Summary per chat, maintained in the write group; index flags for range counts |
| Read state                   | A `read` flag per message; a linked device's read marks everything up to its message read                                                                                         | A `read` flag per message; linked devices reflect read receipts per message                                            | A read position per chat, monotonic (§4.2)                                    |
| System lines (group changes) | Not counted (stored as read, or excluded by the query)                                                                                                                            | Not counted (status messages excluded)                                                                                 | Not counted (§7.1)                                                            |
| History on the device        | All of it                                                                                                                                                                         | All of it; the server only stores and forwards                                                                         | Not all: the server's count fills the rest (§4.6)                             |

Both keep a per-message read flag in plaintext columns of an encrypted database, so an index can
count unread rows directly. With SQLCipher on every platform (§9) this design can do the same: the
count is kept per conversation (like Signal's Android counter) and the row flags are SQL columns
with a partial index for range counts. Neither app has a server-side count; a TeamCraft server keeps its counts because history
stays on the server and a device need not download it.

## 9. Storage: SQLCipher on every platform

Decided 2026-12-05 after a spike that measured both stores through the same `LocalStore` API on the
large-workspace fixture of step 1 (300 conversations, 100,000 messages, the longest 30,000), warm
and **cold** (the store's files evicted from the page cache with `fadvise(DONTNEED)`, as an app start
sees them after the phone dropped them). "SQLCipher optimised" keeps the feed length on write, reads
the newest rows from the end of the order index and pages by anchor instead of `count(*)` and
`OFFSET`.

| Phone (mid-range, 2017), cold             | Sealed   | SQLCipher today | SQLCipher optimised |
|-------------------------------------------|----------|-----------------|---------------------|
| App start: open, chat list, newest 50     | 1,075 ms | 683 ms          | 409 ms              |
| Chat list                                 | 1,091 ms | 493 ms          | 225 ms              |
| Newest 50 rows (store)                    | 188 ms   | 75 ms           | 3.4 ms              |
| 50 rows before an anchor, mid-history     | 169 ms   | 107 ms          | 3.2 ms              |
| Whole conversation (30,000 rows)          | 1,853 ms | 364 ms          | 368 ms              |
| Write 1,000 messages, groups of 50 (warm) | 405 ms   | 225 ms          | 319 ms (triggers)   |
| Database size                             | 92 MB    | 52 MB           | 52 MB               |

- Warm, the stores are close. Cold, the sealed store loses: its file is larger and a read faults in
  scattered pages (catalog nodes, then records under pseudorandom IDs); a conversation's rows sit
  together in SQLite's b-tree.
- Decoding a row costs about 30 µs sealed and 10 µs SQLCipher on the phone. #2477's ~1.1 ms per row
  is what the jobs do around each row, which the unread steps remove on either store.
- Rank-based paging (`feed_rows(offset)`) stays O(rows) in SQL; after steps 4 and 5 only the
  desktop/web list's offset paging and the gap index want a rank, and both can page by anchor.
- Web: rusqlite with `sqlite-wasm-rs` (SQLite3 Multiple Ciphers) and the OPFS `sahpool` VFS runs in
  the core's dedicated worker without COOP/COEP; one tab owns the database, as with today's OPFS log.
  It adds about 468 KB gzip -9 to a member's first visit and about 55 KB to a guest's when the store
  sits behind a worker-only split. Guests run in the page and need their own decision (S7).

### Plan

| PR | What                                                                                                                                                                                                                     | Depends on         |
|----|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|--------------------|
| S1 | `SqlCipherStore`: feed length kept on write (in Rust), newest rows from the end, paging by anchor, ranks from the nearer end; `store_bench` in the repo                                                                  | –                  |
| S2 | `SqlCipherStore` parity for the phones: reader connections, the notification extension's open, the commit stamp, the log purge thread                                                                                    | S1                 |
| S3 | Android: SQLCipher with vendored OpenSSL; one-shot, resumable copy from the sealed store on first open, with progress; phone run of every entry path                                                                     | S2                 |
| S4 | iOS: SQLCipher (CommonCrypto) with a plaintext header and the salt in the shared Keychain (#2528); device test                                                                                                           | S2                 |
| S5 | Unread steps 3b–5 on SQL columns (§5)                                                                                                                                                                                    | S1 (S3 for phones) |
| S6 | Web: SQLite-WASM with encryption in the core worker, behind a worker-only split; browser benchmark against the OPFS record log first; copy; budgets raised                                                               | S1                 |
| S7 | Guests: the SQL store in the page on the IndexedDB mirror, with a durable flush; their sealed store moves in                                                                                                             | S6                 |
| S8 | Delete the sealed store (sealed store, catalog, index, record log, IndexedDB backend; about 6,200 lines) and its count-on-read path (`entry_tally.rs`, `UnreadScan`, count ahead, `live_unread`, `EntryTallies`; step 5) | S3, S4, S6, S7     |

S4 as built: iOS runs `SqlCipherStore` (CommonCrypto) through the same `store_kind` and
`sealed_move` as Android; the ffi's `sealed-store` test feature became `ios-store`. The salt is not
a second Keychain item but derived from the database key in `teamcraft-crypto`
(`sqlcipher_file_salt`), so it lives in the key's shared Keychain item (e2ee.md §9.2, "iOS"). A move
pauses whenever the app isn't in the foreground (`set_store_moves_paused`; `sealed_move` stops after
the chunk under way), and the notification extension never moves: its open fails while a move is due.

2026-12-06: go for members (numbers in #2631); guests (S7) after the splitter fix and a durable
flush on the page path.

As built, S6 splitter fix (2026-12-06): SQLite stayed in the main module because sqlite-wasm-rs's
`#[no_mangle]` libc and OS shims are exports, and the splitter roots exports (`sqlite3_os_init`
reaches `sqlite3_initialize`). The vendored splitter leaves exports nothing outside calls unrooted
(`Options::internal_exports`); with `web-sqlite` a guest's lobby now costs 4 kB more instead of
373 kB, and the `sql_store` split holds SQLite (476 kB gzip). Numbers: docs/performance.md,
"SQLite out of the app".

S6 as built (second PR): a member's core in the worker moves the sealed records (the OPFS record
log, or IndexedDB's records) into the SQL store on its first start, with the copy Android's move
runs (`store::sealed_move`, now a stepper over any sealed store; `store::browser::store_move` for
the browser, which has no rename: the copy's bookkeeping marks it unfinished). The web core's store
is `WebStore`, the sealed store in the page and the SQL store in the worker; members in the page
stay sealed until S7 or #2407. The service worker installs without SQLite; for a member whose store
moved it loads the push code with SQLite (`teamcraft-push-sql`, a signed `on_demand` file of the
release), prefetched once the page says the store moved, and reads a copy of the pool's files in
memory. The CI image has clang for wasm32.

S7 as built (2026-12-06): a meeting guest's core opens the encrypted SQLite store in the page, on
its IndexedDB mirror (`relaxed-idb`), through the `sql_store` split, which the guest's lobby loads
after its device check; nothing before the lobby grew. The vendored `sqlite-wasm-vfs`
(`crates/vendor/sqlite-wasm-vfs`) has the durable flush upstream lacks (`flush`, and a failed
IndexedDB write marked changed again instead of dropped); the web core's write barrier waits for it
before every request that changes server state, so MLS state, keys and the outbox are in IndexedDB
before the server hears of them (0.3 ms after a small group). `cache_spill = OFF` keeps an open
group out of the mirror. Guests resume across a reload, so the sealed IndexedDB store moves in on
the first start (`store_move`'s `SqlPlace::Page`), flushed before the sealed records go. Two tabs
of a guest: §9.4's Web Lock, tested end to end with a crash and a takeover (`web_guest_store`).
Members whose core runs in the page stay sealed; the page path is ready for them. Numbers:
docs/performance.md, "Guests in the page".

S7 for members as built (2026-12-06): a member's core in the page (the default while the worker
is opt-in, #2407) runs on the same SQL store in the page; its sealed IndexedDB store moves in on the
first start (`store_move`, `SqlPlace::Page`). Only the move reads the sealed store any more, and the
service worker for the push of a store that hasn't moved yet (`open_push_store`); S8 deletes it.
A member's store lives in one place (`store_home`, e2ee.md §9.1 "One home"): the
page's mirror while it holds the database, else OPFS's files make it the worker's. A core in the
worker that finds the store in the mirror moves it into its pool (the same encrypted bytes,
flushed and opened before the mirror is emptied; a move cut short is made again from the mirror);
the way back isn't built (a store on OPFS stays the worker's, as since S6). A core that stops
flushes, closes the store and only then lets go of the Web Lock, and the page's mirror forgets its
copy in memory (`forget_db`, vendored), so a tab that owns the store again reads what another tab
wrote instead of writing its older pages over them (it did for guests too). The service worker
reads the mirror's pages in one transaction for a push, the push code with SQLite loaded for such a
member too. A page without Web Locks refuses to start (members and guests). Numbers:
docs/performance.md, "Page members".

### Risks

- **Local-only state** (MLS state, key bag, outbox, pending actions) moves by copy into a new file,
  verified before the switch; the sealed file stays until the first successful open. A bug there
  forces re-linking.
- **iOS 0xdead10cc** (#2528) unless the app and the extension both use the plaintext header and the
  external salt.
- **Write cost** of maintained values: target within 10 % of SQLCipher today (`store_bench`).
- **Web unmeasured** in a browser: S6 measures first and can still stop.
- **A temporary second path:** until a platform moves, it keeps the derived counts while the moved
  ones read the summary. The phones move before step 5 lands to keep that window short.
- **The web's worker (#2407).** Only a core in the dedicated worker has the OPFS sync access handles
  the SQL store runs on, and the worker is opt-in while Chrome's renderer crashes when a navigation
  ends a worker in the middle of an OPFS write. So members who keep the core in the page (the
  default) run on the page path: the whole database in memory, read from IndexedDB at open
  (docs/performance.md, "Page members", for what that costs as the store grows). Once Chrome is
  fixed and the worker is the default, every member's store moves into OPFS by the same move the
  opt-in takes now.


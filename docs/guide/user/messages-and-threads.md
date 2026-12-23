# Messages and threads

## Write a message

Type in the composer and press **Enter** (or **Ctrl/Cmd+Enter**, a setting under Settings >
Display); **Shift+Enter** starts a new line. The composer shows formatting as it will look in the
message. **Aa** shows the **formatting toolbar** (Settings > Writing keeps it on): bold, italic,
underline, strikethrough, text style (normal text, headings 1–3), link, numbered and bulleted list,
quote, inline code, code block and table. Hover a button to see its shortcut; **Ctrl/Cmd+/** lists them
all:

| Format                | Shortcut (⌘ instead of Ctrl on macOS) | Or type                  |
|-----------------------|---------------------------------------|--------------------------|
| Bold, italic          | Ctrl+B, Ctrl+I                        | `**bold**`, `_italic_`   |
| Underline             | Ctrl+U                                | `__underline__`          |
| Strikethrough         | Ctrl+Shift+X                          | `~~strike~~`             |
| Link                  | Ctrl+Shift+U                          | paste a URL over text    |
| Numbered, bulleted    | Ctrl+Shift+7, Ctrl+Shift+8            | `1. ` or `- ` at a start |
| Quote                 | Ctrl+Shift+9                          | `> ` at a line start     |
| Inline code           | Ctrl+E                                | `` `code` ``             |
| Code block            | Ctrl+Alt+C                            | ```` ``` ```` at a start |
| Normal text, headings | Ctrl+Alt+0 to Ctrl+Alt+3              | `# ` to `### `           |

**Tables:** the table button inserts an empty table with a header row; **Tab** and
**Shift+Tab** move between its cells, and Tab in the last cell adds a row. A Markdown table you
type or paste (`| Name | Due |`, then `|---|---:|`, then the rows) is sent as a table too, and so
is a table copied from a web page or a spreadsheet. Wider tables scroll sideways in the message;
while a long table scrolls past the top of the conversation, its header row stays there. Very large
ones (over 20 columns or 200 rows) stay text. Notifications and quotes show a table's rows as lines of text.

Tables follow GitHub's rules, with two allowances for what scripts and bots write: a delimiter row
among the rows (a bottom border, a line between groups) is a border, and text before the header's
first `|` (`, | Name | Due |` over `|---|---|`) stays text above the table. A header with another
number of cells than the delimiter row makes the whole block text; a single row of it never turns
into a table of its own.

Messages are stored as a safe Markdown subset, so they read well on every device. Pasted text from
web pages or documents keeps only that formatting; no HTML is ever rendered. Underline that starts
inside a word can't be stored unless those letters have another format too; the message then leaves
out just that underline and keeps the rest of the formatting. `:)` and `:tada:` become emoji when
you send (a setting).

The row under the text: **+** attaches files or photos (and takes a photo on phones), **Aa**,
**emoji**, **@** to mention someone, **/** for commands, and **Send** with an arrow for the
**send options**: priority (*Important*, *Urgent*), **send without notification** and **ask for
read confirmation**. They apply to the next message and show next to the send button.

- **@name** opens the **mention picker**: people, `@channel` / `@here` and **user groups**.
  `@channel` in a large conversation asks you to confirm first.
- **Attach files** with **+**, by dropping them in, or by pasting an image; see [Files](files.md).
- **Emoji** from the emoji button. Reactions: hover a message and choose the reaction button, or
  choose an existing reaction chip to add or remove yours.
- **Priority** (send options): mark a message *Important* or *Urgent*. Recipients of urgent messages can
  **Confirm read**; in DMs the server repeats the push every two minutes (default, up to five times)
  until they do. Urgent messages never break through do-not-disturb or a mute.
- **Drafts** are kept per conversation and thread and sync across your devices (encrypted). A pencil
  marks a conversation or thread with a draft. **Drafts & sent** lists all your drafts, with a way
  back to the composer and a delete that reaches all your devices, and your recent messages from the
  conversations this device has. Files you attached but didn't send don't stay with a draft yet.

## Message menu

Hover a message and open **More actions**:

| Action              | What it does                                                                               |
|---------------------|--------------------------------------------------------------------------------------------|
| Reply in thread     | Opens the thread in a side panel                                                           |
| Quote reply         | Replies with the original quoted                                                           |
| Edit                | Changes your message; **Earlier versions** shows the history with word-level changes       |
| Delete              | Deletes it for everyone (your message, or any if you moderate the channel)                 |
| Forward             | Sends it to another conversation, with an optional comment                                 |
| Pin to conversation | Shows it in the channel's pinned messages (they survive retention by default)              |
| Save for later      | Adds it to **Saved**, synced across your devices                                           |
| Copy link           | A permalink; people in the conversation see a preview, others see that they have no access |
| Mark as unread      | Moves your read position back to this message                                              |

**Jump to date** opens a conversation's history at a day.


## Send a message later

Open the menu next to the send button (on phones: the + or the paperclip in the composer) and choose
**Send later**: in an hour, tomorrow morning, Monday morning, or a time you pick. Your scheduled messages
are under **Scheduled**, where you can edit them, send them right away or cancel them.

The server keeps them, encrypted, and sends them on time, even with all your devices off. One exception:
if the group changes (someone joins or leaves), one of your devices has to update the encryption first. It
does that by itself, phones in the background too, though iPhones may not get to it. So a message goes out
on time unless the group changed and all your devices stayed off; then it goes out when one is back, and
the list says so. Messages with files can't be scheduled yet.

A message that can't go out any more (you left the conversation, or it was deleted) stays in the list
with the date the server removes it. After that your devices still keep its text, so you can copy it,
until you remove it from the list.

If you schedule a message and then someone is removed from the conversation, the message doesn't reach
them through the app. If the server itself were compromised, though, it could give them the text. Don't
schedule what they must not read once they're gone.

## Slash commands

Type `/` in the composer for the list. Commands run on your device. To send text that starts with a
slash, type `//`. The list and `/help` show only the commands that work in the conversation:
channel commands not in direct messages, your notes or meeting chats, and changing a channel or its
members only with the right to do so.

| Command                                   | Does                                         |
|-------------------------------------------|----------------------------------------------|
| `/away` `/online` `/dnd` `/offline`       | Sets your presence                           |
| `/status [emoji] text` or `/status clear` | Sets or clears your custom status            |
| `/topic` `/purpose` `/rename`             | Changes the channel's topic, purpose or name |
| `/join` `/open` `/leave`                  | Joins, opens or leaves a channel             |
| `/invite @person` `/kick @person`         | Adds or removes a member                     |
| `/msg @person [text]` `/groupmsg ...`     | Opens a direct or group conversation         |
| `/mute`                                   | Mutes the conversation                       |
| `/me` `/shrug` `/code`                    | Action message, shrug, code block            |
| `/remind in 10m` or `at 14:30` + text     | Sets a reminder with your own text           |
| `/meet`                                   | Starts an instant meeting                    |
| `/settings` `/shortcuts` `/help`          | Opens settings or the lists                  |

## Voice messages

- **Record** with the microphone button: tap or click it to record hands-free, or hold it on a phone and
  let go to send. After you stop, **play the recording** first, then send or discard it.
- **Play** a voice message in the conversation; choose a speed (1×, 1.5×, 2×) or move in the waveform.
- A **dot** marks voice messages you haven't played. It goes on all your devices once you play one there;
  the sender doesn't see it.
- When one ends, the voice message **directly after it plays by itself**. So does the next one further
  down if you haven't played it yet; at one you have already played it stops.
- On **Android and iOS** playback goes on in the background and on the lock screen, with controls that
  show neither the sender nor the conversation. With **app lock** on it pauses when you leave the app. A
  call pauses it everywhere.

## Reminders

**Remind me** in a message's menu brings you back to it later: in 20 minutes, 1 hour or 3 hours,
tomorrow or Monday morning, or at a time you pick. `/remind` does the same with a text of your own.

- The reminder appears on all your devices, also on a phone with the app closed. Tap it to open the
  message, **Snooze** it for 15 minutes, or mark it **Done**. That applies on every device.
- Open reminders are listed under **Saved > Reminders** (iPhone: **Settings > Reminders**), where you can
  change or delete them.
- Only you see your reminders. They are encrypted; the server doesn't know what they are about or when
  they are due.
- A browser reminds you only while TeamCraft is open in a tab. A reminder set for the next few minutes
  on another device may reach a sleeping phone late.

## Bookmarks

The bar under the channel header holds links and files for the channel. Anyone who may manage
bookmarks can **Edit bookmarks**: emoji, title and link, reorder, or add a file from a message.
The bar is encrypted like messages, so every member sees the same bar.

## Threads

Reply in a thread to keep a conversation tidy.

1. Open the thread of a message (`Enter` on a focused message, or the reply button). The thread opens
   in a side panel. Your admin may also switch threads off; then a workspace is flat.
2. You **follow** a thread automatically when you reply, when it is your message, or (by default)
   when you are mentioned in it. Follow or unfollow by hand any time.
3. **Threads** (`Alt+T`) is your inbox of followed threads, newest activity first, with unread and
   mention counts. A thread reply can also be **sent to the channel**.

## Direct message extras

In a DM the sender's message shows two blue ticks after you read it; in a group DM the sender sees
**Seen by** with the names of who read it. Read receipts are
reciprocal: if you turn them off in Settings > Privacy, you neither send nor see them.

## Keyboard

| Keys                  | Action                       |
|-----------------------|------------------------------|
| `Ctrl/Cmd+K`          | Quick switcher               |
| `Ctrl/Cmd+Shift+F`    | Search                       |
| `Alt+Up` / `Alt+Down` | Previous / next conversation |
| `Alt+T`               | Threads                      |
| `Ctrl/Cmd+,`          | Settings                     |
| `Ctrl/Cmd+/`          | All shortcuts                |
| `Esc`                 | Close dialog or side panel   |

## Not available yet

Scheduled messages, bot interactions (buttons, menus) and recording in calls are coming soon.

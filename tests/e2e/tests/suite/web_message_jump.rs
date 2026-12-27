//! Every way to a message ends at the message, on the first try (#2829): the search page, the quick
//! search, a permalink and a date go far back in a long conversation that wasn't opened since the app
//! started, while the core answers at once or late. What counts is where the list stands: the
//! message is in view, lit up when it gets there, and stays in place while rows load around it.

use std::time::{Duration, Instant};

use chromiumoxide::cdp::js_protocol::runtime::EvaluateParams;
use chromiumoxide::page::Page;
use teamcraft_core::store::{LocalStore, MessageContent, MessageFilter};
use teamcraft_e2e::{Peer, StackBuilder};
use teamcraft_proto::{ConversationId, Id, ThreadId};

use crate::web::{Rig, WEB_ORIGIN, body_text, sign_in_as_alice, wait_for_element, wait_for_text};
use crate::web_feed_stability::wait_until_readable;

/// Many pages of rows, more than the list ever renders or holds at once.
const MESSAGES: usize = 1_500;
/// Rows with a word to search for, far from both ends and near the beginning.
pub(crate) const FAR_BACK: (usize, &str) = (700, "marmalade");
pub(crate) const NEAR_THE_START: (usize, &str) = (90, "tangerine");
/// The row whose thread is searched for its last reply, and the words of both.
const THREAD_ROOT: (usize, &str) = (400, "quince");
const LAST_REPLY: &str = "pomegranate";
/// More than the thread's panel shows at once.
const REPLIES: usize = 40;
/// How long reading the whole history into the browser may take.
const HISTORY_DEADLINE: Duration = Duration::from_secs(300);
/// Milliseconds the page holds back the core's answers: where the row is, and the rows.
const PROMPT: (u32, u32) = (0, 0);
const SLOW: (u32, u32) = (400, 200);
const DELAYS: [(u32, u32); 6] = [PROMPT, (30, 0), SLOW, (0, 400), (400, 0), (3_000, 200)];
/// The list has to stand still this long at the message.
const STILL_MS: u32 = 1_200;
/// How long a jump may take beyond the answers held back.
const JUMP_DEADLINE_MS: u32 = 5_000;
/// Holds back answers of the core's worker that take a while on a slow device: `position` for the
/// row of a message, `rows` for the pages of a feed.
const SLOW_CORE: &str = r#"(() => {
  window.__slowCore = { position: 0, rows: 0, held: 0 };
  const post = Worker.prototype.postMessage;
  Worker.prototype.postMessage = function (message, ...rest) {
    const text = typeof message === 'string' ? message : '';
    const delay = text.includes('feed_position') ? window.__slowCore.position
      : text.includes('core_messages') ? window.__slowCore.rows : 0;
    if (delay > 0) {
      window.__slowCore.held += 1;
      setTimeout(() => post.call(this, message, ...rest), delay);
    } else post.call(this, message, ...rest);
  };
})();"#;

/// Watches where the message with `word` stands in the list `selector`, per frame, from now on.
pub(crate) const RECORDER: &str = r#"((selector, word) => {
  const record = { frames: 0, landed_ms: null, was_lit_on_landing: false, left_view: 0, is_in_view: false, still_ms: 0, moves: [] };
  window.__jump = record;
  const started = performance.now();
  let last = '', moved = started;
  const frame = () => {
    if (window.__jump !== record) return;
    record.frames += 1;
    const now = performance.now();
    const list = document.querySelector(selector);
    const box = list?.getBoundingClientRect();
    const row = list && [...list.querySelectorAll('[data-msg-id]')].find(row => row.innerText.includes(word));
    const place = row?.getBoundingClientRect();
    record.is_in_view = !!place && place.height > 0 && place.top >= box.top - 1 && place.bottom <= box.bottom + 1;
    if (record.is_in_view && record.landed_ms === null) {
      record.landed_ms = Math.round(now - started);
      record.was_lit_on_landing = row.classList.contains('msg-highlight');
    }
    if (!record.is_in_view && record.landed_ms !== null) record.left_view += 1;
    const seen = [record.is_in_view, place && Math.round(place.top - box.top), list && Math.round(list.scrollTop), list?.scrollHeight];
    if (JSON.stringify(seen) !== last) {
      last = JSON.stringify(seen);
      moved = now;
      if (record.moves.length < 40) record.moves.push([Math.round(now - started), ...seen]);
    }
    record.still_ms = Math.round(now - moved);
    requestAnimationFrame(frame);
  };
  requestAnimationFrame(frame);
})"#;

/// What [`RECORDER`] saw.
#[derive(Debug)]
pub(crate) struct Jump {
  maybe_landed_ms: Option<u64>,
  was_lit_on_landing: bool,
  /// Frames after the landing in which the message was not in view.
  frames_out_of_view: u64,
  is_in_view: bool,
}

impl Jump {
  /// Reads `window.__jump` as JSON.
  pub(crate) fn from_json(raw: &str) -> Self {
    if std::env::var("E2E_JUMP_TRACE").is_ok() {
      eprintln!("{raw}");
    }
    let record: serde_json::Value = serde_json::from_str(raw).unwrap();
    // A window nobody composites draws nothing, and then a list that never moved proves nothing.
    assert!(record["frames"].as_u64().unwrap() > 0, "no frame was drawn");
    Self {
      maybe_landed_ms: record["landed_ms"].as_u64(),
      was_lit_on_landing: record["was_lit_on_landing"].as_bool().unwrap(),
      frames_out_of_view: record["left_view"].as_u64().unwrap(),
      is_in_view: record["is_in_view"].as_bool().unwrap(),
    }
  }

  pub(crate) fn is_at_message(&self, is_lit: bool) -> bool {
    self.maybe_landed_ms.is_some()
      && self.was_lit_on_landing == is_lit
      && self.frames_out_of_view == 0
      && self.is_in_view
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
  SearchPage,
  QuickSearch,
  Permalink,
  /// The day of the first message, in the conversation's header.
  Date,
  /// "Open conversation" on a thread reply, which is no row there.
  ReplyInConversation,
  /// "Open thread" on it.
  ReplyInThread,
}

impl Way {
  fn list(self) -> &'static str {
    match self {
      Self::ReplyInThread => ".thread-panel .panel-scroll",
      _ => ".message-list",
    }
  }

  /// A date is a place, not a message to look for.
  fn lights_up(self) -> bool {
    self != Self::Date
  }
}

/// One way to a message.
struct Case {
  way: Way,
  /// What is searched for, or the address.
  query: String,
  /// The message that must be in view.
  word: &'static str,
  /// See [`DELAYS`].
  delays: (u32, u32),
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_opens_in_view_the_first_time() {
  // Boxed: the scenario's future is large in a debug build.
  Box::pin(scenario()).await;
}

async fn scenario() {
  let unlimited =
    |builder: StackBuilder| builder.with_env("TEAMCRAFT_SECURITY__RATE_LIMITS__IS_ENABLED", "false");
  let Some(mut rig) = Rig::start_with(unlimited, &[]).await else {
    return;
  };
  let dm = rig.alice.client.open_dm(rig.carol.user_id()).await.unwrap();
  rig.carol.wait_joined(dm).await;
  write_history(&mut rig.carol, dm).await;
  rig.alice.wait_for_text(dm, "hello from carol").await;
  rig.alice.client.sync_account_data().await.unwrap();

  let page = rig.browser.page.clone();
  page.evaluate_on_new_document(SLOW_CORE).await.unwrap();
  sign_in_as_alice(&page).await;
  wait_for_text(&page, "browser-channel").await;
  page.goto(format!("{WEB_ORIGIN}/dm/{dm}")).await.unwrap();
  wait_until_readable(&mut rig.alice, &mut rig.carol, &page, "line ").await;
  read_whole_history(&page).await;
  // The core in its worker: its answers can be held back on their way.
  page
    .evaluate("localStorage.setItem('teamcraft.coreWorker', '1')")
    .await
    .unwrap();

  let permalink = format!("/c/{dm}/m/{}", thread_at(&rig.carol, dm, FAR_BACK.1));
  let cases = cases(&permalink);
  let mut failures = Vec::new();
  for case in &cases {
    let label = format!(
      "{:?} {:?}, answers held back {:?} ms",
      case.way, case.word, case.delays
    );
    let jump = open_first_time(&page, dm, case).await;
    eprintln!("{label}: {jump:?}");
    if !jump.is_at_message(case.way.lights_up()) {
      failures.push(label);
    }
  }
  eprintln!(
    "{} of {} opened at the message",
    cases.len() - failures.len(),
    cases.len()
  );
  assert!(failures.is_empty(), "not at the message: {failures:#?}");
  rig.finish().await;
}

/// The search page, where the bug was reported, with every delay; the other ways, which share its
/// path, with a prompt and a slow core.
fn cases(permalink: &str) -> Vec<Case> {
  let mut cases = Vec::new();
  let mut add = |way, query: &str, word, delays: &[(u32, u32)]| {
    cases.extend(delays.iter().map(|delays| Case {
      way,
      query: query.to_owned(),
      word,
      delays: *delays,
    }));
  };
  add(Way::SearchPage, FAR_BACK.1, FAR_BACK.1, &DELAYS);
  add(Way::SearchPage, NEAR_THE_START.1, NEAR_THE_START.1, &DELAYS);
  add(Way::QuickSearch, FAR_BACK.1, FAR_BACK.1, &[PROMPT, SLOW]);
  add(Way::Permalink, permalink, FAR_BACK.1, &[PROMPT, SLOW]);
  add(Way::Date, "", "the very first", &[PROMPT, SLOW]);
  add(
    Way::ReplyInConversation,
    LAST_REPLY,
    THREAD_ROOT.1,
    &[PROMPT, SLOW],
  );
  add(Way::ReplyInThread, LAST_REPLY, LAST_REPLY, &[PROMPT, SLOW]);
  cases
}

/// The long conversation: `sender` writes all of it.
pub(crate) async fn write_history(sender: &mut Peer, dm: ConversationId) {
  sender.client.send_text(dm, None, "the very first").await.unwrap();
  for index in 1..MESSAGES {
    sender.client.send_text(dm, None, &message(index)).await.unwrap();
  }
  let thread = thread_at(sender, dm, THREAD_ROOT.1);
  for index in 1..REPLIES {
    let reply = format!("reply {index}");
    sender.client.send_text(dm, Some(thread), &reply).await.unwrap();
  }
  sender
    .client
    .send_text(dm, Some(thread), LAST_REPLY)
    .await
    .unwrap();
  sender
    .client
    .send_text(dm, None, "hello from carol")
    .await
    .unwrap();
}

/// The thread below the message of `dm` with `word`; its ID is the message's.
fn thread_at(peer: &Peer, dm: ConversationId, word: &str) -> ThreadId {
  let root = peer
    .store
    .messages(dm, MessageFilter::TopLevel)
    .unwrap()
    .into_iter()
    .find(|message| matches!(&message.content, MessageContent::Text { body, .. } if body.contains(word)))
    .and_then(|message| message.maybe_server_id)
    .expect("the message was sent");
  ThreadId::from_snowflake(root.snowflake())
}

/// Starts the app anew, so nothing of the conversation is read, and goes to the case's message.
async fn open_first_time(page: &Page, dm: ConversationId, case: &Case) -> Jump {
  let place = match case.way {
    Way::Date => format!("/dm/{dm}"),
    _ => "/search".to_owned(),
  };
  page.goto(format!("{WEB_ORIGIN}{place}")).await.unwrap();
  let go = prepare(page, case).await;
  let (position, rows) = case.delays;
  let (list, word) = (case.way.list(), case.word);
  page
    .evaluate(format!(
      "window.__slowCore = {{ position: {position}, rows: {rows}, held: 0 }}; \
       {RECORDER}({list:?}, {word:?}); {go}"
    ))
    .await
    .unwrap();
  let is_done = format!(
    "window.__jump.landed_ms !== null && window.__jump.still_ms > {}",
    STILL_MS + rows
  );
  let deadline_ms = JUMP_DEADLINE_MS + position + 4 * rows;
  let deadline = Instant::now() + Duration::from_millis(deadline_ms.into());
  while Instant::now() < deadline && !is_true(page, &is_done).await {
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  // Without the list on screen there is nothing to judge.
  wait_for_element(page, list).await;
  let raw = eval_string(page, "JSON.stringify(window.__jump)").await;
  if case.way == Way::SearchPage && case.delays != PROMPT {
    assert!(
      is_true(page, "window.__slowCore.held > 0").await,
      "no answer of the core was held back"
    );
  }
  Jump::from_json(&raw)
}

/// Brings the page to the last step of the case's way; returns that step, as a script.
async fn prepare(page: &Page, case: &Case) -> String {
  match case.way {
    Way::SearchPage | Way::ReplyInConversation | Way::ReplyInThread => {
      wait_for_element(page, "#search-input").await;
      set_input(page, "#search-input", &case.query).await;
      let nth = if case.way == Way::ReplyInThread { 2 } else { 1 };
      let button = format!(".hit-actions button:nth-of-type({nth})");
      wait_for_element(page, &button).await;
      format!("document.querySelector({button:?}).click()")
    },
    Way::QuickSearch => {
      wait_for_element(page, "#search-input").await;
      page
        .evaluate(
          "document.body.dispatchEvent(new KeyboardEvent('keydown', \
           { key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true, cancelable: true }))",
        )
        .await
        .unwrap();
      wait_for_element(page, ".switcher-input input").await;
      set_input(page, ".switcher-input input", &case.query).await;
      let row =
        "[...document.querySelectorAll('.switcher-row')].find(row => row.innerText.includes('line '))";
      wait_until_true(page, &format!("!!{row}")).await;
      format!("{row}.click()")
    },
    Way::Permalink => {
      wait_for_element(page, "#search-input").await;
      format!(
        "history.pushState(null, '', {:?}); window.dispatchEvent(new PopStateEvent('popstate'))",
        case.query
      )
    },
    Way::Date => {
      wait_for_text(page, "hello from carol").await;
      page
        .evaluate("document.querySelector('.date-jump button').click()")
        .await
        .unwrap();
      wait_for_element(page, ".date-jump-input").await;
      // Two days before: also right when the messages were written around midnight.
      "(() => { const input = document.querySelector('.date-jump-input'); \
       input.value = new Date(Date.now() - 2 * 864e5).toISOString().slice(0, 10); \
       input.dispatchEvent(new Event('change', { bubbles: true })); })()"
        .to_owned()
    },
  }
}

/// Scrolls to the first message, so the browser's store and search index hold all of them.
async fn read_whole_history(page: &Page) {
  let deadline = Instant::now() + HISTORY_DEADLINE;
  while !body_text(page).await.contains("the very first") {
    assert!(Instant::now() < deadline, "the history never ended");
    page
      .evaluate(
        "(() => { const list = document.querySelector('.message-list'); \
         list.dispatchEvent(new WheelEvent('wheel', { deltaY: -120, bubbles: true })); \
         list.scrollTop = 0; })()",
      )
      .await
      .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  // The index is written behind the messages.
  tokio::time::sleep(Duration::from_secs(5)).await;
}

async fn set_input(page: &Page, selector: &str, text: &str) {
  page
    .evaluate(format!(
      "(() => {{ const input = document.querySelector({selector:?}); input.value = {text:?}; \
       input.dispatchEvent(new Event('input', {{ bubbles: true }})); }})()"
    ))
    .await
    .unwrap();
}

async fn wait_until_true(page: &Page, condition: &str) {
  let deadline = Instant::now() + Duration::from_secs(60);
  while !is_true(page, condition).await {
    assert!(Instant::now() < deadline, "never true: {condition}");
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

async fn is_true(page: &Page, condition: &str) -> bool {
  eval_string(page, &format!("String({condition})")).await == "true"
}

async fn eval_string(page: &Page, expression: &str) -> String {
  let params = EvaluateParams::builder()
    .expression(expression)
    .return_by_value(true)
    .build()
    .unwrap();
  page.evaluate(params).await.unwrap().into_value().unwrap()
}

/// One to three lines, like a conversation: the rows differ in height.
fn message(index: usize) -> String {
  let marked = [FAR_BACK, NEAR_THE_START, THREAD_ROOT];
  if let Some((_, word)) = marked.iter().find(|(at, _)| *at == index) {
    return format!("line {index}: {word}");
  }
  let words = "and a little more text so that the line wraps on a narrow window";
  match index % 5 {
    0 => format!("line {index}: {words}, {words}, {words}"),
    1 | 3 => format!("line {index}: {words}"),
    _ => format!("line {index}"),
  }
}

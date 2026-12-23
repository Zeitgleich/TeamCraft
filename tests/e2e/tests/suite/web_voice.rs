//! Voice messages in the web client (#204): unplayed marks that follow the person's other device,
//! playing on by itself, and listening to a recording before it is sent.

use std::time::Duration;

use chromiumoxide::page::Page;
use teamcraft_client_api::actions::{FileSource, MessagePriority, OutgoingFile, OutgoingMessage};
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_core::clock::SystemClock;
use teamcraft_core::ui_backend::CoreChatBackend;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, prefer_mouse, web_dir};
use teamcraft_e2e::scenario::{channel_with, space_with};
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::ConversationId;
use tokio::time::Instant;

use crate::perf::sign_in_and_unlock;
use crate::web::{TEST_CSP, shot, wait_for_element, wait_for_text, wait_until_set_up};
use crate::web_calls::MEDIA_ARGS;

const PORT: u16 = 8083;
const WEB_ORIGIN: &str = "http://127.0.0.1:8083";
pub(crate) const BETWEEN: &str = "that was all for the morning";
const VOICE_MS: u64 = 1_500;
const SAMPLE_RATE: u32 = 8_000;
const WAIT: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn voice_messages_play_on_and_a_recording_is_heard_before_it_is_sent() {
  let Some(web_dir) = web_dir() else {
    let is_required = std::env::var("E2E_REQUIRED").is_ok_and(|value| value == "1");
    assert!(!is_required, "no web build: run tests/e2e/web/build.sh");
    eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
    return;
  };
  let _turn = lease_web_port(PORT).await;
  let Some(stack) = Stack::builder()
    .with_port(PORT)
    .with_web_dir(web_dir)
    .with_env("TEAMCRAFT_WEB__CONTENT_SECURITY_POLICY", TEST_CSP)
    .start()
    .await
  else {
    return;
  };
  let Some(browser) = BrowserSession::launch_with(&MEDIA_ARGS).await else {
    return;
  };
  // Carol's other device: the core the phones run.
  let mut phone = Peer::enroll(&stack, "carol").await;
  let mut alice = Peer::enroll(&stack, "alice").await;
  let space = space_with(&stack, &alice, "Space", &[(&phone, "member")]).await;
  let channel = channel_with(&mut alice, space, "work", &mut [&mut phone]).await;
  // `wait_until_set_up` looks for it.
  phone
    .client
    .send_text(channel, None, "hello from carol")
    .await
    .unwrap();

  let (alice_ref, phone_ref) = (&mut alice, &mut phone);
  browser
    .screenshot_on_failure("voice", |page| async move {
      prefer_mouse(&page).await;
      sign_in_and_unlock(&page, WEB_ORIGIN, "carol").await;
      page.goto(format!("{WEB_ORIGIN}/c/{channel}")).await.unwrap();
      wait_for_element(&page, "[data-composer]").await;
      wait_until_set_up(alice_ref, phone_ref, &page).await;

      // Two in a row, a text, and one more.
      send_voice(alice_ref, channel).await;
      send_voice(alice_ref, channel).await;
      alice_ref.client.send_text(channel, None, BETWEEN).await.unwrap();
      send_voice(alice_ref, channel).await;
      phone_ref.wait_for_text(channel, BETWEEN).await;
      phone_ref
        .wait_until("the voice messages", |peer| unplayed(peer, channel) == 3)
        .await;
      wait_for_count(&page, ".voice-unplayed", 3).await;
      shot(&page, "voice-unplayed").await;

      // One press plays all three: the second follows directly, the third wasn't played yet.
      press_play(&page, 0).await;
      assert_eq!(cards_played(&page).await, [0, 1, 2]);
      wait_for_count(&page, ".voice-unplayed", 0).await;
      let deadline = Instant::now() + Duration::from_secs(90);
      while unplayed(phone_ref, channel) > 0 {
        assert!(Instant::now() < deadline, "the phone still marks them");
        phone_ref.client.sync_account_data().await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
      }

      // Again: the second follows directly, the third is played and further down.
      press_play(&page, 0).await;
      assert_eq!(cards_played(&page).await, [0, 1]);

      record_and_listen(&page).await;
      click_labelled(&page, "Send voice message").await;
      wait_for_count(&page, ".voice-card", 4).await;
      phone_ref
        .wait_until("the sent recording", |peer| voices(peer, channel) == 4)
        .await;
      assert_eq!(
        count(&page, ".voice-unplayed").await,
        0,
        "an own message has no mark"
      );
    })
    .await;
  browser.close().await;
  stack.stop().await;
}

/// Records with Chromium's fake microphone, stops, plays the recording to its end.
async fn record_and_listen(page: &Page) {
  let button = wait_for_element(page, ".voice-record-btn").await;
  button.click().await.unwrap();
  // The first recording on a device explains the microphone.
  wait_for_text(page, "your microphone").await;
  click_text_button(page, "Continue").await;
  tokio::time::sleep(Duration::from_millis(2_500)).await;
  click_labelled(page, "Stop recording").await;
  click_labelled(page, "Play recording").await;
  wait_for_count(page, "[aria-label='Pause recording']", 1).await;
  shot(page, "voice-preview").await;
  // At the end it is ready to play again.
  wait_for_count(page, "[aria-label='Play recording']", 1).await;
  assert_eq!(count(page, ".voice-strip .file-error").await, 0);
}

async fn press_play(page: &Page, index: usize) {
  let script = format!("document.querySelectorAll('.voice-card .audio-play')[{index}].click()");
  page.evaluate(script).await.unwrap();
}

/// The cards that play from now on, in order, until none has for a while.
async fn cards_played(page: &Page) -> Vec<i64> {
  let script = "[...document.querySelectorAll('.voice-card .audio-play')].findIndex(e => e.classList.contains('is-playing'))";
  let mut order = Vec::new();
  let mut last_seen = Instant::now();
  // The first one downloads before it plays.
  while last_seen.elapsed() < Duration::from_secs(if order.is_empty() { 30 } else { 4 }) {
    let playing: i64 = page.evaluate(script).await.unwrap().into_value().unwrap();
    if playing >= 0 {
      last_seen = Instant::now();
      if order.last() != Some(&playing) {
        order.push(playing);
      }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  order
}

async fn count(page: &Page, selector: &str) -> usize {
  let script = format!("document.querySelectorAll({selector:?}).length");
  page.evaluate(script).await.unwrap().into_value().unwrap()
}

async fn wait_for_count(page: &Page, selector: &str, wanted: usize) {
  let deadline = Instant::now() + WAIT;
  loop {
    let found = count(page, selector).await;
    if found == wanted {
      return;
    }
    assert!(Instant::now() < deadline, "{found} of {selector}, not {wanted}");
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

async fn click_labelled(page: &Page, label: &str) {
  wait_for_element(page, &format!("button[aria-label='{label}']"))
    .await
    .click()
    .await
    .unwrap();
}

async fn click_text_button(page: &Page, text: &str) {
  let script =
    format!("[...document.querySelectorAll('button')].find(e => e.innerText.trim() === {text:?}).click()");
  page.evaluate(script).await.unwrap();
}

pub(crate) async fn send_voice(peer: &mut Peer, channel: ConversationId) {
  let ui = ui_of(peer);
  ui.send_message(voice(channel));
  for command in ui.drain_commands() {
    peer.client.run_ui_command(command).await.unwrap();
  }
  peer.client.upload_pending().await.unwrap();
  peer.client.flush_outbox().await.unwrap();
}

fn ui_of(peer: &Peer) -> CoreChatBackend<std::sync::Arc<teamcraft_core::store::MemoryStore>> {
  CoreChatBackend::new(peer.store.clone(), peer.user_id(), Box::new(SystemClock))
}

pub(crate) fn unplayed(peer: &Peer, channel: ConversationId) -> usize {
  extras_count(peer, channel, |extras| extras.is_voice_unplayed)
}

pub(crate) fn voices(peer: &Peer, channel: ConversationId) -> usize {
  extras_count(peer, channel, |extras| {
    extras.files.iter().any(|file| file.is_voice())
  })
}

fn extras_count(
  peer: &Peer,
  channel: ConversationId,
  is_counted: impl Fn(&teamcraft_client_api::actions::MessageExtras) -> bool,
) -> usize {
  let ui = ui_of(peer);
  let messages = ui.messages(channel, 0, ui.message_count(channel));
  let ids: Vec<_> = messages.iter().map(|message| message.id).collect();
  ui.message_extras(channel, &ids)
    .iter()
    .filter(|extras| is_counted(extras))
    .count()
}

fn voice(conversation: ConversationId) -> OutgoingMessage {
  OutgoingMessage {
    maybe_client_message_id: None,
    conversation,
    maybe_thread: None,
    body: String::new(),
    maybe_reply_to: None,
    maybe_reply_attachment: None,
    priority: MessagePriority::Normal,
    wants_acknowledgement: false,
    is_silent: false,
    also_send_to_channel: false,
    files: vec![OutgoingFile {
      file_name: "voice-message.wav".into(),
      media_type: "audio/wav".into(),
      source: FileSource::Bytes { bytes: tone() },
      maybe_thumbnail: None,
      maybe_duration_ms: Some(VOICE_MS),
      maybe_waveform: Some(vec![40, 90, 200, 255, 160, 80, 120, 30]),
      maybe_draft_id: None,
      maybe_motion: None,
    }],
    link_preview: Default::default(),
  }
}

/// A quiet 440 Hz tone as a 16-bit mono WAV file.
fn tone() -> Vec<u8> {
  let samples = SAMPLE_RATE * u32::try_from(VOICE_MS).unwrap() / 1_000;
  let data_bytes = samples * 2;
  let mut wav = Vec::new();
  wav.extend(b"RIFF");
  wav.extend((36 + data_bytes).to_le_bytes());
  wav.extend(b"WAVEfmt ");
  wav.extend(16_u32.to_le_bytes());
  wav.extend(1_u16.to_le_bytes());
  wav.extend(1_u16.to_le_bytes());
  wav.extend(SAMPLE_RATE.to_le_bytes());
  wav.extend((SAMPLE_RATE * 2).to_le_bytes());
  wav.extend(2_u16.to_le_bytes());
  wav.extend(16_u16.to_le_bytes());
  wav.extend(b"data");
  wav.extend(data_bytes.to_le_bytes());
  for index in 0..samples {
    let angle = f64::from(index) * 440.0 * std::f64::consts::TAU / f64::from(SAMPLE_RATE);
    wav.extend(((angle.sin() * 3_000.0) as i16).to_le_bytes());
  }
  wav
}

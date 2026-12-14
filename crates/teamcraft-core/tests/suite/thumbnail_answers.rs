//! What an album costs the apps' reads (issue #2674): the answers the apps read on a channel switch
//! and while a draft's photos go up, as the JSON that crosses to the UI, and how long the core takes
//! to answer and the UI to read it back. `measure_*` print their numbers (`--nocapture`) for
//! docs/performance.md; the other tests hold the result.
#![cfg(feature = "ui")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::io::Cursor;
use std::time::{Duration, Instant};

use common::{Peer, backend_of, run_commands, settle};
use image::{ImageBuffer, ImageFormat, Rgb};
use teamcraft_client_api::actions::{FileSource, MessagePriority, OutgoingFile, OutgoingMessage};
use teamcraft_client_api::backend::{ChatBackend, SearchBackend};
use teamcraft_client_api::drafts::DraftFileTravel;
use teamcraft_client_api::remote::{ChatAnswer, ChatQuery};
use teamcraft_client_api::thumbnails::ThumbnailRef;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_proto::ConversationId;

/// As many photos as the album of #2659.
const PHOTOS: usize = 22;
/// Messages of text around the album, as many as a feed's first page.
const TEXT_MESSAGES: usize = 40;
/// Largest JSON an album's answer may be with its thumbnails by reference: its names and
/// states, not its pictures (before #2674 about 1.2 MB).
const MAX_ANSWER_BYTES: usize = 16 * 1024;
/// Reads measured per number.
const ROUNDS: usize = 30;
/// Longest side of a photo's thumbnail: one of the core's steps (`thumbnail::JPEG_STEPS`).
const THUMBNAIL_SIDE: u32 = 480;

#[tokio::test]
async fn measure_a_channel_switch_onto_an_album() {
  let (_server, mut alice, mut bob, channel) = two_in_a_channel().await;
  let (alice_ui, bob_ui) = (backend_of(&alice), backend_of(&bob));
  for index in 0..TEXT_MESSAGES / 2 {
    alice_ui.send_message(outgoing(channel, &format!("before {index}"), Vec::new()));
  }
  alice_ui.send_message(outgoing(channel, "", photos("album")));
  for index in 0..TEXT_MESSAGES / 2 {
    alice_ui.send_message(outgoing(channel, &format!("after {index}"), Vec::new()));
  }
  run_commands(&mut alice, &alice_ui).await;
  settle(&mut [&mut alice, &mut bob]).await;

  let messages: Vec<_> = bob_ui
    .messages(channel, 0, 100)
    .into_iter()
    .map(|message| message.id)
    .collect();
  let switch = ChatQuery::MessageExtras {
    conversation: channel,
    messages,
  };
  let (bytes, times) = measure(&bob_ui, &switch);
  let fetch = thumbnails_of(&bob_ui, &switch);
  let (fetch_bytes, fetch_times) = measure(&bob_ui, &fetch);
  eprintln!(
    "the thumbnails it names, read once: {fetch_bytes} bytes of JSON in {} median",
    millis(median(&fetch_times))
  );
  eprintln!(
    "channel switch onto an album of {PHOTOS} photos: message_extras {bytes} bytes of JSON, answered \
     and read back in {} median, {} p95",
    millis(median(&times)),
    millis(p95(&times))
  );
}

#[tokio::test]
async fn an_albums_answers_name_their_thumbnails_and_the_bytes_come_once() {
  let (_server, mut alice, mut bob, channel) = two_in_a_channel().await;
  let (alice_ui, bob_ui) = (backend_of(&alice), backend_of(&bob));
  alice_ui.attach_draft_files(channel, None, photos("draft"), DraftFileTravel::WithDraft);
  let draft = ChatQuery::DraftFiles {
    conversation: channel,
    maybe_thread: None,
  };
  let (draft_bytes, _) = measure(&alice_ui, &draft);
  assert!(
    draft_bytes < MAX_ANSWER_BYTES,
    "draft_files is {draft_bytes} bytes"
  );
  let ChatAnswer::DraftFiles { files } = draft.answer(&alice_ui) else {
    panic!("not the draft's files");
  };
  let references: Vec<_> = files
    .iter()
    .filter_map(|item| item.maybe_thumbnail.clone())
    .collect();
  assert_eq!(references.len(), PHOTOS, "every photo names its thumbnail");
  assert_resolve(&alice_ui, &references);

  alice_ui.send_message(outgoing(channel, "", photos("album")));
  run_commands(&mut alice, &alice_ui).await;
  settle(&mut [&mut alice, &mut bob]).await;
  let album = bob_ui.messages(channel, 0, 10).last().unwrap().id;
  let extras = ChatQuery::MessageExtras {
    conversation: channel,
    messages: vec![album],
  };
  let (extras_bytes, _) = measure(&bob_ui, &extras);
  assert!(
    extras_bytes < MAX_ANSWER_BYTES,
    "message_extras is {extras_bytes} bytes"
  );
  let ChatAnswer::MessageExtras { extras } = extras.answer(&bob_ui) else {
    panic!("not the extras");
  };
  let references: Vec<_> = extras[0]
    .files
    .iter()
    .filter_map(|file| file.maybe_thumbnail.clone())
    .collect();
  assert!(references.len() >= 4, "the album's tiles name theirs");
  assert!(
    references.iter().all(|reference| reference.maybe_size.is_some()),
    "laid out before the bytes are there"
  );
  assert_resolve(&bob_ui, &references);
}

#[tokio::test]
async fn measure_a_drafts_album_going_up() {
  let (_server, mut alice, _bob, channel) = two_in_a_channel().await;
  let alice_ui = backend_of(&alice);
  alice_ui.attach_draft_files(channel, None, photos("draft"), DraftFileTravel::WithDraft);
  let draft = ChatQuery::DraftFiles {
    conversation: channel,
    maybe_thread: None,
  };
  let (uploading_bytes, uploading_times) = measure(&alice_ui, &draft);
  run_commands(&mut alice, &alice_ui).await;
  let (ready_bytes, ready_times) = measure(&alice_ui, &draft);
  eprintln!(
    "draft of {PHOTOS} photos: draft_files {uploading_bytes} bytes of JSON while going up ({} median, \
     {} p95), {ready_bytes} bytes once up ({} median, {} p95)",
    millis(median(&uploading_times)),
    millis(p95(&uploading_times)),
    millis(median(&ready_times)),
    millis(p95(&ready_times))
  );
}

/// Every reference resolves to the bytes it names, in one query.
fn assert_resolve(backend: &(impl ChatBackend + SearchBackend), references: &[ThumbnailRef]) {
  let query = ChatQuery::Thumbnails {
    keys: references.iter().map(|reference| reference.key.clone()).collect(),
  };
  let ChatAnswer::Thumbnails { thumbnails } = query.answer(backend) else {
    panic!("not the thumbnails");
  };
  for (reference, thumbnail) in references.iter().zip(&thumbnails) {
    let bytes = thumbnail.maybe_bytes.as_deref().expect("on the shelf");
    assert_eq!(&ThumbnailRef::of(bytes), reference);
  }
}

/// The answer's JSON size, and how long answering and reading it back took per round.
fn measure(backend: &(impl ChatBackend + SearchBackend), query: &ChatQuery) -> (usize, Vec<Duration>) {
  let mut size = 0;
  let times = (0..ROUNDS)
    .map(|_| {
      let started = Instant::now();
      let json = serde_json::to_string(&query.clone().answer(backend)).unwrap();
      let answer: ChatAnswer = serde_json::from_str(&json).unwrap();
      let elapsed = started.elapsed();
      size = json.len();
      drop(answer);
      elapsed
    })
    .collect();
  (size, times)
}

/// The query an app sends for the thumbnails `query`'s answer names.
fn thumbnails_of(backend: &(impl ChatBackend + SearchBackend), query: &ChatQuery) -> ChatQuery {
  let answer = query.clone().answer(backend);
  ChatQuery::Thumbnails {
    keys: teamcraft_client_api::thumbnails::named_in(&answer)
      .into_iter()
      .cloned()
      .collect(),
  }
}

fn median(times: &[Duration]) -> Duration {
  let mut sorted = times.to_vec();
  sorted.sort();
  sorted[sorted.len() / 2]
}

fn p95(times: &[Duration]) -> Duration {
  let mut sorted = times.to_vec();
  sorted.sort();
  sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)]
}

fn millis(duration: Duration) -> String {
  format!("{:.2} ms", duration.as_secs_f64() * 1_000.0)
}

async fn two_in_a_channel() -> (FakeServer, Peer, Peer, ConversationId) {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let mut bob = Peer::enroll(&server, "Bob").await;
  let channel = alice
    .client
    .create_channel(alice.space().await, "pictures")
    .await
    .unwrap();
  alice
    .client
    .add_member(channel, bob.client.user_id())
    .await
    .unwrap();
  settle(&mut [&mut alice, &mut bob]).await;
  (server, alice, bob, channel)
}

fn outgoing(conversation: ConversationId, body: &str, files: Vec<OutgoingFile>) -> OutgoingMessage {
  OutgoingMessage {
    maybe_client_message_id: None,
    conversation,
    maybe_thread: None,
    body: body.into(),
    maybe_reply_to: None,
    maybe_reply_attachment: None,
    priority: MessagePriority::Normal,
    wants_acknowledgement: false,
    is_silent: false,
    also_send_to_channel: false,
    files,
    link_preview: Default::default(),
  }
}

/// Photos with a thumbnail of camera-like detail each (noise compresses as badly as a photo).
fn photos(prefix: &str) -> Vec<OutgoingFile> {
  (0..PHOTOS)
    .map(|index| {
      let name = format!("{prefix}-{index}.jpg");
      OutgoingFile {
        file_name: name,
        media_type: "image/jpeg".into(),
        source: FileSource::Bytes {
          bytes: jpeg(64, 48, index as u32),
        },
        maybe_thumbnail: Some(jpeg(THUMBNAIL_SIDE, THUMBNAIL_SIDE * 3 / 4, index as u32)),
        maybe_duration_ms: None,
        maybe_waveform: None,
        maybe_draft_id: None,
        maybe_motion: None,
      }
    })
    .collect()
}

fn jpeg(width: u32, height: u32, seed: u32) -> Vec<u8> {
  let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
  let picture = ImageBuffer::from_fn(width, height, |x, y| {
    state ^= state << 13;
    state ^= state >> 17;
    state ^= state << 5;
    let noise = (state & 0x0F) as u8;
    Rgb([
      (x as u8).wrapping_add(noise),
      (y as u8).wrapping_add(noise),
      noise.wrapping_mul(3),
    ])
  });
  let mut bytes = Cursor::new(Vec::new());
  picture.write_to(&mut bytes, ImageFormat::Jpeg).unwrap();
  bytes.into_inner()
}

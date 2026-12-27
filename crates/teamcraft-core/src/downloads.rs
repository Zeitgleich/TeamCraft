//! Attachment downloads beside a host's loop (issue #491): the web and desktop cores start them
//! with the client and then let them run, so a large file doesn't hold up reads, sends or gateway
//! frames. At most a few run at once; the rest wait their turn in order, except what the user opened
//! (the image viewer), which goes first. A file asked for while it already comes down for somebody
//! else (the viewer opened on a picture whose preview is loading) is downloaded once for both. Saves to disk that failed on the network come back when
//! their retry is due, and those an app left running when it stopped continue once it starts
//! again (issue #153, `client::disk_downloads`).

use std::cell::RefCell;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashSet;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;

use futures_util::future::{AbortHandle, Abortable};
use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt, StreamExt};
use teamcraft_crypto::secret::SecretBytes;
use teamcraft_proto::{AttachmentId, ConversationId};

use crate::api::ServerApi;
use crate::client::Client;
use crate::client::disk_downloads::{
  DownloadStatus, DownloadTarget, download_record, due_downloads, forget_download, resume_failed_downloads,
  set_open_when_done, take_open_when_done,
};
use crate::client::files::failure_of;
use crate::error::CoreError;
use crate::media_stream::{DeliverOpened, DeliverPart, MediaStreamToken, MediaStreams};
use crate::store::{AttachmentRef, LocalStore};

/// Downloads running at once by default: enough for an album's pictures and the viewer, few enough
/// for a slow link.
pub const DEFAULT_PARALLEL_DOWNLOADS: usize = 4;

/// The downloads of a host: waiting, and running beside its loop.
pub struct Downloads {
  limit: usize,
  waiting: VecDeque<Job>,
  running: FuturesUnordered<Pin<Box<dyn Future<Output = Finished>>>>,
  /// Files coming down for a view right now, by file and the most bytes read of it, with whoever
  /// else asked for them since they started: they get the same bytes instead of a second download.
  viewing: Rc<RefCell<Viewing>>,
  /// Files being saved, with what stops their transfer: one transfer per file, so two never write
  /// the same partial file.
  saving: HashMap<AttachmentId, AbortHandle>,
  /// Files being copied for another app: one copy per file at a time, for the same reason.
  #[cfg(not(target_arch = "wasm32"))]
  copying: Rc<RefCell<HashSet<AttachmentId>>>,
  /// What the user asked of downloads in the list, applied on the next [`Self::start_due`].
  controls: Vec<(AttachmentId, DownloadControl)>,
  /// Saved files to open or show, for the host (only an app with a desktop can).
  opens: Vec<OpenRequest>,
  /// A save finished since the last [`Self::start_due`]: look for marks to open it when done.
  is_open_check_due: bool,
  /// When to look for saves to continue (client clock): at the start, after a save finished and
  /// when the next retry is due.
  maybe_next_scan_ms: Option<i64>,
  /// The first scan also continues the saves an app left running when it stopped.
  has_resumed: bool,
  /// The connection came back or the network changed: the next [`Self::start_due`] continues the
  /// saves that failed for a transient reason (issue #1618), once.
  is_network_back: bool,
  /// Videos playing while they stream (#200); their reads run beside the downloads.
  streams: MediaStreams,
}

/// What a finished download leaves for the host.
pub enum Finished {
  /// A file for the viewer, or a copy, was handed to whoever asked for it.
  Viewed,
  /// A file to save; [`Downloads::finish`] records where it went.
  Saved {
    attachment: AttachmentId,
    saved: Result<String, CoreError>,
  },
  /// A save the user paused or cancelled; its record says so already.
  Stopped,
}

/// What the user does with a download in the downloads list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadControl {
  /// Stops the transfer and keeps what arrived.
  Pause,
  /// Continues a paused download, or tries a failed or cancelled one again.
  Resume,
  /// Stops the transfer and deletes what arrived.
  Cancel,
  /// Takes a finished download off the list (the saved file stays).
  Forget,
  /// Opens the saved file with its app.
  Open,
  /// Shows the saved file in the file manager.
  Reveal,
  /// Marks an unfinished download: the saved file opens by itself once it is saved. A finished
  /// download opens at once.
  OpenWhenDone,
  /// Takes the mark of [`Self::OpenWhenDone`] back.
  KeepClosed,
}

/// A saved file the host opens (or shows in its folder). The path comes from the core's record,
/// never from the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenRequest {
  pub path: PathBuf,
  pub is_reveal: bool,
}

/// Called with the opened file (or why it couldn't be opened).
pub type Deliver = Box<dyn FnOnce(Result<SecretBytes, String>)>;

/// Called with where the copy is (or why there is none).
#[cfg(not(target_arch = "wasm32"))]
pub type DeliverCopy = Box<dyn FnOnce(Result<PathBuf, String>)>;

/// Whether anybody still wants the result (the caller gave up: the row scrolled away, the viewer
/// closed). A file nobody wants isn't started.
pub type IsWanted = Box<dyn Fn() -> bool>;

/// Files coming down for a view, by file and the most bytes read of it, with who else waits.
type Viewing = HashMap<(AttachmentId, u64), Vec<Waiter>>;

/// One who asked for a file.
struct Waiter {
  deliver: Deliver,
  is_wanted: IsWanted,
}

/// How soon a file for the viewer is wanted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DownloadPriority {
  /// A preview in the conversation: in turn.
  #[default]
  Background,
  /// The user opened it (the image viewer): ahead of the previews, in a slot of its own.
  Now,
}

enum Job {
  View {
    reference: AttachmentRef,
    /// The most bytes read of it (the viewer's cap, or a motion part's).
    max_bytes: u64,
    priority: DownloadPriority,
    /// Everybody who asked for the file while it waited.
    delivers: Vec<Waiter>,
  },
  Save {
    conversation: ConversationId,
    attachment: AttachmentId,
    target: DownloadTarget,
  },
  /// A decrypted copy for another app ([`Downloads::copy_into`]).
  #[cfg(not(target_arch = "wasm32"))]
  Copy {
    reference: AttachmentRef,
    directory: PathBuf,
    deliver: DeliverCopy,
  },
}

impl Downloads {
  /// `limit`: downloads running at once (at least one).
  pub fn new(limit: usize) -> Self {
    Self {
      limit: limit.max(1),
      waiting: VecDeque::new(),
      running: FuturesUnordered::new(),
      viewing: Rc::default(),
      saving: HashMap::new(),
      #[cfg(not(target_arch = "wasm32"))]
      copying: Rc::default(),
      controls: Vec::new(),
      opens: Vec::new(),
      is_open_check_due: false,
      maybe_next_scan_ms: Some(i64::MIN),
      has_resumed: false,
      is_network_back: false,
      streams: MediaStreams::new(),
    }
  }

  /// Queues opening a file for the viewer or an inline picture. A file the user opened goes ahead of
  /// the previews; asked for again while it waits, it is downloaded once for both.
  pub fn view(&mut self, reference: AttachmentRef, priority: DownloadPriority, deliver: Deliver) {
    self.view_while(reference, priority, deliver, Box::new(|| true));
  }

  /// Like [`Self::view`]; the file is dropped from the queue when `is_wanted` turns false for
  /// everybody who asked before it started.
  pub fn view_while(
    &mut self,
    reference: AttachmentRef,
    priority: DownloadPriority,
    deliver: Deliver,
    is_wanted: IsWanted,
  ) {
    self.view_capped_while(reference, crate::MAX_VIEWER_BYTES, priority, deliver, is_wanted);
  }

  /// Like [`Self::view_while`], reading at most `max_bytes` of the file whatever its sender claims
  /// (a picture's motion part, #2181: `CoreChatBackend::viewed_file`).
  pub fn view_capped_while(
    &mut self,
    reference: AttachmentRef,
    max_bytes: u64,
    priority: DownloadPriority,
    deliver: Deliver,
    is_wanted: IsWanted,
  ) {
    if let Some(joined) = self
      .viewing
      .borrow_mut()
      .get_mut(&(reference.attachment_id, max_bytes))
    {
      joined.push(Waiter { deliver, is_wanted });
      return;
    }
    let maybe_index = self
      .waiting
      .iter()
      .position(|job| job.views(reference.attachment_id));
    let mut job = maybe_index
      .and_then(|index| self.waiting.remove(index))
      .unwrap_or(Job::View {
        reference,
        max_bytes,
        priority,
        delivers: Vec::new(),
      });
    if let Job::View {
      priority: waiting,
      delivers,
      ..
    } = &mut job
    {
      delivers.push(Waiter { deliver, is_wanted });
      if priority == DownloadPriority::Now {
        *waiting = DownloadPriority::Now;
      }
    }
    self.queue(job);
  }

  /// Queues a decrypted copy of a file in `directory`, under its own name made safe, for the host to
  /// hand to another app (a file dragged out of a conversation, #208). The user waits for it, so it
  /// goes ahead of the previews. It is streamed, whatever its size, and not one of the user's
  /// downloads; the host deletes it. A file that is being copied already is refused.
  #[cfg(not(target_arch = "wasm32"))]
  pub fn copy_into(&mut self, reference: AttachmentRef, directory: PathBuf, deliver: DeliverCopy) {
    if !self.copying.borrow_mut().insert(reference.attachment_id) {
      deliver(Err("the file is being copied already".to_owned()));
      return;
    }
    self.queue(Job::Copy {
      reference,
      directory,
      deliver,
    });
  }

  /// Queues opening a video to play while it streams ([`crate::media_stream`]).
  pub fn open_stream(&mut self, reference: AttachmentRef, deliver: DeliverOpened) {
    self.streams.open(reference, deliver);
  }

  /// Queues one read of an open stream.
  pub fn read_stream(&mut self, token: MediaStreamToken, start: u64, deliver: DeliverPart) {
    self.streams.read(token, start, deliver);
  }

  /// Closes a stream nothing plays any more.
  pub fn close_stream(&mut self, token: &MediaStreamToken) {
    self.streams.close(token);
  }

  /// Queues saving a file to disk (in the browser: to its download folder).
  pub fn save(&mut self, conversation: ConversationId, attachment: AttachmentId) {
    self.queue_save(conversation, attachment, DownloadTarget::DownloadDirectory);
  }

  /// Queues saving a file to `path`, which the user picked in a save dialog.
  pub fn save_to(&mut self, conversation: ConversationId, attachment: AttachmentId, path: PathBuf) {
    let path = path.to_string_lossy().into_owned();
    self.queue_save(conversation, attachment, DownloadTarget::File { path });
  }

  /// Queues saving a file under its own name into `folder`, which the user picked for several files
  /// at once; a name that is taken there gets a number (`name (2).jpg`).
  pub fn save_into(&mut self, conversation: ConversationId, attachment: AttachmentId, folder: PathBuf) {
    let path = folder.to_string_lossy().into_owned();
    self.queue_save(conversation, attachment, DownloadTarget::Folder { path });
  }

  pub fn is_running(&self) -> bool {
    !self.running.is_empty()
  }

  /// Applies what the user asked of a download in the list. A pause or cancel stops the transfer
  /// at once; the rest happens on the next [`Self::start_due`].
  pub fn control(&mut self, attachment: AttachmentId, control: DownloadControl) {
    if matches!(control, DownloadControl::Pause | DownloadControl::Cancel) {
      if let Some(abort) = self.saving.remove(&attachment) {
        abort.abort();
      }
      self.waiting.retain(|job| !job.saves(attachment));
    }
    self.controls.push((attachment, control));
  }

  /// Tells that the connection came back or the network changed: saves that failed on an outage
  /// (storage unavailable, network, intercepted) continue once, within an age limit; permanent
  /// failures and cancelled saves wait for the user.
  pub fn network_back(&mut self) {
    self.is_network_back = true;
  }

  /// The saved files the user asked to open or show since the last call.
  pub fn take_opens(&mut self) -> Vec<OpenRequest> {
    std::mem::take(&mut self.opens)
  }

  /// Starts waiting downloads while fewer than the limit run. Starting asks the server for the
  /// download URL (a short request); a failure goes to whoever waits. Returns whether the store
  /// changed (a file to save is marked as downloading).
  pub async fn start_due<A: ServerApi, S: LocalStore>(&mut self, client: &mut Client<A, S>) -> bool {
    let mut is_changed = self.apply_controls(client);
    if std::mem::take(&mut self.is_open_check_due) {
      self.queue_opens_when_done(client);
    }
    self.queue_due_saves(client);
    for work in self.streams.start_due(client).await {
      self.running.push(Box::pin(work.map(|()| Finished::Viewed)));
    }
    // What the user opened has one slot beyond the limit, so it never waits for previews.
    while self.running.len() < self.limit
      || (self.running.len() <= self.limit && self.waiting.front().is_some_and(Job::is_urgent))
    {
      let Some(job) = self.waiting.pop_front() else {
        break;
      };
      match job {
        Job::View {
          reference,
          max_bytes,
          delivers,
          ..
        } => {
          let delivers: Vec<Waiter> = delivers.into_iter().filter(|w| (w.is_wanted)()).collect();
          if delivers.is_empty() {
            continue;
          }
          match client.start_capped_viewer_download(&reference, max_bytes).await {
            Ok(download) => {
              let running = (reference.attachment_id, max_bytes);
              self.viewing.borrow_mut().insert(running, delivers);
              let viewing = Rc::clone(&self.viewing);
              self.running.push(Box::pin(async move {
                let opened = download.open().await;
                deliver_all(viewing.borrow_mut().remove(&running).unwrap_or_default(), opened);
                Finished::Viewed
              }));
            },
            Err(error) => deliver_all(delivers, Err(error)),
          }
        },
        #[cfg(not(target_arch = "wasm32"))]
        Job::Copy {
          reference,
          directory,
          deliver,
        } => {
          let started = client.start_file_copy(&reference, directory).await;
          let copying = Rc::clone(&self.copying);
          self.running.push(Box::pin(async move {
            let copied = match started {
              Ok(download) => download.save().await,
              Err(error) => Err(error),
            };
            copying.borrow_mut().remove(&reference.attachment_id);
            deliver(copied.map(PathBuf::from).map_err(|error| error.to_string()));
            Finished::Viewed
          }));
        },
        Job::Save {
          conversation,
          attachment,
          target,
        } => {
          is_changed = true;
          match client
            .start_download_to_disk_at(conversation, attachment, target)
            .await
          {
            Ok(download) => {
              let (abort, registration) = AbortHandle::new_pair();
              self.saving.insert(attachment, abort);
              let save = async move {
                Finished::Saved {
                  attachment,
                  saved: download.save().await,
                }
              };
              self.running.push(Box::pin(
                Abortable::new(save, registration).map(|finished| finished.unwrap_or(Finished::Stopped)),
              ));
            },
            Err(error) => {
              // A retry may have come due: look again.
              self.maybe_next_scan_ms = Some(i64::MIN);
              tracing::warn!(
                %error,
                attachment_id = %attachment,
                reason = ?failure_of(&error),
                "could not start saving a file"
              );
            },
          }
        },
      }
    }
    is_changed
  }

  /// The next download that finishes; never completes while none runs.
  pub async fn next_finished(&mut self) -> Finished {
    match self.running.next().await {
      Some(finished) => {
        if let Finished::Saved { attachment, saved } = &finished {
          self.saving.remove(attachment);
          self.is_open_check_due |= saved.is_ok();
          // It may have failed on the network: its retry is due later.
          self.maybe_next_scan_ms = Some(i64::MIN);
        }
        finished
      },
      None => std::future::pending().await,
    }
  }

  /// Records what a finished download left (where a saved file went); returns whether the store
  /// changed.
  pub fn finish<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>, finished: Finished) -> bool {
    let Finished::Saved { attachment, saved } = finished else {
      return false;
    };
    match client.finish_download_to_disk(attachment, saved) {
      Ok(_) => tracing::info!(attachment_id = %attachment, "saved a file"),
      // The card shows the reason; the log keeps the error (issue #807). Never the path: it names
      // the file.
      Err(error) => tracing::warn!(
        %error,
        attachment_id = %attachment,
        reason = ?failure_of(&error),
        "saving a file failed"
      ),
    }
    true
  }
}

impl Downloads {
  /// Adds a job at its place: what the user waits for goes behind the same, ahead of the rest.
  fn queue(&mut self, job: Job) {
    if !job.is_urgent() {
      self.waiting.push_back(job);
      return;
    }
    let at = self
      .waiting
      .iter()
      .position(|waiting| !waiting.is_urgent())
      .unwrap_or(self.waiting.len());
    self.waiting.insert(at, job);
  }

  /// Queues a save unless the file is being saved or waits already.
  fn queue_save(&mut self, conversation: ConversationId, attachment: AttachmentId, target: DownloadTarget) {
    if self.saving.contains_key(&attachment) || self.waiting.iter().any(|job| job.saves(attachment)) {
      tracing::debug!(attachment_id = %attachment, "the file is being saved already");
      return;
    }
    self.waiting.push_back(Job::Save {
      conversation,
      attachment,
      target,
    });
  }

  /// Applies the queued controls; returns whether the store changed.
  fn apply_controls<A: ServerApi, S: LocalStore>(&mut self, client: &mut Client<A, S>) -> bool {
    let mut is_changed = false;
    for (attachment, control) in std::mem::take(&mut self.controls) {
      if let Err(error) = self.apply_control(client, attachment, control) {
        tracing::warn!(%error, attachment_id = %attachment, ?control, "a download control failed");
      }
      is_changed = true;
    }
    is_changed
  }

  fn apply_control<A: ServerApi, S: LocalStore>(
    &mut self,
    client: &mut Client<A, S>,
    attachment: AttachmentId,
    control: DownloadControl,
  ) -> Result<(), CoreError> {
    match control {
      DownloadControl::Pause => client.stop_download_to_disk(attachment, DownloadStatus::Paused),
      DownloadControl::Cancel => client.stop_download_to_disk(attachment, DownloadStatus::Cancelled),
      DownloadControl::Forget => forget_download(client.store(), attachment).map(|_| ()),
      DownloadControl::Resume => {
        if let Some(record) = download_record(client.store(), attachment)? {
          self.queue_save(record.conversation_id, attachment, record.target);
        }
        Ok(())
      },
      DownloadControl::OpenWhenDone | DownloadControl::KeepClosed => {
        let is_marked = control == DownloadControl::OpenWhenDone;
        if is_marked && !set_open_when_done(client.store(), attachment, true)? {
          // Finished meanwhile: nothing to wait for.
          if let Some(record) = download_record(client.store(), attachment)?
            && let DownloadStatus::Saved { path } = record.status
          {
            self.opens.push(OpenRequest {
              path: PathBuf::from(path),
              is_reveal: false,
            });
          }
        } else if !is_marked {
          set_open_when_done(client.store(), attachment, false)?;
        }
        Ok(())
      },
      DownloadControl::Open | DownloadControl::Reveal => {
        if let Some(record) = download_record(client.store(), attachment)?
          && let DownloadStatus::Saved { path } = record.status
        {
          self.opens.push(OpenRequest {
            path: PathBuf::from(path),
            is_reveal: control == DownloadControl::Reveal,
          });
        }
        Ok(())
      },
    }
  }

  /// Opens the saved files that were marked to open when done.
  fn queue_opens_when_done<A: ServerApi, S: LocalStore>(&mut self, client: &Client<A, S>) {
    match take_open_when_done(client.store()) {
      Ok(paths) => self.opens.extend(paths.into_iter().map(|path| OpenRequest {
        path: PathBuf::from(path),
        is_reveal: false,
      })),
      Err(error) => tracing::warn!(%error, "could not read the downloads to open"),
    }
  }

  /// Queues the saves whose retry came due (and, the first time, those an app left running).
  fn queue_due_saves<A: ServerApi, S: LocalStore>(&mut self, client: &Client<A, S>) {
    let now_ms = client.now_ms();
    if std::mem::take(&mut self.is_network_back) {
      match resume_failed_downloads(client.store(), now_ms) {
        Ok(resumed) => {
          for download in resumed {
            tracing::info!(attachment_id = %download.attachment_id, "resuming a failed download after an outage");
            self.queue_save(download.conversation_id, download.attachment_id, download.target);
          }
        },
        Err(error) => tracing::warn!(%error, "could not read the failed downloads to resume"),
      }
    }
    if self.maybe_next_scan_ms.is_none_or(|next| now_ms < next) {
      return;
    }
    let includes_interrupted = !self.has_resumed;
    match due_downloads(client.store(), now_ms, includes_interrupted) {
      Ok((due, maybe_next_ms)) => {
        self.has_resumed = true;
        self.maybe_next_scan_ms = maybe_next_ms;
        if includes_interrupted {
          sweep_partials(client);
        }
        for download in due {
          tracing::info!(attachment_id = %download.attachment_id, "continuing a download");
          self.queue_save(download.conversation_id, download.attachment_id, download.target);
        }
      },
      Err(error) => {
        self.maybe_next_scan_ms = None;
        tracing::warn!(%error, "could not read the downloads to continue");
      },
    }
  }
}

/// Deletes partial downloads nothing continues any more (native: the browser keeps none).
fn sweep_partials<A: ServerApi, S: LocalStore>(client: &Client<A, S>) {
  #[cfg(not(target_arch = "wasm32"))]
  if let Some(staging) = &client.settings().maybe_upload_staging_dir {
    match crate::client::disk_downloads::sweep_partial_downloads(client.store(), staging) {
      Ok(0) => {},
      Ok(removed) => tracing::info!(removed, "deleted partial downloads nobody continues"),
      Err(error) => tracing::warn!(%error, "could not sweep the partial downloads"),
    }
  }
  #[cfg(target_arch = "wasm32")]
  let _ = client;
}

impl Job {
  fn saves(&self, attachment: AttachmentId) -> bool {
    matches!(self, Self::Save { attachment: saved, .. } if *saved == attachment)
  }

  /// The user waits for it.
  fn is_urgent(&self) -> bool {
    match self {
      Self::View { priority, .. } => *priority == DownloadPriority::Now,
      Self::Save { .. } => false,
      #[cfg(not(target_arch = "wasm32"))]
      Self::Copy { .. } => true,
    }
  }

  fn views(&self, attachment: AttachmentId) -> bool {
    matches!(self, Self::View { reference, .. } if reference.attachment_id == attachment)
  }
}

/// Hands the file to everybody who asked for it.
fn deliver_all(delivers: Vec<Waiter>, opened: Result<SecretBytes, CoreError>) {
  let opened = opened.map_err(|error| error.to_string());
  for Waiter { deliver, .. } in delivers {
    let copy = match &opened {
      Ok(bytes) => Ok(SecretBytes::new(bytes.expose_secret().to_vec())),
      Err(error) => Err(error.clone()),
    };
    deliver(copy);
  }
}

#[cfg(feature = "ui")]
impl From<teamcraft_client_api::remote::AttachmentPriority> for DownloadPriority {
  fn from(priority: teamcraft_client_api::remote::AttachmentPriority) -> Self {
    use teamcraft_client_api::remote::AttachmentPriority;
    match priority {
      AttachmentPriority::Background => Self::Background,
      AttachmentPriority::Now => Self::Now,
    }
  }
}

impl Default for Downloads {
  fn default() -> Self {
    Self::new(DEFAULT_PARALLEL_DOWNLOADS)
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{Base64Bytes, Id, Snowflake};

  use super::*;

  #[test]
  fn a_file_the_user_opened_goes_ahead_of_the_previews() {
    let mut downloads = Downloads::new(2);
    downloads.view(file(1), DownloadPriority::Background, ignore());
    downloads.view(file(2), DownloadPriority::Background, ignore());
    downloads.view(file(3), DownloadPriority::Now, ignore());
    downloads.view(file(4), DownloadPriority::Now, ignore());
    assert_eq!(waiting(&downloads), [3, 4, 1, 2]);
  }

  #[test]
  fn a_preview_opened_while_it_waits_moves_up_and_is_downloaded_once() {
    let mut downloads = Downloads::new(2);
    downloads.view(file(1), DownloadPriority::Background, ignore());
    downloads.view(file(2), DownloadPriority::Background, ignore());
    let delivered = Rc::new(RefCell::new(0));
    for _ in 0..2 {
      let count = delivered.clone();
      downloads.view(
        file(2),
        DownloadPriority::Now,
        Box::new(move |_| *count.borrow_mut() += 1),
      );
    }
    assert_eq!(waiting(&downloads), [2, 1]);
    let Some(Job::View { delivers, .. }) = downloads.waiting.pop_front() else {
      panic!("not a view");
    };
    deliver_all(delivers, Ok(SecretBytes::new(b"picture".to_vec())));
    assert_eq!(*delivered.borrow(), 2, "everybody who asked got it");
  }

  #[test]
  fn a_file_asked_for_while_it_comes_down_is_downloaded_once() {
    let mut downloads = Downloads::new(2);
    let delivered = Rc::new(RefCell::new(0));
    let running = (file(5).attachment_id, crate::MAX_VIEWER_BYTES);
    downloads.viewing.borrow_mut().insert(running, Vec::new());
    let count = delivered.clone();
    downloads.view(
      file(5),
      DownloadPriority::Now,
      Box::new(move |_| *count.borrow_mut() += 1),
    );
    assert!(waiting(&downloads).is_empty(), "no second download is queued");
    let joined = downloads
      .viewing
      .borrow_mut()
      .remove(&running)
      .unwrap_or_default();
    deliver_all(joined, Ok(SecretBytes::new(b"picture".to_vec())));
    assert_eq!(*delivered.borrow(), 1, "the viewer got the preview's bytes");
  }

  #[test]
  fn a_file_with_another_cap_is_not_joined() {
    let mut downloads = Downloads::new(2);
    downloads
      .viewing
      .borrow_mut()
      .insert((file(5).attachment_id, 1024), Vec::new());
    downloads.view(file(5), DownloadPriority::Now, ignore());
    assert_eq!(waiting(&downloads), [5]);
  }

  #[test]
  fn a_file_nobody_wants_anymore_is_not_started() {
    let mut downloads = Downloads::new(2);
    let wanted = Rc::new(RefCell::new(true));
    let probe = wanted.clone();
    downloads.view_while(
      file(1),
      DownloadPriority::Background,
      Box::new(|_| {}),
      Box::new(move || *probe.borrow()),
    );
    *wanted.borrow_mut() = false;
    let Some(Job::View { delivers, .. }) = downloads.waiting.pop_front() else {
      panic!("not a view");
    };
    assert!(delivers.iter().all(|waiter| !(waiter.is_wanted)()));
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[test]
  fn a_copy_goes_ahead_of_the_previews_and_is_made_once_at_a_time() {
    let mut downloads = Downloads::new(2);
    downloads.view(file(1), DownloadPriority::Background, ignore());
    downloads.view(file(2), DownloadPriority::Now, ignore());
    downloads.copy_into(file(3), PathBuf::from("/copies"), Box::new(|_| {}));
    assert_eq!(waiting(&downloads), [2, 3, 1]);

    let refused = Rc::new(RefCell::new(false));
    let probe = refused.clone();
    downloads.copy_into(
      file(3),
      PathBuf::from("/copies"),
      Box::new(move |copied| *probe.borrow_mut() = copied.is_err()),
    );
    assert!(*refused.borrow());
    assert_eq!(waiting(&downloads), [2, 3, 1]);
  }

  fn waiting(downloads: &Downloads) -> Vec<i64> {
    downloads
      .waiting
      .iter()
      .filter_map(|job| match job {
        Job::View { reference, .. } => Some(reference.attachment_id.snowflake().get()),
        #[cfg(not(target_arch = "wasm32"))]
        Job::Copy { reference, .. } => Some(reference.attachment_id.snowflake().get()),
        Job::Save { .. } => None,
      })
      .collect()
  }

  fn file(raw: i64) -> AttachmentRef {
    AttachmentRef {
      attachment_id: AttachmentId::from_snowflake(Snowflake::new(raw).unwrap()),
      key: Base64Bytes::new(Vec::new()),
      ciphertext_sha256: Base64Bytes::new(Vec::new()),
      file_name: format!("{raw}.jpg"),
      media_type: "image/jpeg".into(),
      size_bytes: 1,
      maybe_thumbnail: None,
      maybe_dimensions: None,
      maybe_duration_ms: None,
      maybe_waveform: None,
      maybe_motion: None,
    }
  }

  fn ignore() -> Deliver {
    Box::new(|_| {})
  }
}

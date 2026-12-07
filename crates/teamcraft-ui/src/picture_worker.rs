//! Pictures decoded and scaled off the page's thread (#2659), by `picture-worker.js`. WebKit (the
//! Linux and macOS apps, Safari) decodes a picture drawn into a canvas on the thread that draws it:
//! on the page, every 12-megapixel photo of a drop held the window for up to a second on a two-core
//! machine. The worker decodes it with `createImageBitmap`, upright by its EXIF orientation, scales
//! it into an `OffscreenCanvas` and encodes it there; the page only waits.
//!
//! - One worker for the page, started with the first picture, and one picture in it at a time: a
//!   single decoded picture is in memory (#2526), and a picture's time limit counts its own work.
//! - Where the worker can't run (no `OffscreenCanvas` in workers, the script didn't load), the
//!   pictures say [`ScaleError::Unavailable`] and the caller draws them on the page as before; one
//!   the worker can't decode says [`ScaleError::Undecodable`].
//! - A picture over its time limit ends the worker, which stops its decode and frees the memory; the
//!   next picture starts a new one. A worker that never answered is taken for one that can't run.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use futures_channel::oneshot;
use futures_util::future::{Either, select};
use futures_util::lock::Mutex;
use teamcraft_core::platform;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{MessageEvent, Worker};

use crate::raster::Encoding;

/// The worker's script (`picture-worker.js`, copied as it is).
const WORKER_SCRIPT: &str = "/picture-worker.js";

thread_local! {
  static WORKER: RefCell<Slot> = const { RefCell::new(Slot::NotStarted) };
  /// Held while a picture is in the worker.
  static TURN: Rc<Mutex<()>> = Rc::new(Mutex::new(()));
}

/// One encoding of a picture: its longer side at most `max_side` pixels (never enlarged), at
/// `quality` from 0 to 1 (JPEG only).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
  pub max_side: u32,
  pub quality: f64,
}

/// Why the worker gave no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScaleError {
  /// No worker here: the page draws the picture itself.
  #[error("pictures can't be drawn in a worker here")]
  Unavailable,
  /// The worker couldn't decode this picture.
  #[error("the worker couldn't decode the picture")]
  Undecodable,
  /// The picture took longer than its time limit.
  #[error("the picture took too long")]
  TimedOut,
}

/// The page's worker, once asked for.
enum Slot {
  NotStarted,
  Running(Rc<PictureWorker>),
  /// It couldn't start, or said it can't draw: pictures are drawn on the page.
  Unavailable,
}

/// A started worker and the picture waiting for its answer.
struct PictureWorker {
  worker: Worker,
  next_id: Cell<u32>,
  waiting: Waiting,
  /// Whether it ever answered: one that never did and runs out of time is taken for broken.
  has_answered: Rc<Cell<bool>>,
  /// It reported an error (the script didn't load, or failed): it is ended before the next picture.
  has_failed: Rc<Cell<bool>>,
  _on_message: Closure<dyn FnMut(MessageEvent)>,
  _on_error: Closure<dyn FnMut(web_sys::Event)>,
}

/// The picture in the worker (one at a time, see `TURN`), with its ID, shared with the callbacks.
type Waiting = Rc<RefCell<Option<(u32, oneshot::Sender<Answer>)>>>;

/// The worker's answer to one picture.
enum Answer {
  Picture(web_sys::Blob),
  Undecodable,
  /// This browser can't draw in a worker.
  Unsupported,
}

/// `source` (a picture file) decoded in the worker and encoded as `encoding` at each of `steps` in
/// turn, until the result has at most `maybe_max_bytes` bytes; the last step's result otherwise.
/// Waits for any picture before it, then at most `time_limit` for its own.
pub async fn scaled(
  source: &web_sys::Blob,
  encoding: Encoding,
  steps: &[Step],
  maybe_max_bytes: Option<usize>,
  time_limit: Duration,
) -> Result<web_sys::Blob, ScaleError> {
  let turn = TURN.with(Rc::clone);
  let _turn = turn.lock().await;
  let worker = running()?;
  let answer = worker.send(source, encoding, steps, maybe_max_bytes)?;
  match select(answer, Box::pin(platform::sleep(time_limit))).await {
    Either::Left((Ok(Answer::Picture(blob)), _)) => Ok(blob),
    Either::Left((Ok(Answer::Undecodable), _)) => Err(ScaleError::Undecodable),
    // Unsupported, or the worker failed (`error`) and dropped the waiting picture.
    Either::Left((Ok(Answer::Unsupported) | Err(_), _)) => {
      end_worker(Slot::Unavailable);
      Err(ScaleError::Unavailable)
    },
    // async-ok: a `Cell` of the worker handle, not a signal.
    Either::Right(_) if worker.has_answered.get() => {
      end_worker(Slot::NotStarted);
      Err(ScaleError::TimedOut)
    },
    Either::Right(_) => {
      end_worker(Slot::Unavailable);
      Err(ScaleError::Unavailable)
    },
  }
}

/// The page's worker, started if it isn't yet.
fn running() -> Result<Rc<PictureWorker>, ScaleError> {
  let has_failed =
    WORKER.with_borrow(|slot| matches!(slot, Slot::Running(worker) if worker.has_failed.get()));
  if has_failed {
    end_worker(Slot::Unavailable);
  }
  WORKER.with_borrow_mut(|slot| match slot {
    Slot::Running(worker) => Ok(Rc::clone(worker)),
    Slot::Unavailable => Err(ScaleError::Unavailable),
    Slot::NotStarted => match PictureWorker::start() {
      Some(worker) => {
        let worker = Rc::new(worker);
        *slot = Slot::Running(Rc::clone(&worker));
        Ok(worker)
      },
      None => {
        *slot = Slot::Unavailable;
        Err(ScaleError::Unavailable)
      },
    },
  })
}

/// Ends the running worker (its decode stops, its memory goes) and leaves `next` in its place.
/// Never called from the worker's own callbacks, which it drops.
fn end_worker(next: Slot) {
  let previous = WORKER.with_borrow_mut(|slot| std::mem::replace(slot, next));
  if let Slot::Running(worker) = previous {
    worker.worker.terminate();
  }
}

impl PictureWorker {
  /// `None` where the page can't start one (no workers, a policy that refuses the script).
  fn start() -> Option<Self> {
    let worker = Worker::new(WORKER_SCRIPT)
      .inspect_err(|error| tracing::debug!(?error, "no picture worker"))
      .ok()?;
    let waiting: Waiting = Rc::default();
    let has_answered = Rc::new(Cell::new(false));
    let has_failed = Rc::new(Cell::new(false));
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new({
      let waiting = Rc::clone(&waiting);
      let has_answered = Rc::clone(&has_answered);
      move |event: MessageEvent| {
        let Some((id, answer)) = answer_of(&event.data()) else {
          return;
        };
        // async-ok: a `Cell` shared with the worker handle, not a signal.
        has_answered.set(true);
        let mut waiting = waiting.borrow_mut();
        if waiting.as_ref().is_some_and(|(waiting_id, _)| *waiting_id == id)
          && let Some((_, reply)) = waiting.take()
        {
          // Deliberately ignored: the picture's caller may have stopped waiting.
          let _ = reply.send(answer);
        }
      }
    });
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    // The script didn't load or failed: the waiting picture is dropped, which tells its caller.
    let on_error = Closure::<dyn FnMut(web_sys::Event)>::new({
      let waiting = Rc::clone(&waiting);
      let has_failed = Rc::clone(&has_failed);
      move |_event: web_sys::Event| {
        tracing::debug!("the picture worker failed");
        // async-ok: a `Cell` shared with the worker handle, not a signal.
        has_failed.set(true);
        waiting.borrow_mut().take();
      }
    });
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    Some(Self {
      worker,
      next_id: Cell::new(0),
      waiting,
      has_answered,
      has_failed,
      _on_message: on_message,
      _on_error: on_error,
    })
  }

  /// Posts one picture; its answer arrives on the receiver.
  fn send(
    &self,
    source: &web_sys::Blob,
    encoding: Encoding,
    steps: &[Step],
    maybe_max_bytes: Option<usize>,
  ) -> Result<oneshot::Receiver<Answer>, ScaleError> {
    let id = self.next_id.get().wrapping_add(1);
    self.next_id.set(id);
    let (reply, answer) = oneshot::channel();
    *self.waiting.borrow_mut() = Some((id, reply));
    let request = request_of(id, source, encoding, steps, maybe_max_bytes);
    if let Err(error) = self.worker.post_message(&request) {
      tracing::debug!(?error, "the picture worker took no picture");
      self.waiting.borrow_mut().take();
      return Err(ScaleError::Unavailable);
    }
    Ok(answer)
  }
}

/// The request `picture-worker.js` reads.
fn request_of(
  id: u32,
  source: &web_sys::Blob,
  encoding: Encoding,
  steps: &[Step],
  maybe_max_bytes: Option<usize>,
) -> js_sys::Object {
  let request = js_sys::Object::new();
  let set = |name: &str, value: &JsValue| {
    // Deliberately ignored: setting a field of a fresh plain object can't fail.
    let _ = js_sys::Reflect::set(&request, &name.into(), value);
  };
  let media_type = match encoding {
    Encoding::Jpeg => "image/jpeg",
    Encoding::Png => "image/png",
  };
  let steps: js_sys::Array = steps
    .iter()
    .map(|step| js_sys::Array::of2(&JsValue::from(step.max_side), &JsValue::from(step.quality)))
    .collect();
  set("id", &JsValue::from(id));
  set("blob", source);
  set("type", &media_type.into());
  set("steps", &steps);
  set(
    "maxBytes",
    &maybe_max_bytes.map_or(JsValue::NULL, |bytes| JsValue::from(bytes as f64)),
  );
  request
}

/// The ID and answer of a message from the worker; `None` for anything else.
fn answer_of(data: &JsValue) -> Option<(u32, Answer)> {
  let field = |name: &str| js_sys::Reflect::get(data, &name.into()).ok();
  let id = field("id")?.as_f64()? as u32;
  if let Some(blob) = field("blob").and_then(|blob| blob.dyn_into::<web_sys::Blob>().ok()) {
    return Some((id, Answer::Picture(blob)));
  }
  let is_unsupported = field("isUnsupported").is_some_and(|value| value.is_truthy());
  Some((
    id,
    match is_unsupported {
      true => Answer::Unsupported,
      false => Answer::Undecodable,
    },
  ))
}

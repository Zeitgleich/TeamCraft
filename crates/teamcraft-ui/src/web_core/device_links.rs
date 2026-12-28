//! Linking and approving a device in the browser (e2ee.md §5): the page's commands and what the core
//! does for them. Only a member's page has it; a guest has no other devices (#2571). The steps
//! themselves are in the core ([`teamcraft_core::device_link_host`]).

use futures_channel::oneshot;
use serde_json::Value;
use teamcraft_client_api::remote::{LinkRequestView, LinkStatus, PhoneLinkStatus};
use teamcraft_core::device_link_host::{link_requests, reject_link_request};
use teamcraft_proto::DeviceLinkPlatform;

use super::{Core, Request, ask, field, notify_changed, send, to_value};

/// What the page asks of the core about linking a device.
pub(super) enum DeviceLinkRequest {
  Start {
    device_name: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  Status(oneshot::Sender<LinkStatus>),
  Cancel,
  Approve {
    code: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  Confirm {
    short_code: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  CancelApproval,
  /// Signed-in device: show a code for a new phone to scan (issue #998).
  StartPhone(oneshot::Sender<Result<(), String>>),
  PhoneStatus(oneshot::Sender<PhoneLinkStatus>),
  Announce(oneshot::Sender<Result<(), String>>),
  Requests(oneshot::Sender<Vec<LinkRequestView>>),
  ReviewRequest {
    id: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
  RejectRequest {
    id: String,
    reply: oneshot::Sender<Result<(), String>>,
  },
}

/// Runs a command of the page; one that is not about linking is not available in the browser.
pub(super) async fn command(name: &str, args: &Value) -> Result<Value, String> {
  match name {
    "core_link_start" => {
      let device_name: String = field(args, "device_name")?;
      ask_link(|reply| DeviceLinkRequest::Start { device_name, reply }).await??;
      Ok(Value::Null)
    },
    "core_link_status" => to_value(ask_link(DeviceLinkRequest::Status).await?),
    "core_link_cancel" => {
      send_link(DeviceLinkRequest::Cancel)?;
      Ok(Value::Null)
    },
    "core_approval_start" => {
      let code: String = field(args, "code")?;
      ask_link(|reply| DeviceLinkRequest::Approve { code, reply }).await??;
      Ok(Value::Null)
    },
    "core_approval_confirm" => {
      let short_code: String = field(args, "short_code")?;
      ask_link(|reply| DeviceLinkRequest::Confirm { short_code, reply }).await??;
      Ok(Value::Null)
    },
    "core_approval_cancel" => {
      send_link(DeviceLinkRequest::CancelApproval)?;
      Ok(Value::Null)
    },
    "core_phone_link_start" => {
      ask_link(DeviceLinkRequest::StartPhone).await??;
      Ok(Value::Null)
    },
    "core_phone_link_status" => to_value(ask_link(DeviceLinkRequest::PhoneStatus).await?),
    "core_link_announce" => {
      ask_link(DeviceLinkRequest::Announce).await??;
      Ok(Value::Null)
    },
    "core_link_requests" => to_value(ask_link(DeviceLinkRequest::Requests).await?),
    "core_link_request_review" => {
      let id: String = field(args, "id")?;
      ask_link(|reply| DeviceLinkRequest::ReviewRequest { id, reply }).await??;
      Ok(Value::Null)
    },
    "core_link_request_reject" => {
      let id: String = field(args, "id")?;
      ask_link(|reply| DeviceLinkRequest::RejectRequest { id, reply }).await??;
      Ok(Value::Null)
    },
    other => Err(format!("{other} is not available in the browser")),
  }
}

async fn ask_link<T>(build: impl FnOnce(oneshot::Sender<T>) -> DeviceLinkRequest) -> Result<T, String> {
  ask(|reply| Request::DeviceLink(build(reply))).await
}

fn send_link(request: DeviceLinkRequest) -> Result<(), String> {
  send(Request::DeviceLink(request))
}

impl Core {
  pub(super) async fn on_device_link(&mut self, request: DeviceLinkRequest) {
    match request {
      DeviceLinkRequest::Start { device_name, reply } => drop(reply.send(self.link_start(device_name))),
      DeviceLinkRequest::Status(reply) => drop(reply.send(self.device_links.status())),
      DeviceLinkRequest::Cancel => {
        self
          .device_links
          .cancel(self.client.as_ref(), self.store.as_ref());
      },
      DeviceLinkRequest::Approve { code, reply } => drop(reply.send(self.approval_start(&code).await)),
      DeviceLinkRequest::Confirm { short_code, reply } => self.approval_confirm(&short_code, reply).await,
      DeviceLinkRequest::CancelApproval => self.device_links.cancel_approval(),
      DeviceLinkRequest::StartPhone(reply) => drop(reply.send(self.phone_link_start().await)),
      DeviceLinkRequest::PhoneStatus(reply) => drop(reply.send(self.device_links.phone_status())),
      DeviceLinkRequest::Announce(reply) => drop(reply.send(self.link_announce().await)),
      DeviceLinkRequest::Requests(reply) => drop(reply.send(link_requests(self.client.as_ref()))),
      DeviceLinkRequest::ReviewRequest { id, reply } => drop(reply.send(self.link_request_review(&id).await)),
      DeviceLinkRequest::RejectRequest { id, reply } => drop(reply.send(self.link_request_reject(&id).await)),
    }
  }

  /// New device: shows a code and waits for an existing device to scan it.
  fn link_start(&mut self, device_name: String) -> Result<(), String> {
    let api = self.api();
    self
      .device_links
      .start(api, self.client.as_ref(), self.store.as_ref(), device_name)
  }

  /// Existing device: joins the new device's link; the user compares the short code.
  async fn approval_start(&mut self, code: &str) -> Result<(), String> {
    self.device_links.approve_code(self.client.as_ref(), code).await
  }

  /// Signed-in device: shows a code a new phone scans (*Link a phone*, issue #998). The wait runs
  /// on a task beside the loop.
  async fn phone_link_start(&mut self) -> Result<(), String> {
    let api = self.api();
    let waiting = self.device_links.start_phone(&api, self.client.as_ref()).await?;
    wasm_bindgen_futures::spawn_local(waiting);
    Ok(())
  }

  /// New device: asks the other devices to approve this one. Hands the code's key to the server, so
  /// only when the user chooses it (e2ee.md §5).
  async fn link_announce(&mut self) -> Result<(), String> {
    self
      .device_links
      .announce(&self.api(), DeviceLinkPlatform::Web)
      .await
  }

  /// Existing device: takes up a request from a prompt; the user types the code next.
  async fn link_request_review(&mut self, id: &str) -> Result<(), String> {
    self.device_links.review_request(self.client.as_mut(), id).await?;
    notify_changed();
    Ok(())
  }

  async fn link_request_reject(&mut self, id: &str) -> Result<(), String> {
    reject_link_request(self.client.as_mut(), id).await?;
    notify_changed();
    Ok(())
  }

  /// The user typed the new device's code; a match hands over the keys. The wait for its receipt runs
  /// on a task of its own (issue #415), and the loop answers everything else meanwhile. `reply` gets
  /// the outcome, so the dialog shows its progress until then.
  async fn approval_confirm(&mut self, typed: &str, reply: oneshot::Sender<Result<(), String>>) {
    match self.device_links.confirm(self.client.as_mut(), typed).await {
      Ok(receipt) => {
        wasm_bindgen_futures::spawn_local(async move {
          // The dialog may have closed meanwhile; nobody is left to tell then.
          drop(reply.send(receipt.await));
        });
      },
      Err(message) => drop(reply.send(Err(message))),
    }
  }
}

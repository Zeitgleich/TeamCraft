//! The device key signs elsewhere (a browser whose core runs in a worker, #2397): the key
//! package waits for its binding, which the host hands in later.

use super::*;
use crate::call_auth::BindingRole;

#[test]
fn the_key_package_goes_out_once_its_binding_is_handed_in() {
  let now = Instant::now();
  let mut engine = joined_engine(
    1,
    &[2],
    &DaveExternalSender::new().unwrap(),
    Some(&signs_later(1)),
    now,
  );
  let outputs = drain(&mut engine);
  assert!(!has_key_package(&outputs), "the package waits for its binding");
  let (call_id, dave_public_key) = wanted_binding(&outputs);
  let binding = authenticators(&[1])[&1].sign(call_id, &dave_public_key).unwrap();
  engine.key_binding_signed(&dave_public_key, Ok(binding.clone()));
  let (key_package, maybe_binding) = key_package_of(&mut engine);
  assert!(!key_package.is_empty());
  assert_eq!(maybe_binding, Some(binding));
}

#[test]
fn a_binding_of_a_key_the_session_no_longer_has_is_dropped() {
  let now = Instant::now();
  let mut engine = joined_engine(
    1,
    &[2],
    &DaveExternalSender::new().unwrap(),
    Some(&signs_later(1)),
    now,
  );
  let (_, first_key) = wanted_binding(&drain(&mut engine));
  // The SFU starts the group over: a fresh session with a fresh key.
  let package = Base64Bytes::new(DaveExternalSender::new().unwrap().package().unwrap());
  engine
    .handle_signal(event(3, CallEvent::DaveExternalSender { package }), now)
    .unwrap();
  let (call_id, second_key) = wanted_binding(&drain(&mut engine));
  assert_ne!(first_key, second_key);
  engine.key_binding_signed(&first_key, Ok(vec![1, 2, 3]));
  assert!(
    !has_key_package(&drain(&mut engine)),
    "a stale binding sends nothing"
  );
  let binding = authenticators(&[1])[&1].sign(call_id, &second_key).unwrap();
  engine.key_binding_signed(&second_key, Ok(binding));
  assert!(key_package_of(&mut engine).1.is_some());
}

#[test]
fn a_binding_that_could_not_be_signed_is_an_encryption_failure() {
  let now = Instant::now();
  let mut engine = joined_engine(
    1,
    &[2],
    &DaveExternalSender::new().unwrap(),
    Some(&signs_later(1)),
    now,
  );
  let (_, dave_public_key) = wanted_binding(&drain(&mut engine));
  engine.key_binding_signed(
    &dave_public_key,
    Err(CallKeyError::Remote("the worker is gone".into())),
  );
  let outputs = drain(&mut engine);
  assert!(!has_key_package(&outputs));
  assert!(outputs.iter().any(|output| matches!(
    output,
    EngineOutput::Event(CallEngineEvent::EncryptionFailed { .. })
  )));
}

/// Signs nothing itself: verifies like the device's own authenticator.
#[derive(Debug)]
struct SignsLater(Arc<dyn CallKeyAuthenticator>);

impl CallKeyAuthenticator for SignsLater {
  fn signs_later(&self) -> bool {
    true
  }

  fn sign(&self, _call_id: CallId, _dave_public_key: &[u8]) -> Result<Vec<u8>, CallKeyError> {
    Err(CallKeyError::Remote("signs later".into()))
  }

  fn verify(
    &self,
    call_id: CallId,
    device_id: DeviceId,
    binding: &[u8],
    role: BindingRole,
  ) -> Result<Vec<u8>, CallKeyError> {
    self.0.verify(call_id, device_id, binding, role)
  }
}

fn signs_later(id: i64) -> Arc<dyn CallKeyAuthenticator> {
  Arc::new(SignsLater(authenticators(&[id])[&id].clone()))
}

fn has_key_package(outputs: &[EngineOutput]) -> bool {
  outputs.iter().any(|output| {
    matches!(
      output,
      EngineOutput::Signal(CallClientMessage::DaveKeyPackage { .. })
    )
  })
}

fn wanted_binding(outputs: &[EngineOutput]) -> (CallId, Vec<u8>) {
  outputs
    .iter()
    .find_map(|output| match output {
      EngineOutput::Event(CallEngineEvent::KeyBindingWanted {
        call_id,
        dave_public_key,
      }) => Some((*call_id, dave_public_key.clone())),
      _ => None,
    })
    .expect("the engine asks for the binding")
}

//! Windows' default communications device (#2708): next to the default device, Windows keeps a
//! default for calls (the `eCommunications` role), which headsets often set themselves as. cpal
//! asks only for the default (`eConsole`) device, so the call's device menu learns the
//! communications device's endpoint id here and opens the cpal device with that id.

#[cfg(windows)]
pub use imp::communications_endpoint_id;

/// Which side of the sound a device is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDirection {
  /// Microphones (`eCapture`).
  Capture,
  /// Speakers and headphones (`eRender`).
  Render,
}

#[derive(Debug, thiserror::Error)]
pub enum CommunicationsDeviceError {
  #[error("the audio device enumerator could not be created: {0}")]
  Enumerator(String),
  #[error("the communications device could not be read: {0}")]
  Endpoint(String),
}

#[cfg(windows)]
mod imp {
  use std::ffi::c_void;

  use windows::Win32::Foundation::ERROR_NOT_FOUND;
  use windows::Win32::Media::Audio::{
    EDataFlow, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eCommunications, eRender,
  };
  use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
  };

  use super::{AudioDirection, CommunicationsDeviceError};

  /// The endpoint id (as `IMMDevice::GetId` and cpal's WASAPI device id give it) of the device
  /// Windows uses for calls in `direction` right now; `None` when there is none. Asks Windows each
  /// time: the role moves when the user or a headset changes it.
  pub fn communications_endpoint_id(
    direction: AudioDirection,
  ) -> Result<Option<String>, CommunicationsDeviceError> {
    let _com = ComScope::enter();
    let flow: EDataFlow = match direction {
      AudioDirection::Capture => eCapture,
      AudioDirection::Render => eRender,
    };
    // SAFETY: COM is initialised on this thread (`_com`, or by an earlier caller in another
    // apartment mode, which serves as well). The enumerator is a fresh interface owned here; the
    // id `GetId` returns was allocated by Windows with CoTaskMemAlloc and is read once, then freed,
    // and not used after that.
    #[allow(unsafe_code)]
    unsafe {
      let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        .map_err(|error| CommunicationsDeviceError::Enumerator(error.to_string()))?;
      let device = match enumerator.GetDefaultAudioEndpoint(flow, eCommunications) {
        Ok(device) => device,
        // No device of this kind at all.
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(None),
        Err(error) => return Err(CommunicationsDeviceError::Endpoint(error.to_string())),
      };
      let id = device
        .GetId()
        .map_err(|error| CommunicationsDeviceError::Endpoint(error.to_string()))?;
      let text = id.to_string();
      CoTaskMemFree(Some(id.0 as *const c_void));
      text
        .map(Some)
        .map_err(|error| CommunicationsDeviceError::Endpoint(error.to_string()))
    }
  }

  /// COM for the current call: initialised here unless the thread already has it, and released
  /// again only when this call initialised it.
  struct ComScope {
    did_initialize: bool,
  }

  impl ComScope {
    fn enter() -> Self {
      // SAFETY: CoInitializeEx with no reserved pointer; apartment threaded like cpal's own
      // threads. A thread already in the other mode (RPC_E_CHANGED_MODE) keeps it, and COM works
      // there as well; only a success is balanced by CoUninitialize below.
      #[allow(unsafe_code)]
      let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
      Self {
        did_initialize: result.is_ok(),
      }
    }
  }

  impl Drop for ComScope {
    fn drop(&mut self) {
      if self.did_initialize {
        // SAFETY: balances the successful CoInitializeEx of `enter` on this same thread; the
        // interfaces created in between are dropped before this guard (declared first).
        #[allow(unsafe_code)]
        unsafe {
          CoUninitialize();
        }
      }
    }
  }
}

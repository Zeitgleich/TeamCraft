//! Whether the primary mouse button is down right now, asked of the system just before the shell starts
//! a drag of a file (#208). The page's own check is a moment old by then, and it may have missed the
//! release. A drag begun after the release would drop the file at once into whatever window is under
//! the pointer.
//!
//! Linux asks GTK instead (the shell's `drag_out.rs`).

/// The primary button: the left one, or the right one where the user swapped them.
#[cfg(target_os = "macos")]
pub fn is_primary_button_held() -> bool {
  use objc2_app_kit::NSEvent;

  /// Bit 0 is the primary button.
  const PRIMARY_BUTTON: usize = 1;

  NSEvent::pressedMouseButtons() & PRIMARY_BUTTON != 0
}

/// The primary button: the left one, or the right one where the user swapped them. `false` as well
/// when Windows doesn't tell (another desktop, such as the lock screen, has the input).
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn is_primary_button_held() -> bool {
  use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
  use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

  // SAFETY: takes a constant index and no pointers, and has no preconditions.
  let is_swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
  // `GetAsyncKeyState` reads the physical button; a drag ends with the logical one.
  let button = if is_swapped { VK_RBUTTON } else { VK_LBUTTON };
  // SAFETY: takes a constant key code and no pointers, and has no preconditions.
  let state = unsafe { GetAsyncKeyState(i32::from(button.0)) };
  // The highest bit says "down now"; the lowest one, "pressed since the last call", doesn't count.
  state < 0
}

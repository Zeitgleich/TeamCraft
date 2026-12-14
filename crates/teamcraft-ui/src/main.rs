//! Browser entry point of the web client built by `trunk` (and of the desktop app's page). A
//! meeting guest's link starts the guest build instead (`src/bin/teamcraft-guest.rs`, #2571).

fn main() {
  teamcraft_ui::install_logging();
  // The same module runs the core in a dedicated worker of the page (core_worker.rs, #2363).
  #[cfg(target_arch = "wasm32")]
  if wasm_bindgen::JsCast::is_instance_of::<web_sys::DedicatedWorkerGlobalScope>(&js_sys::global()) {
    teamcraft_ui::core_worker::run();
    return;
  }
  teamcraft_ui::mount();
}

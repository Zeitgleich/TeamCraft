//! Declares the build-time switches for WebRTC audio processing (see Cargo.toml and README.md) and
//! derives `teamcraft_webrtc_apm`: the module is in this build. The flags may be set for every
//! target; on macOS calls use the system's voice-processing I/O unit instead (#2435), so the module
//! is never built there (its dependency is left out by the same rule in Cargo.toml).

fn main() {
  println!("cargo::rustc-check-cfg=cfg(teamcraft_audio_processing)");
  println!("cargo::rustc-check-cfg=cfg(teamcraft_audio_processing_bundled)");
  println!("cargo::rustc-check-cfg=cfg(teamcraft_webrtc_apm)");
  let is_requested = std::env::var_os("CARGO_CFG_TEAMCRAFT_AUDIO_PROCESSING").is_some();
  let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
  let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
  if is_requested && target_os != "macos" && target_arch != "wasm32" {
    println!("cargo::rustc-cfg=teamcraft_webrtc_apm");
  }
}

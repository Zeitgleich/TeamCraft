//! Entry point of the guest build (#2571; docs/performance.md, "Web bundle size"): the page a
//! guest's meeting link opens. `scripts/build-app.sh` builds it without the `member` feature, so it
//! carries the lobby, the meeting, its calls and the core a guest runs, never the signed-in app
//! (sign-in, workspace, settings, calendar, administration). `init.js` starts it for a guest's link.

fn main() {
  teamcraft_ui::install_logging();
  teamcraft_ui::mount_guest();
}

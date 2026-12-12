# Linux packages

Flatpak is the primary channel: one build for every distribution, with the GNOME runtime's
WebKitGTK, GStreamer and PipeWire, updated independently of the distribution. The `.deb`, `.rpm`
and AppImage from `cargo tauri build` stay available for distributions and fleets that prefer
native packages.

Every format is built for **x86_64 and aarch64** (arm64: Ampere/Graviton workstations, Snapdragon
X laptops on Linux, Raspberry Pi 4/5 and other ARM boards with a 64-bit OS), each on a native
GitHub runner. The packages carry the architecture in their file names (`_amd64.deb`/`_arm64.deb`,
`.x86_64.rpm`/`.aarch64.rpm`, `_amd64.AppImage`/`_aarch64.AppImage`, and one Flatpak bundle per
architecture).

### What differs on aarch64

| Piece                     | aarch64                                                                                            |
|---------------------------|----------------------------------------------------------------------------------------------------|
| OpenH264                  | Cisco publishes `libopenh264-2.6.0-linux-arm64.8.so`; downloaded and verified like on x86_64        |
| Hardware encoding         | VA-API where the GPU has it (AMD dGPU in an arm64 workstation); otherwise V4L2 encoders (`v4l2h264enc`: Raspberry Pi 4, Rockchip); else OpenH264. The Raspberry Pi 5 has no H.264 encoder |
| Echo cancellation         | WebRTC's audio processing builds for aarch64 (NEON)                                                |
| Segmentation, effects     | tract uses NEON; the effects need a Vulkan GPU (Mesa: Panfrost/PanVK, V3DV, Freedreno/Turnip)       |
| Flatpak runtime           | GNOME 51 and the GL extension exist for aarch64 on Flathub                                         |

## Which package for which distribution

| Distribution                        | Recommended          | Also works                       | Notes                                                                                                                       |
|-------------------------------------|----------------------|----------------------------------|-----------------------------------------------------------------------------------------------------------------------------|
| Fedora Workstation / KDE (42+)      | Flatpak              | `.rpm`                           | Flatpak and Flathub are set up out of the box                                                                               |
| Debian 13 (trixie) and newer        | Flatpak              | `.deb`, AppImage                 | `apt install flatpak` and add Flathub once                                                                                  |
| Ubuntu 25.04 and newer              | Flatpak              | `.deb`, AppImage                 | Ubuntu ships Snap, not Flatpak: `apt install flatpak` and add Flathub                                                       |
| Ubuntu 24.04 LTS, Debian 12         | Flatpak              | –                                | The native packages are built on Debian 13 and need glibc 2.41 and WebKitGTK 4.1 from it; the Flatpak brings its own       |
| Linux Mint, Pop!_OS, elementary OS  | Flatpak              | `.deb` (if based on Ubuntu 25.04+) | Flathub is preinstalled on Mint and Pop!_OS                                                                               |
| Arch Linux, Manjaro, EndeavourOS    | Flatpak              | AppImage                         | No official AUR package yet; an AUR `teamcraft-bin` PKGBUILD can repackage the `.deb` (dependencies: `webkit2gtk-4.1`, `gstreamer`, `gst-plugins-base-libs`, `gst-plugins-bad` for VA-API) |
| openSUSE Tumbleweed / Leap          | Flatpak              | AppImage                         | The `.rpm` names Fedora's package names (`gstreamer1`, `webkit2gtk4.1`), which openSUSE calls differently                  |
| RHEL / AlmaLinux / Rocky 10         | Flatpak              | `.rpm` (with EPEL)               | WebKitGTK 4.1 must be available                                                                                             |
| Immutable (Silverblue, Kinoite, Bazzite, SteamOS) | Flatpak | –                                 | The only sensible option                                                                                                    |

## What each package needs from the system

| Package  | Brings along                                                                                                                             | Needs from the system                                                                                                                                           |
|----------|------------------------------------------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Flatpak  | GNOME 51 runtime (WebKitGTK, GStreamer, PipeWire client libs); Mesa through the GL extension; H.264/HEVC decoding through `codecs-extra` | Flatpak ≥ 1.14, `xdg-desktop-portal` with a desktop backend (GNOME, KDE, wlr), PipeWire, a Secret Service (GNOME Keyring, KWallet/ksecretd)                     |
| `.deb`   | –                                                                                                                                        | WebKitGTK 4.1, GTK 3, GStreamer 1.x with gst-plugins-good (+ `gstreamer1.0-libav` for video attachments, `gstreamer1.0-plugins-bad` for VA-API), PipeWire, ALSA |
| `.rpm`   | –                                                                                                                                        | The same, with Fedora package names (HEVC videos: RPM Fusion, see "Video attachments")                                                                          |
| AppImage | WebKitGTK and GTK                                                                                                                        | GStreamer with gst-plugins-good and an H.264/HEVC decoder (not bundled: `bundleMediaFramework` is off), glibc ≥ 2.41, PipeWire, a Secret Service                |

All of them download Cisco's OpenH264 on first video use in a call (see
`crates/teamcraft-media/README.md`) and use the desktop's portals for screen sharing, the camera, push-to-talk on Wayland, file dialogs
and opening the login page.

## Sound in calls

Calls play and record through PipeWire where it runs (every current desktop), else through the
PulseAudio protocol, else raw ALSA; the audio settings say which ("Sound goes through PipeWire").
With PipeWire the microphones and speakers are the ones the desktop's sound settings show, named
the same, and a device plugged in or out or a new system default reaches a running call at once.
A chosen device is remembered by its PipeWire node name, so it survives restarts and replugging.
The Flatpak needs `--filesystem=xdg-run/pipewire-0` for this (set in the manifest); without it
calls fall back to the PulseAudio socket.

## Video attachments

The webview (WebKitGTK) plays a video attachment through the system's GStreamer, not through the
app's own codecs: the OpenH264 the app downloads is for calls, and GStreamer doesn't see it. Phone
videos are MP4 or MOV with H.264 or HEVC (the iPhone's default) and need two things:

- `qtdemux` from gst-plugins-good to unpack MP4/MOV;
- an H.264 and an HEVC decoder: `avdec_h264`/`avdec_h265` (gst-libav), `openh264dec` (H.264 only),
  or the GPU's VA-API decoders (`vah264dec`/`vah265dec` from gst-plugins-bad, where the driver
  offers them).

| Package  | MP4/MOV                                  | H.264                                                                                | HEVC                                                                                                          |
|----------|------------------------------------------|--------------------------------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------|
| Flatpak  | runtime                                  | `org.freedesktop.Platform.codecs-extra` (`avdec_h264`)                               | `codecs-extra` (`avdec_h265`)                                                                                 |
| `.deb`   | `gstreamer1.0-plugins-good` (dependency) | `gstreamer1.0-libav` (recommended)                                                   | `gstreamer1.0-libav` (recommended)                                                                            |
| `.rpm`   | `gstreamer1-plugins-good` (dependency)   | `gstreamer1-plugin-openh264` (recommended; Fedora's Cisco repository, on by default) | RPM Fusion: `gstreamer1-plugin-libav` with `libavcodec-freeworld`; or VA-API with `mesa-va-drivers-freeworld` |
| AppImage | the host's gst-plugins-good              | the host's gst-libav or OpenH264 plugin                                              | the host's gst-libav                                                                                          |

- **Flatpak:** the GNOME runtime declares `codecs-extra` as an extension that Flatpak installs with
  it, and puts its GStreamer directory on `GST_PLUGIN_SYSTEM_PATH`; nothing in the manifest is
  needed. The runtime's `org.freedesktop.Platform.openh264` extension is not needed for playback
  either (it would add `openh264dec`, H.264 only). Should `codecs-extra` be missing:
  `flatpak install flathub org.freedesktop.Platform.codecs-extra//26.08-extra`.
- **Fedora:** Fedora's own libavcodec (`ffmpeg-free`) leaves out the H.264 and HEVC decoders; OpenH264 covers H.264. For HEVC enable
  [RPM Fusion](https://rpmfusion.org/Configuration) (free) and
  `dnf install gstreamer1-plugin-libav libavcodec-freeworld` (or `dnf swap ffmpeg-free ffmpeg
  --allowerasing`). AMD and Intel GPUs decode HEVC with `mesa-va-drivers-freeworld` (AMD) or
  `intel-media-driver` (RPM Fusion nonfree) as well.
- **openSUSE:** `gstreamer-plugins-libav` from Packman. **Arch:** `gst-libav`.

`apt` installs recommended packages by default; `dnf` installs weak dependencies that a repository
offers. After installing a decoder, restart TeamCraft: GStreamer reads its plugins at start.

**In the app:** the shell looks the elements up in GStreamer's registry at start
(`apps/desktop/src/video_playback.rs`, `teamcraft-media` `playback_gstreamer.rs`) and logs what is
missing. A video that reports an error, gives no length within 8 seconds of its file being there,
or plays without a frame or a moving clock for 8 seconds is shown as "This video can't be played
here", with the packages to install, "Download" and "Open in video player" (the decrypted file goes
to a private folder under `$XDG_RUNTIME_DIR`, emptied at the next start, and opens in the system's
default player).

To try it without uninstalling anything, hide the decoders from GStreamer:

```sh
GST_PLUGIN_FEATURE_RANK=avdec_h264:NONE,avdec_h265:NONE,openh264dec:NONE,vah264dec:NONE,vah265dec:NONE,libde265dec:NONE \
  teamcraft-desktop
```

## Start-up environment

Before GTK starts, the shell checks variables that GTK, WebKitGTK and glibc read only once
(`apps/desktop/src/startup_env.rs`). If one is missing, the app restarts itself once with it set,
so this works the same for every package (deb, rpm, AppImage, Flatpak) and from a terminal. A value
you set yourself is never changed.

| Variable                           | Set to   | Why                                                                                                        |
|------------------------------------|----------|------------------------------------------------------------------------------------------------------------|
| `GTK_USE_PORTAL`                   | `1`      | File dialogs through xdg-desktop-portal, the desktop's own dialog (not in Flatpak, which does this anyway) |
| `WEBKIT_DMABUF_RENDERER_FORCE_SHM` | `1`      | Intel GPU on Wayland, or `TEAMCRAFT_WEBKIT_RENDERER=shared-memory`, see "Rendering"                     |
| `WEBKIT_DISABLE_DMABUF_RENDERER`   | `1`      | Only with `TEAMCRAFT_WEBKIT_RENDERER=compatible` or `TEAMCRAFT_WEBKIT_DMABUF=0`, see "Rendering"           |
| `WEBKIT_SKIA_ENABLE_CPU_RENDERING` | `1`      | Only where OpenGL is software (no GPU render node, `LIBGL_ALWAYS_SOFTWARE`), see "Rendering"               |
| `MALLOC_ARENA_MAX`                 | `2`      | glibc's allocator gives freed memory back (not when you set `GLIBC_TUNABLES`), see "Memory"                |
| `MALLOC_TRIM_THRESHOLD_`           | `131072` | The same                                                                                                   |

### Memory

WebKit releases memory in the page's process once it passes a fraction of a limit, by default the
machine's RAM (at most 3 GB). The app sets the limit to 3 GB and releases caches above 169 MiB
(5.5 %) instead of WebKit's third (docs/performance.md, "Desktop on Linux: memory pressure and the
allocator"). The strict threshold, above which WebKit also drops JIT code and GPU resources, sits at
99 %: on WebKitGTK 2.54 that release can deadlock the page's process (#2450), so lowering
`TEAMCRAFT_WEBVIEW_MEMORY_STRICT` may freeze the window until the app ends the hung page and loads
it again. The page is never ended for using more. To change it:

| Variable                                 | Default | Meaning                                                    |
|------------------------------------------|---------|------------------------------------------------------------|
| `TEAMCRAFT_WEBVIEW_MEMORY_LIMIT_MIB`     | `3072`  | The limit in MiB; `0` keeps WebKit's own settings          |
| `TEAMCRAFT_WEBVIEW_MEMORY_CONSERVATIVE`  | `0.055` | Fraction of the limit above which caches are released      |
| `TEAMCRAFT_WEBVIEW_MEMORY_STRICT`        | `0.99`  | Fraction above which JIT code and a full collection follow |
| `TEAMCRAFT_WEBVIEW_MEMORY_POLL_SECS`     | `10`    | How often WebKit measures, in seconds                      |

### Rendering

WebKitGTK paints the page on the GPU. How the painted page reaches the compositor is one of three
renderers; the app picks one before GTK starts (`apps/desktop/src/webview_renderer.rs`):

| Renderer      | `TEAMCRAFT_WEBKIT_RENDERER` | What happens                                                                                    |
|---------------|-----------------------------|-------------------------------------------------------------------------------------------------|
| GPU buffers   | `gpu`                       | The compositor gets the GPU's buffers (DMA-BUF) without a copy. The default.                    |
| Shared memory | `shared-memory`             | Painted on the GPU, copied into shared memory for the compositor. Default for Intel on Wayland. |
| Compatible    | `compatible`                | Painted on the CPU. Animations stutter on large windows (#805), call video comes as images.     |

An Intel GPU on Wayland flickered heavily in calls, under GNOME and KDE Plasma alike, where the
page repaints with every video frame (#2416). There the app uses shared memory: the compositor never imports the driver's
tiled or compressed buffers. It costs a copy per painted frame, about 6 % of one core more in a
call at 30 frames a second. Canvas and WebCodecs stay on the GPU, so call video is decoded as
before. AMD GPUs and X11 keep the GPU buffers; the flicker with AMD GPUs on KDE Plasma (#687) did not
reproduce with Mesa 26.2, WebKitGTK 2.54 and KWin 6.7.

The log names the renderer in use at every start (`webview renderer`, with the reason, session,
desktop, GPU vendor and driver, and the WebKitGTK version); "Report a problem" includes it. If the
window flickers or flashes dark, try the other renderers:

```sh
TEAMCRAFT_WEBKIT_RENDERER=shared-memory teamcraft-desktop    # GPU painting, shared memory to the compositor
TEAMCRAFT_WEBKIT_RENDERER=compatible teamcraft-desktop       # CPU painting (TEAMCRAFT_WEBKIT_DMABUF=0 does the same)
TEAMCRAFT_WEBKIT_RENDERER=gpu teamcraft-desktop              # GPU buffers, also on Intel on Wayland
WEBKIT_DISABLE_DMABUF_RENDERER=1 teamcraft-desktop           # WebKit's own switches are kept as you set them
TEAMCRAFT_WEBKIT_RENDERER=shared-memory ./TeamCraft_amd64.AppImage
flatpak run --env=TEAMCRAFT_WEBKIT_RENDERER=shared-memory de.zeitgleich.teamcraft
```

Outside calls the same system showed one wrong frame, a dark flash, each time an animation that fades
a large area ended, with either renderer (#1047): the main column's cross-fade on every switch to
another chat, and the side panel's fade-in. A slide that only moves doesn't. On Intel under Wayland
the page therefore skips the main column's fade and lets the side panel slide without fading
(`motion-simple`, `apps/desktop/src/webview_motion.rs`); everything else moves as before. To pick:

```sh
TEAMCRAFT_WEBKIT_MOTION=full teamcraft-desktop      # all animations, also on Intel under Wayland
TEAMCRAFT_WEBKIT_MOTION=simple teamcraft-desktop    # the simpler motion on any system
```

Without a GPU's OpenGL (no `/dev/dri/renderD*`: a VM without 3D, a container, Xvfb, some remote
desktops; or `LIBGL_ALWAYS_SOFTWARE=1`), Mesa's software rasterizer (llvmpipe) stands in for the
GPU, and WebKit's GPU painting and compositing run on it, emulated on the CPU. On two cores, 22
dropped photos held the window for over a second, and the first translucent material with a blur
for another 1.5 s while llvmpipe compiled its shaders (#2659). There the app paints with Skia on the
CPU (`WEBKIT_SKIA_ENABLE_CPU_RENDERING=1`, unless you set it) and gives the page opaque materials
instead of blurred ones (`materials-solid`, `apps/desktop/src/webview_materials.rs`), as with
"Reduce transparency". The log's `webview renderer` line names the painting and the OpenGL found.
To pick:

```sh
WEBKIT_SKIA_ENABLE_CPU_RENDERING=0 teamcraft-desktop   # GPU painting, also on software OpenGL
TEAMCRAFT_WEBKIT_MATERIALS=blur teamcraft-desktop      # blurred materials, also on software OpenGL
TEAMCRAFT_WEBKIT_MATERIALS=solid teamcraft-desktop     # opaque materials on any system
```

With the compatible renderer, call video comes to the window as JPEG images: WebKitGTK 2.54 kills
its web process when asked whether WebCodecs decodes a video while the DMABUF renderer is off
(`WebCore::setGstElementGLContext`, #824), so the app doesn't ask. Pictures cost more CPU this way.
Shared memory doesn't have this problem.

For a permanent choice, put the variable into the `.desktop` file's `Exec=env …` line or
`~/.config/environment.d/`, or use `flatpak override --user --env=TEAMCRAFT_WEBKIT_RENDERER=shared-memory
de.zeitgleich.teamcraft`. Please report the GPU, driver, compositor and scaling when you need it.

### Dropped files

WebKitGTK hands the page a file dragged from a file manager (Dolphin, GNOME Files) without its
contents: no `File` objects, at most the `file://` addresses. The shell watches the same drop on
the GTK widget (X11 and Wayland alike), keeps the dropped paths, and the page reads exactly those
files from it in chunks when its `drop` arrives (`apps/desktop/src/dropped_files.rs`, #651). Should
no `drop` reach the page, the shell tells it after half a second and the files go to the
conversation or thread the pointer was over. A dropped file larger than 512 MiB is not read this
way (the page would hold it in memory); attach it with the + button.

## Flatpak

### Build and run locally

```sh
flatpak install --user flathub org.flatpak.Builder org.gnome.Sdk//51 org.gnome.Platform//51 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08 org.freedesktop.Sdk.Extension.llvm22//26.08
apps/desktop/packaging/linux/build-flatpak.sh --run      # build and start in the sandbox
apps/desktop/packaging/linux/build-flatpak.sh --bundle   # build a single-file .flatpak
```

`build-flatpak.sh` first builds the web UI with Trunk in the CI's Rust container (`build-ui.sh`;
the Flatpak SDK's Rust has no wasm32 target), then the app inside the GNOME SDK. Build state goes to
`~/.cache/teamcraft-flatpak` (about 6 GB), never to `/tmp`. With `--ccache` (which the script
passes) the manifest keeps the cargo target and home in flatpak-builder's ccache directory, so a
rebuild compiles only what changed.

The release workflow doesn't build the Flatpak: it only checked that the manifest builds, took
about as long as everything else together and cost 2.6 GB of the Actions cache (#176). Flathub
builds it from this manifest once the app is submitted there (docs/updates.md §6).

### Permissions

| Permission                                   | Why                                                                     |
|----------------------------------------------|-------------------------------------------------------------------------|
| `--share=network`                            | The server, and the loopback listener of the OIDC login                 |
| `--socket=wayland`, `--socket=fallback-x11`  | The window; X11 only where Wayland isn't available                      |
| `--device=dri`                               | GPU: WebKit, the effects shaders, VA-API encoding                        |
| `--socket=pulseaudio`                        | Microphone and speakers (PipeWire serves the PulseAudio protocol)        |
| `--filesystem=xdg-run/pipewire-0`            | Screen shares with sound (see below)                                     |
| `--talk-name=org.freedesktop.secrets`        | The key of the sealed secrets files in the desktop keyring              |
| `--talk-name=org.freedesktop.Notifications`  | Mention and direct-message notifications                                 |
| `--talk-name=org.kde.StatusNotifierWatcher`  | The tray icon: registering it with the desktop's tray host               |

No home directory, no `--device=all`: the camera, screen sharing, push-to-talk, file dialogs and
the browser all go through portals (Camera, ScreenCast, GlobalShortcuts, FileChooser, OpenURI),
which ask the user and need no static permission.

**The PipeWire socket** (`xdg-run/pipewire-0`) is the one broad permission: the ScreenCast portal
carries no sound, so a share's sound is captured by linking other applications' playback streams
into the app's own capture stream through PipeWire directly. The socket is granted for the app's
whole lifetime, not only during a share, and it lets the app see the PipeWire graph (which
applications play sound) and connect to any node. The app only uses it while the user shares
with sound turned on, links playback streams only (never microphones), and leaves out its own
process and every process it started (the WebView's helpers). Without the permission (removed
with `flatpak override --nofilesystem=xdg-run/pipewire-0 de.zeitgleich.teamcraft`) everything
works except the "with sound" option, which then says it is unavailable.

### Video inside the sandbox

- **Hardware encoding:** GStreamer's `vah264enc` from the runtime, with the VA-API driver from
  `org.freedesktop.Platform.GL.default` (Mesa: AMD, and Intel through `iHD`/`i965` where the
  runtime provides them). `--device=dri` gives access to the render node. Without a usable
  encoder the app encodes with OpenH264.
- **OpenH264:** downloaded from Cisco into `~/.var/app/de.zeitgleich.teamcraft/data/de.zeitgleich.teamcraft/codecs/`
  and checked against Cisco's hashes. (The runtime's `org.freedesktop.Platform.openh264`
  extension is not used: its version is not one the `openh264` crate verifies.)
- **Segmentation model:** bundled at `/app/lib/TeamCraft/models/` (Tauri's resource directory for
  `/app/bin`), fetched by flatpak-builder with its SHA-256 pinned in the manifest.

### Tray icon inside the sandbox

The GNOME runtime has no libayatana-appindicator, so the manifest builds it with its dependencies
(libdbusmenu-gtk3, ayatana-ido, libayatana-indicator; intltool only for libdbusmenu's build) from
the upstream tag archives on GitHub, each pinned by SHA-256. Two patches in `tray-patches/` make the
old libdbusmenu and intltool releases build with current autotools and Perl. The app finds the
library in `/app/lib` and talks to the tray host through `org.kde.StatusNotifierWatcher`.

The appindicator hands the host a file path for the icon image, so inside the sandbox the app
writes those images to `$XDG_RUNTIME_DIR/app/de.zeitgleich.teamcraft/tray-icon`, the one runtime
folder Flatpak shares with the host; anywhere else the host would show an empty icon.

Tested on KDE Plasma (Wayland). GNOME needs the AppIndicator extension, as with the native
packages; without a tray host the app behaves as before (closing quits, "start minimized"
minimizes to the taskbar).

### Checks

- `portal-test/run.sh`: screen sharing through the ScreenCast portal on a headless Wayland session
  (sway, xdg-desktop-portal-wlr, PipeWire) in a container. Passes: 30 frames at 1920x1080.
- `MANUAL-TEST.md`: the GNOME and KDE checklist (multi-monitor, window capture, camera dialogs,
  push-to-talk, keyring, notifications), to run on real sessions.

### Flathub submission (not submitted)

- [x] **App id.** `de.zeitgleich.teamcraft` (Flathub wants an id under a domain the project controls).
      Re-run the linter and confirm `appid-url-not-reachable` and `appid-ends-with-lowercase-desktop`
      are gone.
- [ ] **Offline build.** Remove `build-args: --share=network`; generate `cargo-sources.json` with
      `flatpak-builder-tools/cargo/flatpak-cargo-generator.py Cargo.lock` and add it to `sources`,
      with `CARGO_NET_OFFLINE=true` and `cargo --offline`.
- [ ] **UI bundle.** Attach `teamcraft-ui-dist-<version>.tar.gz` (from `build-ui.sh`) to each
      release and reference it as an `archive` source with its SHA-256, instead of the local `dist`.
- [ ] **Sources from a tag.** Replace the `dir` source with a `git` source pinned to the release
      tag and commit.
- [ ] **Audio processing.** The bundled WebRTC audio processing build uses meson/ninja from the SDK
      and its own downloads; vendor its subprojects for the offline build.
- [ ] **AppStream.** Screenshots (`<screenshots>` with captions), a `<release>` per version with
      notes, `<branding>` colors, `<content_rating>` reviewed; `appstreamcli validate --explain`
      and `flatpak-builder-lint appstream` pass.
- [ ] **Manifest lint.** `flatpak run --command=flatpak-builder-lint org.flatpak.Builder manifest
      <manifest>` passes, or each exception is justified in the PR (talk-names).
- [ ] **Notifications.** Consider the Notification portal instead of `--talk-name=org.freedesktop.Notifications`
      (Flathub reviewers ask about talk-names).
- [ ] **License and trademarks.** AGPL-3.0-or-later in metainfo; the OpenH264 download is runtime-only
      and mentioned in the description; third-party notices shipped (`crates/teamcraft-media/NOTICE.md`,
      `crates/teamcraft-media/models/NOTICE.md`).
- [ ] **Verification.** Verify the app on Flathub (domain or GitHub organisation) after the merge.
- [ ] **Submission PR** to `flathub/flathub` with the manifest on the `new-pr` branch.

## Native packages

```sh
cd apps/desktop
cargo tauri build --config tauri.models.conf.json --bundles deb,rpm,appimage
```

`tauri.conf.json` declares GStreamer and gst-plugins-good (MP4/MOV) as dependencies of the `.deb`
and `.rpm` and recommends the video decoders (`gstreamer1.0-libav` / `gstreamer1-plugin-openh264`
and `gstreamer1-plugin-libav`, see "Video attachments"), the VA-API plugin
(`gstreamer1.0-plugins-bad` / `gstreamer1-plugins-bad-free`) and the tray library
(`libayatana-appindicator3-1` / `libayatana-appindicator-gtk3`). The tray library is only
recommended because the app runs without it, just without a tray icon (the Flatpak bundles its
own, see "Tray icon inside the sandbox"). The release workflow builds them in a Debian 13 container (see the
distribution table for what that implies).

The app only counts a tray library built for its own architecture (a 32-bit one in `/usr/lib`
doesn't), and it only hides the window to the tray (close to tray, start minimized) while a
StatusNotifier host shows the icon: GNOME without the AppIndicator extension has none, and the
window then stays reachable in the taskbar. The app follows the `org.kde.StatusNotifierWatcher` on
the session bus, so a panel that starts later is picked up.

## Sharing files from the file manager

`teamcraft-desktop --share -- <paths>` hands files to the running app, which asks for a conversation.
The app adds a **Send to TeamCraft** entry (**An TeamCraft senden**) to the file managers' context
menus itself (`apps/desktop/src/file_manager_entries.rs`, #1393). It is a setting, on by default:
Settings > Preferences > "Show "Send to TeamCraft" in the file manager". The files are per user, there
are none system-wide; turning the setting off removes all of them, and the app writes them again at
every start, so a moved AppImage or an updated install path is repaired.

| File manager    | Where                                                                  | In the menu                          |
|-----------------|------------------------------------------------------------------------|--------------------------------------|
| Dolphin (KDE)   | `~/.local/share/kio/servicemenus/…send-to.desktop`                     | right click, Actions                 |
| Files (GNOME)   | `~/.local/share/nautilus/scripts/Send to TeamCraft`                    | right click, Scripts                 |
| Nemo (Cinnamon) | `~/.local/share/nemo/actions/…send-to.nemo_action`                     | right click                          |
| Caja (MATE)     | `~/.config/caja/scripts/Send to TeamCraft`                             | right click, Scripts                 |
| Thunar (Xfce)   | action `de.zeitgleich.teamcraft.send-to` in `~/.config/Thunar/uca.xml` | right click (after a Thunar restart) |

- Only a manager that is installed (its program on the `PATH`, or its folder exists) gets an entry.
  The Flatpak cannot look, so it writes for all of them.
- Every file carries `X-TeamCraft-Generated=true`; a file without it is never changed or removed, also
  not when it has our name. Thunar's `uca.xml` is edited as text: the user's actions stay byte for
  byte, ours is found by its `<unique-id>`; a file that isn't well-formed is left alone and the
  setting reports the error.
- The scripts' and menus' names follow the language of the session (`LC_ALL`, `LC_MESSAGES`,
  `LANGUAGE`, `LANG`; English or German); Dolphin and Nemo carry both. A changed language renames the
  script.
- `Exec` per package: deb and rpm run `teamcraft-desktop`; the AppImage its own file (`$APPIMAGE`);
  the Flatpak `flatpak run --file-forwarding de.zeitgleich.teamcraft --share -- @@ %F @@`, which
  passes the files through the document portal. A binary that is not the installed one (a build from
  source) is started by its path.
- The Flatpak may write to exactly these folders (`finish-args` in `de.zeitgleich.teamcraft.yml`):
  `xdg-data/kio/servicemenus`, `xdg-data/nautilus/scripts`, `xdg-data/nemo/actions`,
  `xdg-config/caja/scripts`, `xdg-config/Thunar`.
- Plasma 6 shows a user service menu only when its file is executable; the app sets that. A new
  Nautilus script appears at once; Thunar reads `uca.xml` at start.
- Nautilus passes only local files to scripts; for files on a remote share the entry does nothing.

TeamCraft deliberately registers no `.desktop` entry with file MIME types: that put it under "Open
with" for every file, which is opening, not sharing. KDE's "Share" menu (Purpose) only takes compiled
Qt plugins, so it isn't offered there.

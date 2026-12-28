#!/bin/sh
# Trunk hook (post_build): builds the app's wasm, splits it into chunks that load when their part
# of the app is first used, and writes init.js and the preload links (#334; docs/performance.md,
# "Web bundle size"). Trunk can't split wasm, so the app is not one of its Rust assets; the service
# worker and the call module still are. Then fills in the loading screen's texts (finish-loader.sh)
# and builds the modules the call module runs in workers (build-workers.sh: the background effects'
# segmentation, #439, and the voice decoder with FEC, #2140), which Trunk can't build with SIMD for
# themselves alone.
#
# The guest build, the page a guest's meeting link opens, is built the same way from its own entry
# (`src/bin/teamcraft-guest.rs`) without the `member` feature (#2571).
#
# The app is linked with relocations (`--emit-relocs`), which the split needs; crates/teamcraft-web-bundle
# does the rest. Features for the app (the development demo): TEAMCRAFT_WEB_FEATURES, e.g. "demo".
# wasm-opt (release): $WASM_OPT, else on PATH, else the one Trunk downloaded for the other assets.
set -eu
dist="${TRUNK_STAGING_DIR:?run this as a Trunk hook}"
# Git Bash on Windows gets the staging directory as \\?\D:\...; use the mixed form (D:/...).
case "$dist" in
  [A-Za-z]:*|'\\'*) dist=$(cygpath -m "${dist#'\\?\'}") ;;
esac
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$root/target}"

if [ "${TRUNK_PROFILE:-debug}" = "release" ]; then
  profile=web-release
  profile_flag="--profile=web-release"
  stack_flag=""
else
  profile=debug
  profile_flag=""
  # Unoptimized, Leptos views keep whole view trees in their stack frames (the composer's was
  # 554 KB), more than wasm's 1 MiB stack: the stack pointer wrapped and every later call trapped
  # with "memory access out of bounds" (#1504). opt-level 1 reuses the frames' slots; dependencies
  # are optimized anyway ([profile.dev.package."*"]).
  export CARGO_PROFILE_DEV_OPT_LEVEL=1
  # Even so, the signed-in app's first render outgrew that 1 MiB (1.22 MiB, #2917). The bigger stack is
  # for debug builds only; the release build's frames are small and it keeps the default.
  stack_flag="-C link-arg=-zstack-size=4194304"
fi
features_flag=""
if [ -n "${TEAMCRAFT_WEB_FEATURES:-}" ]; then
  features_flag="--features=$TEAMCRAFT_WEB_FEATURES"
fi

# Only the final link gets the relocations (and keeps the sections the split reads); the
# dependencies build exactly as for the other assets.
# shellcheck disable=SC2086
cargo rustc --manifest-path "$root/Cargo.toml" -p teamcraft-ui --bin teamcraft-ui \
  --target wasm32-unknown-unknown $profile_flag $features_flag -- \
  $stack_flag -C link-arg=--emit-relocs -C strip=none
wasm="$target_dir/wasm32-unknown-unknown/$profile/teamcraft-ui.wasm"
# The guest build (#2571): the page a guest's meeting link opens, without the signed-in app
# (`member` off). init.js starts it for such a link.
# shellcheck disable=SC2086
cargo rustc --manifest-path "$root/Cargo.toml" -p teamcraft-ui --bin teamcraft-guest \
  --target wasm32-unknown-unknown $profile_flag --no-default-features $features_flag -- \
  $stack_flag -C link-arg=--emit-relocs -C strip=none
guest_wasm="$target_dir/wasm32-unknown-unknown/$profile/teamcraft-guest.wasm"

set -- --input "$wasm" --guest-input "$guest_wasm" --staging "$dist" --name teamcraft-ui \
  --initializer "$here/loader.js"
if [ "$profile" = "web-release" ]; then
  wasm_opt="${WASM_OPT:-$(command -v wasm-opt || true)}"
  if [ -z "$wasm_opt" ]; then
    for cache in "${XDG_CACHE_HOME:-$HOME/.cache}/trunk" "$HOME/Library/Caches/dev.trunkrs.trunk"; do
      for candidate in "$cache"/wasm-opt-*/bin/wasm-opt; do
        [ -x "$candidate" ] && wasm_opt="$candidate"
      done
    done
  fi
  [ -n "$wasm_opt" ] || { echo "build-app: no wasm-opt (set WASM_OPT)" >&2; exit 1; }
  # As for the other wasm assets in index.html.
  set -- "$@" --wasm-opt "$wasm_opt"
  # The function names of the shipped files (#2228; docs/crash-reports.md, "Reading a page report"):
  # a map per build outside the staging directory, never served or embedded; the release keeps it
  # privately (desktop-release.yml).
  set -- "$@" --names-out "${TEAMCRAFT_WEB_NAMES_DIR:-$target_dir/web-names}"
  for arg in -Oz --converge --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
    --enable-mutable-globals --enable-reference-types --enable-multivalue --strip-debug --strip-producers; do
    set -- "$@" --wasm-opt-arg "$arg"
  done
fi
cargo run --quiet --release --manifest-path "$root/Cargo.toml" -p teamcraft-web-bundle -- "$@"

sh "$here/scripts/finish-loader.sh"
# The modules the call module runs in workers (build-workers.sh): the background effects'
# segmentation (#439) and the voice decoder with FEC (#2140), which finish-calls.sh names.
if [ "$profile" = "web-release" ]; then
  WASM_OPT="$wasm_opt" sh "$here/scripts/build-workers.sh"
else
  sh "$here/scripts/build-workers.sh"
fi
# Edits index.html too, so it runs in this hook, after the bundle.
sh "$here/scripts/finish-calls.sh"
# Release only, last: after the hooks that edit index.html, before the release is signed (#2396).
if [ "$profile" = "web-release" ]; then
  python="$(command -v python3 || command -v python)"
  "$python" "$here/scripts/minify-html.py" "$dist/index.html"
fi

#!/bin/sh
# Trunk hook (post_build): puts the Rust half of the service worker into sw.js (docs/e2ee.md §9.3).
#
# Trunk builds crates/teamcraft-web-sw as a worker: <name>.js (wasm-bindgen glue, no-modules) and
# <name>_bg.wasm. A service worker cannot verify a script it loads with importScripts, so the glue
# goes into sw.js itself, and sw.js only loads the wasm from the verified release cache, where
# scripts/sign-web-release.sh lists its hash. The standalone glue file is then not needed.
set -eu
dist="${TRUNK_STAGING_DIR:?run this as a Trunk hook}"
# Git Bash on Windows gets the dist directory as \\?\D:\...; use the mixed form (D:/...) that awk,
# python and the shell all accept.
case "$dist" in
  [A-Za-z]:*|'\\'*) dist=$(cygpath -m "${dist#'\\?\'}") ;;
esac

glue="$dist/teamcraft-web-sw.js"
wasm="teamcraft-web-sw_bg.wasm"
# The push code with SQLite (teamcraft-push-sql, store plan S6): the same exports for a member whose
# store moved to SQLite. Its glue goes in under its own name, `wasm_bindgen_sql`: inside a function
# its `let wasm_bindgen` doesn't meet the first glue's.
sql_glue="$dist/teamcraft-push-sql.js"
sql_wasm="teamcraft-push-sql_bg.wasm"
[ -f "$glue" ] && [ -f "$dist/$wasm" ] || { echo "finish-sw: no service worker build in $dist" >&2; exit 1; }
[ -f "$sql_glue" ] && [ -f "$dist/$sql_wasm" ] || { echo "finish-sw: no SQLite push build in $dist" >&2; exit 1; }
python="$(command -v python3 || command -v python)"
"$python" - "$dist/sw.js" "$glue" "$wasm" "$sql_glue" "$sql_wasm" <<'PY'
import sys
sw_path, glue_path, wasm, sql_glue_path, sql_wasm = sys.argv[1:6]
sw = open(sw_path).read()
for marker in ("//__PUSH_GLUE__", "__PUSH_WASM__", "//__PUSH_SQL_GLUE__", "__PUSH_SQL_WASM__"):
    if marker not in sw:
        raise SystemExit(f"finish-sw: sw.js has no {marker} (already finished?)")
sql_glue = "const wasm_bindgen_sql = (() => {\n" + open(sql_glue_path).read() + "\nreturn wasm_bindgen;\n})();\n"
sw = (sw.replace("//__PUSH_GLUE__", open(glue_path).read(), 1)
        .replace("//__PUSH_SQL_GLUE__", sql_glue, 1)
        .replace("__PUSH_SQL_WASM__", sql_wasm, 1)
        .replace("__PUSH_WASM__", wasm, 1))
open(sw_path, "w").write(sw)
PY
rm "$glue" "$sql_glue"

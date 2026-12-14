#!/bin/sh
# Signs a web client build (docs/e2ee.md §9.3).
#
#   scripts/sign-web-release.sh <dist-dir> <ed25519-private-key.pem> <version>
#
# Writes <dist-dir>/release.json: every file of the bundle with its SHA-256, and an Ed25519 signature
# over the canonical JSON of {version, files}; and puts the matching public key and the version into
# <dist-dir>/sw.js.
# `lazy` lists the wasm files index.html and sw.js don't name (the app's and the guest build's,
# which init.js picks per page, #2571; the chunks that load when first used and the signed-in app's,
# #334) and the signed-in app's pack (#1465): the worker fetches those when
# needed or after a member's page loaded instead of on install, so a guest's meeting page doesn't
# download the signed-in app. The
# UI's texts (`i18n/*.ftl`, one file per language, #1437, and the administration console's per
# language, #1462) are lazy too: a page asks for the language it shows, the console for its own.
# `on_demand` (also in `lazy`) lists the background effects' segmentation (#439: the worker's
# script and module, the model), the voice decoder with FEC (#2140: the worker's script and module)
# and the photo backgrounds' full pictures: fetched only when someone turns an effect on, a voice
# packet goes missing in a call or someone picks the photo, never in the background; and the files in the signed-in
# app's pack (#1465), which a member loads with the pack and only a guest's meeting or a page whose
# pack didn't arrive asks for one by one. Both are outside the signature (older workers verify {version, files} only, and
# fetch `on_demand` files like lazy ones); every file is checked against its hash. The interface
# fonts (`fonts/`, #1494) are on demand too: a page asks for one only when someone picked it.
# Run it on the machine that holds the release key, not on the server that serves the files.
# Needs openssl 3, python3 and sha256sum (or shasum on macOS).
set -eu
dist="${1:?dist directory}"
key="${2:?private key (PEM)}"
version="${3:?version}"
[ -f "$dist/index.html" ] || { echo "no index.html in $dist" >&2; exit 1; }

public="$(openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | python3 -c 'import base64,sys; print(base64.b64encode(sys.stdin.buffer.read()).decode())')"
# The release's version goes in too: every release's sw.js differs, so browsers install it (#2707).
python3 - "$dist" "$public" "$version" <<'PY'
import json, sys
path = sys.argv[1] + "/sw.js"
text = open(path).read()
if "__RELEASE_PUBLIC_KEY__" not in text:
    raise SystemExit("sw.js has no key placeholder (already signed?)")
text = text.replace("__RELEASE_PUBLIC_KEY__", sys.argv[2])
text = text.replace("'__RELEASE_VERSION__'", json.dumps(sys.argv[3]))
open(path, "w").write(text)
PY

# sw.js (with its key) and release.json itself are not listed: the worker is fetched by the browser,
# the manifest is what the worker verifies.
python3 - "$dist" "$version" "$key" <<'PY'
import base64, hashlib, json, os, re, subprocess, sys, tempfile
dist, version, key = sys.argv[1:4]
files = {}
for root, _, names in os.walk(dist):
    for name in names:
        full = os.path.join(root, name)
        rel = os.path.relpath(full, dist).replace(os.sep, "/")
        if rel in ("sw.js", "release.json") or rel.startswith(".") or rel.endswith((".br", ".gz")):
            continue
        files[rel] = hashlib.sha256(open(full, "rb").read()).hexdigest()
canonical = json.dumps({"version": version, "files": files}, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
message = ("teamcraft-web-release-v1\n" + canonical).encode()
with tempfile.NamedTemporaryFile(delete=False) as handle:
    handle.write(message)
signature = subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", handle.name], check=True, capture_output=True).stdout
os.unlink(handle.name)
entry_points = "".join(open(os.path.join(dist, name), encoding="utf-8").read() for name in ("index.html", "sw.js"))
# The segmentation worker's script and the model (#439) are named in index.html, but only the call
# module loads them, when the first background effect starts; a photo background's picture
# (add-background-photos.sh) when the photo is picked. The picker's thumbnails stay as they are.
# The voice decoder with FEC (#2140), when a voice packet first goes missing in a call.
# The push code with SQLite (store plan S6): only for a member whose store moved, which the worker
# fetches when the page says so or within a push.
on_demand_prefixes = ("teamcraft-segmentation-worker-", "teamcraft-web-segmentation-",
                      "teamcraft-voice-worker-", "teamcraft-web-voice-", "teamcraft-push-sql")
def is_font(path):
    return path.startswith("fonts/")
def is_photo(path):
    return path.startswith("backgrounds/") and path.count("/") == 1 and path.endswith(".jpg")
# The split loader names a file that is in the signed-in app's pack with `fetchPart` (teamcraft-web-bundle).
packed = set()
for path in files:
    if path.startswith("teamcraft-ui-split-") and path.endswith(".js"):
        packed |= set(re.findall(r'fetchPart\(new URL\("\./([^"]+)"', open(os.path.join(dist, path), encoding="utf-8").read()))
missing_packed = sorted(packed - set(files))
if missing_packed:
    raise SystemExit("the split loader names files that aren't there: " + ", ".join(missing_packed))
on_demand = sorted(packed | {path for path in files
                   if path.endswith(".nnef") or path.startswith(on_demand_prefixes) or is_photo(path) or is_font(path)})
# The UI's texts: each page asks for the language it shows (init.js, src/i18n.rs).
texts = {path for path in files if path.startswith("i18n/") and path.endswith(".ftl")}
lazy = sorted(set(on_demand) | texts | {path for path in files if path.endswith((".wasm", ".pack")) and path not in entry_points})
manifest = {
    "version": version,
    "files": files,
    "lazy": lazy,
    "on_demand": on_demand,
    "signature": base64.b64encode(signature).decode(),
}
with open(os.path.join(dist, "release.json"), "w") as out:
    json.dump(manifest, out, indent=1, sort_keys=True)
print(f"signed {len(files)} files ({len(lazy)} loaded when used, {len(on_demand)} of them on demand) as version {version}")
PY

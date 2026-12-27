#!/usr/bin/env python3
"""Checks the web client's wasm against the download budgets and prints its size.

The strict budget is a guest's (.claude/rules/robustness.md, "Download size"): somebody from
outside who opens a meeting link, often once and in a browser that never saw the app, waits for
the lobby (the guest build, `teamcraft-guest-*_bg.wasm`, #2571, and the service worker), then, while the lobby shows
and once let in, the browser's core (`engine`), the guest's encrypted SQLite store (`sql_store`,
store plan S7) and the split modules of the meeting (`guest`, `calls`) with the shared chunks they
import, read from its split loader `teamcraft-guest-split-*.js`, and the call module
(`teamcraft-web-calls-*_bg.wasm`). `--guest-budget-bytes` limits that; the part before the lobby is
printed on its own. The guest build must not carry the signed-in app's modules or (with
`--names-dir`) its functions. The signed-in budget (`--budget-bytes`) is a looser ceiling against big regressions and
counts the compressed wasm a signed-in user's first visit transfers: the app (`teamcraft-ui-*_bg.wasm`), the signed-in app's pack, the
one file with its chunks that `init.js` fetches next to it (#334, #1465; a guest's meeting link skips it), the browser's core
(`engine`, #2384: the files of it that aren't in the pack), the member's encrypted SQLite store
(`sql_store`, store plan S6: its worker opens the store at every start; files the pack or the core
already bring count once) and the service worker
(`teamcraft-web-sw*_bg.wasm`, installed on the first visit too). Both count the UI's texts in one
language (`i18n/<language>-<hash>.ftl`, #1437): the app carries none and fetches the language it starts in
next to it; the larger language counts. The administration console's and the calendar's texts
(`i18n/<language>-admin-<hash>.ftl`, #1462, and `-calendar-`) load with their areas and count in neither. The server sends them compressed, the browser compiles while it
streams, and the service worker caches them afterwards, so the transfer size is what a user waits
for. It is measured as gzip -9, which every server and browser supports; brotli (smaller) is
printed too when the `brotli` module is installed. CI runs this after the release `trunk build`
(`.github/workflows/web-size.yml`) on every change to the web client.

Parts of the app that load when first used (the other split chunks and the call module) are listed
after the table; they are not part of the signed-in budget (the call module is part of a guest's). The call module has a
limit of its own (`--call-module-budget-bytes`): a signed release's service worker fetches it in the
background for every member. The background effects' segmentation (#439) is listed with them; only
someone who turns an effect on loads it.

Both budgets are gzip -9 totals; each warns within 5 % of it and fails above it. The uncompressed
size is printed for information only: what users wait for is the transfer.

The desktop app's page has a budget of its own (`--desktop-start-budget-bytes`), uncompressed: it
reads its files from the app itself, so the transfer costs nothing, but WebKit's JavaScriptCore
keeps about four times the bytes of every module it compiles, for as long as the page lives
(docs/performance.md, "Desktop on Linux: a smaller binary and less wasm at the start", #2384). At
its start it compiles the app and the signed-in app's pack; it never loads the browser's core,
which runs in the shell there.

        scripts/check-web-size.py crates/teamcraft-ui/dist [--guest-budget-bytes N]
                [--budget-bytes N] [--call-module-budget-bytes N] [--desktop-start-budget-bytes N]
                [--baseline main.json]
                [--write sizes.json]

`--baseline` is the `--write` output of an earlier build (CI keeps main's); the delta to it is
printed. With `GITHUB_STEP_SUMMARY` set, the table also goes to the job summary.
"""
import argparse
import fnmatch
import gzip
import json
import os
import pathlib
import re
import sys

try:
    import brotli
except ImportError:  # Optional: gzip is the budget, brotli is informational.
    brotli = None

# A guest's meeting visit (lobby with the texts of one language, the meeting's modules, call module),
# gzip -9, decimal megabytes: 6.13 MB after #1699 (2026-11-11), plus about 5 %; lowered by what #1462
# took out of it on 2026-11-13 (about 74 kB: what only a member's page asks for, out of the app), and
# by the service worker's own fetch in place of reqwest on 2026-11-14 (#1909, about 33 kB).
# Raised by 1 MB to 7.34 MB on 2026-11-20 with the call module's budget (below), a decision of the
# maintainer: the call module, which is part of this visit, had grown past its own budget.
# Lowered to 6.72 MB on 2026-11-22 (#1699): 6.34 MB after what moved out of the app then, plus
# about 6 % (5 % would warn at once).
# Raised by 30 kB to 6.75 MB on 2026-11-25 (#2397), a decision of the maintainer: the core a guest
# runs in the page hands its thread back in short steps (catalog build, sealing, the snapshot), the
# page formats times with kept formatters and watches its thread for long tasks.
# Raised to 6.95 MB on 2026-11-26 (#2384), a decision of the maintainer: the browser's core moved out
# of the app into a module of its own (`engine`), so the desktop app's page no longer compiles it at
# every start (about 12 MiB of its memory). A guest loads the same code in more files: 6.88 MB, plus
# about 1 %. Lowered by 70 kB to 6.88 MB on 2026-11-27 (#1462): the service worker's proofs without
# the `url` crate.
# Raised by 10 kB to 6.89 MB on 2026-12-06 (#2610): core code every client runs, a guest's too, applies
# the received messages in one group of writes each (+0.5 kB over 6.88 MB).
# Raised to 6,910,000 B on 2026-12-06 (store plan S6, #2636): CI measured 6,909,696 B on main with
# #2634 (step 7, +2.5 kB), 25 kB of it this change.
# None of SQLite, the move or the push code with SQLite reached a guest then (the splitter's dump of
# the guest's modules); what did is the web core choosing its store at runtime: every client call
# into the store branches between the sealed and the SQL arm (until S8 deletes the sealed store), and
# a few kB of the member's helpers (deleting the store, the SQL pool check, the push prefetch) sit in
# the web core a guest runs.
# Raised to 6,920,000 B on 2026-12-06: #2636 was measured on a base without #2639 (step 6, the
# server's counts as a hint: count_hint in the core every client runs, a guest's too); main with
# both measured 6,918,629 B.
# Raised to 6,930,000 B on 2026-12-06 (docs/unread-model.md step 9, #2646): thread counts in
# `thread_update` (the flat wire state, `thread_read` in the core every client runs, a guest's too);
# CI measured 6,925,331 B.
# Raised to 7,515,000 B on 2026-12-06 (store plan S7): CI measured 7,514,091 B for the branch on main
# with #2646 (6,925,331 B), +588,760 B this change: a guest's page now loads its store, the encrypted
# SQLite store in the page, in the `sql_store` module after the lobby (the user's decision: one store
# on the web, a raise accepted); before the lobby it grew by 1.6 kB (docs/performance.md, "Web bundle
# size").
# Raised to 7,525,000 B on 2026-12-06: main measured 7,517,993 B after #2664 (docs/unread-model.md
# step 11, the sliced snapshot read in the core every client runs, a guest's too) and #2662, which
# were measured on a base without S7. A budget rounded up from a measurement can leave under 1 kB,
# so the next change measured on an older base turned main red; this one keeps about 5 kB above main.
# Raised to 7,530,000 B on 2026-12-06 (store plan S7 for members, #2669): CI measured 7,521,348 B for
# the branch on main 75dbea4f3 (7,519,456 B), +1.9 kB, plus about 5 kB rounded up to 5 kB. A member's
# page runs on the SQL store in the page: the sealed store's open left the browser core (-14.8 kB);
# the members' move into the page, the move into the worker and the mirror's reader went into the
# `sql_store` module (+12.0 kB) a guest loads after the lobby. Before the lobby -1.4 kB: the member's
# store probe runs in the signed-in app's module.
# Raised to 8,000,000 B on 2026-12-06: the user's rule 2026-12-06: budgets move in round
# half-megabyte steps above the measured size; CI measured 7,521,348 B / 6,655,050 B.
# Lowered to 7,500,000 B on 2026-12-14 (#2571): a guest's meeting link starts the guest build, without
# the signed-in app; 7,288,897 B against main's 7,569,161 B (local release builds), the next
# half-megabyte step above.
DEFAULT_GUEST_BUDGET_BYTES = 7_500_000
# The split modules a guest loads once let into a meeting (teamcraft-ui `areas.rs`), and the
# browser's core, which every browser page that starts a core loads (#2384).
ENGINE_MODULE = "engine"
GUEST_MODULES = ("guest", "calls", ENGINE_MODULE)
# The encrypted SQLite store (docs/unread-model.md §9): a member's core's worker loads it as it
# opens the store, at every member's first start (store plan S6); a guest's page while the lobby
# shows, and opens the store with it at the knock (S7). A build without it counts without it.
SQL_STORE_MODULE = "sql_store"
GUEST_OPTIONAL_MODULES = (SQL_STORE_MODULE,)
SPLIT_LOADER = "teamcraft-ui-split-*.js"
# The guest build (#2571): the page a guest's meeting link opens, its own wasm and split loader
# without the signed-in app. A build without it (older baselines) counts the app's files instead.
GUEST_BUILD_PREFIX = "teamcraft-guest-"
GUEST_APP = GUEST_BUILD_PREFIX + "*_bg.wasm"
GUEST_BUILD_ID = re.compile(r"-([0-9a-f]+)_bg\.wasm$")
# A split point's export (wasm_split): `__wasm_split_00<module>00_export_<hash>_<function>`.
STRANDED_SPLIT = re.compile(r"__wasm_split_00\w+?00_export_[0-9a-f]+_(\w+)$")
GUEST_SPLIT_LOADER = GUEST_BUILD_PREFIX + "split-*.js"
# What the guest build must not have (#2571): split modules only the signed-in app has (teamcraft-ui
# areas.rs, `member` and `app` split points)...
MEMBER_ONLY_MODULES = ("session", "setup", "admin", "settings", "workspace", "meetings", "calendar",
                       "calendar_engine", "workspace_engine", "settings_engine", "admin_engine",
                       "dialogs_engine", "calendar_reminders", "directory", "search", "account",
                       "activity", "desktop", "share", "links", "shell")
# ... and functions of the signed-in app's places, by their names in the build's names map
# (teamcraft-web-bundle `--names-out`): the console, the calendar, the settings, the directory, the
# search and the sign-in gate.
MEMBER_ONLY_FUNCTIONS = re.compile(
    r"teamcraft_ui::(?:admin_live|calendar_reminders|components::(?:admin_console|calendar_view|"
    r"calendar_sidebar|settings_modal|directory_view|search_view)|"
    r"components::login::__component_session_gate)::")
# In the split loader: the shared chunks, and each module's own file with the chunks it imports.
# (`fetchPart` where the file is in the signed-in app's pack, `fetch` otherwise.)
SPLIT_CHUNK = re.compile(r'const (__chunk_\d+) = makeLoad\(\(\) => \{\s*const src = fetch(?:Part)?\(new URL\("\./([^"]+)"')
SPLIT_MODULE = re.compile(
    r'export const __wasm_split_load_(\w+) = wrapAsyncCb\(makeLoad\(\(\) => \{\s*'
    r'const src = fetch(?:Part)?\(new URL\("\./([^"]+)".*?\n, \[([^\]]*)\]', re.S)
# A signed-in first visit (app, the signed-in app's pack, service worker, the texts of one
# language), gzip -9: 5.34 MB after #1699 (2026-11-11), plus about 5 %; lowered by what #1462 took
# out of it on 2026-11-13 (about 17 kB, the desktop app's chrome), which left no headroom: main
# itself grew past it the same day (#1907), and the lobby's signed-roster checks (#1873) add about
# 6 kB. Raised to 5.63 MB then, about 0.5 % above the app's size. Growth here is a member's, who
# loads it once and then from the service worker's cache. Lowered by the service worker's own fetch in
# place of reqwest on 2026-11-14 (#1909, about 33 kB). `main` then grew to the limit again; raised
# to 5.65 MB on 2026-11-15, about 0.8 % above the app's size (5.606 MB). Raised to 7 MB on
# 2026-11-17: main had reached 5.664 MB and every web pull request failed on growth that wasn't its
# own; the warning from 95 % (6.65 MB) is the signal to split chunks off. Lowered to 5.95 MB on
# 2026-11-22 (#1699): 5.61 MB after what moved out of the app and the signed-in app then, plus
# about 6 % (5 % would warn at once).
# Raised to 6.10 MB on 2026-11-26 (#2384), with the guest's budget above: 6.03 MB after the browser's
# core moved into a module of its own, plus about 1 %. Lowered by 70 kB to 6.03 MB on 2026-11-27
# (#1462), with the guest's budget above.
# Raised by 600 kB to 6.63 MB on 2026-12-06 (store plan S6), with the guest's budget above: a
# member's worker loads the SQL store's module (`sql_store`, 564 kB) at every first start (#2636).
# Raised to 6,635,000 B on 2026-12-06 (docs/unread-model.md step 9, #2646), with the guest's budget
# above: thread counts in `thread_update`; CI measured 6,631,029 B.
# Raised to 6,650,000 B on 2026-12-06 (store plan S7): CI measured 6,648,662 B (main with #2646:
# 6,631,029 B); the `sql_store` module carries the page's store too (the IndexedDB mirror, the move
# in the page), +17.6 kB.
# Raised to 6,660,000 B on 2026-12-06, with the guest's budget above: main measured 6,652,989 B after
# #2664 (step 11) and #2662; about 5 kB above main.
# Raised to 6,665,000 B on 2026-12-06 (store plan S7 for members, #2669), with the guest's budget
# above: CI measured 6,655,050 B (main 75dbea4f3: 6,654,613 B), +0.4 kB, plus about 5 kB rounded up
# to 5 kB; the signed-in app's module carries the member's store probe (+4.7 kB).
# Raised to 7,000,000 B on 2026-12-06: the user's rule 2026-12-06: budgets move in round
# half-megabyte steps above the measured size; CI measured 7,521,348 B / 6,655,050 B.
DEFAULT_BUDGET_BYTES = 7_000_000
# The call module's gzip -9 size, decimal megabytes: 0.86 MB with the effects' compositors (#439),
# plus about 15 %; raised to 1.1 MB when the call problem reports (#1762) took it to 1.02 MB. The
# segmentation is a module of its own that only loads when an effect starts.
# Raised by 1 MB to 2.1 MB on 2026-11-20, a decision of the maintainer: the module had grown
# to 1.103 MB and failed every web pull request.
DEFAULT_CALL_MODULE_BUDGET_BYTES = 2_100_000
CALL_MODULE = "teamcraft-web-calls-*_bg.wasm"
# What the desktop app's page compiles at its start, uncompressed: the app and the signed-in app's
# pack. 13.62 MB before the browser's core moved out of the app (#2384, 2026-11-26), 11.32 MB
# after (11.52 MB on main the same day), plus about 5 %. Lowered to 8 MB on 2026-12-27 (#2412): main had
# reached 11.88 MB, 7.79 MB after a member's engine code moved out of the signed-in app's pack; the
# next half-megabyte step above.
DEFAULT_DESKTOP_START_BUDGET_BYTES = 8_000_000
# Lazy files that only load on demand (marked in the list): the background effects' segmentation
# (#439) and the voice decoder with FEC (#2140), which the call module starts when a voice packet
# first goes missing.
ON_DEMAND_PREFIXES = ("teamcraft-web-segmentation-", "teamcraft-web-voice-")
# Warn when the gzip total is above this share of the budget.
WARN_SHARE = 0.95
# The files of a first visit, by the name trunk gives them (with a content hash).
PARTS = {
    "app": "teamcraft-ui-*_bg.wasm",
    "service_worker": "teamcraft-web-sw*_bg.wasm",
}
# The UI's texts, one file per language (teamcraft-ui scripts/finish-loader.sh): a first visit
# fetches one of them, and never an area's own (`<language>-admin-<hash>.ftl`, `-calendar-`).
TRANSLATIONS = "i18n/*.ftl"
# Areas' texts that load with the area (teamcraft-ui `TextPart`): the console's (#1462) and the
# calendar's.
ADMIN_TRANSLATIONS = re.compile(r"-(admin|calendar)-[0-9a-f]+\.ftl$")
# The signed-in app's chunks: the one file `init.js` fetches next to the app (teamcraft-web-bundle).
# (`init.js` before the guest build, #2571, named it on its own.)
SESSION_PACK = re.compile(r'const app = \{[^\n]*"pack":"/([^"/]+)"|const sessionPack = \'/([^\'/]+)\'')
SESSION_MODULE = "session"
LABELS = {"app": "app", "session": "signed-in app", "engine": "browser core", "sql_store": "SQL store",
          "service_worker": "service worker", "translations": "texts (1 lang)"}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("dist", type=pathlib.Path, help="the trunk output directory")
    parser.add_argument("--guest-budget-bytes", type=int, default=DEFAULT_GUEST_BUDGET_BYTES,
                        help="fail when a guest's meeting visit is above this gzip -9 total")
    parser.add_argument("--budget-bytes", type=int, default=DEFAULT_BUDGET_BYTES,
                        help="fail when a signed-in first visit is above this gzip -9 total")
    parser.add_argument("--call-module-budget-bytes", type=int, default=DEFAULT_CALL_MODULE_BUDGET_BYTES,
                        help="fail when the call module is above this gzip -9 size")
    parser.add_argument("--desktop-start-budget-bytes", type=int, default=DEFAULT_DESKTOP_START_BUDGET_BYTES,
                        help="fail when what the desktop app's page compiles at its start is above this, "
                             "uncompressed")
    parser.add_argument("--names-dir", type=pathlib.Path,
                        help="the build's names maps (--names-out): fail when the guest build has "
                             "functions of the signed-in app")
    parser.add_argument("--baseline", type=pathlib.Path, help="sizes of an earlier build (JSON)")
    parser.add_argument("--write", type=pathlib.Path, help="write this build's sizes (JSON)")
    args = parser.parse_args(argv)
    try:
        sizes = measure(args.dist)
    except SessionListMissing as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    if sizes is None:
        return 2
    maybe_baseline = load_baseline(args.baseline)
    lazy = measure_lazy(args.dist, session_files(args.dist) + packed_files(args.dist) + engine_files(args.dist)
                        + sql_store_files(args.dist))
    guest_bytes = guest_visit_bytes(args.dist)
    if guest_bytes is None:
        return 2
    desktop_start = desktop_start_bytes(sizes)
    report = render(sizes, maybe_baseline, args.budget_bytes, guest_bytes, args.guest_budget_bytes)
    report += (f"\nOf a guest's meeting visit, before the lobby (app, service worker, texts): "
               f"{mb(gzip_total(guest_lobby_files(args.dist)))} gzip -9.")
    report += (f"\nThe desktop app's page at its start (app and signed-in app, uncompressed): "
               f"{mb(desktop_start)}; budget {mb(args.desktop_start_budget_bytes)}, "
               f"headroom {mb(args.desktop_start_budget_bytes - desktop_start)}.")
    report += render_lazy(lazy)
    print(report)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as file:
            file.write(report + "\n")
    if args.write:
        args.write.parent.mkdir(parents=True, exist_ok=True)
        args.write.write_text(json.dumps(sizes, indent=2) + "\n", encoding="utf-8")
    return max(
        check_limit("a guest's meeting visit", guest_bytes, args.guest_budget_bytes),
        check_limit("the signed-in web wasm", total_bytes(sizes, "gzip_bytes"), args.budget_bytes),
        check_call_module(lazy, args.call_module_budget_bytes),
        check_desktop_start(desktop_start, args.desktop_start_budget_bytes),
        check_guest_build(args.dist, args.names_dir),
    )


def measure(dist):
    """{part: {"bytes", "gzip_bytes"[, "brotli_bytes"]}}; None (with an error) when a part is missing
    or ambiguous."""
    sizes = {}
    for part, pattern in PARTS.items():
        matches = sorted(dist.glob(pattern))
        if len(matches) != 1:
            print(f"error: expected one {pattern} in {dist}, found {len(matches)}", file=sys.stderr)
            return None
        sizes[part] = sizes_of([matches[0]])
    session = session_files(dist)
    if session:
        missing = [path.name for path in session if not path.is_file()]
        if missing:
            print(f"error: init.js fetches files that aren't there: {', '.join(missing)}", file=sys.stderr)
            return None
        sizes["session"] = sizes_of(session)
    engine = engine_files(dist)
    if engine:
        missing = [path.name for path in engine if not path.is_file()]
        if missing:
            print(f"error: the browser's core needs files that aren't there: {', '.join(missing)}",
                  file=sys.stderr)
            return None
        sizes["engine"] = sizes_of(engine)
    sql_store = sql_store_files(dist)
    if sql_store:
        missing = [path.name for path in sql_store if not path.is_file()]
        if missing:
            print(f"error: the SQL store needs files that aren't there: {', '.join(missing)}", file=sys.stderr)
            return None
        sizes["sql_store"] = sizes_of(sql_store)
    maybe_texts = start_language_file(dist)
    if maybe_texts is not None:
        sizes["translations"] = sizes_of([maybe_texts])
    return sizes


def start_language_file(dist):
    """The UI's texts a first visit fetches: the largest language's file, compressed (None for a
    build that embeds them)."""
    files = [path for path in sorted(dist.glob(TRANSLATIONS)) if not ADMIN_TRANSLATIONS.search(path.name)]
    if not files:
        return None
    return max(files, key=lambda path: len(gzip.compress(path.read_bytes(), compresslevel=9)))


def sizes_of(paths):
    """{"bytes", "gzip_bytes"[, "brotli_bytes"]} summed over the files; each is compressed on its own,
    as it is sent."""
    total = {"bytes": 0, "gzip_bytes": 0}
    if brotli is not None:
        total["brotli_bytes"] = 0
    for path in paths:
        data = path.read_bytes()
        total["bytes"] += len(data)
        total["gzip_bytes"] += len(gzip.compress(data, compresslevel=9))
        if brotli is not None:
            total["brotli_bytes"] += len(brotli.compress(data, quality=11))
    return total


def session_files(dist):
    """The signed-in app's pack, which `init.js` fetches next to the app (empty for a build without
    an `init.js`)."""
    init = dist / "init.js"
    if not init.is_file():
        return []
    match = SESSION_PACK.search(init.read_text(encoding="utf-8"))
    if not match:
        # Else the signed-in app would silently drop out of the budget.
        raise SessionListMissing("init.js doesn't name the signed-in app's pack")
    return [dist / (match.group(1) or match.group(2))]


def packed_files(dist):
    """The wasm files that are in the signed-in app's pack: they load with it, not later."""
    loaders = sorted(dist.glob(SPLIT_LOADER))
    if not loaders:
        return []
    return [dist / name for name in split_modules(loaders[0].read_text(encoding="utf-8")).get(SESSION_MODULE, [])]


def engine_files(dist):
    """The browser's core (`engine`) with the shared chunks it imports, without what the app or the
    signed-in app's pack already brings: a browser's first visit loads them as its core starts."""
    loaders = sorted(dist.glob(SPLIT_LOADER))
    if not loaders:
        return []
    modules = split_modules(loaders[0].read_text(encoding="utf-8"))
    packed = set(modules.get(SESSION_MODULE, []))
    return [dist / name for name in modules.get(ENGINE_MODULE, []) if name not in packed]


def sql_store_files(dist):
    """The member's SQL store module with the shared chunks it imports, without what the app, the
    signed-in app's pack or the browser's core already bring."""
    loaders = sorted(dist.glob(SPLIT_LOADER))
    if not loaders:
        return []
    modules = split_modules(loaders[0].read_text(encoding="utf-8"))
    counted = set(modules.get(SESSION_MODULE, [])) | set(modules.get(ENGINE_MODULE, []))
    return [dist / name for name in modules.get(SQL_STORE_MODULE, []) if name not in counted]


def desktop_start_bytes(sizes):
    """What the desktop app's page compiles at its start, uncompressed: the app and the signed-in
    app's pack (the browser's core, the service worker and the texts aren't wasm it compiles)."""
    return sum(sizes[part]["bytes"] for part in ("app", "session") if part in sizes)


def check_desktop_start(size, budget_bytes):
    """The exit code for the desktop app's start: 1 above its budget."""
    if size > budget_bytes:
        print(f"error: the desktop app's page compiles {size:,} bytes of wasm at its start, over its "
              f"budget of {budget_bytes:,}", file=sys.stderr)
        return 1
    return 0


class SessionListMissing(Exception):
    pass


def measure_lazy(dist, session):
    """[(name, bytes, gzip_bytes)] of every other wasm file of the app: what loads later. The guest
    build's files are a guest's meeting visit, counted on their own."""
    first_visit = {path for pattern in PARTS.values() for path in dist.glob(pattern)} | set(session)
    lazy = []
    for path in sorted(dist.glob("*.wasm")):
        if path in first_visit or path.name.startswith(GUEST_BUILD_PREFIX):
            continue
        data = path.read_bytes()
        lazy.append((path.name, len(data), len(gzip.compress(data, compresslevel=9))))
    return lazy


def render_lazy(lazy):
    if not lazy:
        return ""
    lines = ["", "", "Loaded when first used (not part of a signed-in first visit):", "",
             "| Chunk                                            | Uncompressed | gzip -9    |",
             "|--------------------------------------------------|--------------|------------|"]
    for name, size, gzip_size in lazy:
        label = f"{name} (on demand)" if name.startswith(ON_DEMAND_PREFIXES) else name
        lines.append(f"| {label:<48} | {mb(size):>12} | {mb(gzip_size):>10} |")
    return "\n".join(lines)


def check_call_module(lazy, budget_bytes):
    """The exit code for the call module: 1 above its budget (a build without one passes)."""
    pattern = re.compile(fnmatch.translate(CALL_MODULE))
    for name, _, gzip_size in lazy:
        if pattern.match(name) and gzip_size > budget_bytes:
            print(f"error: the call module {name} is {gzip_size:,} bytes gzip -9, over its budget of "
                  f"{budget_bytes:,}", file=sys.stderr)
            return 1
    return 0


def guest_lobby_files(dist):
    """What a guest's meeting link loads before the lobby shows: the guest build's wasm (the app's
    in a build without it), the service worker and the texts in one language."""
    parts = dict(PARTS)
    if any(dist.glob(GUEST_APP)):
        parts["app"] = GUEST_APP
    files = {matches[0] for pattern in parts.values() if (matches := sorted(dist.glob(pattern)))}
    maybe_texts = start_language_file(dist)
    if maybe_texts is not None:
        files.add(maybe_texts)
    return files


def guest_split_modules(dist):
    """The split modules of the build a guest's meeting link starts: the guest build's, else the
    app's; None without a split loader."""
    loaders = sorted(dist.glob(GUEST_SPLIT_LOADER)) or sorted(dist.glob(SPLIT_LOADER))
    if not loaders:
        return None
    return split_modules(loaders[0].read_text(encoding="utf-8"))


def guest_visit_bytes(dist):
    """gzip -9 of what a guest's meeting link loads, each file once: the lobby (the guest build,
    service worker, the texts in one language), the guest's store and the meeting's split modules
    with their shared chunks, the call module. A build without a split loader, call module or SQL
    store module counts without them; None (with an error) when the loader names a file that isn't
    there or lacks a meeting module."""
    files = guest_lobby_files(dist)
    files |= set(dist.glob(CALL_MODULE))
    modules = guest_split_modules(dist)
    if modules is not None:
        missing_modules = [module for module in GUEST_MODULES if module not in modules]
        if missing_modules:
            print(f"error: the split loader has no module {', '.join(missing_modules)}", file=sys.stderr)
            return None
        loaded = GUEST_MODULES + tuple(module for module in GUEST_OPTIONAL_MODULES if module in modules)
        files |= {dist / name for module in loaded for name in modules[module]}
    missing = sorted(path.name for path in files if not path.is_file())
    if missing:
        print(f"error: a guest's meeting needs files that aren't there: {', '.join(missing)}", file=sys.stderr)
        return None
    return gzip_total(files)


def check_guest_build(dist, maybe_names_dir):
    """The exit code for the guest build (#2571): 1 when the signed-in app reached it, by its split
    modules and, with the names maps, by its functions. A build without a guest build passes."""
    guest_apps = sorted(dist.glob(GUEST_APP))
    loaders = sorted(dist.glob(GUEST_SPLIT_LOADER))
    if not guest_apps or not loaders:
        return 0
    modules = split_modules(loaders[0].read_text(encoding="utf-8"))
    found = sorted(module for module in modules if module in MEMBER_ONLY_MODULES)
    if found:
        print(f"error: the guest build has the signed-in app's modules {', '.join(found)} "
              "(teamcraft-ui areas.rs: `member` or `app` split points)", file=sys.stderr)
        return 1
    if maybe_names_dir is None:
        return 0
    build = GUEST_BUILD_ID.search(guest_apps[0].name).group(1)
    names_path = maybe_names_dir / f"teamcraft-ui-names-{build}.json.gz"
    if not names_path.is_file():
        print(f"error: no names map of the guest build in {maybe_names_dir}", file=sys.stderr)
        return 1
    with gzip.open(names_path, "rt", encoding="utf-8") as file:
        names = json.load(file)
    leaked = sorted({MEMBER_ONLY_FUNCTIONS.search(function["name"]).group(0)
                     for module in names["modules"] for function in module["functions"]
                     if MEMBER_ONLY_FUNCTIONS.search(function.get("name") or "")})
    if leaked:
        print(f"error: the guest build has code of the signed-in app: {', '.join(leaked)}", file=sys.stderr)
        return 1
    # A split point the guest's page never calls gets no module of its own: its body and everything
    # it reaches stay in the guest build's first download.
    stranded = sorted({match.group(1) for module in names["modules"] if module["file"] == guest_apps[0].name
                       for function in module["functions"]
                       if (match := STRANDED_SPLIT.match(function.get("name") or ""))})
    if stranded:
        print(f"error: split points the guest build never calls are in its first download: "
              f"{', '.join(stranded)} (make them `member` in teamcraft-ui areas.rs)", file=sys.stderr)
        return 1
    return 0


def gzip_total(files):
    """gzip -9 of each file, summed."""
    return sum(len(gzip.compress(path.read_bytes(), compresslevel=9)) for path in files)


def split_modules(loader):
    """{module: [its file, then the shared chunks it imports]} from the split loader's script."""
    chunks = {match.group(1): match.group(2) for match in SPLIT_CHUNK.finditer(loader)}
    return {
        match.group(1): [match.group(2)]
        + [chunks[name.strip()] for name in match.group(3).split(",") if name.strip() in chunks]
        for match in SPLIT_MODULE.finditer(loader)
    }


def check_limit(what, gzip_bytes, budget_bytes):
    """The exit code: 1 above the budget, 0 otherwise (with a warning close to it)."""
    if gzip_bytes > budget_bytes:
        print(f"error: {what} is {gzip_bytes:,} bytes gzip -9, over the budget of {budget_bytes:,}",
              file=sys.stderr)
        return 1
    if gzip_bytes > budget_bytes * WARN_SHARE:
        # A workflow annotation where CI runs it; plain text elsewhere.
        print(f"::warning::{what} is {gzip_bytes:,} bytes gzip -9, within "
              f"{100 - WARN_SHARE * 100:.0f} % of the budget of {budget_bytes:,}")
    return 0


def load_baseline(maybe_path):
    """The earlier sizes, or None when there are none (first run, unreadable file)."""
    if maybe_path is None or not maybe_path.is_file():
        return None
    try:
        return json.loads(maybe_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def total_bytes(sizes, key):
    return sum(part[key] for part in sizes.values())


def render(sizes, maybe_baseline, budget_bytes, guest_bytes, guest_budget_bytes):
    """A Markdown table: each part, the total against the limits, and the gzip delta to the baseline."""
    has_brotli = all("brotli_bytes" in part for part in sizes.values())
    keys = ["bytes", "gzip_bytes"] + (["brotli_bytes"] if has_brotli else [])
    total = {key: total_bytes(sizes, key) for key in keys}
    rows = [(LABELS[part], sizes[part], part) for part in LABELS if part in sizes] + [("total", total, None)]
    brotli_header = " brotli -11 |" if has_brotli else ""
    brotli_rule = "------------|" if has_brotli else ""
    lines = [
        f"| Web download   | Uncompressed | gzip -9    |{brotli_header} gzip delta to main |",
        f"|----------------|--------------|------------|{brotli_rule}--------------------|",
    ]
    for label, size, maybe_key in rows:
        delta = format_delta(size["gzip_bytes"], baseline_bytes(maybe_baseline, maybe_key, "gzip_bytes"))
        brotli_cell = f" {mb(size['brotli_bytes']):>10} |" if has_brotli else ""
        lines.append(f"| {label:<14} | {mb(size['bytes']):>12} | {mb(size['gzip_bytes']):>10} |"
                     f"{brotli_cell} {delta:>18} |")
    lines.append("")
    lines.append(f"A guest's meeting visit (lobby, meeting, call module): {mb(guest_bytes)} gzip -9; "
                 f"budget {mb(guest_budget_bytes)}, headroom {mb(guest_budget_bytes - guest_bytes)}.")
    lines.append(f"Signed-in first visit (total): budget {mb(budget_bytes)} gzip -9; "
                 f"headroom {mb(budget_bytes - total['gzip_bytes'])}.")
    return "\n".join(lines)


def baseline_bytes(maybe_baseline, maybe_part, key):
    if maybe_baseline is None:
        return None
    try:
        if maybe_part is None:
            return total_bytes(maybe_baseline, key)
        return maybe_baseline[maybe_part][key]
    except (KeyError, TypeError):
        return None


def format_delta(current, maybe_previous):
    if maybe_previous is None:
        return "–"
    return f"{(current - maybe_previous) / 1_000:+,.1f} kB"


def mb(size):
    return f"{size / 1_000_000:.2f} MB"


if __name__ == "__main__":
    sys.exit(main())

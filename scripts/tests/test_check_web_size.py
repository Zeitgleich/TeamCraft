"""Tests of scripts/check-web-size.py: python3 -m unittest discover -s scripts/tests"""
import gzip
import importlib.util
import io
import json
import os
import pathlib
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parent.parent.parent
SCRIPT = ROOT / "scripts" / "check-web-size.py"
SPEC = importlib.util.spec_from_file_location("check_web_size", SCRIPT)
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)

APP = "teamcraft-ui-0123abcd_bg.wasm"
SERVICE_WORKER = "teamcraft-web-sw-4567ef_bg.wasm"
SESSION_INIT = 'const app = {"js":"/teamcraft-ui-0123abcd.js","pack":"/teamcraft-ui-session-0123abcd.pack"};\nconst guest = null;\n'


class BudgetTest(unittest.TestCase):
    """Random bytes don't compress: gzip -9 is a little above the uncompressed size."""

    def test_within_the_budget_passes_and_prints_the_sizes(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            code, out, _ = run(str(dist), "--budget-bytes", "2000")
        self.assertEqual(code, 0)
        self.assertIn("| app ", out)
        self.assertIn("| total ", out)
        self.assertIn("headroom", out)
        self.assertNotIn("::warning::", out)

    def test_over_the_compressed_budget_fails_counting_both_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=500)
            code, _, err = run(str(dist), "--budget-bytes", "1000")
        self.assertEqual(code, 1)
        self.assertIn("gzip -9, over the budget of 1,000", err)

    def test_lazy_chunks_are_listed_but_not_counted(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            (dist / "teamcraft-ui-split-admin-0123abcd.wasm").write_bytes(os.urandom(5000))
            code, out, _ = run(str(dist), "--budget-bytes", "2000")
        self.assertEqual(code, 0)
        self.assertIn("Loaded when first used", out)
        self.assertIn("teamcraft-ui-split-admin-0123abcd.wasm", out)

    def test_the_call_module_has_a_budget_of_its_own(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            (dist / "teamcraft-web-calls-0123abcd_bg.wasm").write_bytes(os.urandom(3000))
            (dist / "teamcraft-web-segmentation-0123abcd_bg.wasm").write_bytes(os.urandom(5000))
            (dist / "teamcraft-web-voice-0123abcd_bg.wasm").write_bytes(os.urandom(1000))
            code, out, err = run(str(dist), "--budget-bytes", "2000", "--call-module-budget-bytes", "4000")
            self.assertEqual(code, 0, err)
            self.assertIn("teamcraft-web-segmentation-0123abcd_bg.wasm (on demand)", out)
            self.assertIn("teamcraft-web-voice-0123abcd_bg.wasm (on demand)", out)
            code, _, err = run(str(dist), "--budget-bytes", "2000", "--call-module-budget-bytes", "2000")
        self.assertEqual(code, 1)
        self.assertIn("the call module teamcraft-web-calls-0123abcd_bg.wasm is", err)

    def test_close_to_the_compressed_budget_only_warns(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=500)
            gzip_total = gzip_total_of(dist)
            code, out, _ = run(str(dist), "--budget-bytes", str(gzip_total + 10))
        self.assertEqual(code, 0)
        self.assertIn("::warning::", out)

    def test_compressible_wasm_is_judged_by_its_compressed_size(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600_000, service_worker_bytes=50_000, compressible=True)
            code, out, _ = run(str(dist), "--budget-bytes", "100000")
        self.assertEqual(code, 0)
        self.assertNotIn("::warning::", out)

    def test_the_signed_in_app_counts_and_a_guest_visit_is_printed(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            (dist / "teamcraft-ui-session-0123abcd.pack").write_bytes(os.urandom(700))
            (dist / "teamcraft-ui-split-session-0123abcd.wasm").write_bytes(os.urandom(700))
            (dist / "teamcraft-ui-split-admin-0123abcd.wasm").write_bytes(os.urandom(5000))
            (dist / "teamcraft-ui-split-engine-0123abcd.wasm").write_bytes(os.urandom(100))
            (dist / "init.js").write_text(SESSION_INIT)
            (dist / "teamcraft-ui-split-0123abcd.js").write_text(split_loader({
                "guest": ["teamcraft-ui-split-admin-0123abcd.wasm"],
                "calls": ["teamcraft-ui-split-admin-0123abcd.wasm"],
                "engine": ["teamcraft-ui-split-engine-0123abcd.wasm"],
                "session": ["teamcraft-ui-split-session-0123abcd.wasm"],
            }, {}))
            code, out, err = run(str(dist), "--budget-bytes", "1500")
        self.assertEqual(code, 1)
        self.assertIn("| signed-in app ", out)
        self.assertIn("A guest's meeting visit", out)
        self.assertIn("over the budget of 1,500", err)
        lazy = out.split("Loaded when first used")[1]
        self.assertNotIn("split-session", lazy)
        self.assertIn("split-admin", lazy)

    def test_both_visits_count_the_texts_of_the_larger_language(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            wasm_only = gzip_total_of(dist)
            (dist / "i18n").mkdir()
            (dist / "i18n" / "en-0123456789abcdef.ftl").write_bytes(os.urandom(200))
            (dist / "i18n" / "de-0123456789abcdef.ftl").write_bytes(os.urandom(400))
            german = len(gzip.compress((dist / "i18n" / "de-0123456789abcdef.ftl").read_bytes(), 9))
            self.assertEqual(check.guest_visit_bytes(dist), wasm_only + german)
            self.assertEqual(check.measure(dist)["translations"]["gzip_bytes"], german)
            code, out, _ = run(str(dist), "--budget-bytes", str(wasm_only + german - 1))
        self.assertEqual(code, 1)
        self.assertIn("| texts (1 lang) ", out)

    def test_the_consoles_and_the_calendars_texts_count_in_neither_visit(self):
        """Only their areas load them (the console's: #1462), however large they are."""
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            wasm_only = gzip_total_of(dist)
            (dist / "i18n").mkdir()
            (dist / "i18n" / "de-0123456789abcdef.ftl").write_bytes(os.urandom(400))
            (dist / "i18n" / "de-admin-0123456789abcdef.ftl").write_bytes(os.urandom(4000))
            (dist / "i18n" / "de-calendar-0123456789abcdef.ftl").write_bytes(os.urandom(4000))
            german = len(gzip.compress((dist / "i18n" / "de-0123456789abcdef.ftl").read_bytes(), 9))
            self.assertEqual(check.guest_visit_bytes(dist), wasm_only + german)
            self.assertEqual(check.measure(dist)["translations"]["gzip_bytes"], german)

    def test_a_guest_visit_counts_the_call_module_but_not_the_signed_in_app(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            first_visit = gzip_total_of(dist)
            (dist / "teamcraft-web-calls-0123abcd_bg.wasm").write_bytes(os.urandom(400))
            (dist / "teamcraft-ui-session-0123abcd.pack").write_bytes(os.urandom(5000))
            (dist / "init.js").write_text(SESSION_INIT)
            guest = first_visit + len(gzip.compress((dist / "teamcraft-web-calls-0123abcd_bg.wasm").read_bytes(), 9))
            code, out, err = run(str(dist), "--guest-budget-bytes", str(guest), "--budget-bytes", "100000")
            self.assertEqual(code, 0, err)
            self.assertIn(f"meeting visit (lobby, meeting, call module): {guest / 1_000_000:.2f} MB", out)
            code, _, err = run(str(dist), "--guest-budget-bytes", str(guest - 1), "--budget-bytes", "100000")
        self.assertEqual(code, 1)
        self.assertIn("a guest's meeting visit is", err)

    def test_a_guest_visit_counts_the_meetings_modules_and_their_chunks_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            lobby = gzip_total_of(dist)
            files = {
                "teamcraft-ui-split-guest-0123abcd.wasm": 200,
                "teamcraft-ui-split-calls-0123abcd.wasm": 300,
                "teamcraft-ui-chunk-1-0123abcd.wasm": 400,
                "teamcraft-ui-split-engine-0123abcd.wasm": 600,
                "teamcraft-ui-split-session-0123abcd.wasm": 5000,
            }
            for name, size in files.items():
                (dist / name).write_bytes(os.urandom(size))
            (dist / "teamcraft-ui-split-0123abcd.js").write_text(split_loader({
                "guest": ["teamcraft-ui-split-guest-0123abcd.wasm", "__chunk_1"],
                "calls": ["teamcraft-ui-split-calls-0123abcd.wasm", "__chunk_1"],
                "engine": ["teamcraft-ui-split-engine-0123abcd.wasm", "__chunk_1"],
                "session": ["teamcraft-ui-split-session-0123abcd.wasm"],
            }, {"__chunk_1": "teamcraft-ui-chunk-1-0123abcd.wasm"}))
            meeting = sum(len(gzip.compress((dist / name).read_bytes(), 9)) for name in list(files)[:4])
            code, out, err = run(str(dist), "--budget-bytes", "100000")
        self.assertEqual(code, 0, err)
        self.assertIn(f"meeting visit (lobby, meeting, call module): {(lobby + meeting) / 1_000_000:.2f} MB", out)

    def test_a_split_loader_without_the_guest_module_is_an_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=10, service_worker_bytes=10)
            (dist / "teamcraft-ui-split-calls-0123abcd.wasm").write_bytes(b"\0")
            (dist / "teamcraft-ui-split-0123abcd.js").write_text(
                split_loader({"calls": ["teamcraft-ui-split-calls-0123abcd.wasm"]}, {}))
            code, _, err = run(str(dist))
        self.assertEqual(code, 2)
        self.assertIn("no module guest", err)

    def test_a_signed_in_visit_over_its_ceiling_fails_while_the_guest_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            (dist / "teamcraft-ui-session-0123abcd.pack").write_bytes(os.urandom(5000))
            (dist / "init.js").write_text(SESSION_INIT)
            code, _, err = run(str(dist), "--guest-budget-bytes", "100000", "--budget-bytes", "3000")
        self.assertEqual(code, 1)
        self.assertIn("the signed-in web wasm is", err)

    def test_the_browsers_core_counts_in_both_visits_once(self):
        """The engine (#2384) loads as a browser's core starts: a guest's and a member's first visit
        count it, without the chunks the pack already brings."""
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            files = {
                "teamcraft-ui-split-guest-0123abcd.wasm": 200,
                "teamcraft-ui-split-calls-0123abcd.wasm": 200,
                "teamcraft-ui-split-engine-0123abcd.wasm": 900,
                "teamcraft-ui-split-session-0123abcd.wasm": 300,
                "teamcraft-ui-chunk-1-0123abcd.wasm": 400,
                "teamcraft-ui-session-0123abcd.pack": 700,
            }
            for name, size in files.items():
                (dist / name).write_bytes(os.urandom(size))
            (dist / "init.js").write_text(SESSION_INIT)
            (dist / "teamcraft-ui-split-0123abcd.js").write_text(split_loader({
                "guest": ["teamcraft-ui-split-guest-0123abcd.wasm"],
                "calls": ["teamcraft-ui-split-calls-0123abcd.wasm"],
                "engine": ["teamcraft-ui-split-engine-0123abcd.wasm", "__chunk_1"],
                "session": ["teamcraft-ui-split-session-0123abcd.wasm", "__chunk_1"],
            }, {"__chunk_1": "teamcraft-ui-chunk-1-0123abcd.wasm"}))
            engine = len(gzip.compress((dist / "teamcraft-ui-split-engine-0123abcd.wasm").read_bytes(), 9))
            self.assertEqual(check.measure(dist)["engine"]["gzip_bytes"], engine)
            code, out, err = run(str(dist), "--budget-bytes", "100000", "--guest-budget-bytes", "100000")
        self.assertEqual(code, 0, err)
        self.assertIn("| browser core ", out)
        lazy = out.split("Loaded when first used")[1]
        self.assertNotIn("split-engine", lazy)
        self.assertNotIn("chunk-1", lazy)

    def test_the_sql_store_counts_in_both_visits_after_the_lobby(self):
        """A member's worker loads the SQL store module at every first start (store plan S6), a
        guest's page while the lobby shows (S7): both visits count it, without the chunks the core
        already brings, and the part before the lobby doesn't."""
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            files = {
                "teamcraft-ui-split-guest-0123abcd.wasm": 200,
                "teamcraft-ui-split-calls-0123abcd.wasm": 200,
                "teamcraft-ui-split-engine-0123abcd.wasm": 900,
                "teamcraft-ui-split-sql_store-0123abcd.wasm": 800,
                "teamcraft-ui-split-session-0123abcd.wasm": 300,
                "teamcraft-ui-chunk-1-0123abcd.wasm": 400,
                "teamcraft-ui-session-0123abcd.pack": 700,
            }
            for name, size in files.items():
                (dist / name).write_bytes(os.urandom(size))
            (dist / "init.js").write_text(SESSION_INIT)
            (dist / "teamcraft-ui-split-0123abcd.js").write_text(split_loader({
                "guest": ["teamcraft-ui-split-guest-0123abcd.wasm"],
                "calls": ["teamcraft-ui-split-calls-0123abcd.wasm"],
                "engine": ["teamcraft-ui-split-engine-0123abcd.wasm", "__chunk_1"],
                "sql_store": ["teamcraft-ui-split-sql_store-0123abcd.wasm", "__chunk_1"],
                "session": ["teamcraft-ui-split-session-0123abcd.wasm"],
            }, {"__chunk_1": "teamcraft-ui-chunk-1-0123abcd.wasm"}))
            sql_store = len(gzip.compress((dist / "teamcraft-ui-split-sql_store-0123abcd.wasm").read_bytes(), 9))
            self.assertEqual(check.measure(dist)["sql_store"]["gzip_bytes"], sql_store)
            lobby = check.gzip_total(check.guest_lobby_files(dist))
            guest_before = check.guest_visit_bytes(dist)
            (dist / "teamcraft-ui-split-sql_store-0123abcd.wasm").write_bytes(os.urandom(5000))
            grown = len(gzip.compress((dist / "teamcraft-ui-split-sql_store-0123abcd.wasm").read_bytes(), 9))
            self.assertEqual(check.guest_visit_bytes(dist), guest_before - sql_store + grown)
            self.assertEqual(check.gzip_total(check.guest_lobby_files(dist)), lobby)
            code, out, err = run(str(dist), "--budget-bytes", "100000", "--guest-budget-bytes", "100000")
        self.assertEqual(code, 0, err)
        self.assertIn("| SQL store ", out)
        self.assertIn("before the lobby (app, service worker, texts)", out)
        self.assertNotIn("split-sql_store", out.split("Loaded when first used")[1])

    def test_the_desktop_start_counts_the_app_and_the_pack_uncompressed(self):
        """Not the browser's core, the service worker or the texts: the desktop page compiles the
        app and the signed-in app's pack at its start (#2384)."""
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300, compressible=True)
            (dist / "teamcraft-ui-session-0123abcd.pack").write_bytes(b"\0" * 700)
            (dist / "init.js").write_text(SESSION_INIT)
            code, out, err = run(str(dist), "--desktop-start-budget-bytes", "1300")
            self.assertEqual(code, 0, err)
            self.assertIn("The desktop app's page at its start (app and signed-in app, uncompressed): 0.00 MB", out)
            code, _, err = run(str(dist), "--desktop-start-budget-bytes", "1299")
        self.assertEqual(code, 1)
        self.assertIn("compiles 1,300 bytes of wasm at its start, over its budget of 1,299", err)

    def test_a_named_pack_that_is_missing_is_an_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=10, service_worker_bytes=10)
            (dist / "init.js").write_text('const app = {"pack":"/gone.pack"};\n')
            code, _, err = run(str(dist))
        self.assertEqual(code, 2)
        self.assertIn("gone.pack", err)

    def test_the_files_of_the_pack_are_not_listed_as_loading_later(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
            (dist / "teamcraft-ui-session-0123abcd.pack").write_bytes(os.urandom(700))
            (dist / "teamcraft-ui-chunk-1-0123abcd.wasm").write_bytes(os.urandom(700))
            (dist / "teamcraft-ui-split-session-0123abcd.wasm").write_bytes(os.urandom(700))
            (dist / "teamcraft-ui-split-guest-0123abcd.wasm").write_bytes(os.urandom(700))
            (dist / "teamcraft-ui-split-engine-0123abcd.wasm").write_bytes(os.urandom(700))
            (dist / "init.js").write_text(SESSION_INIT)
            loader = split_loader({
                "guest": ["teamcraft-ui-split-guest-0123abcd.wasm"],
                "calls": ["teamcraft-ui-split-guest-0123abcd.wasm"],
                "engine": ["teamcraft-ui-split-engine-0123abcd.wasm"],
                "session": ["teamcraft-ui-split-session-0123abcd.wasm", "__chunk_1"],
            }, {"__chunk_1": "teamcraft-ui-chunk-1-0123abcd.wasm"})
            # The loader names a packed file with `fetchPart`.
            loader = loader.replace('fetch(new URL("./teamcraft-ui-chunk-1', 'fetchPart(new URL("./teamcraft-ui-chunk-1')
            (dist / "teamcraft-ui-split-0123abcd.js").write_text(loader)
            code, out, err = run(str(dist), "--budget-bytes", "100000", "--guest-budget-bytes", "100000")
        self.assertEqual(code, 0, err)
        lazy = out.split("Loaded when first used")[1]
        self.assertNotIn("chunk-1", lazy)
        self.assertNotIn("split-session", lazy)
        self.assertIn("split-guest", lazy)

    def test_an_init_js_without_the_pack_is_an_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=10, service_worker_bytes=10)
            (dist / "init.js").write_text("import init from '/app.js';\n")
            code, _, err = run(str(dist))
        self.assertEqual(code, 2)
        self.assertIn("signed-in app", err)

    def test_a_guest_visit_counts_the_guest_build_not_the_app(self):
        """#2571: a guest's meeting link starts the guest build, with its own modules."""
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=5000, service_worker_bytes=300)
            files = {
                "teamcraft-guest-89abcdef_bg.wasm": 600,
                "teamcraft-guest-split-guest-89abcdef.wasm": 200,
                "teamcraft-guest-split-calls-89abcdef.wasm": 300,
                "teamcraft-guest-split-engine-89abcdef.wasm": 400,
                "teamcraft-ui-split-guest-0123abcd.wasm": 9000,
                "teamcraft-ui-split-calls-0123abcd.wasm": 9000,
                "teamcraft-ui-split-engine-0123abcd.wasm": 9000,
            }
            for name, size in files.items():
                (dist / name).write_bytes(os.urandom(size))
            (dist / "teamcraft-ui-split-0123abcd.js").write_text(split_loader({
                "guest": ["teamcraft-ui-split-guest-0123abcd.wasm"],
                "calls": ["teamcraft-ui-split-calls-0123abcd.wasm"],
                "engine": ["teamcraft-ui-split-engine-0123abcd.wasm"],
            }, {}))
            (dist / "teamcraft-guest-split-89abcdef.js").write_text(split_loader({
                "guest": ["teamcraft-guest-split-guest-89abcdef.wasm"],
                "calls": ["teamcraft-guest-split-calls-89abcdef.wasm"],
                "engine": ["teamcraft-guest-split-engine-89abcdef.wasm"],
            }, {}))
            guest = sum(len(gzip.compress((dist / name).read_bytes(), 9)) for name in list(files)[:4])
            guest += len(gzip.compress((dist / SERVICE_WORKER).read_bytes(), 9))
            self.assertEqual(check.guest_visit_bytes(dist), guest)
            code, out, err = run(str(dist), "--budget-bytes", "100000", "--guest-budget-bytes", "100000")
        self.assertEqual(code, 0, err)
        self.assertNotIn("teamcraft-guest-", out.split("Loaded when first used")[1])

    def test_the_guest_build_without_the_signed_in_app_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = guest_build_dist(tmp, {"guest": [], "calls": [], "engine": []})
            names = pathlib.Path(tmp) / "names"
            write_names(names, ["teamcraft_ui::components::guest_join::__component_guest_join_page"])
            code, _, err = run(str(dist), "--budget-bytes", "100000", "--guest-budget-bytes", "100000",
                               "--names-dir", str(names))
        self.assertEqual(code, 0, err)

    def test_a_signed_in_apps_module_in_the_guest_build_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = guest_build_dist(tmp, {"guest": [], "calls": [], "engine": [], "calendar": []})
            code, _, err = run(str(dist), "--budget-bytes", "100000", "--guest-budget-bytes", "100000")
        self.assertEqual(code, 1)
        self.assertIn("the guest build has the signed-in app's modules calendar", err)

    def test_a_signed_in_apps_function_in_the_guest_build_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = guest_build_dist(tmp, {"guest": [], "calls": [], "engine": []})
            names = pathlib.Path(tmp) / "names"
            write_names(names, ["<teamcraft_ui::components::admin_console::Section as core::fmt::Debug>::fmt"])
            code, _, err = run(str(dist), "--budget-bytes", "100000", "--guest-budget-bytes", "100000",
                               "--names-dir", str(names))
        self.assertEqual(code, 1)
        self.assertIn("code of the signed-in app: teamcraft_ui::components::admin_console::", err)

    def test_a_split_point_the_guest_build_never_calls_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = guest_build_dist(tmp, {"guest": [], "calls": [], "engine": []})
            names = pathlib.Path(tmp) / "names"
            write_names(names, ["__wasm_split_00lightbox00_export_b4e5fc50a1471e79b8aaf500f1a55dcd_lightbox"])
            code, _, err = run(str(dist), "--budget-bytes", "100000", "--guest-budget-bytes", "100000",
                               "--names-dir", str(names))
        self.assertEqual(code, 1)
        self.assertIn("never calls are in its first download: lightbox", err)

    def test_a_missing_file_is_an_error_not_a_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            (pathlib.Path(tmp) / APP).write_bytes(b"\0" * 10)
            code, _, err = run(tmp)
        self.assertEqual(code, 2)
        self.assertIn("teamcraft-web-sw", err)


class BaselineTest(unittest.TestCase):
    def test_the_delta_to_the_baseline_is_printed_and_the_sizes_written(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=3000, service_worker_bytes=100)
            gzip_total = gzip_total_of(dist)
            baseline = pathlib.Path(tmp) / "main.json"
            baseline.write_text(json.dumps({
                "app": {"bytes": 1000, "gzip_bytes": gzip_total - 2100},
                "service_worker": {"bytes": 100, "gzip_bytes": 100},
            }))
            written = pathlib.Path(tmp) / "sizes.json"
            code, out, _ = run(str(dist), "--baseline", str(baseline), "--write", str(written))
            sizes = json.loads(written.read_text())
        self.assertEqual(code, 0)
        self.assertIn("+2.0 kB", out)
        self.assertEqual(sizes["app"]["bytes"], 3000)

    def test_an_unreadable_baseline_only_drops_the_delta(self):
        with tempfile.TemporaryDirectory() as tmp:
            dist = dist_with(tmp, app_bytes=10, service_worker_bytes=10)
            baseline = pathlib.Path(tmp) / "main.json"
            baseline.write_text("not json")
            code, out, _ = run(str(dist), "--baseline", str(baseline))
        self.assertEqual(code, 0)
        self.assertIn("–", out)


def dist_with(tmp, app_bytes, service_worker_bytes, compressible=False):
    dist = pathlib.Path(tmp) / "dist"
    dist.mkdir()
    content = (lambda size: b"\0" * size) if compressible else os.urandom
    (dist / APP).write_bytes(content(app_bytes))
    (dist / SERVICE_WORKER).write_bytes(content(service_worker_bytes))
    return dist


def split_loader(modules, chunks):
    """A split loader script as teamcraft-web-bundle writes it: shared chunks, then each module's
    file and the chunks it imports."""
    parts = []
    for name, file in chunks.items():
        parts.append(f'const {name} = makeLoad(() => {{\n    const src = fetch(new URL("./{file}", '
                     f'import.meta.url));\n}}\n, []);\n')
    for module, (file, *deps) in modules.items():
        parts.append(f'export const __wasm_split_load_{module} = wrapAsyncCb(makeLoad(() => {{\n'
                     f'    const src = fetch(new URL("./{file}", import.meta.url));\n}}\n'
                     f', [{", ".join(deps)}]));\n')
    return "".join(parts)


def gzip_total_of(dist):
    return sum(len(gzip.compress(path.read_bytes(), compresslevel=9)) for path in dist.iterdir())


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with mock.patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": ""}), redirect_stdout(out), redirect_stderr(err):
        code = check.main(list(argv))
    return code, out.getvalue(), err.getvalue()


GUEST_BUILD_ID = "89abcdef"


def guest_build_dist(tmp, modules):
    """A dist with the app and a guest build whose split loader has these modules (one file each)."""
    dist = dist_with(tmp, app_bytes=600, service_worker_bytes=300)
    (dist / f"teamcraft-guest-{GUEST_BUILD_ID}_bg.wasm").write_bytes(os.urandom(100))
    loader = {}
    for module in modules:
        name = f"teamcraft-guest-split-{module}-{GUEST_BUILD_ID}.wasm"
        (dist / name).write_bytes(os.urandom(50))
        loader[module] = [name]
    (dist / f"teamcraft-guest-split-{GUEST_BUILD_ID}.js").write_text(split_loader(loader, {}))
    return dist


def write_names(directory, function_names):
    """The guest build's names map (teamcraft-web-bundle `--names-out`) with these functions."""
    directory.mkdir()
    names = {"format": 1, "build": GUEST_BUILD_ID, "modules": [{
        "file": f"teamcraft-guest-{GUEST_BUILD_ID}_bg.wasm", "imported_functions": 0,
        "functions": [{"start": 0, "end": 1, "name": name} for name in function_names] + [{"start": 1, "end": 2}],
    }]}
    with gzip.open(directory / f"teamcraft-ui-names-{GUEST_BUILD_ID}.json.gz", "wt") as file:
        json.dump(names, file)

if __name__ == "__main__":
    unittest.main()

"""Tests of scripts/check-notification-policy.py (issue #2823)."""
import importlib.util
import pathlib
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent.parent / "check-notification-policy.py"
spec = importlib.util.spec_from_file_location("check_notification_policy", SCRIPT)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)


class CheckSource(unittest.TestCase):
    def test_swift_content_and_callkit_names_need_a_marker(self):
        for line in (
            "let content = UNMutableNotificationContent()",
            "update.localizedCallerName = name",
            "action.contactIdentifier = name",
        ):
            self.assertEqual(len(check.check_source("A.swift", line)), 1, line)
            self.assertEqual(check.check_source("A.swift", f"// notification-policy: names nobody\n{line}"), [])
            self.assertEqual(check.check_source("A.swift", f"{line}  // notification-policy: names nobody"), [])

    def test_a_marker_two_lines_up_does_not_count(self):
        text = "// notification-policy: x\nlet a = 1\nlet content = UNMutableNotificationContent()"
        self.assertEqual(len(check.check_source("A.swift", text)), 1)

    def test_the_android_builder_is_refused_even_with_a_marker(self):
        for line in ("NotificationCompat.Builder(context, id)", "Notification.Builder(context, id)"):
            self.assertEqual(len(check.check_source("A.kt", f"// notification-policy: x\n{line}")), 1, line)
        self.assertEqual(check.check_source("x/NotificationLimits.kt", "NotificationCompat.Builder(context, id)"), [])

    def test_other_builders_comments_and_imports_pass(self):
        text = (
            "import androidx.core.telecom.CallAttributesCompat\n"
            "// NotificationCompat.Builder(context, id)\n"
            "NotificationCompat.Action.Builder(icon, title, intent)\n"
            "Notification.Builder.recoverBuilder(context, shown)\n"
        )
        self.assertEqual(check.check_source("A.kt", text), [])

    def test_a_telecom_name_needs_a_marker(self):
        self.assertEqual(len(check.check_source("A.kt", "val attributes = CallAttributesCompat(")), 1)

    def test_tests_and_generated_code_are_left_out(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            for part in ("TeamCraftTests", "Generated", "androidTest", "App"):
                (root / part).mkdir()
                (root / part / "A.swift").write_text("UNMutableNotificationContent()", encoding="utf-8")
            self.assertEqual([path.parent.name for path in check.source_files(root)], ["App"])


if __name__ == "__main__":
    unittest.main()

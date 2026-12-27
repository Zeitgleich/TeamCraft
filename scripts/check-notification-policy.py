#!/usr/bin/env python3
"""Fails on a mobile notification that doesn't say what limits it to the workspace policy.

Issue #2823: the workspace policy (and the device's setting and the app lock) limits what every
system notification shows, and each notifier that forgot it named people where nobody may be named.
Web and desktop can't forget it: only a `LimitedNotification` can be shown. On Android every
notification starts with `limitedNotification` or `namelessNotification` (NotificationLimits.kt), so
the platform's builder is refused anywhere else. What has no such one place (iOS content, the names
handed to CallKit and Telecom) carries a marker on its line or the line above it:

    // notification-policy: <what limits it, or why it names nobody>

    scripts/check-notification-policy.py [paths ...]   # default: apps/ios, apps/android/app/src

Test code is left out.
"""
import argparse
import pathlib
import re
import sys

MARKER = "notification-policy:"
# The one file that may use the platform's builder.
ANDROID_BUILDERS = "NotificationLimits.kt"
SWIFT = [
    (re.compile(r"\bUNMutableNotificationContent\(\)"), "a notification's content"),
    (re.compile(r"\.localizedCallerName\s*="), "a name for CallKit"),
    (re.compile(r"\.contactIdentifier\s*="), "a name for CallKit"),
]
KOTLIN = [(re.compile(r"\bCallAttributesCompat\("), "a name for Telecom")]
KOTLIN_BUILDER = re.compile(r"\bNotification(?:Compat)?\.Builder\(")
TEST_PARTS = ("Tests", "test", "androidTest")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "paths", nargs="*", type=pathlib.Path, default=[pathlib.Path("apps/ios"), pathlib.Path("apps/android/app/src")]
    )
    args = parser.parse_args(argv)
    findings = []
    for root in args.paths:
        for path in source_files(root):
            findings.extend(check_source(str(path), path.read_text(encoding="utf-8")))
    for finding in findings:
        print(finding)
    if findings:
        print(
            f"\n{len(findings)} place(s) that may show more than the workspace policy allows (issue #2823).\n"
            f"Limit them and say how in `// {MARKER} <what limits it>`; on Android start the notification\n"
            "with limitedNotification or namelessNotification.",
            file=sys.stderr,
        )
        return 1
    return 0


def source_files(root):
    """The app's Swift and Kotlin sources under `root`, without tests and generated bindings."""
    if root.is_file():
        return [root]
    return sorted(
        path
        for path in root.rglob("*")
        if path.suffix in (".swift", ".kt") and not is_left_out(path.relative_to(root).parts)
    )


def is_left_out(parts):
    return any(part in ("Generated", "build") or part.endswith(TEST_PARTS) for part in parts[:-1])


def check_source(name, text):
    """The findings of one file, as `name:line: message`."""
    is_kotlin = name.endswith(".kt")
    lines = text.splitlines()
    findings = []
    for index, line in enumerate(lines):
        if line.lstrip().startswith(("//", "*", "/*", "import ")):
            continue
        if is_kotlin and KOTLIN_BUILDER.search(line) and pathlib.PurePath(name).name != ANDROID_BUILDERS:
            findings.append(f"{name}:{index + 1}: a notification that skips limitedNotification")
        if MARKER in line or (index > 0 and MARKER in lines[index - 1]):
            continue
        for pattern, what in KOTLIN if is_kotlin else SWIFT:
            if pattern.search(line):
                findings.append(f"{name}:{index + 1}: {what} without a `// {MARKER}` marker")
    return findings


if __name__ == "__main__":
    sys.exit(main())

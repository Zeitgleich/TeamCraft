#!/usr/bin/env python3
"""A file manager's drag of files onto the desktop app, for desktop_drop.rs (#2526).

        drag_files.py photos DIR COUNT                  COUNT camera-sized JPEGs (about 1.5 MB each) in DIR
        drag_files.py drag WINDOW_NAME X Y FILE...      drags FILE... to (X, Y) of the window WINDOW_NAME

The drag comes from a small GTK window that offers the files as GTK file managers do
(`text/uri-list`, and the paths as `text/plain`); XTest presses the button on it, moves the pointer to
the target in steps and lets go. Both run on the X display in `DISPLAY` (Xvnc in the test), so the
drop reaches the app through XDND, as one from Dolphin or GNOME Files does. `drag` prints `ready` once
its window is up and starts the drag on a line on its standard input, so the test watches the app's
frames from then on, not while Python and GTK start (#2659); it exits 0 once the drag started and
ended, 1 when it didn't start.
"""

import os
import sys
import threading
import time
import urllib.parse

SOURCE_X, SOURCE_Y, SOURCE_SIDE = 4, 4, 80


def make_photos(directory, count):
    from PIL import Image

    os.makedirs(directory, exist_ok=True)
    width, height = 4032, 3024
    gradient = Image.linear_gradient("L").resize((width, height))
    for index in range(count):
        # Smooth shapes and sensor-like grain: about 1.6 MB, like a phone photo, whose 640 px thumbnail
        # (about 65 KB) fits the core's limit as a real photo's does.
        coarse = Image.effect_noise((width // 32, height // 32), 60).resize((width, height), Image.BICUBIC)
        fine = Image.effect_noise((width, height), 16)
        picture = Image.merge("RGB", (coarse, gradient, fine))
        picture.save(os.path.join(directory, f"PXL_20261202_1506{index:05d}.jpg"), quality=88)


def window_origin(x, name):
    """The root coordinates of the top-left corner of the window named `name`."""
    from Xlib import X

    root = x.screen().root
    pending = [root]
    while pending:
        window = pending.pop()
        try:
            title = window.get_wm_name()
            attributes = window.get_attributes()
        except Exception:  # noqa: BLE001 - a window may vanish while it is looked at
            continue
        if title and name in str(title) and attributes.map_state == X.IsViewable:
            origin = window.translate_coords(root, 0, 0)
            return -origin.x, -origin.y
        pending.extend(window.query_tree().children)
    raise SystemExit(f"no window named {name!r}")


def drag(window_name, target_x, target_y, paths):
    import gi

    gi.require_version("Gtk", "3.0")
    gi.require_version("Gdk", "3.0")
    from gi.repository import Gdk, GLib, Gtk
    from Xlib import X, display
    from Xlib.ext import xtest

    uris = ["file://" + urllib.parse.quote(os.path.abspath(path)) for path in paths]
    targets = [
        Gtk.TargetEntry.new("text/uri-list", 0, 0),
        Gtk.TargetEntry.new("text/plain;charset=utf-8", 0, 1),
        Gtk.TargetEntry.new("UTF8_STRING", 0, 1),
        Gtk.TargetEntry.new("text/plain", 0, 1),
    ]
    window = Gtk.Window(title="drag source", type=Gtk.WindowType.POPUP)
    window.move(SOURCE_X, SOURCE_Y)
    window.set_default_size(SOURCE_SIDE, SOURCE_SIDE)
    box = Gtk.EventBox()
    box.add(Gtk.Label(label=f"{len(paths)} files"))
    window.add(box)
    box.drag_source_set(Gdk.ModifierType.BUTTON1_MASK, targets, Gdk.DragAction.COPY)
    state = {"began": False}

    def on_get(_widget, _context, data, info, _time):
        if info == 0:
            data.set_uris(uris)
        else:
            data.set_text("\n".join(os.path.abspath(path) for path in paths), -1)

    box.connect("drag-data-get", on_get)
    box.connect("drag-begin", lambda *_: state.update(began=True))
    box.connect("drag-end", lambda *_: GLib.timeout_add(300, Gtk.main_quit))
    window.show_all()

    def drive():
        time.sleep(1.0)
        print("ready", flush=True)
        sys.stdin.readline()
        x = display.Display()
        left, top = window_origin(x, window_name)
        end = left + target_x, top + target_y
        start = SOURCE_X + SOURCE_SIDE // 2, SOURCE_Y + SOURCE_SIDE // 2

        def move(px, py):
            xtest.fake_input(x, X.MotionNotify, x=int(px), y=int(py))
            x.sync()

        move(*start)
        time.sleep(0.2)
        xtest.fake_input(x, X.ButtonPress, 1)
        x.sync()
        # Past GTK's drag threshold, then on to the target in steps, as a hand moves.
        for step in range(1, 41):
            move(start[0] + (end[0] - start[0]) * step / 40, start[1] + (end[1] - start[1]) * step / 40)
            time.sleep(0.02)
        for wiggle in (2, -2, 0):
            move(end[0] + wiggle, end[1])
            time.sleep(0.1)
        xtest.fake_input(x, X.ButtonRelease, 1)
        x.sync()
        time.sleep(15)
        GLib.idle_add(Gtk.main_quit)

    threading.Thread(target=drive, daemon=True).start()
    Gtk.main()
    sys.exit(0 if state["began"] else 1)


def main():
    command = sys.argv[1] if len(sys.argv) > 1 else ""
    if command == "photos":
        make_photos(sys.argv[2], int(sys.argv[3]))
    elif command == "drag":
        drag(sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), sys.argv[5:])
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main()

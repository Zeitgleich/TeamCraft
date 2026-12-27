#!/usr/bin/env bash
# Starts the browser of a test ($E2E_CHROME) with its stderr open for as long as it runs, and kept
# in $E2E_CHROME_STDERR. chromiumoxide reads stderr up to the DevTools address and closes its end;
# Chrome 159's H.264 encoder writes a warning there and kills the tab when the write fails, at the
# start of every call. `tee` ignores the closed end and reads on.
exec "$E2E_CHROME" "$@" 2> >(trap '' PIPE; exec tee "$E2E_CHROME_STDERR" >&2 2>/dev/null)

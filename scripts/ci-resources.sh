#!/usr/bin/env bash
# Prints the machine's memory, swap, memory pressure, load and free disk, with the processes that hold the
# most memory, every few seconds, until it is killed (issue #2344). CI's test job runs it beside the
# build and the tests, so a run that loses its runner (exit 137, or no log at all) still shows in its
# last lines what ran out. Reads /proc only: the CI image has no procps.
#
#   scripts/ci-resources.sh [interval-seconds] [path-for-disk] [file]   # defaults: 30, the current dir
#
# With a file, every line is appended to it as well.

set -u

interval="${1:-30}"
disk_path="${2:-.}"
log_file="${3:-/dev/null}"
started=$SECONDS

# `(crate)` or `(crate,test)` from a compiler's arguments; nothing when it has gone or names none.
crate_of() {
  tr '\0' '\n' 2>/dev/null < "/proc/$1/cmdline" | awk '
    want {crate = $0; want = 0}
    $0 == "--crate-name" {want = 1}
    $0 == "--test" {kind = ",test"}
    END {if (crate != "") printf "(%s%s)", crate, kind}'
}

while true; do
  # MemAvailable is what can still be had without swapping; the kernel kills from about zero.
  read -r available swap_total swap_free < <(
    awk '/^MemAvailable:/ {a=$2} /^SwapTotal:/ {t=$2} /^SwapFree:/ {f=$2} END {print a, t, f}' /proc/meminfo
  )
  # The share of the last ten seconds in which some task waited for memory: what systemd-oomd acts on.
  pressure=$(awk '/^some/ {sub("avg10=", "", $2); print $2}' /proc/pressure/memory 2>/dev/null || echo "-")
  load=$(cut -d' ' -f1 /proc/loadavg)
  disk_free=$(df -Pm "$disk_path" | awk 'NR == 2 {print $4}')
  # The five largest resident sets, as `name:MiB`.
  top=$(
    for status in /proc/[0-9]*/status; do
      awk -v pid="${status//[^0-9]/}" '/^Name:/ {n=$2} /^VmRSS:/ {r=$2} END {if (r > 0) print r, n, pid}' "$status" 2>/dev/null
    done | sort -rn | head -5 | while read -r rss name pid; do
      [[ $name != rustc ]] || name="rustc$(crate_of "$pid")"
      printf '%s:%d ' "$name" $((rss / 1024))
    done
  )
  elapsed=$((SECONDS - started))
  printf '[resources] +%dm%02ds mem_available=%dMiB swap_used=%d/%dMiB mem_pressure_avg10=%s load1=%s disk_free=%dMiB top=%s\n' \
    $((elapsed / 60)) $((elapsed % 60)) $((available / 1024)) $(((swap_total - swap_free) / 1024)) $((swap_total / 1024)) \
    "$pressure" "$load" "$disk_free" "$top" | tee -a "$log_file"
  sleep "$interval"
done

#!/usr/bin/env python3
"""Drops the native function declarations nothing in the UniFFI bindings calls (#2628).

JNA registers every `external fun` of the generated bindings when the core's library loads, one by
one through reflection, on every start before the core can be used (~60 us each on a mid-range
phone). Without the API checksum check (crates/teamcraft-ffi/uniffi.toml) the ~400 checksum
functions are declared but never called, and so are the async helpers of return types no function
has. A declaration whose name appears nowhere else in the file goes; anything still called stays,
and a wrong drop would fail the Kotlin compile.

Usage: drop-unused-ffi-declarations.py <bindings.kt>
"""

import collections
import re
import sys

DECLARATION = re.compile(r"^[ \t]*external fun (\w+)\([^)]*\): [\w.<>?]+\n", re.MULTILINE)
IDENTIFIER = re.compile(r"\w+")


def main() -> None:
  path = sys.argv[1]
  with open(path, encoding="utf-8") as file:
    source = file.read()
  uses = collections.Counter(IDENTIFIER.findall(source))
  dropped = 0

  def drop_unused(declaration: re.Match) -> str:
    nonlocal dropped
    if uses[declaration.group(1)] > 1:
      return declaration.group(0)
    dropped += 1
    return ""

  kept = DECLARATION.sub(drop_unused, source)
  with open(path, "w", encoding="utf-8") as file:
    file.write(kept)
  print(f"{path}: dropped {dropped} unused native declarations")


if __name__ == "__main__":
  main()

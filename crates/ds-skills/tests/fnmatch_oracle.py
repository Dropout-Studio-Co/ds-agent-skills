#!/usr/bin/env python3
"""fnmatch_oracle.py - CPython's `fnmatch.fnmatchcase` as a batch oracle.

Reads a file of `pattern<TAB>path` lines (the fuzz fixture never puts a tab or a
newline inside either field) and writes `1` or `0` per line on stdout. The Rust
differential test (`tests/fnmatch_fuzz.rs`) builds the same pairs, runs this
script once and compares the two answers.
"""

import fnmatch
import sys

with open(sys.argv[1], encoding="utf-8") as fixture:
    for line in fixture:
        pattern, _, path = line.rstrip("\n").partition("\t")
        sys.stdout.write("1\n" if fnmatch.fnmatchcase(path, pattern) else "0\n")

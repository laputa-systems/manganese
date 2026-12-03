#!/usr/bin/env python3
"""Patch a private run_bindgen.py copy to preserve output around rustfmt."""

from __future__ import annotations

from pathlib import Path
import sys


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: capture-bindgen-input.py SOURCE DESTINATION", file=sys.stderr)
        return 2
    source = Path(sys.argv[1])
    destination = Path(sys.argv[2])

    try:
        text = source.read_text(encoding="utf-8")
    except OSError as error:
        print(f"cannot read pinned run_bindgen.py: {error}", file=sys.stderr)
        return 1
    import_line = "import subprocess\n"
    rustfmt_line = '            subprocess.check_call([args.rustfmt_exe, *fmtargs])\n'
    if text.count(import_line) != 1 or text.count(rustfmt_line) != 1:
        print("pinned run_bindgen.py no longer has the expected import/call shape", file=sys.stderr)
        return 1
    text = text.replace(import_line, import_line + "import shutil\n", 1)
    text = text.replace(
        rustfmt_line,
        '            shutil.copyfile(args.output, "/artifact/bindings-before-rustfmt.rs")\n'
        + rustfmt_line
        + '            shutil.copyfile(args.output, "/artifact/bindings-after-rustfmt.rs")\n',
        1,
    )
    try:
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_text(text, encoding="utf-8")
    except OSError as error:
        print(f"cannot write private run_bindgen.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

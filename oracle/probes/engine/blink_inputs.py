"""Fingerprint Blink-owned files on the pinned Chromium production link edge."""

import hashlib
import json
import subprocess
import sys
from pathlib import Path


def blink_inputs(out: Path):
    edge_file = out / "obj/chrome/chrome_initial.ninja"
    lines = edge_file.read_text().splitlines()
    prefix = "build ./chrome: link "
    index, = (i for i, line in enumerate(lines) if line.startswith(prefix))
    files = lines[index][len(prefix):].split(" | ", 1)[0].split()
    for line in lines[index + 1:]:
        if not line.startswith("  "):
            raise ValueError("the production link edge is missing rlibs")
        if line.startswith("  rlibs = "):
            files.extend(line.removeprefix("  rlibs = ").split())
            break
    else:
        raise ValueError("the production link edge is missing rlibs")
    inputs = [name for name in files if name.startswith("obj/third_party/blink/")]
    if not inputs:
        raise ValueError("the production link contains no Blink inputs")
    digests = {}
    members = {}

    def fingerprint(name: str) -> None:
        if name in digests:
            return
        path = (out / name).resolve()
        path.relative_to(out)
        with path.open("rb") as stream:
            digests[name] = hashlib.file_digest(stream, "sha256").hexdigest()

    for name in inputs:
        fingerprint(name)
        if name.endswith(".a"):
            with (out / name).open("rb") as archive:
                magic = archive.read(8)
            if magic == b"!<thin>\n":
                listing = subprocess.check_output(["/opt/chromium-llvm/bin/llvm-ar", "t", name], cwd=out, text=True)
                members[name] = listing.splitlines()
                for member in members[name]:
                    fingerprint(member)
            elif magic != b"!<arch>\n":
                raise ValueError(f"unrecognized archive header in {name}")
    return {
        "edge_sha256": hashlib.sha256(edge_file.read_bytes()).hexdigest(),
        "args_sha256": hashlib.sha256((out / "args.gn").read_bytes()).hexdigest(),
        "link_inputs": inputs,
        "thin_members": members,
        "sha256": digests,
    }


if __name__ == "__main__":
    json.dump(blink_inputs(Path.cwd().resolve()), sys.stdout, sort_keys=True, separators=(",", ":"))
    print()

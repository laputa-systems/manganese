#!/usr/bin/env python3
"""Repack pinned Chromium Rust std with only rust_eh_personality internalized."""

from __future__ import annotations

import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


INPUT_SHA256 = "2091a577062cfa9f3b6525b8282c61be7520763a324ead5c854b820bd1cf96fe"
OUTPUT_SHA256 = "fc6264640d4e08ec13b74a8697a56b82f6c30932a7fa88759ede2c5326a9d6dc"
RMETA_SHA256 = "1a0f8677af460d8954207a1465feec26d43b6c7e6a4bc43b91ad60234e465fe1"
RMETA_LINK_SHA256 = "9390f0876b3df871fd9039a9f2ad6271b62a0df268bdfbf82b98123928a0012b"
MEMBERS = (
    "lib.rmeta",
    "lib.rmeta-link",
    "libstd_std.std.6df082d7ae679564-cgu.0.rcgu.o",
)
LLVM = Path("/opt/chromium-llvm/bin")


def run(argv: list[str], *, cwd: Path | None = None, capture: bool = False) -> str:
    result = subprocess.run(
        argv, cwd=cwd, check=True, text=True,
        stdout=subprocess.PIPE if capture else None,
    )
    return result.stdout if capture else ""


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def symbols(tool: Path, path: Path) -> list[str]:
    output = run([
        str(tool), "--defined-only", "--extern-only", "--format=just-symbols", str(path)
    ], capture=True)
    return sorted(line.strip() for line in output.splitlines() if line.strip())


def main() -> int:
    if len(sys.argv) != 3:
        print(f"usage: {sys.argv[0]} INPUT_RLIB NEW_OUTPUT_RLIB", file=sys.stderr)
        return 2
    source = Path(sys.argv[1]).resolve(strict=True)
    output = Path(os.path.abspath(sys.argv[2]))
    if output.exists() or output.is_symlink():
        raise FileExistsError(f"refusing to overwrite {output}")
    output.parent.mkdir(parents=True, exist_ok=True)
    actual_input = sha256(source)
    if actual_input != INPUT_SHA256:
        raise ValueError(f"pinned input SHA-256 mismatch: {actual_input}")

    ar = LLVM / "llvm-ar"
    nm = LLVM / "llvm-nm"
    opt = LLVM / "opt"
    llc = LLVM / "llc"
    for tool in (ar, nm, opt, llc):
        if not tool.is_file():
            raise FileNotFoundError(tool)

    with tempfile.TemporaryDirectory(prefix="native-std-localize-", dir=output.parent) as tmp:
        work = Path(tmp)
        listed = run([str(ar), "t", str(source)], capture=True).splitlines()
        if tuple(listed) != MEMBERS:
            raise ValueError(f"unexpected archive member list: {listed!r}")
        run([str(ar), "x", str(source)], cwd=work)
        if sha256(work / MEMBERS[0]) != RMETA_SHA256:
            raise ValueError("pinned Rust metadata digest mismatch")
        if sha256(work / MEMBERS[1]) != RMETA_LINK_SHA256:
            raise ValueError("pinned Rust metadata-link digest mismatch")
        cgu = work / MEMBERS[2]
        original = symbols(nm, cgu)
        if len(original) != 849 or original.count("rust_eh_personality") != 1:
            raise ValueError("unexpected CGU globals or rust_eh_personality definition")

        api = work / "preserved-globals.txt"
        api.write_text("".join(f"{symbol}\n" for symbol in original
                               if symbol != "rust_eh_personality"))
        transformed = work / "localized.bc"
        run([
            str(opt), "-passes=internalize,globaldce",
            f"-internalize-public-api-file={api}", "-o", str(transformed), str(cgu),
        ])
        object_file = work / MEMBERS[2]
        run([str(llc), "-filetype=obj", "-o", str(object_file), str(transformed)])
        localized = symbols(nm, object_file)
        if len(localized) != 848 or "rust_eh_personality" in localized:
            raise ValueError("localized CGU has unexpected global definitions")
        if set(localized) != set(original) - {"rust_eh_personality"}:
            raise ValueError("localization changed a global definition beyond personality")

        for member in MEMBERS[:2]:
            os.chmod(work / member, 0o644)
        os.chmod(object_file, 0o644)
        staged = work / "candidate.rlib"
        run([str(ar), "rcsD", str(staged), *(str(work / name) for name in MEMBERS)])
        if tuple(run([str(ar), "t", str(staged)], capture=True).splitlines()) != MEMBERS:
            raise ValueError("repacked archive member list changed")
        actual_output = sha256(staged)
        if actual_output != OUTPUT_SHA256:
            raise ValueError(f"candidate SHA-256 mismatch: {actual_output}")
        try:
            os.link(staged, output, follow_symlinks=False)
        except FileExistsError:
            raise FileExistsError(f"refusing to overwrite {output}") from None
        shutil.copystat(staged, output, follow_symlinks=False)

    print(f"input_sha256={actual_input}")
    print(f"output_sha256={sha256(output)}")
    print("original_globals=849")
    print("localized_globals=848")
    print("localized_symbol=rust_eh_personality")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

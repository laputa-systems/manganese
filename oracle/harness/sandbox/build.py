import os
import pathlib
import re
import shlex
import subprocess
import sys
from export import instrument

out = pathlib.Path("/work/out/chromium-wayland-release")
scratch = pathlib.Path("/lane/.work/tmp/sandbox")
env = dict(os.environ, TMPDIR=str(scratch))
clang = "/opt/chromium-llvm/bin/clang++"

def variables(path: pathlib.Path, indent: str, names: tuple[str, ...]) -> dict[str, list[str]]:
    result = {}
    for line in path.read_text().splitlines():
        match = re.match(rf"^{indent}(\w+) = (.*)", line)
        if match and match[1] in names:
            result[match[1]] = shlex.split(match[2].replace("$:", ":"))
    return result

compile_keys = ("defines", "include_dirs", "cflags", "cflags_cc")
settings = variables(out / "obj/sandbox/policy/policy.ninja", "", compile_keys)
compile_flags = [flag for key in compile_keys for flag in settings[key]
                 if not flag.startswith("-fcrash-diagnostics-dir=")]
sources = ("/lane/oracle/harness/sandbox/harness.cc",
           "../../src/sandbox/linux/bpf_dsl/verifier.cc")
binary = "oracle"
if sys.argv[1:] == ["export"]:
    binary = "export"
    compiler = scratch / "policy_compiler.cc"
    instrument(out / "../../src/sandbox/linux/bpf_dsl/policy_compiler.cc", compiler)
    sources += (str(compiler),)
    compile_flags.append("-DEXPORT_RULES")
objects = []
for source in sources:
    obj = str(scratch / (binary + "-" + pathlib.Path(source).stem + ".o"))
    subprocess.run([clang, *compile_flags, "-isystem",
                    "../../src/build/config/musl-compat/include",
                    "-c", source, "-o", obj], cwd=out, env=env, check=True)
    objects.append(obj)

link = out / "obj/sandbox/linux/sandbox_linux_unittests.ninja"
settings = variables(link, "  ", ("ldflags", "libs", "rlibs"))
ldflags = [flag for flag in settings["ldflags"]
           if not flag.startswith("-Wl,--thinlto-") and flag != "-rdynamic"]
edge = next(line for line in link.read_text().splitlines()
            if line.startswith("build ./sandbox_linux_unittests: link "))
inputs = edge.split(" | ", 1)[0].split()[3:]
link_inputs = [item for item in inputs if item.endswith((".a", ".o"))
               and (out / item).is_file()
               and not item.startswith(("obj/testing/", "obj/base/test/",
                                        "obj/sandbox/policy/tests/"))]
required = ["obj/sandbox/policy/libpolicy.a",
            "obj/sandbox/linux/libseccomp_bpf.a",
            "obj/services/network/network_sandbox_hook/network_sandbox_hook_linux.o"]
subprocess.run([clang, *ldflags, "-Wl,--thinlto-jobs=4", "-o", str(scratch / binary),
                *objects, "-Wl,--start-group", *required, *link_inputs,
                *settings["rlibs"], "-Wl,--end-group",
                *("-l:libcap.so.2" if lib == "-lcap" else lib for lib in settings["libs"])],
               cwd=out, env=env, check=True)

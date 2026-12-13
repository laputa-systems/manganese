import json
import os
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "launch"))
import appliance
import launch
from witness_signals import run_interruptible

def observe(root: Path) -> None:
    archive = launch.frozen_archive("hydrogen-r2-amd64", root)
    session = launch.open_session(root, archive)
    try:
        command = list(appliance.HEADLESS_SWITCHES)
        for index, option in enumerate(command):
            if option.startswith("--enable-features="):
                command[index] = option.replace("NetworkServiceInProcess2,", "NetworkServiceSandbox,NetworkServiceSyscallFilter,NetworkServiceFileAllowlist,")
            if option.startswith("--disable-features="):
                command[index] += ",NetworkServiceInProcess2"
        appliance.MODE_SWITCHES["headless"] = tuple(command)
        os.environ["MANGANESE_ABI_TRACE"] = str(root / "trace")
        _, browser = session.start_browser("headless")
        roles: dict[int, str] = {}
        try:
            result = session.probe()
            if not result.get("sandbox", {}).get("ok"):
                raise ValueError("missing renderer namespace or sandbox witness")
            records = json.loads(session.sidecar(["python3", "-B", "/sandbox/roles.py"],
                {Path(__file__).resolve().parent: "/sandbox:ro"}, timeout=40))
            for kind, option in (("renderer", "--type=renderer"),
                                 ("network", "--utility-sub-type=network.mojom.NetworkService")):
                states = [(item["no_new_privs"], item["seccomp"]) for item in records
                          if option in " ".join(item["argv"]).split()]
                print(kind, states, flush=True)
                if not states or set(states) != {("1", "2")}:
                    raise ValueError(f"missing {kind} sandbox")
                for item in records:
                    if option in " ".join(item["argv"]).split():
                        for thread in item["threads"]:
                            roles[thread] = kind
            closed = session.probe("--close")
            if not closed["shutdown"]["ok"] or browser.wait(timeout=10):
                raise ValueError("unclean Browser.close")
            print("Browser.close clean")
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()
    finally:
        session.close()
    trace, = session.trace_dirs
    if (trace / "status").read_text().strip() != "0":
        raise ValueError("browser trace failed")
    for kind in ("renderer", "network"):
        traps = denials = 0
        for pid, role in roles.items():
            if role != kind:
                continue
            active = False
            with (trace / f"trace.{pid}").open(errors="replace") as stream:
                for line in stream:
                    if "SECCOMP_SET_MODE_FILTER" in line and line.rstrip().endswith("= 0"):
                        active = True
                    if "SYS_SECCOMP" in line:
                        active = True
                        traps += 1
                    if active and ("= -1 EPERM " in line or "= -1 EACCES " in line):
                        denials += 1
        print(kind, "seccomp traps", traps, "permission denials after filter", denials)
        if not denials:
            raise ValueError(f"no {kind} permission denials observed after sandbox activation")

def main() -> None:
    with tempfile.TemporaryDirectory(dir=".work/tmp") as name:
        observe(Path(name).resolve())

if __name__ == "__main__":
    run_interruptible(main)

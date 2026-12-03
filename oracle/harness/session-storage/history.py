"""Capture forward history in Hydrogen and inspect its replacement after restore."""

import os
from pathlib import Path
import signal
import sys
import time

from restore import start
from witness_signals import run_interruptible


def main() -> None:
    if len(sys.argv) not in (4, 5) or sys.argv[3] not in ("capture", "verify", "verify-capacity"):
        raise SystemExit("usage: history.py BROWSER PROFILE {capture,verify,verify-capacity} [URL_PREFIX]")
    browser, profile, mode = sys.argv[1:4]
    base = sys.argv[4] if len(sys.argv) == 5 else "data:text/html,"
    first, second, third = (base + name for name in ("first", "second", "third"))
    process, client = start(Path(browser), Path(profile), mode != "capture")
    try:
        if mode == "capture":
            page = client.page()
            client.send("Page.enable", session=page)
            client.send("Page.navigate", {"url": first}, session=page)
            client.wait_event("Page.loadEventFired", session=page)
            client.send("Page.navigate", {"url": second}, session=page)
            client.wait_event("Page.loadEventFired", session=page)
            history = client.send("Page.getNavigationHistory", session=page)
            prior, = [entry for entry in history["entries"] if entry["url"] == first]
            client.send("Page.navigateToHistoryEntry", {"entryId": prior["id"]}, session=page)
            deadline = time.monotonic() + 15
            while True:
                history = client.send("Page.getNavigationHistory", session=page)
                if history["entries"][history["currentIndex"]]["id"] == prior["id"]:
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError(f"Back did not select the prior entry: {history}")
                time.sleep(.05)
            urls = [entry["url"] for entry in history["entries"]]
            assert urls[history["currentIndex"]:] == [first, second], urls
        else:
            deadline = time.monotonic() + 15
            while True:
                targets = client.send("Target.getTargets")["targetInfos"]
                expected = base + "139" if mode == "verify-capacity" else third
                target = next((item for item in targets if item["type"] == "page" and item["url"] == expected), None)
                if target is not None:
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError(f"the saved page did not reopen: {targets}")
                time.sleep(.05)
            page = client.send("Target.attachToTarget", {"targetId": target["targetId"], "flatten": True})["sessionId"]
            history = client.send("Page.getNavigationHistory", session=page)
            urls = [entry["url"] for entry in history["entries"]]
            if mode == "verify-capacity":
                assert urls == [base + str(index) for index in range(90, 140)], urls
            else:
                assert urls[-2:] == [first, third] and second not in urls, urls
            assert history["currentIndex"] == len(urls) - 1, history
        client.send("Browser.close")
        if process.wait(timeout=15) != 0:
            raise RuntimeError("Hydrogen did not close cleanly")
    finally:
        client.close()
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


if __name__ == "__main__":
    run_interruptible(main)

"""Capture forward history in Hydrogen and inspect its replacement after restore."""

import os
from pathlib import Path
import signal
import sys
import time

from restore import start
from witness_signals import run_interruptible


def main() -> None:
    browser, profile, mode = sys.argv[1:]
    base = "data:text/html,"
    first, second, third = (base + name for name in ("first", "second", "third"))
    process, client = start(Path(browser), Path(profile), mode == "verify")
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
            client.wait_event("Page.loadEventFired", session=page)
            history = client.send("Page.getNavigationHistory", session=page)
            urls = [entry["url"] for entry in history["entries"]]
            assert urls[history["currentIndex"]:] == [first, second], urls
        elif mode == "verify":
            deadline = time.monotonic() + 15
            while True:
                targets = client.send("Target.getTargets")["targetInfos"]
                target = next((item for item in targets if item["type"] == "page" and item["url"] == third), None)
                if target is not None:
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError(f"the saved page did not reopen: {targets}")
                time.sleep(.05)
            page = client.send("Target.attachToTarget", {"targetId": target["targetId"], "flatten": True})["sessionId"]
            history = client.send("Page.getNavigationHistory", session=page)
            urls = [entry["url"] for entry in history["entries"]]
            assert urls[-2:] == [first, third] and second not in urls, urls
            assert history["currentIndex"] == len(urls) - 1, history
        else:
            raise ValueError(mode)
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

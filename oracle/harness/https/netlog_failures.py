"""Capture the frozen browser's SOCKS rejection and fatal TLS alert NetLogs."""

from netlog import capture_failures

if __name__ == '__main__':
    capture_failures()

FROM alpine@sha256:d56c381f961d307a21b3ca004cf1e3910f106644aefb1f43e654c8a56c4fd395
COPY xsh sdk grab /bin/
RUN /bin/xsh --version && /bin/grab --help >/dev/null && ! command -v python3

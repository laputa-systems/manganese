# Smolith snapshot

Repository: https://github.com/laputa-systems/smolith
Base: 20cbbd098753faac48542ea346606fc0a8ccd87d
Branch: main
Pushed commit: 294d6c3ed53537aa50493c1a0bd20fc82fc37332 (pushed to main, 2026-11-26).
Patch: HTTP/1 client wire hooks in laputa-hyper-futures-lite. `hyper::ext::Http1RequestHead` writes a request head byte for byte and frames its body as declared; `hyper::ext::frame_response` hands every transport read of a response, including end of stream and read errors before the first byte, to a caller's `ResponseFraming`, which parses the head, frames the body and decides whether the connection is kept. The runtime crates are unchanged from the base.

The snapshot contains the Smolith runtime crates, h12tiny-core, h12tiny-client and h12tiny-client-normalize with their licenses, laputa-fastwebsockets-futures-lite without its fuzz, CI and toolchain files, laputa-h2-futures-lite's manifest, license, readme and sources without its tests, fuzz, CI and toolchain files, and laputa-hyper-futures-lite's manifest, license, readme, sources and tests; every file is byte-identical to the pushed commit, and the h12tiny-client crates are unchanged at origin/main 1779ea9783491e26b70effc3ea72a22c4ba8232a. h12tiny-client supplies the `TcpDialer`, `Resolver` and `ConnectorBuilder` seams that `crates/socks-egress` plugs into, built with its `http1` feature only. laputa-h2-futures-lite is the HTTP/2 client and server engine that `crates/h2-client` runs the Chromium connection profile on. Its workspace lists only those crates and the workspace dependencies they resolve; the Rustls, futures-rustls and h12tiny-tls-system entries exist only so h12tiny-client's optional `tls` dependencies resolve, which this workspace does not enable.

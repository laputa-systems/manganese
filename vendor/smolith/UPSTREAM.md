# Smolith snapshot

Repository: https://github.com/laputa-systems/smolith
Base: 20cbbd098753faac48542ea346606fc0a8ccd87d
Branch: main
Pushed commits

- `4617a5734d57061e3c13a1276e17785129544b7e` on `lane/manganese-abi-2` for laputa-async-io, laputa-blocking and laputa-smol (2026-12-13).
- `d350f86fc607caab8493b1a448112d25c037c28e` on `main` for laputa-polling (2026-12-02).
- `fa5abf200b282e6e99faf4002c5226058e672e9b` on `main` for laputa-h2-futures-lite (2026-12-01).
- `d8d423717b49d2c1a213e5dc5d05028c204254b9` on `lane/manganese-websocket-raw` for h12tiny-web and laputa-fastwebsockets-futures-lite (2026-12-01).
- `294d6c3ed53537aa50493c1a0bd20fc82fc37332` on `main` for the other crates (2026-11-26).

The browser uses a background stream driver that waits directly in epoll.
The stream executor defers the async-process driver until first use. The
browser calls `retire_idle_threads` so workers exit when their blocking queue
drains instead of parking on a timed futex.

The network child gives its close-on-exec epoll descriptor to Smol's
level-triggered stream reactor. The reactor registers read and write interest
when waiters arrive and passes deadlines directly to the epoll wait operation.
The relay dialer gives Smol a prepared TCP socket. Smol watches both readiness
directions until the connection completes.

Patch: HTTP/1 client wire hooks in laputa-hyper-futures-lite. `hyper::ext::Http1RequestHead` writes a request head byte for byte and frames its body as declared; `hyper::ext::frame_response` hands every transport read of a response, including end of stream and read errors before the first byte, to a caller's `ResponseFraming`, which parses the head, frames the body and decides whether the connection is kept. laputa-fastwebsockets-futures-lite carries the reserved1 bit through `Frame::rsv1`, `set_rsv1` and `is_masked` and accepts it on reads only through `WebSocketRead::set_allow_rsv1`, so an extension such as permessage-deflate can read and write compressed frames while reserved2 and reserved3 stay rejected. h12tiny-web adds the generic `websocket-client` opening handshake: `WebSocketClientHandshake` writes the exact request head from the target, authority, Origin, User-Agent, Accept-Encoding, Accept-Language, subprotocols, caller headers and extension offer, and `WebSocketClientRequest::connect` validates the 101 response over a non-Send stream before returning the framed connection, while `connect_raw` preserves individual frames for extension processing; `connect_websocket` keeps its hyper-based behavior. laputa-h2-futures-lite writes a request's pseudo-headers as `:method, :authority, :scheme, :path`, Chromium's order, keeps a header string's literal representation unless Huffman is strictly shorter as Chromium's HPACK encoder does, and `frame::decode_headers` decodes a HEADERS payload's HPACK block, skipping its priority prefix and padding, into the fields in wire order. It reports peer EOF as `UnexpectedEof` on pending responses and client readiness. Its receive stream exposes per-stream byte counts for final header-block frames and DATA frame headers plus unpadded payload.

The snapshot contains the Smolith runtime crates, h12tiny-core, h12tiny-client, h12tiny-client-normalize, h12tiny-web, h12tiny-util and h12tiny-server with their licenses, laputa-fastwebsockets-futures-lite without its fuzz, CI and toolchain files, laputa-h2-futures-lite's manifest, license, readme and sources without its tests, fuzz, CI and toolchain files, and laputa-hyper-futures-lite's manifest, license, readme, sources and tests; every file is byte-identical to its crate's pushed commit listed above, and the h12tiny-client crates are unchanged at origin/main 1779ea9783491e26b70effc3ea72a22c4ba8232a. h12tiny-client supplies the `TcpDialer`, `Resolver` and `ConnectorBuilder` seams that `crates/socks-egress` plugs into, built with its `http1` feature only. laputa-h2-futures-lite is the HTTP/2 client and server engine that `crates/h2-client` runs the Chromium connection profile on; it writes a request's `ext::Priority` into the first HEADERS frame's RFC 7540 section 6.3 payload. h12tiny-web is built with its `websocket-client` feature for the websocket box; h12tiny-server remains only so h12tiny-web's optional upgrade dependency resolves. Its workspace lists only those crates and the workspace dependencies they resolve; the Rustls, futures-rustls and h12tiny-tls-system entries exist only so h12tiny-client's optional `tls` dependencies resolve, which this workspace does not enable.

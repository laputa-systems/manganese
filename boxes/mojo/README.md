# Mojo wire format

This box works at the boundary where an ipcz parcel becomes a Mojo bindings
message. The source oracle links the pinned Chromium 156 C++ bindings and the
generated validators. The candidate starts from the layout and versioning of
Chromium's Rust `mojo/public/rust/mojom_value_parser/message_header.rs`. It
ports the C++ checks for version 0, forward-sized headers, flag compatibility,
relative pointers and associated interface IDs. The Chromium license for the
ported layout is [included with the crate](../../crates/mojo/LICENSE.chromium).
Chromium's GN Rust transport layers depend on Mojo Core and bindings glue, so
the candidate uses the existing services transport boundary and adds no Cargo
dependencies.

## Consumer API

- The process host can pass a complete parcel payload to `Message::decode`,
  route on `header()`, and retain the borrowed `wire_bytes()` for forwarding.
  `OutgoingHeader::encode` writes a version 3 envelope using explicit request,
  trace and timestamp fields, a serialized payload and associated interface IDs.
- The compositor transport can use `viz::FrameSinkRequest::decode` for
  SetParams, SetNeedsBeginFrame, DidNotProduceFrame and
  NotifyNewLocalSurfaceIdExpectedWhilePaused, and `viz::begin_frame_paused`
  for the CompositorFrameSinkClient pause notification. Callers select the
  decoder for their endpoint. `Message::payload` exposes other wire payloads
  for schema-specific decoders.
- A network endpoint can decode the interface-control Run request and response
  with `control::Run::decode`. `Message::validator` validates ordered struct,
  pointer, fixed-width array and handle claims for a caller-supplied schema.
  `HandleClaims` checks ordinary and associated index spaces independently.
  The caller owns descriptors, endpoints and disconnect policy.

Envelope validation covers versions 0 through 3 and the minimum size of future
versions. The source validator allows unknown flag bits and supports trailing
fields on future structs. Envelope acceptance leaves method-specific payload
validation to the receiving endpoint. Version 3 serialization takes an
eight-byte-aligned nonempty payload. The encoder preserves payload and ID
order and supplies the required ID-array padding.

This box covers the bindings seam. Full CompositorFrame content and resource
validation, a general Mojo IDL generator, descriptor ownership and lifecycle
through service integrations, and consumer assembly qualification remain open.

## Proof and reproduction

The pinned collections include captured renderer-to-Viz SetParams and
DidNotProduceFrame requests, network startup parcels, and HTTPS FollowRedirect,
OnReceiveRedirect and OnReceiveResponse messages. Seen and holdout use fresh
frozen Chromium runs with separate trace identities. The renderer capture
matches an inline ipcz send to a real Viz dispatch by message ordinal, trace
nonce and dispatched byte count after a live CDP screenshot. The network probe
ties both redirect directions to a single CDP document request and checks the
TLS response against the request and controlled HTTPS peer. The acceptance
anchor recaptures these observations, checks the candidate and C++ outputs
against each other, requires byte-identical version 3 reserialization, and
requires rejection after invalidating a Viz payload header.

On Threadripper with the populated production GN volume and pinned builder:

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR/mojo"
flock /tmp/stuff-build-slot-1.lock make mojo-harness
make mojo-record
make box BOX=mojo
make accept BOX=mojo
```

`make mojo-record` restores the exact indexed inputs and outputs from the
artifact store. To replace the corpus from independent frozen runs, use empty
capture scratch, then run `python3 -B oracle/harness/mojo/capture.py` followed
by `python3 -B oracle/harness/mojo/record.py record`. The recorder uses the C++
harness to produce every expected output, and updates the Mojo rows in
`goldens.lock` atomically. The pinned blobs are published under
`manganese/goldens:2026-12-12-mojo-v1` and remain reproducible after the
individual browser profiles and traces are discarded. A new corpus uses a new
tag with `python3 -B oracle/harness/mojo/record.py publish TAG`.

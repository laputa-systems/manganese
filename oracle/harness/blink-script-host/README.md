# Prepare the Blink script probe

The script probe requires a live `WebLocalFrame` and its owning `WebAgentGroupScheduler`. The frame,
scheduler and Rust capture must remain alive on the calling thread until the probe returns. The
probe obtains the scheduler's existing isolate and executes in the frame's main world. It creates no
isolate or context.

The caller must enable JavaScript and navigate the frame to a document containing
`<p id="proof">Blink document</p>`. The probe changes that element through JavaScript, delivers the
immediate value to the synchronous Rust callback, runs the main world's microtask checkpoint, and
checks a thrown exception in that context, and reads the `MutationObserver` result after recovery. The Rust capture copies each bounded byte sequence and does
not retain the V8 buffer. `Capture::valid()` requires both expected values exactly once. The caller
checks the probe status, both Rust observations and the DOM text before reporting success.
The [document host](../blink-embed/README.md) runs these checks against a committed frame.

From the repository root, compile the C++ probe against the pinned production source-oracle volume
and builder:

```sh
docker run --rm --network none --memory=2g --memory-swap=2g --cpus=1 \
  --tmpfs /tmp:rw,exec,size=256m,mode=1777 \
  --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly \
  --mount "type=bind,src=$PWD,dst=/lane,readonly" --env TMPDIR=/tmp \
  --entrypoint python3 \
  sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 \
  -B /lane/oracle/harness/blink-script-host/compile.py \
  --gn-output /work/out/chromium-wayland-release \
  --cxx /opt/chromium-llvm/bin/clang++ --output /tmp/blink-script-probe.o
```

The compiler reads the production Blink GN flags after checking their digest. The object remains in
the container's tmpfs and is removed on exit. The Rust callback has been checked separately with a
`no_std` object and bounded-copy tests. The document host linked this probe against the retained production
objects. Both direct execution and explicit musl-loader invocation passed the DOM, exception
recovery and observer checks. Engine shutdown is qualified only to one-shot process exit.

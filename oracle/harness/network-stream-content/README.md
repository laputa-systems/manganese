# Network stream resource content witness

Run the pinned Hydrogen browser on Linux x86-64:

```sh
python3 -B oracle/harness/network-stream-content/witness.py /path/to/browser/chrome
```

A loopback HTTP/1.1 origin sends an identity-coded document in three explicitly released phases. The witness checks exact bytes across arbitrarily divided `Network.dataReceived` events and does not rely on socket chunk boundaries. Each attached session explicitly enables Network.

On the pinned browser, an unknown request returns error -32602 with `Request with the provided ID does not exists`. Before body bytes arrive, streaming returns empty `bufferedData`. Before streaming is enabled, data events contain lengths but no `data`; after it is enabled, events contain base64 data, with decoded byte length equal to `dataLength` and `encodedDataLength` zero in this fixture. Calling the command repeatedly returns all bytes buffered so far, including bytes previously delivered in stream events. A successful completed request returns -32602 with `Request with the provided ID has already finished loading`. A deliberately truncated response emits `Network.loadingFailed` with `net::ERR_CONTENT_LENGTH_MISMATCH` and leaves the received bytes available via the command.

For two Network-enabled sessions attached to the same target, enabling streaming in one does not add `data` to the other session's events. The second session can independently enable streaming and receives its own later `data` events. This witness covers these controlled document responses only; it does not cover compressed bodies, other resource types, redirects or buffer eviction.

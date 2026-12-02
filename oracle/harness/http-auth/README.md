# HTTP Basic witness

Run on Linux x86-64 with the pinned Hydrogen archive unpacked and its library path set:

```
LD_LIBRARY_PATH="$BROWSER/lib" python3 -B oracle/harness/http-auth/witness.py "$BROWSER/chrome"
```

The loopback origins return `401` with `WWW-Authenticate: bAsIc realm="witness realm"`. The witness checks the Document's `Fetch.requestPaused`, continuation, and `Fetch.authRequired` event, including shared request and frame identifiers. With Network enabled, the pause also contains a `networkId`; the authentication event does not. With supplied ASCII credentials, the origin observes `Authorization: Basic dXNlcjpwYXNz` on a retry without a second pause. A different port starts unauthenticated and challenges separately. `CancelAuth` and `Default` each complete without a retry. The witness uses synthetic credentials; it does not qualify other schemes, non-ASCII credential encoding, credential persistence, or authentication scope beyond the two ports.

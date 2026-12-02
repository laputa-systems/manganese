# Combined HTTP authentication witness

Run against the pinned Hydrogen browser on Linux x86-64:

```sh
LD_LIBRARY_PATH="$BROWSER/lib" python3 -B oracle/harness/http-auth-combined/witness.py "$BROWSER/chrome"
```

Controlled loopback origins offer Basic and Digest in both orders within one field, quoted commas, an empty Digest nonce, and unsupported token68. The witness checks the challenge presented by `Fetch.authRequired` and verifies the authorization sent on the retry. It also checks fallback to Basic when invalid Digest and Basic use separate fields. Hydrogen considers only the first scheme in a combined field; an invalid or unsupported first scheme does not fall back to a later scheme in that field. The witness does not cover proxy authentication or credential reuse.

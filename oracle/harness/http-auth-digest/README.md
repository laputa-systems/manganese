# HTTP Digest witness

Run against the pinned Hydrogen browser on Linux x86-64:

```sh
LD_LIBRARY_PATH="$BROWSER/lib" python3 -B oracle/harness/http-auth-digest/witness.py "$BROWSER/chrome"
```

Separate synthetic loopback origins offer MD5 and SHA-256 Digest, Basic together with Digest, and Digest with only the unsupported `auth-int` qop. The witness supplies synthetic credentials through `Fetch.authRequired`, checks the selected scheme and verifies the browser's response hash using its actual nonce count and client nonce. The `auth-int` offer produces an older response without qop. The cases do not cover credential caching, proxy authentication, or multiple schemes in one header.

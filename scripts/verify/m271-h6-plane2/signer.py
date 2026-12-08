"""Signed client for plane 2 in the m271 simulation (stands in for query-router).

usage: signer.py METHOD PATH [--unsigned] < body
Prints the HTTP status on the first line, then the response body.
Signs exactly like data-plane-pool/src/service_auth.rs (golden vector below).
"""

import hashlib
import hmac
import os
import sys
import time
import urllib.error
import urllib.request


def sign(key: str, method: str, path: str, body: bytes, ts: int) -> str:
    digest = hashlib.sha256(body).hexdigest()
    msg = f"{ts}\n{method.upper()}\n{path}\n{digest}".encode()
    mac = hmac.new(key.encode(), msg, hashlib.sha256).hexdigest()
    return f"v1.{ts}.{mac}"


GOLDEN = (
    "v1.1700000000.b2e684210cc7e80998388c89afe88d2fbd4fd9a7492289724f7fd3f15075189e"
)
assert (
    sign("test-token", "POST", "/v1/keys/verify", b'{"key":"abc"}', 1_700_000_000)
    == GOLDEN
)


def main() -> int:
    method, path = sys.argv[1], sys.argv[2]
    unsigned = "--unsigned" in sys.argv[3:]
    body = sys.stdin.buffer.read() if method != "GET" else b""
    base = os.environ.get("DP2_URL", "http://data-plane-external:4011")
    req = urllib.request.Request(base + path, data=body or None, method=method)
    req.add_header("content-type", "application/json")
    if not unsigned:
        req.add_header(
            "x-service-auth",
            sign(os.environ["DP2_KEY"], method, path, body, int(time.time())),
        )
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            status, text = resp.status, resp.read()
    except urllib.error.HTTPError as err:
        status, text = err.code, err.read()
    except OSError as err:
        status, text = 0, str(err).encode()
    print(status)
    print(text.decode(errors="replace")[:400])
    return 0


if __name__ == "__main__":
    sys.exit(main())

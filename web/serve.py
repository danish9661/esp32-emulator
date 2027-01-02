#!/usr/bin/env python3
"""serve.py — tiny no-cache static server for the standalone web/ workbench.

Usage:
    python3 serve.py [port] [--host 127.0.0.1]

Serves this directory (web/) so that /run.html, /mosaico.html, /emu.js and
/wasm/worker.js resolve exactly as the pages expect. Every response carries
no-cache headers: firmware manifests and the 10 MB wasm module are rebuilt
during development and a stale copy is worse than a re-download.

The Rust emulator is NOT built or invoked here; this only serves files.
"""
from __future__ import annotations

import argparse
import functools
import http.server
import os
import socketserver
import sys
from pathlib import Path

WEB_ROOT = Path(__file__).resolve().parent


class NoCacheHandler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(WEB_ROOT), **kwargs)

    def end_headers(self):
        # no-store keeps the wasm/module + manifests fresh during development;
        # must be set before the default headers are finalized.
        self.send_header("Cache-Control", "no-store, no-cache, must-revalidate, max-age=0")
        self.send_header("Pragma", "no-cache")
        self.send_header("Expires", "0")
        # Module workers and fetch() from file:// are not used, but these make
        # local debugging in cross-origin embeds predictable.
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        super().end_headers()

    def guess_type(self, path: str) -> str:
        if path.endswith(".wasm"):
            return "application/wasm"
        if path.endswith(".mjs"):
            return "text/javascript; charset=utf-8"
        if path.endswith(".js"):
            return "text/javascript; charset=utf-8"
        if path.endswith(".json"):
            return "application/json; charset=utf-8"
        return super().guess_type(path)

    def log_message(self, fmt: str, *args) -> None:
        # Compact one-line access log to stderr, as http.server does by default.
        sys.stderr.write("%s - - %s\n" % (self.address_string(), fmt % args))


class ReusableTCPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    allow_reuse_address = True
    daemon_threads = True


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Serve the esp32sim web/ workbench with no-cache headers.")
    ap.add_argument("port", nargs="?", type=int, default=8790, help="TCP port (default 8790)")
    ap.add_argument("--host", default="127.0.0.1", help="bind address (default 127.0.0.1; use 0.0.0.0 for LAN)")
    args = ap.parse_args(argv)

    handler = functools.partial(NoCacheHandler)
    try:
        httpd = ReusableTCPServer((args.host, args.port), handler)
    except OSError as e:
        print(f"error: cannot bind {args.host}:{args.port}: {e}", file=sys.stderr)
        return 1

    url = f"http://{args.host if args.host != '0.0.0.0' else '127.0.0.1'}:{args.port}/run.html"
    print(f"esp32sim web/ serving {WEB_ROOT}")
    print(f"  workbench : {url}?wasm&fw=hello")
    print(f"  mosaico   : http://127.0.0.1:{args.port}/mosaico.html")
    print("  (Ctrl+C to stop)")
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        print("\nstopping…")
    finally:
        httpd.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

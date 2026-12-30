#!/usr/bin/env python3
"""Minimal recording HTTP proxy for real-provider acceptance tests.

Listens on 127.0.0.1:<random>, forwards POST requests to MSM_PROXY_UPSTREAM
(https://host[:port]) preserving the request path, streams the response back,
and appends each request/response pair (no auth headers) to MSM_PROXY_LOG.
"""
import http.client
import http.server
import json
import os
import ssl
import sys
import threading
import urllib.parse

UPSTREAM = urllib.parse.urlparse(os.environ["MSM_PROXY_UPSTREAM"])
LOG_PATH = os.environ["MSM_PROXY_LOG"]
LOCK = threading.Lock()


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        pass

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        headers = {}
        if self.headers.get("Authorization"):
            headers["Authorization"] = self.headers["Authorization"]
        if self.headers.get("Content-Type"):
            headers["Content-Type"] = self.headers["Content-Type"]
        host = UPSTREAM.hostname
        port = UPSTREAM.port or (443 if UPSTREAM.scheme == "https" else 80)
        conn_cls = http.client.HTTPSConnection if UPSTREAM.scheme == "https" else http.client.HTTPConnection
        conn = conn_cls(host, port, timeout=600, context=ssl.create_default_context())
        target = self.path
        try:
            conn.request("POST", target, body=body, headers=headers)
            response = conn.getresponse()
        except Exception as error:  # noqa: BLE001
            with LOCK:
                with open(LOG_PATH, "a", encoding="utf-8") as log:
                    log.write(json.dumps({
                        "path": target,
                        "request": body.decode("utf-8", "replace"),
                        "proxy_error": str(error),
                    }) + "\n")
            self.send_response(502)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        chunks = []
        self.send_response(response.status)
        content_type = response.getheader("Content-Type", "application/json")
        self.send_header("Content-Type", content_type)
        self.send_header("Connection", "close")
        self.end_headers()
        while True:
            chunk = response.read(4096)
            if not chunk:
                break
            chunks.append(chunk)
            try:
                self.wfile.write(chunk)
                self.wfile.flush()
            except OSError:
                break
        conn.close()
        payload = b"".join(chunks)
        with LOCK:
            with open(LOG_PATH, "a", encoding="utf-8") as log:
                log.write(json.dumps({
                    "path": target,
                    "status": response.status,
                    "request": body.decode("utf-8", "replace"),
                    "response": payload.decode("utf-8", "replace"),
                }) + "\n")


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    print(server.server_address[1], flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()

"""Loopback-only HTTP fixtures for the isolated mpv reader."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import re
import threading


@contextmanager
def serve(media, fault, *, fault_at=2):
    data = media.read_bytes()
    requests = []
    errors = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            block = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
            if not block or self.path != "/video?sig=a%2Fb%2Bc&v=1&v=2":
                errors.append("Malformed target or range")
                self.send_error(400)
                return
            start, end = map(int, block.groups())
            end = min(len(data) - 1, end)
            if (start > end or end - start >= (262144 if requests else 65536) or start % 65536
                    or self.headers.get("If-Range") != ('"v1"' if requests else None)
                    or self.headers.get("Accept-Encoding") != "identity"):
                errors.append("Unbounded or unguarded request")
                self.send_error(400)
                return
            requests.append((start, end))
            mode = fault if len(requests) == fault_at else "ok"
            if fault == "repeated_drop" and len(requests) >= fault_at:
                mode = "drop"
            if mode.isdigit():
                self.send_response(int(mode))
                if mode == "302":
                    self.send_header("Location", "/never")
                if mode in {"429", "503"}:
                    self.send_header("Retry-After", "30")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            body = data[start:end+1]
            self.send_response(200 if mode == "ignore" else 206)
            self.send_header("Content-Length", str(len(body) + (mode == "length")))
            self.send_header("Content-Range",
                             f"bytes {start + (mode == 'offset')}-{end}/{len(data) + (mode == 'total')}")
            if mode != "missing":
                self.send_header("ETag", {"weak": 'W/"v1"', "changed": '"v2"'}.get(mode, '"v1"'))
            if mode == "duplicate":
                self.send_header("ETag", '"v1"')
            if mode == "encoded":
                self.send_header("Content-Encoding", "gzip")
            self.end_headers()
            try:
                self.wfile.write(body[:len(body)//2] if mode == "drop" else body)
            except (BrokenPipeError, ConnectionResetError):
                pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        task = threading.Thread(target=server.serve_forever, args=(0.03,), daemon=True)
        task.start()
        try:
            yield server.server_port, requests
        finally:
            server.shutdown()
            task.join()
        if errors:
            raise RuntimeError(errors)

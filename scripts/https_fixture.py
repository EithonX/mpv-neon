"""A loopback-only CONNECT proxy for real TLS provider journey tests."""
import socketserver
import subprocess


def certificate(root, hosts):
    ca = root / "ca.pem"
    cert = root / "server.pem"
    key = root / "server.key"
    for command in [
        ["req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=Neon fixture CA", "-addext", "basicConstraints=critical,CA:TRUE",
         "-keyout", str(root / "ca.key"), "-out", str(ca)],
        ["req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=Neon fixture",
         "-keyout", str(key), "-out", str(root / "server.csr")],
    ]:
        subprocess.run(["openssl", *command], check=True, capture_output=True, timeout=15)
    ext = root / "extensions.cnf"
    ext.write_text("basicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n"
                   + "subjectAltName=" + ",".join(f"DNS:{host}" for host in hosts) + "\n")
    subprocess.run(["openssl", "x509", "-req", "-in", str(root / "server.csr"), "-CA", str(ca),
                    "-CAkey", str(root / "ca.key"), "-CAcreateserial", "-days", "1",
                    "-extfile", str(ext), "-out", str(cert)], check=True, capture_output=True, timeout=15)
    return ca, cert, key


class ProviderProxy(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, tls, responses):
        self.tls, self.responses, self.seen, self.unexpected = tls, responses, [], []
        self.hosts = {host for host, _ in responses}
        super().__init__(("127.0.0.1", 0), Handler)


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(5)
        line = self.rfile.readline(4096).decode("ascii").strip().split()
        if len(line) != 3 or line[0] != "CONNECT" or line[1] not in {h + ":443" for h in self.server.hosts}:
            self.server.unexpected.append("Unexpected CONNECT")
            return
        host = line[1].split(":")[0]
        while self.rfile.readline(8192).strip():
            pass
        self.wfile.write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        self.wfile.flush()
        with self.server.tls.wrap_socket(self.request, server_side=True) as stream:
            with stream.makefile("rb") as request:
                line = request.readline(4096).decode("ascii").strip().split()
                if len(line) != 3 or line[0] not in {"GET", "POST"}:
                    self.server.unexpected.append("Unexpected fixture HTTP request")
                    return
                headers = {}
                while raw := request.readline(8192).strip():
                    name, _, value = raw.decode("ascii").partition(":")
                    headers[name.lower()] = value.strip()
                size = int(headers.get("content-length", "0"))
                if not 0 <= size <= 1024 * 1024 or "transfer-encoding" in headers:
                    self.server.unexpected.append("Unexpected fixture request body")
                    return
                body = request.read(size)
                key = (host, line[1])
                self.server.seen.append(key)
                response = self.server.responses.get(key)
                if response is None:
                    self.server.unexpected.append(key)
                    status, payload = 404, b"fixture route unavailable"
                elif callable(response):
                    try:
                        status, payload = response(line[0], headers, body)
                    except AssertionError:
                        self.server.unexpected.append("Unexpected fixture request parameters")
                        status, payload = 400, b"fixture assertion failed"
                elif line[0] == "GET":
                    status, payload = response
                else:
                    self.server.unexpected.append("Unexpected fixture request method")
                    status, payload = 405, b"incorrect fixture method"
                stream.sendall(f"HTTP/1.1 {status} Fixture\r\nContent-Length: {len(payload)}\r\n"
                               "Connection: close\r\n\r\n".encode() + payload)

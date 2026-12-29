"""One loopback-only iClass session. Lose the submission response on purpose."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import ssl
from urllib.parse import parse_qs, urlsplit

TOKEN = "01234567-89ab-cdef-0123-456789abcdef.node1"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def reply(self, **fields):
        body = json.dumps({"STATUS": "0", **fields}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        path = urlsplit(self.path).path
        if path == "/app/user/login.action":
            form = parse_qs(data.decode())
            assert form["phone"] == ["fixture"] and form["password"] == ["A+B & C"]
            self.reply(result={"id": "12345", "sessionId": TOKEN})
        else:
            assert path == "/app/common/get_timestamp.do"
            self.reply(timestamp=1774405503000)

    def do_GET(self):
        url = urlsplit(self.path)
        params = parse_qs(url.query)
        assert self.headers["sessionId"] == TOKEN and params["id"] == ["12345"]
        if url.path == "/app/course/get_stu_course_sched.action":
            assert params["dateStr"] == ["20260325"]
            self.reply(result=[dict(id="7", classBeginTime="2026-03-25 10:25:00",
                                    classEndTime="2026-03-25 11:10:00",
                                    signStatus=str(int(self.server.signed)))])
        else:
            assert url.path == "/app/course/stu_scan_sign.action"
            assert params["courseSchedId"] == ["7"] and not self.server.signed
            assert params["timestamp"] == ["1774405500000"]
            self.server.signed = True
            self.close_connection = True


context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("leaf.pem", "leaf.key")
with HTTPServer(("127.0.0.1", 0), Handler) as server:
    server.signed = False
    server.socket = context.wrap_socket(server.socket, server_side=True)
    print(server.server_port, flush=True)
    server.serve_forever()

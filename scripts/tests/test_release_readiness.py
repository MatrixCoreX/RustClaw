import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading
import unittest


SCRIPTS = Path(__file__).resolve().parents[1]
COMMIT = "a" * 40


class ReleaseReadinessTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "configs").mkdir()
        (self.root / "configs/config.toml").write_text('[database]\nsqlite_path = "runtime.db"\n')
        with contextlib.closing(sqlite3.connect(self.root / "runtime.db")) as db:
            db.execute("CREATE TABLE auth_keys(user_key, role, enabled)")
            db.execute("INSERT INTO auth_keys VALUES('fixture-key','admin',1)")
            db.commit()
        self.index = b'<script type="module" src="/assets/app.js"></script>'
        self.dist = self.root / "UI/dist"
        (self.dist / "assets").mkdir(parents=True)
        (self.dist / "index.html").write_bytes(self.index)
        (self.dist / ".agent-ui-source-commit").write_text(COMMIT)
        (self.dist / "assets/app.js").write_bytes(b"export {}")
        self.revision = COMMIT
        self.served_index = self.index
        self.session_status = 200
        self.session_body = b'{"ok":true,"data":{"logged_in":false}}'
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                if self.path.startswith("/v1/") and self.headers.get("X-Agent-Key") != "fixture-key":
                    self.send_error(401)
                    return
                payload = {
                    "/": fixture.served_index,
                    "/assets/app.js": b"export {}",
                    "/webd/session": fixture.session_body,
                    "/v1/health": b'{"ok":true,"data":{}}',
                    "/v1/system/host-summary": json.dumps({
                        "ok": True, "data": {"version": {"build_revision": fixture.revision}},
                    }).encode(),
                }.get(self.path)
                if payload is None:
                    self.send_error(404)
                    return
                self.send_response(fixture.session_status if self.path == "/webd/session" else 200)
                self.end_headers()
                self.wfile.write(payload)

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.listener = f"127.0.0.1:{server.server_port}"

    def run_probe(self, action, *arguments):
        return subprocess.run([
            sys.executable, str(SCRIPTS / "release_readiness.py"), action, "--root", str(self.root),
            "--package", str(self.root), "--commit", COMMIT, "--timeout", "1", *arguments,
        ], env={**os.environ, "APP_CONFIG_PATH": "", "APP_INTERNAL_LISTEN": self.listener,
                "APP_RELEASE_UI_CHECK_URL": f"http://{self.listener}/"}, capture_output=True, text=True)

    def test_expected_runtime_and_served_ui_must_both_match(self):
        self.assertIn("release_readiness=verified", self.run_probe("verify", "--epoch", "0").stdout)
        self.revision = "b" * 40
        failure = self.run_probe("verify", "--epoch", "0")
        self.assertEqual(failure.returncode, 1)
        self.assertIn("release_readiness_build_revision_mismatch", failure.stderr)
        self.served_index = b"<html>stale UI</html>"
        self.assertIn("release_readiness_served_ui_mismatch", self.run_probe("verify", "--epoch", "0").stderr)

    def test_unsupported_database_epoch_blocks_activation_and_rollback(self):
        self.assertEqual(self.run_probe("preflight").stdout.strip(), "0")
        with contextlib.closing(sqlite3.connect(self.root / "runtime.db")) as db:
            db.execute("PRAGMA user_version=1")
        self.assertIn("release_readiness_database_epoch_incompatible", self.run_probe("preflight").stderr)
        self.assertIn("release_readiness_database_epoch_changed", self.run_probe("schema", "--epoch", "0").stderr)

    def test_a_current_ui_and_runtime_do_not_hide_a_failing_session_route(self):
        self.session_status = 502
        failure = self.run_probe("verify", "--epoch", "0")
        self.assertEqual(failure.returncode, 1)
        self.assertIn("release_readiness_web_session_unavailable", failure.stderr)
        self.session_status = 200
        self.session_body = self.index
        failure = self.run_probe("verify", "--epoch", "0")
        self.assertEqual(failure.returncode, 1)
        self.assertIn("release_readiness_web_session_invalid", failure.stderr)

    def test_diagnosis_distinguishes_backend_from_a_broken_web_proxy(self):
        config = self.root / "configs/config.toml"
        config.write_text(config.read_text() + f'\n[webd]\nenabled = true\nlisten = "{self.listener}"\n')
        self.session_status = 502
        failure = self.run_probe("diagnose")
        self.assertEqual(failure.returncode, 1)
        self.assertEqual(json.loads(failure.stdout), {
            "runtime": "healthy",
            "web_proxy": "release_readiness_web_session_unavailable",
            "browser_entry": "release_readiness_web_session_unavailable",
        })
        refusal = self.run_probe("recover-web")
        self.assertEqual(refusal.returncode, 1)
        self.assertIn("release_readiness_web_port_in_use", refusal.stderr)
        self.session_status = 200
        self.assertIn("web_proxy=already_healthy", self.run_probe("recover-web").stdout)


if __name__ == "__main__":
    unittest.main()

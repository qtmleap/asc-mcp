"""Tests for mcp-stdio-proxy.py against a fake `docker` command.

Run: python3 script/docker/mcp_stdio_proxy_test.py
"""
import importlib.util
import io
import itertools
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
PROXY = os.path.join(HERE, "mcp-stdio-proxy.py")
spec = importlib.util.spec_from_file_location("proxy", PROXY)
proxy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proxy)

# `docker exec -i CONTAINER asc-mcp ...`, with $FAKE_ROOT standing in for the
# container's filesystem. `serve` answers tools/call with what it can see there.
FAKE_DOCKER = r'''
import json, os, shutil, sys, time
root = os.environ["FAKE_ROOT"]
assert sys.argv[1:5] == ["exec", "-i", "box", "/usr/local/bin/asc-mcp"], sys.argv
command, rest = sys.argv[5], sys.argv[7:]
stage = lambda: os.path.join(root, "tmp", "asc-stage-" + rest[0])
def hold(gate):
    deadline = time.monotonic() + 60
    while not os.path.exists(os.path.join(root, gate)):
        if not os.path.isdir(root) or time.monotonic() > deadline:
            sys.exit("gate never opened")
        time.sleep(0.02)
if command == "stage-file":
    if os.environ.get("FAKE_FULL"):
        sys.exit("cannot write the staged file: No space left on device")
    os.makedirs(stage())
    if rest[2].startswith("held"):
        hold("never")
    time.sleep(float(os.environ.get("FAKE_STAGE_DELAY", "0")))
    data = sys.stdin.buffer.read()
    assert len(data) == int(rest[1])
    with open(os.path.join(stage(), rest[2]), "wb") as file:
        file.write(data)
elif command == "unstage-file":
    if os.environ.get("FAKE_HOLD_UNSTAGE"):
        hold("release")
    shutil.rmtree(stage(), ignore_errors=True)
elif command == "serve":
    for line in sys.stdin:
        with open(os.path.join(root, "received"), "a") as log:
            log.write(line)
        message = json.loads(line)
        arguments = message.get("params", {}).get("arguments", {})
        if "id" not in message or arguments.get("hang"):
            continue
        path, seen = arguments.get("file_path"), None
        if path and os.path.isfile(root + path):
            with open(root + path) as file:
                seen = file.read()
        print(json.dumps({"jsonrpc": "2.0", "id": message["id"],
                          "result": {"path": path, "seen": seen}}), flush=True)
'''


class Session:
    def __init__(self, case, **env):
        self.root = os.path.join(case.dir, "container")
        env = dict(os.environ, HOME=case.home, FAKE_ROOT=self.root, **env)
        env["PATH"] = os.path.join(case.dir, "bin") + os.pathsep + env["PATH"]
        env.pop("ASC_MCP_CONFIG_DIR", None)
        self.process = subprocess.Popen(
            [sys.executable, "-I", PROXY, "box"],
            env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        case.addCleanup(self.stop)

    def stop(self):
        if self.process.poll() is None:
            self.process.kill()
        self.process.communicate()

    def raw(self, data):
        self.process.stdin.write(data)
        self.process.stdin.flush()

    def send(self, message):
        self.raw(json.dumps(message).encode() + b"\n")

    def call(self, request_id, path, name="upload_build", **arguments):
        arguments["file_path"] = path
        self.send({"jsonrpc": "2.0", "id": request_id, "method": "tools/call",
                   "params": {"name": name, "arguments": arguments}})

    def read(self):
        watchdog = threading.Timer(15, self.process.kill)  # Fail instead of hanging.
        watchdog.start()
        try:
            line = self.process.stdout.readline()
        finally:
            watchdog.cancel()
        assert line, "no answer from the bridge"
        return json.loads(line)

    def cancel(self, request_id):
        self.send({"method": "notifications/cancelled", "params": {"requestId": request_id}})

    def release_unstage(self):
        with open(os.path.join(self.root, "release"), "w"):
            pass

    def stages(self):
        return os.listdir(os.path.join(self.root, "tmp"))

    def received(self):
        try:
            with open(os.path.join(self.root, "received")) as file:
                return [json.loads(line) for line in file]
        except FileNotFoundError:
            return []

    def wait(self, condition):
        deadline = time.monotonic() + 15
        while not condition():
            if time.monotonic() > deadline:
                raise AssertionError("timed out")
            time.sleep(0.02)

    def finish(self):
        """Closes stdin; returns the remaining output."""
        output, errors = self.process.communicate(timeout=20)
        assert self.process.returncode == 0, errors
        return [json.loads(line) for line in output.splitlines()]


class ProxyTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = os.path.realpath(directory.name)
        self.home = os.path.join(self.dir, "home")
        self.config = os.path.join(self.home, ".config", "asc-mcp")
        for path in ("bin", "container/tmp"):
            os.makedirs(os.path.join(self.dir, path))
        os.makedirs(os.path.join(self.config, "credentials"))
        docker = os.path.join(self.dir, "bin", "docker")
        with open(docker, "w") as file:
            file.write("#!" + sys.executable + "\n" + FAKE_DOCKER)
        os.chmod(docker, 0o755)
        self.ipa = self.file("My App.ipa", "artifact")

    def file(self, name, content):
        path = os.path.join(self.dir, name)
        with open(path, "w") as file:
            file.write(content)
        return path

    def test_file_is_staged_rewritten_and_removed_after_the_answer(self):
        session = Session(self)
        for request_id in (1, "one"):
            session.call(request_id, self.ipa, app_id="100", big=12345678901234567890)
            answer = session.read()
            self.assertEqual(answer["id"], request_id)
            self.assertEqual(answer["result"]["seen"], "artifact")
            self.assertRegex(
                answer["result"]["path"], r"^/tmp/asc-stage-[0-9a-f]{32}/My App\.ipa$")
            session.wait(lambda: not session.stages())
        sent = session.received()[0]["params"]["arguments"]
        self.assertEqual((sent["app_id"], sent["big"]), ("100", 12345678901234567890))
        with open(self.ipa) as file:
            self.assertEqual(file.read(), "artifact")

    def test_other_messages_pass_byte_for_byte(self):
        session = Session(self)
        lines = [
            b'{"id":1, "jsonrpc":"2.0","method":"tools/list"}\n',
            b'{"id":2,"method":"tools/call","params":{"name":"list_apps","arguments":{}} }\n',
            b'{"id":3,"method":"tools/call","params":{"arguments":{"file_path":"/no/such.ipa"}}}\n',
            b'{"method":"notifications/initialized"}\n',
        ]
        session.raw(b"".join(lines))
        self.assertEqual([session.read()["id"] for _ in range(3)], [1, 2, 3])
        session.finish()
        with open(os.path.join(session.root, "received"), "rb") as file:
            self.assertEqual(file.read(), b"".join(lines))

    def test_tools_that_write_to_file_path_are_not_staged(self):
        session = Session(self)
        for name in proxy.WRITERS:
            session.call(1, self.ipa, name)
            self.assertEqual(session.read()["result"], {"path": self.ipa, "seen": None})

    def test_unsafe_files_are_refused_without_reaching_the_server(self):
        key = os.path.join(self.config, "credentials", "AuthKey.p8")
        with open(key, "w") as file:
            file.write("secret")
        paths = {name: os.path.join(self.dir, name) for name in ("link", "hard.ipa", "fifo", "dir")}
        os.symlink(self.ipa, paths["link"])
        os.link(key, paths["hard.ipa"])
        os.mkfifo(paths["fifo"])
        os.symlink(self.config, paths["dir"])
        session = Session(self)
        for path, reason in [
            (paths["link"], "symlink"),
            (paths["fifo"], "regular file"),
            (self.dir, "regular file"),
            (key, "credential"),
            (paths["hard.ipa"], "credential"),
            (os.path.join(paths["dir"], "credentials", "AuthKey.p8"), "credential"),
            (os.path.join(self.dir, "home/../home/.config/asc-mcp/credentials/AuthKey.p8"),
             "credential"),
        ]:
            session.call(7, path)
            answer = session.read()
            self.assertEqual((answer["id"], answer["result"]["isError"]), (7, True))
            self.assertIn(reason, answer["result"]["content"][0]["text"], path)
        self.assertEqual((session.received(), session.stages()), ([], []))

    def test_a_failed_copy_is_reported_and_not_forwarded(self):
        session = Session(self, FAKE_FULL="1")
        session.call(1, self.ipa)
        self.assertIn("No space left", session.read()["result"]["content"][0]["text"])
        self.assertEqual(session.received(), [])

    def test_cancelling_an_unanswered_call_removes_its_copy(self):
        session = Session(self)
        session.call(1, self.ipa, hang=True)
        session.wait(session.received)
        self.assertEqual(len(session.stages()), 1)
        session.call(1, self.ipa)  # The first call still owns this ID.
        self.assertEqual(session.read()["error"]["code"], -32600)
        self.assertEqual(len(session.stages()), 1)
        session.send({"method": "notifications/cancelled", "params": {"requestId": 1}})
        session.wait(lambda: not session.stages())
        session.wait(lambda: len(session.received()) == 2)

    def test_a_slow_copy_blocks_nothing_and_can_be_cancelled(self):
        session = Session(self, FAKE_STAGE_DELAY="30")
        session.call(1, self.ipa)
        session.send({"id": 2, "method": "ping"})
        self.assertEqual(session.read()["id"], 2)
        session.wait(session.stages)
        session.send({"method": "notifications/cancelled", "params": {"requestId": 1}})
        session.wait(lambda: not session.stages())
        self.assertEqual(session.finish(), [])
        self.assertNotIn("tools/call", [m["method"] for m in session.received()])

    def test_end_of_input_finishes_accepted_calls(self):
        session = Session(self, FAKE_STAGE_DELAY="0.3")
        session.call(1, self.ipa)
        self.assertEqual([m["result"]["seen"] for m in session.finish()], ["artifact"])
        self.assertEqual(session.stages(), [])

    def test_exit_and_signals_remove_unanswered_copies(self):
        for number in (None, signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            session = Session(self)
            before = len(session.received())
            session.call(1, self.ipa, hang=True)
            session.wait(lambda: len(session.received()) > before)
            self.assertEqual(len(session.stages()), 1)
            if number is None:
                session.finish()
            else:
                session.process.send_signal(number)
                self.assertEqual(session.process.wait(20), 128 + number)
            self.assertEqual(session.stages(), [], number)

    def test_non_string_tool_names_pass_through_and_the_bridge_keeps_working(self):
        session = Session(self)
        lines = []
        for request_id, name in enumerate((["upload_build"], {"a": 1}, 5, True, None)):
            lines.append(json.dumps({"id": request_id, "method": "tools/call", "params": {
                "name": name, "arguments": {"file_path": self.ipa}}}).encode() + b"\n")
            session.raw(lines[-1])
            self.assertEqual(session.read()["result"], {"path": self.ipa, "seen": None}, name)
        with open(os.path.join(session.root, "received"), "rb") as file:
            self.assertEqual(file.read(), b"".join(lines))
        session.call("valid", self.ipa)
        self.assertEqual(session.read()["result"]["seen"], "artifact")
        self.assertEqual(session.finish(), [])
        self.assertEqual(session.stages(), [])

    def assert_refused(self, session, request_id):
        session.call(request_id, self.ipa)
        answer = session.read()
        self.assertEqual(answer["id"], request_id)
        self.assertTrue("error" in answer or answer["result"].get("isError"), answer)

    def test_at_most_16_copies_exist_including_ones_being_removed(self):
        session = Session(self, FAKE_HOLD_UNSTAGE="1")
        for request_id in range(1, 17):
            session.call(request_id, self.ipa, hang=True)
        session.wait(lambda: len(session.received()) == 16)
        self.assert_refused(session, 17)
        session.cancel(1)
        session.wait(lambda: len(session.received()) == 17)
        self.assert_refused(session, 18)  # 15 unanswered and 1 still being removed.
        self.assertEqual(len(session.stages()), 16)

        session.release_unstage()
        session.wait(lambda: len(session.stages()) == 15)
        ids = itertools.count(100)

        def accepted():
            session.call(next(ids), self.ipa)
            return session.read().get("result", {}).get("seen") == "artifact"

        session.wait(accepted)  # The slot is free once the removal has finished.
        forwarded = [message.get("id") for message in session.received()]
        self.assertFalse({17, 18} & set(forwarded), forwarded)
        self.assertEqual(session.finish(), [])
        self.assertEqual(session.stages(), [])

    def test_shutdown_waits_for_copies_in_every_state_to_be_removed(self):
        session = Session(self, FAKE_HOLD_UNSTAGE="1")
        session.call(1, self.ipa, hang=True)  # Stays unanswered.
        session.call(2, self.ipa, hang=True)  # Cancelled: being removed.
        session.wait(lambda: len(session.received()) == 2)
        session.call(3, self.file("held.ipa", "artifact"))  # Still being copied.
        session.cancel(2)
        session.wait(lambda: len(session.received()) == 3 and len(session.stages()) == 3)
        session.process.send_signal(signal.SIGTERM)
        self.assertRaises(subprocess.TimeoutExpired, session.process.wait, 0.5)
        session.release_unstage()
        self.assertEqual(session.process.wait(20), 128 + signal.SIGTERM)
        self.assertEqual(session.stages(), [])
        forwarded = [m["id"] for m in session.received() if m.get("method") == "tools/call"]
        self.assertEqual(sorted(forwarded), [1, 2])  # Copies run in parallel.

    def test_framed_clients_get_framed_answers(self):
        session = Session(self)
        body = json.dumps({"id": 1, "method": "tools/call", "params": {
            "name": "upload_build", "arguments": {"file_path": self.ipa}}}, indent=1).encode()
        session.raw(b"Content-Length: %d\r\nContent-Type: x\r\n\r\n%s" % (len(body), body))
        header = session.process.stdout.readline()
        self.assertTrue(header.startswith(b"Content-Length: "), header)
        self.assertEqual(session.process.stdout.readline(), b"\r\n")
        answer = json.loads(session.process.stdout.read(int(header.split(b":")[1])))
        self.assertEqual(answer["result"]["seen"], "artifact")

    def test_read_message(self):
        read = lambda data: proxy.read_message(io.BytesIO(data))
        self.assertEqual(read(b'{"a":1}\nrest'), (b'{"a":1}\n', False))
        self.assertEqual(read(b'content-length: 8\r\n\r\n{\r\n"a":1'), (b'{  "a":1\n', True))
        self.assertEqual(read(b"Content-Length: 9\r\n\r\n{}"), (b"", True))
        self.assertEqual(read(b""), (b"", False))
        for bad in (b"Content-Length: x\r\n\r\n", b"Content-Length: -1\r\n\r\n"):
            self.assertRaises(ValueError, read, bad)


if __name__ == "__main__":
    unittest.main()

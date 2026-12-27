"""Stdio MCP bridge to `asc-mcp serve` in a running container.

A containerized server cannot open a path on this machine. When a tools/call
names an existing local file in `file_path`, the file is streamed into the
container's /tmp, the path is rewritten, and the copy is removed as soon as the
call is answered or cancelled, or the bridge exits. Everything else is passed on
unchanged. The server reads one JSON message per line; a client that sends
Content-Length frames is answered in frames.

Usage: mcp-stdio-proxy.py CONTAINER (normally started by mcp.sh)
"""
import contextlib
import json
import os
import queue
import signal
import stat
import subprocess
import sys
import threading
import time
import uuid

SERVER = "/usr/local/bin/asc-mcp"
STAGE_ROOT = "/tmp"
# These write to file_path, so a temporary copy would lose their result.
WRITERS = {"download_review_attachment", "staple_notarization"}
COMMAND_TIMEOUT = 30
KILL_TIMEOUT = 5
MAX_STAGES = 16  # staged calls plus copies still being removed


class Refused(Exception):
    """A local file that must not be copied. The text is shown to the client."""


def protected_roots():
    """Directories holding asc-mcp credentials, sessions and tokens."""
    home = os.path.expanduser("~")
    support = os.path.join(home, "Library", "Application Support")
    roots = [
        os.path.join(home, ".config", "asc-mcp"),
        os.path.join(support, "ASC MCP"),
        os.path.join(support, "InterceptorReview"),
    ]
    configured = os.environ.get("ASC_MCP_CONFIG_DIR")
    return roots + ([configured] if configured else [])


def _identity(info):
    return info.st_dev, info.st_ino


def _is_protected(path, info, roots):
    """Compares file identity, so aliases, letter case and hardlinks don't help."""
    ancestors = set()
    current = os.path.dirname(os.path.realpath(path))
    while True:
        ancestors.add(_identity(os.stat(current)))
        parent = os.path.dirname(current)
        if parent == current:
            break
        current = parent

    def fail(error):
        raise error

    for root in roots:
        if not os.path.isdir(root):
            continue
        if _identity(os.stat(root)) in ancestors:
            return True
        for folder, _, names in os.walk(root, onerror=fail):
            for name in names:
                try:
                    if _identity(os.stat(os.path.join(folder, name))) == _identity(info):
                        return True
                except FileNotFoundError:
                    continue
    return False


def open_local(path, roots):
    """Opens a regular local file, or returns None when there is none."""
    try:
        if stat.S_ISLNK(os.lstat(path).st_mode):
            raise Refused("symlinks are not permitted for file_path")
        # The file may be swapped after lstat; the open descriptor is what counts.
        flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC
        descriptor = os.open(path, flags)
    except (FileNotFoundError, NotADirectoryError, ValueError):
        return None
    except OSError as error:
        raise Refused("cannot open file_path: " + (error.strerror or "error"))
    source = None
    try:
        info = os.fstat(descriptor)
        if not stat.S_ISREG(info.st_mode):
            raise Refused("file_path must be a regular file")
        if _is_protected(path, info, roots):
            raise Refused("file_path refers to an asc-mcp credential or state file")
        os.set_blocking(descriptor, True)
        source = os.fdopen(descriptor, "rb", buffering=0)
        return source
    except OSError as error:
        raise Refused("cannot check file_path: " + (error.strerror or "error"))
    finally:
        if source is None:
            os.close(descriptor)


def read_message(stream):
    """Returns (message, framed); the message is empty at the end of input."""
    line = stream.readline()
    if not line.lower().startswith(b"content-length:"):
        return line, False
    length = int(line.split(b":", 1)[1])
    if length < 0:
        raise ValueError("negative Content-Length")
    while line.strip():
        line = stream.readline()
    body = stream.read(length)
    if len(body) != length:
        return b"", True
    # Line breaks can only be whitespace between JSON tokens.
    return body.replace(b"\r", b" ").replace(b"\n", b" ") + b"\n", True


def parse(raw):
    """The message as an object, or None to leave it to the server."""

    def refuse(constant):
        raise ValueError(constant)

    try:
        message = json.loads(raw, parse_constant=refuse)
    except (ValueError, RecursionError):
        return None
    return message if isinstance(message, dict) else None


class Stage:
    def __init__(self, name, source):
        self.id = uuid.uuid4().hex
        self.name = name
        self.source = source
        self.process = None
        self.cancelled = self.forwarded = False
        self.claimed = False  # a cleaner is working on it

    @property
    def path(self):
        return "%s/asc-stage-%s/%s" % (STAGE_ROOT, self.id, self.name)


class Bridge:
    def __init__(self, container, client_in, client_out, roots, docker="docker"):
        self.client_in, self.client_out, self.roots = client_in, client_out, roots
        self.exec = [docker, "exec", "-i", container, SERVER]
        self.framed = self.closing = False
        self.workers = []
        self.stages = {}  # calls waiting for an answer, by JSON request ID
        self.cleaning = set()  # stages whose copy is still being removed
        # Guards all stage state and is never held for I/O. Take to_server first.
        self.lock = threading.Condition()
        self.to_client = threading.Lock()
        self.to_server = threading.Lock()  # keeps a cancellation and its call in order
        self.server = subprocess.Popen(
            self.exec + ["serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE
        )

    # Client to server

    def read_client(self):
        try:
            while True:
                raw, framed = read_message(self.client_in)
                if not raw:
                    break
                self.framed = framed
                self.accept(raw)
        except (OSError, ValueError) as error:
            log("input stopped: %s" % error)
        finally:
            # As with a native server, the end of input lets accepted calls finish.
            for worker in self.workers:
                worker.join(300)
            with contextlib.suppress(OSError), self.to_server:
                self.server.stdin.close()

    def accept(self, raw):
        message = parse(raw) if self.stages or b"file_path" in raw else None
        if message is None:
            return self.send(raw)
        method, params = message.get("method"), message.get("params")
        params = params if isinstance(params, dict) else {}
        if method == "notifications/cancelled":
            return self.cancel(raw, params.get("requestId"))
        if method is None or "id" not in message:
            return self.send(raw)
        # The server would answer this ID while the first call still needs its file.
        key = json.dumps(message["id"])
        if key in self.stages:
            error = {"code": -32600, "message": "Duplicate in-flight request ID"}
            return self.reply({"jsonrpc": "2.0", "id": message["id"], "error": error})
        arguments = params.get("arguments")
        path = arguments.get("file_path") if isinstance(arguments, dict) else None
        name = params.get("name")
        staged = isinstance(path, str) and isinstance(name, str) and name not in WRITERS
        if method != "tools/call" or not staged:
            return self.send(raw)
        try:
            source = open_local(path, self.roots)
        except Refused as refusal:
            return self.fail(message["id"], str(refusal))
        if source is None:
            return self.send(raw)
        stage = Stage(os.path.basename(path), source)
        arguments["file_path"] = stage.path
        self.clean()  # Retries a cleaner that could not start, which frees its slot.
        problem = None
        with self.lock:
            if self.closing:
                problem = "the bridge is shutting down"
            elif key in self.stages:
                problem = "the request ID is already in use"
            elif len(self.stages) + len(self.cleaning) >= MAX_STAGES:
                problem = "too many file_path calls in progress; retry later"
            else:
                self.stages[key] = stage
        if problem:
            source.close()
            return self.fail(message["id"], problem)
        worker = threading.Thread(target=self.transfer, args=(stage, message), daemon=True)
        try:
            worker.start()
        except RuntimeError as error:
            source.close()
            if self.release(key, stage):
                self.fail(message["id"], "cannot copy file_path: %s" % error)
            return
        self.workers = [w for w in self.workers if w.is_alive()] + [worker]

    def send(self, raw):
        with self.to_server:
            self.write_server(raw)

    def write_server(self, raw):
        """The caller holds to_server."""
        self.server.stdin.write(raw)
        self.server.stdin.flush()

    def cancel(self, raw, request_id):
        # The server never answers a cancelled call, so its copy goes now. Holding
        # to_server means the call was either sent before this or never will be.
        with self.to_server:
            self.release(json.dumps(request_id))
            self.write_server(raw)

    def transfer(self, stage, message):
        key = json.dumps(message["id"])
        try:
            with stage.source:
                problem = self.copy(stage)
            if problem is None:
                return self.forward(key, stage, message)
        except Exception as error:  # Anything else would leave the call unanswered.
            problem = str(error)
        if self.release(key, stage):
            self.fail(message["id"], "cannot copy file_path into the container: " + problem)

    def copy(self, stage):
        """Streams the file into the container. Returns the problem, if any."""
        size = os.fstat(stage.source.fileno()).st_size
        command = self.exec + ["stage-file", "--", stage.id, str(size), stage.name]
        with self.lock:
            if stage.cancelled or self.closing:
                return None
            stage.process = subprocess.Popen(
                command, stdin=stage.source, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
            )
        detail = stage.process.communicate()[1].decode("utf-8", "replace").strip()
        return detail or "docker exec failed" if stage.process.returncode else None

    def forward(self, key, stage, message):
        raw = json.dumps(message).encode() + b"\n"
        with self.to_server:
            with self.lock:
                if stage.cancelled or self.closing or self.stages.get(key) is not stage:
                    return
                stage.forwarded = True
            try:
                self.write_server(raw)
            except (OSError, ValueError):
                self.release(key, stage)  # The server is gone; run() reports that.

    # Server to client

    def run(self):
        """Relays until the server ends, and returns its exit status."""
        threading.Thread(target=self.read_client, daemon=True).start()
        for raw in self.server.stdout:
            finished = self.answered(raw) if self.stages else None
            try:
                self.write(raw)
            finally:
                if finished:
                    self.clean()
        return self.server.wait()

    def answered(self, raw):
        """Takes the stage whose call `raw` answers, if any."""
        message = parse(raw)
        if message is None or "id" not in message or "method" in message:
            return None
        key = json.dumps(message["id"])
        with self.lock:
            stage = self.stages.get(key)
            return self.retire(key) if stage and stage.forwarded else None

    def write(self, raw):
        with self.to_client:
            if self.framed:
                raw = raw.rstrip(b"\r\n")
                raw = b"Content-Length: %d\r\n\r\n%s" % (len(raw), raw)
            self.client_out.write(raw)
            self.client_out.flush()

    def reply(self, message):
        try:
            self.write(json.dumps(message).encode() + b"\n")
        except (OSError, ValueError):
            self.server.terminate()  # The client is gone; this ends run().

    def fail(self, request_id, text):
        result = {"content": [{"type": "text", "text": text}], "isError": True}
        self.reply({"jsonrpc": "2.0", "id": request_id, "result": result})

    # Cleanup

    def retire(self, key):
        """Moves a stage to cleaning; the caller holds the lock and calls clean()."""
        stage = self.stages[key]
        self.cleaning.add(stage)  # First, so that the stage is never in neither.
        del self.stages[key]
        stage.cancelled = True
        return stage

    def release(self, key, expected=None):
        """Drops one stage and removes its copy. False if it was already dropped."""
        with self.lock:
            stage = self.stages.get(key)
            if stage is None or (expected and stage is not expected):
                return False
            self.retire(key)
        self.clean()
        return True

    def clean(self):
        """Starts a cleaner for each stage without one. Starting two is harmless."""
        with self.lock:
            pending = [stage for stage in self.cleaning if not stage.claimed]
        for stage in pending:
            try:
                threading.Thread(target=self.unstage, args=(stage,), daemon=True).start()
            except RuntimeError as error:  # The next clean() tries again.
                log("cannot start a cleanup: %s" % error)

    def unstage(self, stage):
        with self.lock:
            if stage.claimed:
                return
            stage.claimed = True
            process = stage.process  # Final: a retired stage starts no process.
        try:
            if process is not None:
                halt(process)
                self.remove(stage)
        finally:
            with self.lock:
                self.cleaning.discard(stage)
                self.lock.notify_all()

    def remove(self, stage):
        try:
            done = subprocess.run(
                self.exec + ["unstage-file", "--", stage.id],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                timeout=COMMAND_TIMEOUT,
            )
            if done.returncode == 0:
                return
            problem = done.stderr.decode("utf-8", "replace").strip()
        except (OSError, subprocess.SubprocessError) as error:
            problem = str(error)
        log("could not remove %s in the container: %s" % (stage.path, problem))

    def close(self):
        """Stops the server and removes every remaining copy."""
        with self.lock:
            self.closing = True
            for key in list(self.stages):
                self.retire(key)
        if self.server.poll() is None:
            self.server.terminate()
        deadline = time.monotonic() + 3 * COMMAND_TIMEOUT
        while True:
            self.clean()
            left = deadline - time.monotonic()
            with self.lock:
                if self.lock.wait_for(lambda: not self.cleaning, max(0, min(left, 1))):
                    return
            if left <= 0:
                return log("gave up on removing copies in the container")


def halt(process):
    """Ends a transfer, by force if needed. The copy is removed either way."""
    for stop, timeout in (process.terminate, COMMAND_TIMEOUT), (process.kill, KILL_TIMEOUT):
        if process.poll() is not None:
            return
        with contextlib.suppress(ProcessLookupError):  # It has just ended.
            stop()
        with contextlib.suppress(subprocess.TimeoutExpired):
            process.wait(timeout)


def log(text):
    # Cleanup must go on after the client closed stderr.
    with contextlib.suppress(OSError, ValueError):
        print("asc-mcp bridge: " + text, file=sys.stderr, flush=True)


def main(arguments):
    if len(arguments) != 1 or arguments[0].startswith("-"):
        log("usage: mcp-stdio-proxy.py CONTAINER")
        return 2
    # Handlers only queue the exit status. Raising SystemExit from one could skip
    # a cleanup or leave a lock held. SimpleQueue.put is safe in a handler.
    ended = queue.SimpleQueue()
    signals = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
    for each in signals:
        signal.signal(each, lambda number, _frame: ended.put(128 + number))
    try:
        bridge = Bridge(arguments[0], sys.stdin.buffer, sys.stdout.buffer, protected_roots())
    except OSError as error:
        log("cannot run docker: %s" % error)
        return 1

    def relay():
        status = 1
        try:
            status = bridge.run()
        except BrokenPipeError:
            status = 0
        finally:
            ended.put(status)

    try:
        threading.Thread(target=relay, daemon=True).start()
        return ended.get()
    finally:
        for each in signals:  # Clients often send SIGTERM soon after closing stdin.
            signal.signal(each, signal.SIG_IGN)
        bridge.close()


if __name__ == "__main__":
    # A thread may still be blocked on stdin, so skip the interpreter's shutdown.
    os._exit(main(sys.argv[1:]))

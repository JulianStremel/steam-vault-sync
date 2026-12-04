"""V3 benchmark using generated data and the public CLI (Python, numpy, psutil)."""
import argparse
import contextlib
import hashlib
import json
from pathlib import Path
import shutil
import socket
import socketserver
import struct
import subprocess
import tempfile
import threading
import time
import uuid

import numpy as np
import psutil

GIB = 1024**3
CHUNK = 8 * 1024**2


class Wire(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, listen, upstream):
        super().__init__(("127.0.0.1", listen), Relay)
        self.upstream = upstream
        self.counts = [0, 0, 0, 0, 0, 0, 0, 0]
        self.staged_packs = set()
        self.guard = threading.Lock()

    def sample(self):
        with self.guard:
            return self.counts.copy()


class Relay(socketserver.BaseRequestHandler):
    def handle(self):
        with socket.create_connection(("127.0.0.1", self.server.upstream)) as remote:
            session = SmbSession(self.server.staged_packs)

            def forward(source, target, direction):
                parser = SmbFrames(session)
                try:
                    while data := source.recv(256 * 1024):
                        # Account before sending so a completed CLI round trip
                        # has already been included in the observed counters.
                        with self.server.guard:
                            file_data, pack_data, pack_creates, opaque = parser.feed(data)
                            self.server.counts[direction] += len(data)
                            self.server.counts[2 + direction] += file_data
                            self.server.counts[4] += pack_creates
                            self.server.counts[5] += opaque
                            self.server.counts[6 + direction] += pack_data
                        target.sendall(data)
                except OSError:
                    pass
                finally:
                    with contextlib.suppress(OSError):
                        target.shutdown(socket.SHUT_WR)

            upload = threading.Thread(target=forward, args=(self.request, remote, 0))
            upload.start()
            forward(remote, self.request, 1)
            upload.join()


class SmbSession:
    def __init__(self, staged_packs):
        self.staged_packs = staged_packs
        self.creating = {}
        self.handles = {}
        self.reading = {}

    def is_pack(self, name):
        return bool(name and (name.endswith(".bin") or name in self.staged_packs))


class SmbFrames:
    """Count READ/WRITE data and pack opens on the unencrypted signed test share."""
    def __init__(self, session):
        self.pending = bytearray()
        self.session = session

    def feed(self, data):
        self.pending.extend(data)
        cursor = file_data = pack_data = pack_creates = opaque = 0
        while len(self.pending) - cursor >= 4:
            length = struct.unpack_from(">I", self.pending, cursor)[0] & 0xFFFFFF
            start = cursor + 4
            end = start + length
            if end > len(self.pending):
                break
            cursor = end
            if self.pending[start:start + 4] in (b"\xfdSMB", b"\xfcSMB"):
                opaque += 1
                continue
            related_name = None
            while start + 64 <= end and self.pending[start:start + 4] == b"\xfeSMB":
                command = struct.unpack_from("<H", self.pending, start + 12)[0]
                flags, following = struct.unpack_from("<II", self.pending, start + 16)
                message, = struct.unpack_from("<Q", self.pending, start + 24)
                response = flags & 1
                limit = min(start + following, end) if following else end
                status, = struct.unpack_from("<I", self.pending, start + 8)
                name = None
                if command in (8, 9) and not response and start + 96 <= limit:
                    file_id = bytes(self.pending[start + 80:start + 96])
                    name = related_name if file_id == b"\xff" * 16 else self.session.handles.get(file_id)
                    if command == 8:
                        self.session.reading[message] = name
                if command == 8 and response and status != 0x103:
                    name = self.session.reading.pop(message, None)
                if (command == 8 and response or command == 9 and not response) and start + 72 <= limit:
                    body, = struct.unpack_from("<H", self.pending, start + 64)
                    if body == (17 if response else 49):
                        offset = self.pending[start + 66] if response else struct.unpack_from("<H", self.pending, start + 66)[0]
                        length, = struct.unpack_from("<I", self.pending, start + 68)
                        if offset >= 64 and start + offset + length <= limit:
                            file_data += length
                            if command == 9 and name and "\\staging\\" in name:
                                position, = struct.unpack_from("<Q", self.pending, start + 72)
                                if position == 0 and self.pending[start + offset:start + offset + 8] == b"UVPACK02":
                                    self.session.staged_packs.add(name)
                            if self.session.is_pack(name):
                                pack_data += length
                if command == 5 and not response and start + 112 <= limit:
                    offset, length = struct.unpack_from("<HH", self.pending, start + 108)
                    if offset >= 112 and start + offset + length <= limit:
                        name = self.pending[start + offset:start + offset + length].decode("utf-16-le", errors="replace").lower()
                        related_name = name
                        self.session.creating[message] = name
                        pack_creates += name.endswith(".bin")
                if command == 5 and response:
                    name = self.session.creating.pop(message, None)
                    if status == 0 and name and start + 144 <= limit:
                        self.session.handles[bytes(self.pending[start + 128:start + 144])] = name
                if command == 6 and not response and start + 88 <= limit:
                    self.session.handles.pop(bytes(self.pending[start + 72:start + 88]), None)
                if following < 64 or start + following >= end:
                    break
                start += following
        if cursor:
            del self.pending[:cursor]
        return file_data, pack_data, pack_creates, opaque


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def generate(data, size):
    count = size // (4 * CHUNK)
    rng = np.random.default_rng(42)
    seed = b"Universal Vault stream fixture\n"
    pattern = (seed * (CHUNK // len(seed) + 1))[:CHUNK - 8]
    with contextlib.ExitStack() as stack:
        files = [
            stack.enter_context((data / name).open("wb"))
            for name in ("compressible", "incompressible", "duplicate", "modified")
        ]
        for i in range(count):
            block = rng.bytes(CHUNK)
            files[0].write(i.to_bytes(8, "little") + pattern)
            for file in files[1:]:
                file.write(block)


def change(data):
    rng = np.random.default_rng(43)
    path = data / "modified"
    offsets = range(0, path.stat().st_size, 10 * CHUNK)
    with path.open("r+b") as file:
        for offset in offsets:
            file.seek(offset)
            file.write(rng.bytes(CHUNK))
    return len(offsets) * CHUNK


def remove_remote_fixture(created, parent):
    resolved = created.resolve(strict=True)
    if resolved != created or resolved.parent != parent or not resolved.name.startswith("uv-bench-"):
        raise RuntimeError(f"refusing to remove unexpected fixture path: {resolved}")
    shutil.rmtree(resolved)


def run_case(args, size_gib, wire):
    with tempfile.TemporaryDirectory(prefix="uv-p05-", dir=args.scratch) as root, contextlib.ExitStack() as cleanup:
        root = Path(root)
        workspace, state, out, cache = (root / name for name in ("work", "state", "out", "cache"))
        data = workspace / "data"
        data.mkdir(parents=True)
        out.mkdir()
        cache.mkdir()
        repo = root / "repo"
        if args.share:
            repo = Path(args.share) / f"uv-bench-{uuid.uuid4().hex}"
        if args.existing_share:
            parent = args.existing_share.resolve(strict=True)
            fixture = parent / f"uv-bench-{uuid.uuid4().hex}"
            fixture.mkdir()
            cleanup.callback(remove_remote_fixture, fixture, parent)
            repo = fixture / "repo"
        size = size_gib * GIB

        def network():
            return psutil.net_io_counters(pernic=True)[args.nic] if args.nic else None

        def cli(label, *argv, measured=True, logical=0):
            before = wire.sample() if wire else None
            nic_before = network() if measured else None
            start = time.perf_counter()
            peak = cpu = 0
            with tempfile.TemporaryFile() as output, tempfile.TemporaryFile() as errors:
                options = ["--progress-json"] if measured and args.telemetry else []
                proc = psutil.Popen([str(args.cli), *options, *map(str, argv)], stdout=output, stderr=errors)
                while True:
                    try:
                        memory = proc.memory_info()
                        peak = max(peak, getattr(memory, "peak_wset", memory.rss))
                        times = proc.cpu_times()
                        cpu = max(cpu, times.user + times.system)
                    except psutil.NoSuchProcess:
                        pass
                    if proc.poll() is not None:
                        break
                    time.sleep(0.005)
                end = time.perf_counter()
                errors.seek(0)
                diagnostics = errors.read().decode(errors="replace").splitlines()
                if proc.returncode:
                    raise RuntimeError(f"{label} exited with code {proc.returncode}: {diagnostics[-1:]}")
                output.seek(0)
                response = output.read().decode().strip()
            if measured:
                row = dict(size_gib=size_gib, operation=label, seconds=end - start,
                           peak_mib=peak / 1024**2, cpu_seconds=cpu,
                           cpu_pct_one_core=100 * cpu / (end - start))
                if logical:
                    row["logical_mib_per_second"] = logical / 1024**2 / (end - start)
                if wire:
                    delta = [
                        a - b for a, b in zip(wire.sample(), before)
                    ]
                    row.update(zip(("tcp_payload_tx", "tcp_payload_rx", "smb_file_tx", "smb_file_rx",
                                    "smb_pack_create_requests", "smb_opaque_frames",
                                    "smb_pack_file_tx", "smb_pack_file_rx"), delta))
                    row["smb_other_file_tx"] = delta[2] - delta[6]
                    row["smb_other_file_rx"] = delta[3] - delta[7]
                    row["smb_control_tx"] = delta[0] - delta[2]
                    row["smb_control_rx"] = delta[1] - delta[3]
                if nic_before:
                    after = network()
                    row["nic_tx"] = after.bytes_sent - nic_before.bytes_sent
                    row["nic_rx"] = after.bytes_recv - nic_before.bytes_recv
                if options:
                    row["core_progress"] = json.loads(diagnostics[-1])
                if label.startswith("index_"):
                    row.update(json.loads(response))
                print(json.dumps(row), flush=True)
            return response

        print(json.dumps(dict(size_gib=size_gib, operation="generate", network=bool(wire or args.existing_share))), flush=True)
        generate(data, size)
        cli("init", "init-indexed", repo, measured=False)
        cli("workspace", "workspace-add", repo, "w", workspace, "1", measured=False)
        cli("project", "project-add", repo, "w", "p", "inherit", "data", measured=False)
        old = cli("archive", "archive", repo, workspace, "p", "data", logical=size)
        packs = lambda: list(repo.glob("domains/*/*.bin"))
        first = packs()
        stored = sum(pack.stat().st_size for pack in first)
        cli("index_cold", "index-refresh", repo, 1, cache)
        cli("index_warm", "index-refresh", repo, 1, cache)
        if args.index_only:
            return
        cli("bind", "bind", repo, workspace, "p", state, measured=False)
        cli("base", "bind-base", state, old, measured=False)
        changed = change(data)
        result = cli("sync", "sync", state, logical=size)
        new = packs()
        added = sum(pack.stat().st_size for pack in new if pack not in first)
        rev = json.loads(result)["revision"]
        expected = {path.name: digest(path) for path in data.iterdir()}
        if args.reclaim_source:
            # Only discard generated files in this invocation's temporary tree.
            if not data.resolve(strict=True).is_relative_to(root.resolve(strict=True)):
                raise RuntimeError("generated fixture escaped its scratch directory")
            shutil.rmtree(data)
        restore = Path(cli("restore", "restore", repo, rev, out, logical=size))
        for name, sha256 in expected.items():
            assert sha256 == digest(restore / "data" / name), name
        print(json.dumps(dict(size_gib=size_gib, operation="totals", pack_count=len(first),
                              new_packs=len(new) - len(first), initial_stored_bytes=stored,
                              incremental_stored_bytes=added, changed_bytes=changed,
                              initial_logical_to_unique=2.0,
                              initial_unique_to_stored=(size / 2) / stored,
                              initial_logical_to_stored=size / stored)), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--scratch", type=Path, required=True, help="existing local scratch directory")
    parser.add_argument("--gib", type=int, nargs="+", default=[1])
    shares = parser.add_mutually_exclusive_group()
    shares.add_argument("--share", help="disposable Windows UNC share through the local Samba relay")
    shares.add_argument("--existing-share", type=Path, help="already authenticated share using an isolated temporary test folder")
    parser.add_argument("--nic", help="sample whole-adapter I/O counters for this interface")
    parser.add_argument("--telemetry", action="store_true", help="include the final CLI progress sample in each operation row")
    parser.add_argument("--listen", type=int, default=35446)
    parser.add_argument("--upstream", type=int, default=35445)
    parser.add_argument("--reclaim-source", action="store_true", help="discard generated inputs after hashing to limit peak scratch use")
    parser.add_argument("--index-only", action="store_true", help="stop after archive and the two index refreshes")
    args = parser.parse_args()
    if any(size < 1 for size in args.gib):
        parser.error("sizes must be positive")
    if args.nic and args.nic not in psutil.net_io_counters(pernic=True):
        parser.error("network adapter does not exist")
    args.cli = args.cli.resolve(strict=True)
    with Wire(args.listen, args.upstream) if args.share else contextlib.nullcontext() as wire:
        if wire:
            threading.Thread(target=wire.serve_forever, daemon=True).start()
        mapped = False
        try:
            if wire:
                subprocess.run(
                    ["net", "use", args.share, "VaultFixture2026!", "/user:vaulttest",
                     f"/tcpport:{args.listen}", "/transport:TCP", "/persistent:no"], check=True,
                )
                mapped = True
            for size in args.gib:
                run_case(args, size, wire)
        finally:
            if mapped:
                subprocess.run(["net", "use", args.share, "/delete"], check=False)
            if wire:
                wire.shutdown()


if __name__ == "__main__":
    main()

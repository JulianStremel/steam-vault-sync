"""Loopback Samba transport probe. Requires impacket 0.13.1 and blake3.
Pass the forwarded port and a freshly built universal-vault executable.
All share writes are below a new random directory on the fixture share.
"""
import io
import json
import random
import socket
import struct
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path
from blake3 import blake3
from impacket.smbconnection import SMBConnection, SessionError
from impacket.smb3structs import SMB2Read, SMB2Lock, SMB2_READ, SMB2_LOCK
from impacket.smb3 import SessionError as WireError
from impacket.smb3structs import FILE_CREATE, FILE_READ_DATA

port, binary = int(sys.argv[1]), sys.argv[2]
share = "fixture"
prefix = uuid.uuid4().hex

def cli(*args):
    return subprocess.check_output([binary, *map(str, args)], text=True).strip()

def connect():
    c = SMBConnection("localhost", "127.0.0.1", sess_port=port, timeout=5)
    c.login("", "")
    return c, c.connectTree(share)

class Counter:
    def __init__(self, sock):
        self.socket = sock
        self.rx = self.tx = 0

    def sendall(self, data):
        self.socket.sendall(data)
        self.tx += len(data)

    def recv(self, size):
        data = self.socket.recv(size)
        self.rx += len(data)
        return data

    def __getattr__(self, key):
        return getattr(self.socket, key)

writer, wt = connect()
reader, rt = connect()
reader_session = reader.getSMBServer()._NetBIOSSession
counter = Counter(reader_session._sock)
reader_session._sock = counter
writer.createDirectory(share, prefix)

def write(name, data):
    writer.putFile(share, prefix + "/" + name, io.BytesIO(data).read)

def read(name, offset=0, size=None):
    f = reader.openFile(rt, prefix + "/" + name, desiredAccess=FILE_READ_DATA, shareMode=7)
    try:
        return reader.readFile(rt, f, offset, size, singleCall=False)
    finally:
        reader.closeFile(rt, f)

def denied(fn, codes):
    try:
        fn()
    except (SessionError, WireError) as exc:
        code = exc.getErrorCode() if isinstance(exc, SessionError) else exc.get_error_code()
        assert code in codes, hex(code)
    else:
        raise AssertionError("unexpected SMB success")

def publish_objects(repo, sent):
    for p in repo.rglob("*"):
        name = p.relative_to(repo).as_posix()
        if name == "indexes/HEAD" or name in sent:
            continue
        if p.is_dir():
            writer.createDirectory(share, prefix + "/" + name)
        else:
            write(name, p.read_bytes())
        sent.add(name)
    write("pending", (repo / "indexes/HEAD").read_bytes())
    writer.rename(share, prefix + "/pending", prefix + "/indexes/HEAD")

def inspect_index(cache):
    start = time.perf_counter_ns()
    rx, tx = counter.rx, counter.tx
    raw = read("indexes/HEAD")
    assert blake3(raw[32:]).digest() == raw[:32]
    head = json.loads(raw[32:])
    index_bytes = len(raw)
    pack_metadata = opens = 0

    def load(oid):
        nonlocal index_bytes
        if oid not in cache:
            obj = read("indexes/" + oid)
            assert blake3(obj).hexdigest() == oid
            cache[oid] = json.loads(obj)
            index_bytes += len(obj)
        return cache[oid]

    for domain_id, domain in head["domains"].items():
        for oid in load(domain["checkpoint"]) + domain["deltas"]:
            table = load(oid)
            name = "domains/" + domain_id + "/" + table["pack"] + ".bin"
            f = reader.openFile(rt, prefix+"/"+name, desiredAccess=FILE_READ_DATA, shareMode=7)
            try:
                assert reader.readFile(rt, f, 0, 40) == b"UVPACK02"+bytes.fromhex(domain_id)
                assert reader.readFile(rt, f, table["size"]-32, 32) == bytes.fromhex(table["pack"])
                opens += 1
                pack_metadata += 72
            finally:
                reader.closeFile(rt, f)
    return dict(generation=head["generation"], index_bytes=index_bytes, pack_opens=opens,
                pack_metadata_bytes=pack_metadata, payload_bytes=0, tcp_rx=counter.rx-rx,
                tcp_tx=counter.tx-tx, elapsed_us=(time.perf_counter_ns()-start)//1000)

with tempfile.TemporaryDirectory() as temp:
    root = Path(temp)
    repo, work = root / "repo", root / "work"
    work.mkdir()
    (work / "data").mkdir()
    payload = random.Random(72).randbytes(4 * 1024 * 1024)
    (work / "data/file").write_bytes(payload)
    cli("init-indexed", repo)
    cli("workspace-add", repo, "w", work, 1)
    cli("project-add", repo, "w", "p", "inherit", "data")
    old = cli("archive", repo, work, "p", "data")
    sent, cache = set(), {}
    publish_objects(repo, sent)
    cold = inspect_index(cache)
    warm = inspect_index(cache)
    old_head = reader.openFile(rt, prefix+"/indexes/HEAD", desiredAccess=FILE_READ_DATA, shareMode=7)
    (work/"data/extra").write_bytes(b"second")
    new = cli("archive", repo, work, "p", "data")
    publish_objects(repo, sent)
    assert json.loads(reader.readFile(rt, old_head, 0, 4096)[32:])["generation"] == 1
    reader.closeFile(rt, old_head)
    refresh = inspect_index(cache)
    assert (cold["generation"], warm["generation"], refresh["generation"]) == (1,1,2)

    assert read("manifests/"+old+".json") == (repo/"manifests"/(old+".json")).read_bytes()
    assert read("manifests/"+new+".json") == (repo/"manifests"/(new+".json")).read_bytes()
    pack = max(repo.glob("domains/*/*.bin"), key=lambda p:p.stat().st_size)
    assert read(pack.relative_to(repo).as_posix(), 81+12345, 99) == payload[12345:12444]
    for rev in (old, new):
        cli("verify", repo, rev)

locked = writer.createFile(wt, prefix+"/mutex", shareMode=0, creationDisposition=FILE_CREATE)
denied(lambda:reader.openFile(rt,prefix+"/mutex"), {0xc0000043})
writer.writeFile(wt, locked, b"ack")
writer.getSMBServer().flush(wt, locked)
writer.closeFile(wt,locked)
denied(lambda:reader.createFile(rt,prefix+"/mutex",creationDisposition=FILE_CREATE),{0xc0000035})
assert read("mutex") == b"ack"
def request(client, tree, command, body):
    smb = client.getSMBServer()
    pkt = smb.SMB_PACKET()
    pkt["TreeID"], pkt["Command"], pkt["Data"] = tree, command, body
    response = smb.recvSMB(smb.sendSMB(pkt))
    response.isValidAnswer(0)

def lock_range(client, tree, handle, flags):
    body = SMB2Lock()
    body["FileID"], body["LockCount"], body["LockSequence"] = handle, 1, 0
    body["Locks"] = struct.pack("<QQII", 0, 1, flags, 0)
    request(client, tree, SMB2_LOCK, body)

wlock = writer.openFile(wt,prefix+"/mutex",shareMode=7)
rlock = reader.openFile(rt,prefix+"/mutex",shareMode=7)
lock_range(writer,wt,wlock,0x12)
denied(lambda:lock_range(reader,rt,rlock,0x12),{0xc0000055,0xc0000054})
lock_range(writer,wt,wlock,4)
lock_range(reader,rt,rlock,0x12)
writer.closeFile(wt,wlock)
reader.closeFile(rt,rlock)
last_head = read("indexes/HEAD")
partial = reader.createFile(rt, prefix+"/uncommitted")
reader.writeFile(rt,partial,b"incomplete head")
stale = reader.openFile(rt, prefix+"/mutex")
counter.socket.shutdown(socket.SHUT_RDWR)
counter.socket.close()
reader, rt = connect()
body = SMB2Read()
body["FileID"], body["Length"], body["Offset"] = stale, 3, 0
denied(lambda:request(reader,rt,SMB2_READ,body),{0xc0000008,0xc0000128})
assert read("indexes/HEAD") == last_head
assert read("mutex")==b"ack"
print(json.dumps({"dialect":hex(writer.getDialect()),"cold":cold,"warm":warm,"incremental":refresh,
                  "transport_checks":"passed"}, indent=2))
reader.close()
writer.close()

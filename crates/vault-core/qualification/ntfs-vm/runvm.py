import argparse
import os
from pathlib import Path
import signal
import struct
import subprocess
import tempfile
import time

CASES = (
    "evict-before-rename",
    "evict-after-rename",
    "evict-after-rollback",
    "evict-after-disposition",
)


STATUS_START = 2048
STATUS_SECTORS = 65536
STATUS_OFFSET = STATUS_START * 512


def make_status_disk(folder):
    disk = folder / "status.raw"
    mbr = bytearray(512)
    mbr[450] = 0x0E
    struct.pack_into("<II", mbr, 454, STATUS_START, STATUS_SECTORS)
    mbr[510:] = b"\x55\xaa"
    with disk.open("xb") as file:
        file.write(mbr)
        file.truncate(STATUS_OFFSET + STATUS_SECTORS * 512)
    subprocess.run(
        ["mkfs.vfat", "-F", "16", "-n", "UVSTATUS", f"--offset={STATUS_START}", str(disk)],
        check=True, stdout=subprocess.DEVNULL,
    )
    marker = folder / "CUT.TXT"
    marker.write_bytes(b" " * 128)
    subprocess.run(["mcopy", "-i", f"{disk}@@{STATUS_OFFSET}", str(marker), "::CUT.TXT"], check=True)
    return disk


def read_status(disk, name):
    return subprocess.run(
        ["mtype", "-i", f"{disk}@@{STATUS_OFFSET}", f"::{name}"],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    ).stdout



def boot(disk, phase, case, scratch, accelerator, fence):
    log = scratch / f"{case}-{phase}.log"
    errors = scratch / f"{case}-{phase}.qemu"
    with tempfile.TemporaryDirectory(dir=disk.parent) as control:
        files = Path(control) / "files"
        files.mkdir()
        (files / "uv-control.cmd").write_bytes(
            f"@set UV_NTFS_VM_FENCE={fence if phase != 'metadata' else ''}\r\n"
            "@set SystemTemp=T:\\scratch\r\n"
            f"@set UV_NTFS_VM_PHASE={phase}\r\n@set UV_NTFS_VM_CASE={case}\r\n".encode("ascii")
        )
        cd = Path(control) / "control.iso"
        subprocess.run(
            ["xorriso", "-as", "mkisofs", "-quiet", "-J", "-o", str(cd), str(files)],
            check=True,
        )
        status = make_status_disk(Path(control))
        cpu = {"tcg": "max", "kvm": "host"}[accelerator]
        media = os.environ.get("UV_PE_ISO", "/vm/pe.iso")
        command = [
            "qemu-system-x86_64",
            "-machine", f"pc,accel={accelerator}", "-cpu", cpu, "-smp", "4", "-m", "2560",
            "-display", "none", "-monitor", "none", "-qmp", "unix:/tmp/uv-qmp,server=on,wait=off", "-nic", "none", "-no-reboot",
            "-boot", "order=d,strict=on",
            "-drive", f"file={disk},format=raw,if=ide,index=0,cache=none",
            "-drive", f"file={status},format=raw,if=ide,index=1,cache=directsync",
            "-drive", f"file={media},media=cdrom,if=ide,index=2,readonly=on",
            "-drive", f"file={cd},media=cdrom,if=ide,index=3,readonly=on",
            "-serial", "none",
        ]
        run_guest(command, status, log, errors, phase, case)


def run_guest(command, status, log, errors, phase, case):
    cut = f"UV-CUT-READY {case}".encode("ascii")
    recovered = f"UV-RECOVERY-PASS {case}".encode("ascii")
    data = b""
    with errors.open("wb") as error, subprocess.Popen(command, stderr=error) as guest:
        try:
            deadline = time.monotonic() + 420
            while time.monotonic() < deadline:
                exit_code = guest.poll()
                if exit_code is not None:
                    data = read_status(status, "RUN.LOG")
                    log.write_bytes(data)
                if phase == "prepare" and cut in read_status(status, "CUT.TXT"):
                    guest.kill()
                    if guest.wait() != -signal.SIGKILL:
                        raise RuntimeError(f"{case}: QEMU did not exit via SIGKILL")
                    log.write_bytes(read_status(status, "CUT.TXT"))
                    print(f"{case}: confirmed QEMU SIGKILL", flush=True)
                    return
                if b"UV-GUEST-FAIL" in data:
                    break
                if exit_code is not None:
                    passed = b"UV-GUEST-PASS" in data and phase != "prepare"
                    if phase == "recover":
                        passed = passed and recovered in data
                    if passed and exit_code == 0:
                        print(data.decode(errors="replace"), flush=True)
                        return
                    break
                time.sleep(0.1)
            data = read_status(status, "RUN.LOG")
            log.write_bytes(data)
            raise RuntimeError(
                f"{case}/{phase}: {data.decode(errors='replace')} "
                f"{errors.read_text(errors='replace')}"
            )
        finally:
            if guest.poll() is None:
                guest.kill()
                guest.wait()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--accelerator", choices=["tcg", "kvm"], default="tcg")
    parser.add_argument("--unfenced", action="store_true")
    parser.add_argument("cases", nargs="+", choices=["metadata", *CASES])
    args = parser.parse_args()
    base = Path("/vm") / ("unfenced" if args.unfenced else "qualified")
    base.mkdir(exist_ok=True)
    fence = "" if args.unfenced else "volume"
    for case in args.cases:
        disk = Path("/disks") / f"{case}.raw"
        with disk.open("xb") as file:
            file.truncate(1024**3)
        if case == "metadata":
            boot(disk, "metadata", case, base, args.accelerator, fence)
        else:
            boot(disk, "prepare", case, base, args.accelerator, fence)
            boot(disk, "recover", case, base, args.accelerator, fence)


if __name__ == "__main__":
    main()

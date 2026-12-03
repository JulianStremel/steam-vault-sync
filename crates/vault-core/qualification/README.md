# Reproducing the P0.4 fixtures

Run from the crate directory on x86-64 Linux. All server data must be on fresh, bounded fixture volumes. These tests use no Steam or user data.

```sh
cargo test --locked
cargo build --locked
bin="$(realpath "${CARGO_TARGET_DIR:-target}/debug/universal-vault")"
for mode in client repository; do
  docker run --rm --user 1000:1000 --network none --tmpfs /bounded:size=4m,mode=1777 \
    -v "$bin:/vault:ro" -v "$PWD/qualification/disk-full.sh:/probe:ro" \
    debian:trixie-slim sh /probe "$mode" || exit 1
done
```

The SMB transport probe uses two independently authenticated, anonymous sessions and a fixed fixture share name. The SMB server image has a recycle bin. Its staging trash can retain capacity after a failed write.

```sh
samba=dperson/samba@sha256:66088b78a19810dd1457a8f39340e95e663c728083efa5fe7dc0d40b2478e869
server=$(docker run --rm -d -p 127.0.0.1::445 --tmpfs /share:size=64m,mode=1777 \
  "$samba" -s 'fixture;/share;yes;no;yes')
port=$(docker port "$server" 445/tcp | cut -d: -f2)
python3 -m venv /tmp/vault-smb-venv
/tmp/vault-smb-venv/bin/pip install impacket==0.13.1 blake3
/tmp/vault-smb-venv/bin/python qualification/samba.py "$port" "$bin"
docker stop "$server"
```

The mounted-backend probe boots a Debian kernel with CIFS inside disposable QEMU TCG. Allow space for the kernel image and a 768 MiB guest. No KVM, host mount privileges, or exposed SMB ports are required. The guest mounts the share twice with independent connections. All Vault commands run as UID 1000. Release of a preallocated 1 MiB fixture file simulates making space available before retry.

```sh
docker build -t vault-qualification-guest qualification/cifs-guest
server=$(docker run --rm -d --tmpfs /share:size=12m,mode=1777 \
  "$samba" -s 'fixture;/share;yes;no;yes')
docker run --rm --network "container:$server" -v "$bin:/vault:ro" \
  -v "$PWD/qualification/cifs-guest:/probe:ro" vault-qualification-guest \
  sh /probe/boot >guest.log 2>&1
docker stop "$server"
grep UV_GUEST_PASS guest.log
```

A managed HTTPS proxy may require adding `--secret id=proxy_ca,src=/etc/ssl/certs/ca-certificates.crt` to the guest image build. Socket counters in the Python probe count NetBIOS-framed SMB bytes. The emulated guest also records complete network-interface byte deltas. Both timings depend on scheduling and caching.

On native Windows, use an unelevated PowerShell 7 shell with TEMP on NTFS and run `./qualification/windows.ps1 -VaultCli ./target/debug/universal-vault.exe` after building the crate. The probe creates a unique temporary directory and prints its path. Working-copy and journal operations currently require Linux.

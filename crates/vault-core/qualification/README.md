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

On native Windows, use an unelevated PowerShell 7 shell with TEMP on a local fixed NTFS drive and run `./qualification/windows.ps1 -VaultCli ./target/debug/universal-vault.exe` after building the crate. The probe creates a unique temporary directory and prints its path. It binds a v3 working copy, syncs it, hydrates it into an empty tree and verifies the recovered files and clean state. The Rust suite exercises recovery after interruption.

From the repository root, the complete native core check is:

```powershell
cargo test --locked --manifest-path crates/vault-core/Cargo.toml
cargo clippy --locked --manifest-path crates/vault-core/Cargo.toml --all-targets -- -D warnings
cargo build --locked --manifest-path crates/vault-core/Cargo.toml
& ./crates/vault-core/qualification/windows.ps1 -VaultCli ./crates/vault-core/target/debug/universal-vault.exe
```

The PowerShell probe uses `DriveInfo` for NTFS detection and does not require CIM access. It checks long paths, junction rejection, portable names/ownership, file sharing, writer exclusion, historical restores, metadata-only cold/warm index refresh and full scrub. A standard account may lack file symlink creation privileges; that case prints `SKIP` and is not qualified by the run.

The Rust archive unit tests inject publication errors and kill child processes immediately before/after pack, HEAD and manifest publication, then verify history and retry. They run independently of the Linux-only working-copy tests. On Windows, additional tests exercise shared source writers, a read handle preventing source mutation/replacement, and a HEAD reader blocking replacement without losing the previous generation. Injected disk-full/network errors do not establish actual full-volume, disconnected SMB or power-loss behavior. See the [native Windows assessment](../../../docs/repository-assessment.md#p04-follow-up-native-windows-archive-qualification-2026-12-03) for the executed results and remaining gates.

## Windows UNC disconnect and recovery

Run from the repository root in PowerShell with a native Windows Rust toolchain, local NTFS TEMP, and Docker Desktop using its WSL 2 Linux engine. The fixture uses an authenticated, signed SMB 3 share, a disposable Docker volume that survives container restarts, and a port published only on localhost. Windows 11 24H2 or newer supports the alternate SMB port used below.

```powershell
docker build -t uv-unc-samba:fixture crates/vault-core/qualification/unc-samba
$container = 'uv-unc-samba-fixture'
$share = '\\127.0.0.1\fixture'
net use $share 2>$null | Out-Null
if ($LASTEXITCODE -eq 0) { throw 'Remove the existing mapping or choose a separate fixture endpoint' }
docker run -d --name $container -p 127.0.0.1:35445:445 --volume /srv/vault-fixture uv-unc-samba:fixture
if ($LASTEXITCODE -ne 0) { throw 'Could not start the disposable Samba fixture' }
$connected = $false
try {
    for ($i = 0; $i -lt 10 -and -not $connected; $i++) {
        net use $share 'VaultFixture2026!' /user:vaulttest /tcpport:35445 /transport:TCP /persistent:no
        $connected = $LASTEXITCODE -eq 0
        if (-not $connected) { Start-Sleep -Seconds 1 }
    }
    if (-not $connected) { throw 'Samba mapping failed' }
    $env:UV_UNC_TEST_SHARE = $share
    $env:UV_UNC_TEST_CONTAINER = $container
    cargo test --locked --manifest-path crates/vault-core/Cargo.toml --lib samba_unc_ -- --ignored --nocapture --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw 'UNC recovery fixture failed' }
} finally {
    Remove-Item Env:UV_UNC_TEST_SHARE,Env:UV_UNC_TEST_CONTAINER -ErrorAction SilentlyContinue
    if ($connected) { net use $share /delete }
    docker rm -f -v $container
}
```

The tests hold a native Windows filesystem operation at a test-only barrier and kill Samba before releasing it. The original test interrupts sync before pack publication. The multi-pack test interrupts after the first pack and table are written but before HEAD commits the batch. Both interrupt hydration after installation of the first file. Each trial keeps the endpoint down until the native call returns an error, then restarts Samba and replays the journal. Both historical manifests and local file contents are checked. Run the tests serially against a dedicated fixture container.

## P0.5 streaming and index benchmarks

The CLI benchmark requires Python with `numpy` and `psutil`. The generator combines unique compressible chunks, unique seeded random chunks, exact copies, and copies with every tenth chunk modified after the first archive. Sizes are logical GiB, and the engine's peak working set and CPU are sampled separately from the generator. Archive and restore rates use the full logical size. Sync rate uses the whole working tree scanned, while the output also reports changed bytes and new pack bytes. The benchmark independently compares SHA-256 for each restored file. Use a disposable scratch directory with sufficient room.

```powershell
cargo build --release --locked --manifest-path crates/vault-core/Cargo.toml
$exe = 'crates/vault-core/target/release/universal-vault.exe'
$scratch = 'crates/vault-core/target'
python crates/vault-core/qualification/stream-bench.py --cli $exe --scratch $scratch --gib 1 10
python crates/vault-core/qualification/stream-bench.py --cli $exe --scratch $scratch --gib 100 --reclaim-source
cargo test --release --locked --manifest-path crates/vault-core/Cargo.toml --lib index_scale_two_million -- --ignored --nocapture
```

The 100 GiB run can discard its generated source after hashing, reducing simultaneous scratch usage to approximately 128 GiB plus a free-space reserve. The independent index fixture generates 2,048 real packs with 2,097,152 synthetic 8-byte chunks. It times cold and warm V3 opens, records metadata and pack accesses, and then scrubs every chunk.

For signed SMB traffic, run the disposable Samba container above on upstream port 35445, skip the direct Windows mapping, and pass `--share '\\127.0.0.1\fixture'` to the CLI benchmark. The harness maps the alternate relay port 35446 and tears down its mapping when it finishes. Remove the disposable container and volume afterward. The relay measures actual TCP payload bytes, SMB file data bytes from READ responses and WRITE requests (including bytes from index files), remaining protocol/control bytes, and SMB CREATE requests naming `.bin` packs. These are counts at the relay, excluding TCP/IP headers and retransmissions. An opaque encrypted or compressed frame is reported explicitly and prevents complete SMB attribution.

If Windows retains the previous association with port 35445, publish the container at `127.0.0.1:35447:445` and pass `--listen 35445 --upstream 35447` so the Windows redirector still reaches the relay at its established port.

## Live transfer telemetry

```powershell
& $exe --progress-json sync $state 2> transfer.jsonl
& $exe --progress-json restore $vault $revision $outputParent 2> restore.jsonl
```

In another PowerShell window, use `Get-Content transfer.jsonl -Wait` to see live samples. Standard output still carries the normal result. The progress lines on standard error have event type `transfer_progress` and arrive roughly every 250 ms, including during blocked I/O. Normal CLI errors still go to standard error. Use the command's exit status to determine success.

Each sample contains elapsed time, process CPU time where supported, the active stage, repository transport, and cumulative time and completed bytes by stage. Track differences between consecutive samples for live throughput and CPU utilization. Counted bytes represent application work. Repeated scans, flushes and filesystem cache activity mean that these counters are neither a percent-complete estimate nor wire or disk counters. The Rust API `universal_vault::progress::observe` provides the same samples via a callback on a sampler thread for a later Tauri integration.

The CPU clock is process-wide. For simultaneous transfers within one desktop process, use the stage timings per operation and treat the CPU percentage as shared process load.

To benchmark an already authenticated NAS share directly, supply its UNC path and the Windows adapter serving that route:

```powershell
python crates/vault-core/qualification/stream-bench.py --cli $exe --scratch $scratch --gib 1 --existing-share '\\NAS\share' --nic Ethernet --telemetry
```

This mode writes only inside a uniquely named fixture folder and removes that folder afterward. Adapter counters represent all traffic on that adapter during each measurement window. The signed loopback relay is the separate fixture for per-connection SMB frame and payload counts.

Long `local_read`, `local_write`, or `local_flush` time points to the working-copy or restore-output path. Long `vault_read`, `vault_write`, or `vault_flush` time points to the repository path. `compress`, `hash`, and `decode_verify` provide CPU context. `vault_pack_check` includes both repository reads and hashing. Local-path telemetry does not identify a USB bus. SMB telemetry measures the combined client, network and server path. Distinguishing a saturated link from a slow NAS disk requires host and server counters.

## Metadata cardinality and P0.6 qualification

Run the file-heavy fixture in a disposable local scratch parent. It verifies every restored file's bytes.

```powershell
python crates/vault-core/qualification/metadata-scale.py --cli crates/vault-core/target/release/universal-vault.exe --scratch crates/vault-core/target --files 10000 100000

$env:UV_BENCH_PACKS = '3900'
$env:UV_BENCH_RECORDS_PER_PACK = '1024'
cargo test --release --locked --manifest-path crates/vault-core/Cargo.toml --lib index_scale_two_million -- --ignored --nocapture
$env:UV_BENCH_PACKS = '8192'
$env:UV_BENCH_RECORDS_PER_PACK = '1'
cargo test --release --locked --manifest-path crates/vault-core/Cargo.toml --lib index_scale_two_million -- --ignored --nocapture
Remove-Item Env:UV_BENCH_PACKS,Env:UV_BENCH_RECORDS_PER_PACK
cargo test --release --locked --manifest-path crates/vault-core/Cargo.toml --lib retained_snapshot_scale -- --ignored --nocapture
```

The retained-snapshot fixture isolates 10,000 checksummed name records and their manifests against a single pack. Its page timings are measured inside one process. The historical measurements also include a CLI pass with a fresh process for every page.

The normal Windows test command runs the P0.6 NTFS quarantine and purge fixtures. The existing loopback Samba command also interrupts the fixture before eviction verification on the multi-pack case. Both use generated data only. The test binary exercises removal of a quarantined, verified object. Public CLI and Workbench eviction remain preview-only.

The [disposable Windows PE runner](ntfs-vm/README.md) runs the NTFS metadata cases and four hard VM power cuts, then checks journal replay and revision availability on the same virtual disk.

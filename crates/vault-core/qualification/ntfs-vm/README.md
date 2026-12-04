# Disposable Windows PE NTFS qualification

Use an x64 Windows Server 2025 evaluation ISO from the Microsoft Evaluation Center. Its second boot WIM image provides the Windows PE guest. No Windows installation is needed. Prerequisites are a native x64 MSVC Rust toolchain, 7-Zip, PowerShell and Docker running Linux containers.

The guest startup scripts format disk 0. Run them exclusively through the isolated VM runner below. The runner attaches only a newly created raw fixture disk, a separate FAT status disk and read-only boot/configuration media. It disables guest networking and uses no host drive passthrough. Each trial creates a fresh disk in the container's temporary volume. Never run the guest startup scripts on the host.

From the repository root in PowerShell, set the path to the downloaded ISO, then run:

```powershell
$runner = (Resolve-Path crates/vault-core/qualification/ntfs-vm).Path
$scratch = Join-Path ([IO.Path]::GetTempPath()) "uv-ntfs-$([Guid]::NewGuid())"
$iso = 'C:\path\to\windows-server-2025.iso'
$sevenZip = 'C:\Program Files\7-Zip\7z.exe'
New-Item -ItemType Directory -Path "$scratch/iso" | Out-Null
& $sevenZip x $iso "-o$scratch/iso" bootmgr 'boot\*' 'sources\boot.wim'
if ($LASTEXITCODE -ne 0) { throw 'ISO extraction failed' }

$previousFlags = $env:RUSTFLAGS
try {
    $env:RUSTFLAGS = "$previousFlags -C target-feature=+crt-static".Trim()
    $build = cargo test --locked --manifest-path crates/vault-core/Cargo.toml --lib --no-run --message-format=json
    if ($LASTEXITCODE -ne 0) { throw 'Test build failed' }
    $test = $build | ConvertFrom-Json | Where-Object { $_.executable -and $_.profile.test }
    Copy-Item -LiteralPath $test.executable -Destination "$scratch/uv-tests.exe"
} finally {
    $env:RUSTFLAGS = $previousFlags
}

docker build -t uv-ntfs-vm:local $runner
if ($LASTEXITCODE -ne 0) { throw 'VM image build failed' }
docker run --rm --network none --mount "type=bind,source=$runner,target=/runner,readonly" --mount "type=bind,source=$scratch,target=/vm" --volume /disks uv-ntfs-vm:local sh /runner/build-media.sh
if ($LASTEXITCODE -ne 0) { throw 'Boot media build failed' }
docker run --rm --network none --mount "type=bind,source=$runner,target=/runner,readonly" --mount "type=bind,source=$scratch,target=/vm" --volume /disks -e UV_PE_ISO=/disks/winpe.iso uv-ntfs-vm:local sh -ec 'cp /vm/pe.iso /disks/winpe.iso; python3 /runner/runvm.py metadata evict-before-rename evict-after-rename evict-after-rollback evict-after-disposition'
if ($LASTEXITCODE -ne 0) { throw 'NTFS qualification failed' }
```

For Docker on a host with usable KVM, add "--device /dev/kvm" to the second Docker run and pass "--accelerator kvm" after "runvm.py". This passes only the accelerator into the container.

The harness first flushes the dedicated NTFS test volume to establish the disposable marker, working copy and V3 base. The default power-cut run also requires explicit volume flushes around the journal and namespace transitions. This mode requires WinPE SYSTEM and checks the marked test volume. The --unfenced option runs a control with the same starting point and the routine Windows operation flushes only. The runner writes its output under qualified and unfenced, respectively. [Microsoft FlushFileBuffers documentation](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers)

QEMU uses a raw disk with direct backing-file I/O. For each power-cut case, the runner waits for a guest marker, sends QEMU SIGKILL and starts a fresh QEMU process against the same disk. The guest verifies the existing V3 revision, replays the journal twice and checks the materialized bytes. The last case also hydrates the removed file. Guest logs copied from the status disk and QEMU diagnostics remain in the scratch directory. The scope is Windows PE, NTFS and this virtual storage configuration. Physical disk and controller behavior requires separate qualification.

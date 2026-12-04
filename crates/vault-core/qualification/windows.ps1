# Run from the crate on an ordinary user's native Windows NTFS volume.
param([string]$VaultCli = ".\target\debug\universal-vault.exe")
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Native Windows required' }
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
if ((New-Object Security.Principal.WindowsPrincipal($id)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Use an unelevated shell' }
$dir = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
# DriveInfo works for ordinary users without access to the CIM storage provider.
if ([IO.DriveInfo]::new([IO.Path]::GetPathRoot($dir)).DriveFormat -ne 'NTFS') { throw 'NTFS required' }
$exe = (Resolve-Path $VaultCli).Path
function Pass([string[]]$Arguments) {
  $result = & $exe @Arguments
  if ($LASTEXITCODE -ne 0) {throw "Failed $Arguments"}
  $result
}
function Reject([string[]]$Arguments) {
  & $exe @Arguments
  if ($LASTEXITCODE -eq 0) {throw "Unexpected success $Arguments"}
}
$repo = Join-Path $dir repo
$work = Join-Path $dir work
$out = Join-Path $dir out
$cache = Join-Path $dir cache
New-Item -ItemType Directory -Path "$work\data",$out,$cache | Out-Null
Pass @('init-indexed',$repo)
Reject @('init-indexed',$repo)
Pass @('workspace-add',$repo,'w',$work,'1')
Pass @('project-add',$repo,'w','p','inherit','data')
Reject @('project-add',$repo,'w','other','inherit','DATA\child')
Reject @('project-add',$repo,'w','other','inherit','DATA/child')
foreach ($invalid in @('NUL.txt','candidate/aux','candidate/x:y','candidate/../escape','candidate/X?','unicode-ä', ('a' * 256))) {
  Reject @('project-add',$repo,'w','invalid','inherit',$invalid)
}
$file = "$work\data\sample"
[IO.File]::WriteAllText($file,'confirmed')
$archive = @('archive',$repo,$work,'p','data')
$rev = Pass $archive
$held = [IO.File]::Open($file,'Open','ReadWrite','None')
try { Reject $archive } finally { $held.Dispose() }
# Even an existing writer that permits readers must block a consistent archive.
$held = [IO.File]::Open($file,'Open','ReadWrite','ReadWrite')
try { Reject $archive } finally { $held.Dispose() }
$held = [IO.File]::Open("$repo\writer.lock",'Open','ReadWrite','ReadWrite')
$held.Lock(0,1)
try { Reject $archive } finally { $held.Unlock(0,1); $held.Dispose() }
New-Item -ItemType Junction -Path "$work\data\junction" -Target $out | Out-Null
Reject $archive
[IO.Directory]::Delete("$work\data\junction")
try {
  New-Item -ItemType SymbolicLink -Path "$work\data\symbolic" -Target $file | Out-Null
} catch { Write-Output 'SKIP: symlink creation unavailable for this standard user' }
if (Test-Path "$work\data\symbolic") { Reject $archive; [IO.File]::Delete("$work\data\symbolic") }
# PowerShell 7 and extended-length paths allow the fixture to exercise NTFS itself.
$longDir = "$work\data"
foreach ($n in 1..4) { $longDir = Join-Path $longDir ('x' * 64) }
[IO.Directory]::CreateDirectory("\\?\$longDir") | Out-Null
[IO.File]::WriteAllText("\\?\$longDir\leaf",'long')
$longRev = Pass $archive
if ($longRev -eq $rev) { throw 'Changed tree did not create a new revision' }
Pass @('verify',$repo,$longRev)
$longRestore = Pass @('restore',$repo,$longRev,$out)
$relative = $longDir.Substring($work.Length)
if ([IO.File]::ReadAllText("$longRestore$relative\leaf") -ne 'long') {throw 'Long path restore mismatch'}
Pass @('verify',$repo,$rev)
$restored = Pass @('restore',$repo,$rev,$out)
if ([IO.File]::ReadAllText("$restored\data\sample") -ne 'confirmed') {throw 'Restore mismatch'}
$cold = (Pass @('index-refresh',$repo,'1',$cache)) | ConvertFrom-Json
$warm = (Pass @('index-refresh',$repo,'1',$cache)) | ConvertFrom-Json
if ($cold.payload_bytes_read -ne 0 -or $warm.payload_bytes_read -ne 0) { throw 'Index refresh read payload bytes' }
if ($cold.domain_generation -ne 2 -or $warm.domain_generation -ne 2) { throw 'Unexpected index generation' }
if ($warm.index_bytes_read -ge $cold.index_bytes_read) { throw 'Warm index did not reuse cached tables' }
$scrub = (Pass @('scrub',$repo,'1')) | ConvertFrom-Json
if ($scrub.payload_bytes_read -le 0) { throw 'Scrub did not verify payload bytes' }
Write-Output "Archive/verify/restore fixture passed on $dir"
Write-Output 'Cold/warm index refresh reused metadata without payload reads; full scrub passed.'

Pass @('bind',$repo,$work,'p',(Join-Path $dir 'source-state'))
$snapshot = (Pass @('sync',(Join-Path $dir 'source-state'))) | ConvertFrom-Json
if ($snapshot.revision -ne $longRev) { throw 'Working-copy sync did not reuse the archived revision' }
$originals = Join-Path $dir 'originals'
[IO.Directory]::Move("$work\data",$originals)
$fresh = Join-Path $dir 'fresh-state'
Pass @('bind',$repo,$work,'p',$fresh)
Pass @('hydrate',$fresh,$snapshot.revision) | Out-Null
if ([IO.File]::ReadAllText("$work\data\sample") -ne 'confirmed') { throw 'Hydrated sample mismatch' }
if ([IO.File]::ReadAllText("\\?\$longDir\leaf") -ne 'long') { throw 'Hydrated long path mismatch' }
$status = (Pass @('status',$fresh)) | ConvertFrom-Json
if ($status.dirty -or $status.hydration -ne 'materialized') { throw 'Hydrated state is not clean' }
if ((Pass @('recover',$fresh)) -ne 'idle') { throw 'Completed hydration left a pending journal' }
Write-Output 'Windows working-copy CLI sync and hydration passed. See the Rust suite for interrupted journal replay.'

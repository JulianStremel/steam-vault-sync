# Run from the crate on an ordinary user's native Windows NTFS volume.
param([string]$VaultCli = ".\target\debug\universal-vault.exe")
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Native Windows required' }
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
if ((New-Object Security.Principal.WindowsPrincipal($id)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Use an unelevated shell' }
$dir = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
if ((Get-Volume -DriveLetter $dir.Substring(0,1)).FileSystem -ne 'NTFS') { throw 'NTFS required' }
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
New-Item -ItemType Directory -Path "$work\data",$out | Out-Null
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
$held = [IO.File]::Open("$repo\writer.lock",'Open','ReadWrite','ReadWrite')
$held.Lock(0,1)
try { Reject $archive } finally { $held.Unlock(0,1); $held.Dispose() }
New-Item -ItemType Junction -Path "$work\data\junction" -Target $out | Out-Null
Reject $archive
[IO.Directory]::Delete("$work\data\junction")
try {
  New-Item -ItemType SymbolicLink -Path "$work\data\symbolic" -Target $file | Out-Null
} catch { Write-Output 'Symlink creation unavailable for this standard user' }
if (Test-Path "$work\data\symbolic") { Reject $archive; [IO.File]::Delete("$work\data\symbolic") }
# PowerShell 7 and extended-length paths allow the fixture to exercise NTFS itself.
$longDir = "$work\data"
foreach ($n in 1..4) { $longDir = Join-Path $longDir ('x' * 64) }
[IO.Directory]::CreateDirectory("\\?\$longDir") | Out-Null
[IO.File]::WriteAllText("\\?\$longDir\leaf",'long')
$longRev = Pass $archive
Pass @('verify',$repo,$longRev)
$longRestore = Pass @('restore',$repo,$longRev,$out)
$relative = $longDir.Substring($work.Length)
if ([IO.File]::ReadAllText("$longRestore$relative\leaf") -ne 'long') {throw 'Long path restore mismatch'}
Pass @('verify',$repo,$rev)
$restored = Pass @('restore',$repo,$rev,$out)
if ([IO.File]::ReadAllText("$restored\data\sample") -ne 'confirmed') {throw 'Restore mismatch'}
Write-Output "Archive/verify/restore fixture passed on $dir"
Write-Output 'Native Windows working copy, journal replay, NTFS durability remain unqualified.'

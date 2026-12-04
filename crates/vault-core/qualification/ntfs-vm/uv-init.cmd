@echo off
diskpart /s X:\Windows\System32\uv-status.txt > X:\status.log 2>&1
if exist S:\CUT.TXT goto status_ready
wpeinit
diskpart /s X:\Windows\System32\uv-status.txt > X:\status.log 2>&1
if not exist S:\CUT.TXT goto status_failed
:status_ready
type X:\status.log > S:\RUN.LOG
for %%D in (D E F G H I J K L M N O P Q R U V W Y Z C) do if exist %%D:\uv-control.cmd call %%D:\uv-control.cmd
if not defined UV_NTFS_VM_PHASE goto failed
if "%UV_NTFS_VM_PHASE%"=="recover" goto mount
diskpart /s X:\Windows\System32\uv-disk.txt >> S:\RUN.LOG 2>&1
if not exist T:\ goto failed
echo UV-NTFS-VM>T:\uv-ntfs-disposable.flag
mkdir T:\scratch
goto run
:mount
diskpart /s X:\Windows\System32\uv-mount.txt >> S:\RUN.LOG 2>&1
if not exist T:\uv-ntfs-disposable.flag goto failed
:run
set TEMPDIR=T:\scratch
set TEMP=T:\scratch
set TMP=T:\scratch
set UV_TEST_KILL_BARRIER=X:\uv-cut-barrier
set UV_NTFS_VM_CONTROL=S:\CUT.TXT
if "%UV_NTFS_VM_PHASE%"=="metadata" goto metadata
X:\Windows\System32\uv-tests.exe --ignored --nocapture --exact working::eviction_vm::disposable_ntfs_power_cycle >> S:\RUN.LOG 2>&1
if errorlevel 1 goto failed
echo UV-GUEST-PASS >> S:\RUN.LOG
goto halted
:metadata
X:\Windows\System32\uv-tests.exe --nocapture --test-threads=1 quarantine_ >> S:\RUN.LOG 2>&1
if errorlevel 1 goto failed
echo UV-GUEST-PASS >> S:\RUN.LOG
goto halted
:failed
echo UV-GUEST-FAIL >> S:\RUN.LOG
:halted
wpeutil shutdown
exit /b

:status_failed
type X:\status.log
echo Missing disposable status disk. No fixture disk was formatted.
timeout /t 90 /nobreak
wpeutil shutdown

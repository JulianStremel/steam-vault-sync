#!/bin/sh
set -eu
cp -R /vm/iso /disks/iso
cd /disks/iso
if [ -f boot/bootfix.bin ]; then
    mv boot/bootfix.bin /disks/bootfix.bin
fi
printf '%s\n' \
   'add /runner/winpeshl.ini /Windows/System32/winpeshl.ini' \
   'add /runner/uv-init.cmd /Windows/System32/uv-init.cmd' \
   'add /runner/uv-disk.txt /Windows/System32/uv-disk.txt' \
   'add /runner/uv-status.txt /Windows/System32/uv-status.txt' \
   'add /runner/uv-mount.txt /Windows/System32/uv-mount.txt' \
   'add /vm/uv-tests.exe /Windows/System32/uv-tests.exe' \
   | wimlib-imagex update sources/boot.wim 2
genisoimage -quiet -udf -J -joliet-long -V UVPE -b boot/etfsboot.com \
    -no-emul-boot -boot-load-size 8 -o /vm/pe.iso .

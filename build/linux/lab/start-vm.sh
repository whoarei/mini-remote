#!/bin/bash
# Docker has no network namespace route outside this pair of guests.
set -euo pipefail
cd /vm
test -f /.dockerenv
test -f /candidate.deb
trap 'kill $(jobs -p) 2>/dev/null || :; wait' EXIT
for i in 1 2; do
    image=${!i}
    if [ "$i" = 1 ]; then nic=listen=127.0.0.1:9981; else nic=connect=127.0.0.1:9981; fi
    qemu-system-x86_64 -nodefaults -accel kvm -cpu host -smp 4 -m 2560 -no-reboot \
        -display none -vga virtio -device virtio-rng-pci -k en-us \
        -serial file:"/vm/$image.boot" -monitor unix:"/vm/$image.monitor",server=on,wait=off \
        -drive file="/images/$image.img",format=raw,if=virtio,snapshot=on \
        -kernel "/images/$image.kernel" -initrd "/images/$image.initrd" \
        -append "root=/dev/vda rw noresume net.ifnames=0 console=tty0 console=ttyS0,115200 loglevel=4" \
        -netdev user,id=admin,restrict=on,hostfwd=tcp:127.0.0.1:222$i-:22 \
        -device virtio-net-pci,netdev=admin,mac=52:54:00:12:00:01 \
        -netdev socket,id=test,$nic \
        -device virtio-net-pci,netdev=test,mac=52:54:00:12:01:0$i &
    sleep 1
done
shift 2
python3 -u /tools/test-pair.py "$@"

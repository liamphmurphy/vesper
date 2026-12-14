#!/bin/sh
set -e
apk add -q --no-cache qemu-system-aarch64 linux-virt busybox-static cpio musl-dev >/dev/null
(cd /probe && cargo build -q --release 2>&1 | grep -E '^error' -A8 || true)
(cd /rust && cargo build -q --release -p vesper-node --bin vesper-sandbox-exec 2>&1 | grep -E '^error' -A8 || true)
R=/rootfs; mkdir -p $R/bin $R/probe $R/etc/ssl $R/proc $R/sys $R/dev $R/lib $R/usr/lib $R/mods
cp /bin/busybox.static $R/bin/busybox
for a in sh mount ip echo cat poweroff mkdir ls insmod rm grep; do ln -sf busybox $R/bin/$a; done
cp /probe/target/release/nono_probe /rust/target/release/vesper-sandbox-exec $R/probe/
cp /lib/ld-musl-aarch64.so.1 $R/lib/; cp /usr/lib/libgcc_s.so.1 $R/lib/ 2>/dev/null || true
cp -r /etc/ssl/* $R/etc/ssl/ 2>/dev/null || true
for m in $(find /lib/modules -name 'failover.ko*' -o -name 'net_failover.ko*' -o -name 'virtio_net.ko*'); do
  b=$(basename $m); case $b in *.gz) gunzip -c $m > $R/mods/${b%.gz};; *.zst) zstd -dq $m -o $R/mods/${b%.zst} 2>/dev/null || apk add -q zstd && zstd -dq $m -o $R/mods/${b%.zst};; *) cp $m $R/mods/;; esac
done
ls $R/mods
cp /lab/init $R/init
(cd $R && find . | cpio -o -H newc 2>/dev/null | gzip > /tmp/initrd.gz)
timeout 900 qemu-system-aarch64 -M virt -cpu max -m 1536 -smp 4 -nographic -no-reboot \
  -kernel /boot/vmlinuz-virt -initrd /tmp/initrd.gz \
  -append "console=ttyAMA0 rdinit=/init quiet" \
  -netdev user,id=n0 -device virtio-net-pci,netdev=n0

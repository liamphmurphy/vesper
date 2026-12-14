#!/bin/sh
# Builds the branch's contained path and runs it under a Landlock kernel
# (Alpine linux-virt) in QEMU. See ../README.md.
set -e
(cd /rust && cargo build -q --release -p vesper-node --example contained_lab 2>&1 | grep -E "^error" -A8 || true)
(cd /rust/contained-exec && cargo build -q --release 2>&1 | grep -E "^error" -A8 || true)
R=/rootfs; mkdir -p $R/bin $R/probe $R/etc/ssl $R/proc $R/sys $R/dev $R/lib $R/usr/lib $R/mods
cp /bin/busybox.static $R/bin/busybox
for a in sh mount ip echo cat poweroff mkdir ls insmod rm grep cp switch_root touch; do ln -sf busybox $R/bin/$a; done
cp /rust/contained-exec/target/release/vesper-contained-exec /rust/target/release/examples/contained_lab $R/probe/
cp /usr/bin/bwrap $R/bin/bwrap
cp /lib/ld-musl-aarch64.so.1 $R/lib/; cp /usr/lib/libgcc_s.so.1 $R/lib/ 2>/dev/null || true
for lib in $(ldd /usr/bin/bwrap | awk '/=>/ {print $3}'); do cp "$lib" $R/lib/; done
cp -r /etc/ssl/* $R/etc/ssl/ 2>/dev/null || true
for m in $(find /lib/modules -name 'failover.ko*' -o -name 'net_failover.ko*' -o -name 'virtio_net.ko*'); do
  b=$(basename $m); case $b in *.gz) gunzip -c $m > $R/mods/${b%.gz};; *.zst) zstd -dq $m -o $R/mods/${b%.zst};; *) cp $m $R/mods/;; esac
done
cp /lab/init $R/init; chmod +x $R/init
(cd $R && find . | cpio -o -H newc 2>/dev/null | gzip > /tmp/initrd.gz)
timeout 900 qemu-system-aarch64 -M virt -cpu max -m 2048 -smp 4 -nographic -no-reboot \
  -kernel /boot/vmlinuz-virt -initrd /tmp/initrd.gz \
  -append "console=ttyAMA0 rdinit=/init quiet" \
  -netdev user,id=n0 -device virtio-net-pci,netdev=n0

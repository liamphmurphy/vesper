FROM rust:alpine
RUN apk add -q --no-cache qemu-system-aarch64 linux-virt busybox-static cpio musl-dev bubblewrap zstd
COPY rust /rust
COPY protocol /protocol
COPY lab /lab
CMD ["/bin/sh", "/lab/run.sh"]

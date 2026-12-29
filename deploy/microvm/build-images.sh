#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/../.." && pwd)"
out_dir="${VESPER_IMAGES_DIR:-${HOME}/.cache/vesper/images}"
default_base_image="vesper/agent-base:latest"
base_image="${VESPER_AGENT_BASE_IMAGE:-${default_base_image}}"
kernel_version="${VESPER_KERNEL_VERSION:-6.12.123}"
force=false
auto=false
check_only=false
build_kernel=false
build_rootfs=false
build_desktop_rootfs=false

for arg in "$@"; do
  case "$arg" in
    --force) force=true ;;
    --auto) auto=true ;;
    --check) check_only=true ;;
    --kernel) build_kernel=true ;;
    --rootfs) build_rootfs=true ;;
    --desktop-rootfs) build_desktop_rootfs=true ;;
    *) echo "unknown flag: $arg" >&2; exit 2 ;;
  esac
done

if [[ "$build_kernel" = false && "$build_rootfs" = false && "$build_desktop_rootfs" = false ]]; then
  build_kernel=true
  build_rootfs=true
fi

sha256_stdin() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 | awk '{print $1}'
  else
    sha256sum | awk '{print $1}'
  fi
}

sha256_file() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    sha256sum "$1" | awk '{print $1}'
  fi
}

write_file_atomic() {
  local target="$1"
  local content="$2"
  local tmp="${target}.tmp.$$"
  printf '%s\n' "${content}" > "${tmp}"
  mv -f "${tmp}" "${target}"
}

write_sha256_sidecar() {
  local target="$1"
  local digest
  digest="$(sha256_file "${target}")"
  write_file_atomic "${target}.sha256" "${digest}  $(basename "${target}")"
}

read_trimmed_file() {
  local path="$1"
  if [[ -f "${path}" ]]; then
    tr -d '[:space:]' < "${path}"
  fi
}

compute_kernel_inputs_hash() {
  {
    printf 'format=kernel-inputs-v1\n'
    printf 'kernel_version=%s\n' "${kernel_version}"
    for rel in deploy/microvm/kernel.Dockerfile deploy/microvm/kernel.fragment.config; do
      printf '%s  %s\n' "$(sha256_file "${repo_root}/${rel}")" "${rel}"
    done
  } | sha256_stdin
}

compute_base_inputs_hash() {
  local base_files
  base_files="$(
    cd "${repo_root}" && find deploy/agent-base -type f ! -name '.DS_Store' | LC_ALL=C sort
  )"
  {
    printf 'format=agent-base-inputs-v1\n'
    printf 'base_image=%s\n' "${base_image}"
    while IFS= read -r rel; do
      [[ -n "${rel}" ]] || continue
      printf '%s  %s\n' "$(sha256_file "${repo_root}/${rel}")" "${rel}"
    done <<EOF
${base_files}
EOF
  } | sha256_stdin
}

compute_rootfs_inputs_hash() {
  local base_hash="$1"
  local rust_files
  rust_files="$(
    cd "${repo_root}" && find \
      rust/bins/vesper-guest-agent \
      rust/bins/vesper-mac \
      rust/bins/vesper-screenshot \
      rust/crates/vesper-guest-proto \
      -type f ! -name '.DS_Store' | LC_ALL=C sort
  )"
  {
    printf 'format=rootfs-inputs-v2\n'
    printf 'guest_binaries=rust\n'
    printf 'agent_base_inputs=%s\n' "${base_hash}"
    for rel in deploy/microvm/rootfs.Dockerfile deploy/microvm/guest-agent-rust.Dockerfile rust/Cargo.toml rust/Cargo.lock; do
      printf '%s  %s\n' "$(sha256_file "${repo_root}/${rel}")" "${rel}"
    done
    while IFS= read -r rel; do
      [[ -n "${rel}" ]] || continue
      printf '%s  %s\n' "$(sha256_file "${repo_root}/${rel}")" "${rel}"
    done <<EOF
${rust_files}
EOF
  } | sha256_stdin
}

compute_desktop_rootfs_inputs_hash() {
  local rootfs_hash="$1"
  local desktop_files
  desktop_files="$(
    cd "${repo_root}" && find deploy/microvm/desktop -type f ! -name '.DS_Store' | LC_ALL=C sort
  )"
  {
    printf 'format=desktop-rootfs-inputs-v2\n'
    printf 'rootfs_inputs=%s\n' "${rootfs_hash}"
    for rel in deploy/microvm/desktop-rootfs.Dockerfile deploy/microvm/labwc-rc.xml; do
      printf '%s  %s\n' "$(sha256_file "${repo_root}/${rel}")" "${rel}"
    done
    while IFS= read -r rel; do
      [[ -n "${rel}" ]] || continue
      printf '%s  %s\n' "$(sha256_file "${repo_root}/${rel}")" "${rel}"
    done <<EOF
${desktop_files}
EOF
  } | sha256_stdin
}

kernel_inputs_hash=""
base_inputs_hash=""
rootfs_inputs_hash=""
desktop_rootfs_inputs_hash=""
need_kernel=false
need_rootfs=false
need_desktop_rootfs=false
kernel_reason="up-to-date"
rootfs_reason="up-to-date"
desktop_rootfs_reason="up-to-date"

if [[ "${build_kernel}" = true ]]; then
  kernel_inputs_hash="$(compute_kernel_inputs_hash)"
  if [[ "${force}" = true ]]; then
    need_kernel=true
    kernel_reason="forced"
  elif [[ ! -s "${out_dir}/vmlinux" ]]; then
    need_kernel=true
    kernel_reason="vmlinux missing"
  elif [[ "${auto}" = true ]]; then
    if [[ ! -s "${out_dir}/vmlinux.sha256" ]]; then
      need_kernel=true
      kernel_reason="vmlinux.sha256 missing"
    elif [[ "$(read_trimmed_file "${out_dir}/vmlinux.inputs.sha256")" != "${kernel_inputs_hash}" ]]; then
      need_kernel=true
      kernel_reason="kernel inputs changed"
    fi
  fi
fi

if [[ "${build_rootfs}" = true || "${build_desktop_rootfs}" = true ]]; then
  base_inputs_hash="$(compute_base_inputs_hash)"
  rootfs_inputs_hash="$(compute_rootfs_inputs_hash "${base_inputs_hash}")"
fi

if [[ "${build_rootfs}" = true ]]; then
  if [[ "${force}" = true ]]; then
    need_rootfs=true
    rootfs_reason="forced"
  elif [[ "${auto}" = false ]]; then
    need_rootfs=true
    rootfs_reason="requested"
  elif [[ ! -s "${out_dir}/agent-base.erofs" ]]; then
    need_rootfs=true
    rootfs_reason="agent-base.erofs missing"
  elif [[ ! -s "${out_dir}/agent-base.erofs.sha256" ]]; then
    need_rootfs=true
    rootfs_reason="agent-base.erofs.sha256 missing"
  elif [[ "$(read_trimmed_file "${out_dir}/agent-base.erofs.inputs.sha256")" != "${rootfs_inputs_hash}" ]]; then
    need_rootfs=true
    rootfs_reason="rootfs inputs changed"
  fi
fi

if [[ "${build_desktop_rootfs}" = true ]]; then
  desktop_rootfs_inputs_hash="$(compute_desktop_rootfs_inputs_hash "${rootfs_inputs_hash}")"
  if [[ "${force}" = true ]]; then
    need_desktop_rootfs=true
    desktop_rootfs_reason="forced"
  elif [[ "${auto}" = false ]]; then
    need_desktop_rootfs=true
    desktop_rootfs_reason="requested"
  elif [[ ! -s "${out_dir}/desktop-base.erofs" ]]; then
    need_desktop_rootfs=true
    desktop_rootfs_reason="desktop-base.erofs missing"
  elif [[ ! -s "${out_dir}/desktop-base.erofs.sha256" ]]; then
    need_desktop_rootfs=true
    desktop_rootfs_reason="desktop-base.erofs.sha256 missing"
  elif [[ "$(read_trimmed_file "${out_dir}/desktop-base.erofs.inputs.sha256")" != "${desktop_rootfs_inputs_hash}" ]]; then
    need_desktop_rootfs=true
    desktop_rootfs_reason="desktop rootfs inputs changed"
  fi
fi

if [[ "${check_only}" = true ]]; then
  if [[ "${build_kernel}" = true ]]; then
    if [[ "${need_kernel}" = true ]]; then
      printf 'kernel: rebuild (%s) [inputs=%s]\n' "${kernel_reason}" "${kernel_inputs_hash}"
    else
      printf 'kernel: up-to-date [inputs=%s]\n' "${kernel_inputs_hash}"
    fi
  fi
  if [[ "${build_rootfs}" = true ]]; then
    if [[ "${need_rootfs}" = true ]]; then
      printf 'rootfs: rebuild (%s) [inputs=%s]\n' "${rootfs_reason}" "${rootfs_inputs_hash}"
    else
      printf 'rootfs: up-to-date [inputs=%s]\n' "${rootfs_inputs_hash}"
    fi
    printf 'base_image_inputs=%s\n' "${base_inputs_hash}"
  fi
  if [[ "${build_desktop_rootfs}" = true ]]; then
    if [[ "${need_desktop_rootfs}" = true ]]; then
      printf 'desktop-rootfs: rebuild (%s) [inputs=%s]\n' "${desktop_rootfs_reason}" "${desktop_rootfs_inputs_hash}"
    else
      printf 'desktop-rootfs: up-to-date [inputs=%s]\n' "${desktop_rootfs_inputs_hash}"
    fi
  fi
  exit 0
fi

if [[ "${need_kernel}" = false && "${need_rootfs}" = false && "${need_desktop_rootfs}" = false ]]; then
  if [[ "${build_kernel}" = true ]]; then
    echo "Kernel up to date at ${out_dir}/vmlinux."
  fi
  if [[ "${build_rootfs}" = true ]]; then
    echo "Rootfs up to date at ${out_dir}/agent-base.erofs."
  fi
  if [[ "${build_desktop_rootfs}" = true ]]; then
    echo "Desktop rootfs up to date at ${out_dir}/desktop-base.erofs."
  fi
  exit 0
fi

if ! command -v docker >/dev/null 2>&1 || ! docker info >/dev/null 2>&1; then
  echo "error: Docker is required to rebuild microVM images (kernel=${need_kernel}, rootfs=${need_rootfs}, desktop_rootfs=${need_desktop_rootfs}), but the Docker daemon is not reachable." >&2
  exit 1
fi

mkdir -p "${out_dir}"
tmpdir="$(mktemp -d)"
rootfs_cid=""
erofs_vol="vesper-erofs-work-$$"

cleanup() {
  if [[ -n "${rootfs_cid}" ]]; then
    docker rm -f "${rootfs_cid}" >/dev/null 2>&1 || true
  fi
  docker volume rm -f "${erofs_vol}" >/dev/null 2>&1 || true
  rm -rf "${tmpdir}"
}
trap cleanup EXIT

# Only the rootfs / desktop-rootfs need the base image; a kernel-only build skips it.
if [[ "${need_rootfs}" = true || "${need_desktop_rootfs}" = true ]]; then
  need_base_image=false
  if ! docker image inspect "${base_image}" >/dev/null 2>&1; then
    need_base_image=true
  elif [[ "${base_image}" == "${default_base_image}" ]]; then
    existing_base_hash="$(docker image inspect -f '{{index .Config.Labels "org.vesper.inputs.sha256"}}' "${base_image}" 2>/dev/null || true)"
    if [[ "${existing_base_hash}" != "${base_inputs_hash}" ]]; then
      need_base_image=true
    fi
  fi
  if [[ "${need_base_image}" = true ]]; then
    echo "Building base image ${base_image}..."
    docker build --platform linux/arm64 \
      --label "org.vesper.inputs.sha256=${base_inputs_hash}" \
      -t "${base_image}" "${repo_root}/deploy/agent-base"
  fi
fi

if [[ "${need_kernel}" = true ]]; then
  echo "Building Linux ${kernel_version} arm64 kernel Image (${kernel_reason}) -> ${out_dir}/vmlinux ..."
  kernel_cache_args=()
  if [[ -n "${VESPER_KERNEL_CACHE_FROM:-}" ]]; then
    kernel_cache_args+=(--cache-from "${VESPER_KERNEL_CACHE_FROM}")
  fi
  if [[ -n "${VESPER_KERNEL_CACHE_TO:-}" ]]; then
    kernel_cache_args+=(--cache-to "${VESPER_KERNEL_CACHE_TO}")
  fi
  docker buildx build \
    --platform linux/arm64 \
    --build-arg "KERNEL_VERSION=${kernel_version}" \
    "${kernel_cache_args[@]}" \
    -f "${script_dir}/kernel.Dockerfile" \
    --output "type=local,dest=${tmpdir}/kernel-out" \
    "${script_dir}"
  install -m 0644 "${tmpdir}/kernel-out/vmlinux" "${out_dir}/vmlinux"
  install -m 0644 "${tmpdir}/kernel-out/kernel.config" "${out_dir}/kernel.config"
  write_sha256_sidecar "${out_dir}/vmlinux"
  write_file_atomic "${out_dir}/vmlinux.inputs.sha256" "${kernel_inputs_hash}"
elif [[ "${build_kernel}" = true ]]; then
  echo "Kernel already up to date at ${out_dir}/vmlinux (pass --force --kernel to rebuild)."
fi

if [[ "${need_rootfs}" = true || "${need_desktop_rootfs}" = true ]]; then
  echo "Cross-compiling Rust guest binaries (vesper-guest-agent, mac, screenshot; static linux/arm64 musl)..."
  "${repo_root}/scripts/build-rust-guest-agent.sh" --out-dir "${tmpdir}" >/dev/null

  echo "Building rootfs stage image..."
  docker build \
    --platform linux/arm64 \
    --build-arg "BASE_IMAGE=${base_image}" \
    -f "${script_dir}/rootfs.Dockerfile" \
    -t vesper/agent-rootfs:dev \
    "${tmpdir}"
fi

if [[ "${need_rootfs}" = true ]]; then
  echo "Packing agent-base.erofs -> ${out_dir}/agent-base.erofs (${rootfs_reason})..."
  rootfs_cid="$(docker create --platform linux/arm64 vesper/agent-rootfs:dev)"
  docker volume create "${erofs_vol}" >/dev/null
  docker export "${rootfs_cid}" | docker run --rm -i --platform linux/arm64 \
    -v "${erofs_vol}:/work" \
    -v "${out_dir}:/out" \
    alpine:3.25 sh -euxc '
      apk add --no-cache erofs-utils tar >/dev/null
      rm -rf /work/rootfs
      mkdir -p /work/rootfs
      tar --numeric-owner -xf - -C /work/rootfs
      rm -f /work/rootfs/.dockerenv
      mkdir -p /work/rootfs/dev /work/rootfs/proc /work/rootfs/sys /work/rootfs/tmp /work/rootfs/run /work/rootfs/mnt
      chmod 1777 /work/rootfs/tmp
      mkfs.erofs -zlz4hc /out/agent-base.erofs.tmp /work/rootfs
      mv -f /out/agent-base.erofs.tmp /out/agent-base.erofs
      rm -rf /work/rootfs
    '
  docker rm -f "${rootfs_cid}" >/dev/null 2>&1 || true
  rootfs_cid=""
  write_sha256_sidecar "${out_dir}/agent-base.erofs"
  write_file_atomic "${out_dir}/agent-base.erofs.inputs.sha256" "${rootfs_inputs_hash}"
elif [[ "${build_rootfs}" = true ]]; then
  echo "Rootfs already up to date at ${out_dir}/agent-base.erofs (pass --force --rootfs to rebuild)."
fi

if [[ "${need_desktop_rootfs}" = true ]]; then
  echo "Building desktop rootfs stage image (${desktop_rootfs_reason})..."
  cp "${script_dir}/labwc-rc.xml" "${tmpdir}/labwc-rc.xml"
  cp -R "${script_dir}/desktop" "${tmpdir}/desktop"
  docker build \
    --platform linux/arm64 \
    --build-arg "ROOTFS_IMAGE=vesper/agent-rootfs:dev" \
    -f "${script_dir}/desktop-rootfs.Dockerfile" \
    -t vesper/desktop-rootfs:dev \
    "${tmpdir}"

  echo "Packing desktop-base.erofs -> ${out_dir}/desktop-base.erofs ..."
  rootfs_cid="$(docker create --platform linux/arm64 vesper/desktop-rootfs:dev)"
  docker volume create "${erofs_vol}" >/dev/null 2>&1 || true
  docker export "${rootfs_cid}" | docker run --rm -i --platform linux/arm64 \
    -v "${erofs_vol}:/work" \
    -v "${out_dir}:/out" \
    alpine:3.25 sh -euxc '
      apk add --no-cache erofs-utils tar >/dev/null
      rm -rf /work/rootfs
      mkdir -p /work/rootfs
      tar --numeric-owner -xf - -C /work/rootfs
      rm -f /work/rootfs/.dockerenv
      mkdir -p /work/rootfs/dev /work/rootfs/proc /work/rootfs/sys /work/rootfs/tmp /work/rootfs/run /work/rootfs/mnt /work/rootfs/run/user/1000
      chmod 1777 /work/rootfs/tmp
      chmod 0700 /work/rootfs/run/user/1000
      chown 1000:1000 /work/rootfs/run/user/1000
      mkfs.erofs -zlz4hc /out/desktop-base.erofs.tmp /work/rootfs
      mv -f /out/desktop-base.erofs.tmp /out/desktop-base.erofs
      rm -rf /work/rootfs
    '
  docker rm -f "${rootfs_cid}" >/dev/null 2>&1 || true
  rootfs_cid=""
  write_sha256_sidecar "${out_dir}/desktop-base.erofs"
  write_file_atomic "${out_dir}/desktop-base.erofs.inputs.sha256" "${desktop_rootfs_inputs_hash}"
elif [[ "${build_desktop_rootfs}" = true ]]; then
  echo "Desktop rootfs already up to date at ${out_dir}/desktop-base.erofs (pass --force --desktop-rootfs to rebuild)."
fi

ls -lh "${out_dir}"

#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"

pg_dir=""
out_dir=""
skip_smoke=0

usage() {
  cat <<'EOF'
Usage: bundle-postgres-linux.sh [--pg-dir <prefix>] [--skip-smoke] [out_dir]

Bundles a relocatable PostgreSQL 17 runtime for Linux desktop packaging.
Locates PostgreSQL from:
  1. --pg-dir <prefix> (if provided)
  2. nixpkgs#postgresql_17 via nix (if nix is available)
  3. System PostgreSQL via pg_config or /usr/lib/postgresql/17
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --pg-dir)
      if [[ $# -lt 2 ]]; then
        echo "missing argument for --pg-dir" >&2
        exit 1
      fi
      pg_dir="$2"
      shift 2
      ;;
    --skip-smoke)
      skip_smoke=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    -*)
      echo "unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
    *)
      if [[ -n "${out_dir}" ]]; then
        echo "unexpected positional argument: $1" >&2
        usage >&2
        exit 1
      fi
      out_dir="$1"
      shift
      ;;
  esac
done

out_dir="${out_dir:-${repo_root}/linux/staged/postgres}"

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "bundle-postgres-linux.sh only runs on Linux" >&2
  exit 1
fi

for req in python3 ldd patchelf file; do
  if ! command -v "${req}" >/dev/null 2>&1; then
    echo "required tool not found on PATH: ${req}" >&2
    exit 1
  fi
done

store_paths=()
pg_bindir=""
pg_libdir=""
pg_pkglibdir=""
pg_sharedir=""

if [[ -n "${pg_dir}" ]]; then
  if [[ ! -d "${pg_dir}" ]]; then
    echo "--pg-dir does not exist: ${pg_dir}" >&2
    exit 1
  fi
  store_paths+=("${pg_dir}")
  if [[ -x "${pg_dir}/bin/pg_config" ]]; then
    pg_bindir="$("${pg_dir}/bin/pg_config" --bindir)"
    pg_libdir="$("${pg_dir}/bin/pg_config" --libdir)"
    pg_pkglibdir="$("${pg_dir}/bin/pg_config" --pkglibdir)"
    pg_sharedir="$("${pg_dir}/bin/pg_config" --sharedir)"
  fi
elif command -v nix >/dev/null 2>&1; then
  echo "Resolving nixpkgs#postgresql_17 via nix..."
  while IFS= read -r p; do
    [[ -n "${p}" ]] && store_paths+=("${p}")
  done < <(
    nix build --no-link --print-out-paths nixpkgs#postgresql_17 nixpkgs#postgresql_17.lib 2>/dev/null \
      || nix build --no-link --print-out-paths nixpkgs#postgresql_17
  )
  if [[ ${#store_paths[@]} -eq 0 ]]; then
    echo "nix build nixpkgs#postgresql_17 printed no store paths" >&2
    exit 1
  fi
else
  echo "Resolving system PostgreSQL..."
  if command -v pg_config >/dev/null 2>&1; then
    pg_bindir="$(pg_config --bindir)"
    pg_libdir="$(pg_config --libdir)"
    pg_pkglibdir="$(pg_config --pkglibdir)"
    pg_sharedir="$(pg_config --sharedir)"
  elif [[ -x "/usr/lib/postgresql/17/bin/postgres" ]]; then
    pg_bindir="/usr/lib/postgresql/17/bin"
    pg_libdir="/usr/lib"
    pg_pkglibdir="/usr/lib/postgresql/17/lib"
    pg_sharedir="/usr/share/postgresql/17"
  else
    echo "could not locate PostgreSQL (pass --pg-dir, install nix, or install postgresql-17)" >&2
    exit 1
  fi
fi

tmp_stage="${out_dir}.stage.$$"
rm -rf "${tmp_stage}"
mkdir -p "${tmp_stage}/bin" "${tmp_stage}/lib/postgresql" "${tmp_stage}/share"

find_file_in_stores() {
  local rel="$1"
  if [[ -n "${pg_bindir}" && "${rel}" == bin/* ]]; then
    local name="${rel#bin/}"
    if [[ -e "${pg_bindir}/${name}" ]]; then
      printf '%s\n' "${pg_bindir}/${name}"
      return 0
    fi
  fi
  for sp in "${store_paths[@]}"; do
    if [[ -e "${sp}/${rel}" ]]; then
      printf '%s\n' "${sp}/${rel}"
      return 0
    fi
  done
  return 1
}

pg_bins=(postgres initdb pg_isready pg_ctl psql pg_dump pg_restore)
for b in "${pg_bins[@]}"; do
  src="$(find_file_in_stores "bin/${b}")" || {
    echo "missing PostgreSQL binary: bin/${b}" >&2
    exit 1
  }
  cp -L "${src}" "${tmp_stage}/bin/${b}"
  chmod 0755 "${tmp_stage}/bin/${b}"
done

# Copy top-level PostgreSQL shared libraries, loadable modules, and share data.
copy_so_dir() {
  local src_dir="$1"
  local dst_dir="$2"
  if [[ -d "${src_dir}" ]]; then
    while IFS= read -r -d '' f; do
      local base
      base="$(basename "${f}")"
      cp -L "${f}" "${dst_dir}/${base}"
      chmod 0755 "${dst_dir}/${base}"
    done < <(find "${src_dir}" -maxdepth 1 \( -name '*.so' -o -name '*.so.*' \) -print0)
  fi
}

if [[ ${#store_paths[@]} -gt 0 ]]; then
  for sp in "${store_paths[@]}"; do
    copy_so_dir "${sp}/lib" "${tmp_stage}/lib"
    copy_so_dir "${sp}/lib/postgresql" "${tmp_stage}/lib/postgresql"
    if [[ -d "${sp}/share/postgresql" && ! -d "${tmp_stage}/share/postgresql" ]]; then
      cp -R -L "${sp}/share/postgresql" "${tmp_stage}/share/postgresql"
      chmod -R u+rwX,go+rX "${tmp_stage}/share/postgresql"
    fi
  done
fi

if [[ -n "${pg_pkglibdir}" && -d "${pg_pkglibdir}" ]]; then
  copy_so_dir "${pg_pkglibdir}" "${tmp_stage}/lib/postgresql"
fi

if [[ -n "${pg_libdir}" && -d "${pg_libdir}" ]]; then
  while IFS= read -r -d '' f; do
    base="$(basename "${f}")"
    if [[ ! -e "${tmp_stage}/lib/${base}" ]]; then
      cp -L "${f}" "${tmp_stage}/lib/${base}"
      chmod 0755 "${tmp_stage}/lib/${base}"
    fi
  done < <(find "${pg_libdir}" -maxdepth 1 -name 'libpq.so*' -print0)
fi

if [[ -n "${pg_sharedir}" && -d "${pg_sharedir}" && ! -d "${tmp_stage}/share/postgresql" ]]; then
  cp -R -L "${pg_sharedir}" "${tmp_stage}/share/postgresql"
  chmod -R u+rwX,go+rX "${tmp_stage}/share/postgresql"
fi

if [[ ! -d "${tmp_stage}/share/postgresql" ]]; then
  echo "missing PostgreSQL share directory (share/postgresql)" >&2
  exit 1
fi

echo "Bundling ELF shared library dependencies and rewriting RPATH -> \$ORIGIN ..."
python3 - "${tmp_stage}" <<'PY'
import os
import re
import shutil
import subprocess
import sys

stage = os.path.abspath(sys.argv[1])
bin_dir = os.path.join(stage, "bin")
lib_dir = os.path.join(stage, "lib")
pg_lib_dir = os.path.join(lib_dir, "postgresql")

# Core glibc / dynamic linker / kernel vDSO libraries that must come from the target host.
EXCLUDED_PREFIXES = (
    "linux-vdso.so",
    "linux-gate.so",
    "ld-linux",
    "ld-musl",
    "libc.so.",
    "libm.so.",
    "libdl.so.",
    "librt.so.",
    "libpthread.so.",
    "libresolv.so.",
    "libutil.so.",
    "libnss_",
    "libanl.so.",
    "libBrokenLocale.so.",
    "libgcc_s.so.",
)

def is_excluded(soname: str) -> bool:
    return any(soname.startswith(prefix) for prefix in EXCLUDED_PREFIXES)

def is_elf(path: str) -> bool:
    if not os.path.isfile(path) or os.path.islink(path):
        return False
    try:
        with open(path, "rb") as fh:
            return fh.read(4) == b"\x7fELF"
    except OSError:
        return False

def collect_elfs():
    res = []
    for sub in ("bin", "lib"):
        root = os.path.join(stage, sub)
        for dp, _, fns in os.walk(root):
            for fn in sorted(fns):
                p = os.path.join(dp, fn)
                if is_elf(p):
                    res.append(p)
    return res

LDD_RE = re.compile(r"^\s*(\S+)\s*=>\s*(\S+)\s*\(0x")

def ldd_deps(path: str):
    proc = subprocess.run(["ldd", path], text=True, capture_output=True, check=False)
    deps = []
    for line in proc.stdout.splitlines():
        m = LDD_RE.match(line)
        if not m:
            continue
        soname, resolved = m.group(1), m.group(2)
        if resolved == "not" or not os.path.exists(resolved):
            continue
        deps.append((soname, resolved))
    return deps

# 1. Recursively copy non-core shared library dependencies into lib/.
seen = set()
changed = True
while changed:
    changed = False
    for elf in collect_elfs():
        if elf in seen:
            continue
        seen.add(elf)
        for soname, resolved in ldd_deps(elf):
            if is_excluded(soname):
                continue
            dst = os.path.join(lib_dir, soname)
            if not os.path.exists(dst):
                shutil.copy2(os.path.realpath(resolved), dst)
                os.chmod(dst, 0o755)
                changed = True

# 2. Rewrite RPATH on every staged ELF binary/shared library so it is relocatable.
for elf in collect_elfs():
    os.chmod(elf, 0o755)
    parent = os.path.dirname(elf)
    if parent == bin_dir:
        rpath = "$ORIGIN/../lib"
    elif parent == pg_lib_dir:
        rpath = "$ORIGIN/.."
    else:
        rpath = "$ORIGIN"
    subprocess.check_call(["patchelf", "--force-rpath", "--set-rpath", rpath, elf])

# 3. Patch any compiled-in nixpkgs tzdata store path to /usr/share/zoneinfo in place.
TZ_RE = re.compile(rb"/nix/store/[0-9a-z]{32}-tzdata-[^/\x00]+/share/zoneinfo")
SYSTEM_TZDIR = b"/usr/share/zoneinfo"
for elf in collect_elfs():
    with open(elf, "rb") as fh:
        data = fh.read()
    out = bytearray(data)
    for m in TZ_RE.finditer(data):
        s, e = m.span()
        if (s > 0 and data[s - 1] != 0) or data[e] != 0:
            raise RuntimeError(f"tzdata path in {elf} is not a standalone C string")
        out[s:e] = SYSTEM_TZDIR + b"\0" * ((e - s) - len(SYSTEM_TZDIR))
    if out != data:
        with open(elf, "wb") as fh:
            fh.write(out)

# 4. Verify no unrelocated /nix/store tzdata paths or RPATHs remain.
for elf in collect_elfs():
    rpath_out = subprocess.check_output(["patchelf", "--print-rpath", elf], text=True).strip()
    if "/nix/store/" in rpath_out:
        raise RuntimeError(f"unrelocated /nix/store RPATH in {elf}: {rpath_out}")
    with open(elf, "rb") as fh:
        if re.search(rb"/nix/store/[^\x00]*tzdata", fh.read()):
            raise RuntimeError(f"unpatched /nix/store tzdata path in {elf}")

print(f"Verified {len(collect_elfs())} relocatable ELF binaries/libraries.")
PY

# Debian compiles in <prefix>/lib as $libdir. Give those builds their
# expected module paths while keeping one copy in the pgembed layout.
if [[ "${pg_pkglibdir}" == "${pg_bindir%/bin}/lib" ]]; then
  for module in "${tmp_stage}"/lib/postgresql/*.so; do
    [[ -f "$module" && ! -e "${tmp_stage}/lib/${module##*/}" ]] || continue
    ln -s "postgresql/${module##*/}" "${tmp_stage}/lib/${module##*/}"
  done
fi

if [[ "${skip_smoke}" -eq 0 ]]; then
  echo "Smoke-testing relocated PostgreSQL 17 initdb + Unix-socket startup + pg_trgm..."
  smoke_dir="$(mktemp -d /tmp/vesper-pg-smoke.XXXXXX)"
  cleanup_smoke() {
    if [[ -f "${smoke_dir}/data/postmaster.pid" ]]; then
      "${tmp_stage}/bin/pg_ctl" -D "${smoke_dir}/data" -m immediate stop >/dev/null 2>&1 || true
    fi
    rm -rf "${smoke_dir}"
  }
  trap cleanup_smoke EXIT

  mkdir -p "${smoke_dir}/sock"
  chmod 0700 "${smoke_dir}/sock"
  env -i PATH=/usr/bin:/bin \
    "${tmp_stage}/bin/initdb" -D "${smoke_dir}/data" --username=vesper --auth=trust --encoding=UTF8 --locale=C --no-instructions >/dev/null
  env -i PATH=/usr/bin:/bin \
    "${tmp_stage}/bin/pg_ctl" -D "${smoke_dir}/data" -l "${smoke_dir}/pg.log" \
    -o "-k ${smoke_dir}/sock -h '' -c timezone=UTC -c log_timezone=UTC" start >/dev/null
  env -i PATH=/usr/bin:/bin \
    "${tmp_stage}/bin/pg_isready" -h "${smoke_dir}/sock" -U vesper >/dev/null
  env -i PATH=/usr/bin:/bin \
    "${tmp_stage}/bin/psql" -h "${smoke_dir}/sock" -U vesper -d postgres \
    -c "CREATE EXTENSION IF NOT EXISTS pg_trgm; SELECT array_length(show_trgm('vesper'), 1);" >/dev/null
  env -i PATH=/usr/bin:/bin \
    "${tmp_stage}/bin/psql" -h "${smoke_dir}/sock" -U vesper -d postgres -v ON_ERROR_STOP=1 \
    -c "SELECT now() AT TIME ZONE 'America/Los_Angeles';" >/dev/null
  env -i PATH=/usr/bin:/bin \
    "${tmp_stage}/bin/pg_ctl" -D "${smoke_dir}/data" -m fast stop >/dev/null
  rm -rf "${smoke_dir}"
  trap - EXIT
fi

mkdir -p "$(dirname "${out_dir}")"
rm -rf "${out_dir}"
mv "${tmp_stage}" "${out_dir}"
du -sh "${out_dir}"

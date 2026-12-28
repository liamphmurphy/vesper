# syntax=docker/dockerfile:1
# The image every managed run's turns execute in: git, gh,
# common toolchains and both harness CLIs. Projects can extend it.
# Nix lets a turn install any tool it needs without root (nix profile
# install nixpkgs#protobuf).
FROM nixos/nix:2.36.0 AS nix

FROM node:26.15.1-bookworm-slim

# ffmpeg, numpy and Pillow let a coding chat render videos with code (chat
# videos encode H.264 MP4s); python3-venv lets it install anything else it
# needs without touching the system Python.
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git openssh-client make jq ripgrep python3 build-essential gnupg \
      ffmpeg python3-numpy python3-pil python3-venv \
 && curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg -o /usr/share/keyrings/githubcli.gpg \
 && echo "deb [arch=$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli.gpg] https://cli.github.com/packages stable main" \
      > /etc/apt/sources.list.d/github-cli.list \
 && apt-get update && apt-get install -y --no-install-recommends gh \
 && rm -rf /var/lib/apt/lists/*

# The docker CLI only: turns get a Docker API through the runner's sandboxing
# proxy (DOCKER_HOST), never the host's daemon or socket.
ARG DOCKER_CLI_VERSION=29.10.2
RUN arch="$(uname -m)" \
 && curl -fsSL "https://download.docker.com/linux/static/stable/${arch}/docker-${DOCKER_CLI_VERSION}.tgz" \
    | tar -xz -C /usr/local/bin --strip-components=1 docker/docker
# Compose, so an agent can bring up an app's stack: its builds use the classic
# builder (the proxy refuses BuildKit) and its ./ binds become mounts of the
# run's checkout.
ARG COMPOSE_VERSION=v2.40.3
RUN mkdir -p /usr/local/lib/docker/cli-plugins \
 && curl -fsSL "https://github.com/docker/compose/releases/download/${COMPOSE_VERSION}/docker-compose-linux-$(uname -m)" \
    -o /usr/local/lib/docker/cli-plugins/docker-compose \
 && chmod +x /usr/local/lib/docker/cli-plugins/docker-compose

COPY --from=nix /nix /nix
RUN groupadd --system nixbld \
 && for i in $(seq 1 8); do useradd --system --no-create-home --home-dir /var/empty --shell /usr/sbin/nologin \
      --gid nixbld --groups nixbld "nixbld$i"; done \
 && mkdir -p /etc/nix \
 && printf '%s\n' 'build-users-group = nixbld' 'experimental-features = nix-command flakes' \
      'sandbox = false' 'auto-optimise-store = true' > /etc/nix/nix.conf
# Turns reach the store through the daemon; what a turn installs lands in its
# run's home profile, which later turns of the run keep.
ENV NIX_REMOTE=daemon
ENV PATH="/home/node/.nix-profile/bin:${PATH}:/nix/var/nix/profiles/default/bin"

# Harness CLI versions (adapters in rust/crates/vesper-harness).
ARG CLAUDE_CODE_VERSION=2.1.355
ARG CODEX_VERSION=0.179.0
RUN npm install -g --no-fund --no-audit \
      @anthropic-ai/claude-code@${CLAUDE_CODE_VERSION} @openai/codex@${CODEX_VERSION} \
 && npm cache clean --force

# Antigravity (agy). Google publishes no npm package, so pin the release slug
# (`<version>-<build>`) and SHA-512 checksums from the installer's manifests:
# https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_<arch>.json
# A failed install fails the build: an image without agy breaks every Antigravity
# turn. Pass --build-arg INSTALL_ANTIGRAVITY=false to omit it.
ARG INSTALL_ANTIGRAVITY=true
ARG AGY_RELEASE=1.6.2-5702762789470208
ARG AGY_SHA512_AMD64=97ce6d696c04f8cc871a92097c043e0f9d092298963a7ec2af8d9b5f72d83dc2b62ebb067fbf2ab8d4d06bbabb91408504dbfd24f93f557fd39d40088cdae971
ARG AGY_SHA512_ARM64=5c5bdf9015fb5df32726e4e79d87ff19739288135281958f8c79291e2b14421283a454c3933600cc11dc0e4bc905bc62103d09df5b53046604afea968a35d05d
RUN if [ "$INSTALL_ANTIGRAVITY" = true ]; then \
      set -eu; \
      arch="$(dpkg --print-architecture)"; \
      case "$arch" in \
        amd64) path="linux-x64/cli_linux_x64.tar.gz"; want="$AGY_SHA512_AMD64" ;; \
        arm64) path="linux-arm/cli_linux_arm64.tar.gz"; want="$AGY_SHA512_ARM64" ;; \
        *) echo "no agy checksum pinned for $arch" >&2; exit 1 ;; \
      esac; \
      curl -fsSL -o /tmp/agy.tgz "https://storage.googleapis.com/antigravity-public/antigravity-cli/${AGY_RELEASE}/${path}"; \
      echo "${want}  /tmp/agy.tgz" | sha512sum -c -; \
      tar -xzf /tmp/agy.tgz -C /tmp antigravity; \
      install -m 0755 /tmp/antigravity /usr/local/bin/agy; \
      test "$(HOME=/tmp/agy-home agy --version)" = "${AGY_RELEASE%%-*}"; \
      rm -rf /tmp/agy.tgz /tmp/antigravity /tmp/agy-home; \
    fi
ENV AGY_CLI_DISABLE_AUTO_UPDATE=1

# Browser system libraries are installed once in the image. Browser revisions
# follow each project's Playwright lockfile and live in the persistent cache.
ARG PLAYWRIGHT_VERSION=1.66.1
RUN npx --yes playwright@${PLAYWRIGHT_VERSION} install-deps chromium

# `screenshot` (rust/bins/vesper-screenshot) needs a browser in every run, whatever
# the project uses, so the small headless build ships in the image, apart from
# the projects' PLAYWRIGHT_BROWSERS_PATH.
RUN PLAYWRIGHT_BROWSERS_PATH=/opt/vesper/browsers \
    npx --yes playwright@${PLAYWRIGHT_VERSION} install chromium-headless-shell \
 && chmod -R a+rX /opt/vesper/browsers

# Pinned git-lfs binary (verified with SHA-256) so Git LFS repositories work
# inside microVMs via Vesper's trusted host-injected filter config and read-only
# `git.vesper.internal` LFS proxy.
ARG GIT_LFS_VERSION=v3.7.1
ARG GIT_LFS_SHA256_AMD64=1c0b6ee5200ca708c5cebebb18fdeb0e1c98f1af5c1a9cba205a4c0ab5a5ec08
ARG GIT_LFS_SHA256_ARM64=73a9c90eeb4312133a63c3eaee0c38c019ea7bfa0953d174809d25b18588dd8d
RUN set -eu; \
    arch="$(dpkg --print-architecture)"; \
    case "$arch" in \
      amd64) want="$GIT_LFS_SHA256_AMD64" ;; \
      arm64) want="$GIT_LFS_SHA256_ARM64" ;; \
      *) echo "no git-lfs checksum pinned for $arch" >&2; exit 1 ;; \
    esac; \
    tarball="git-lfs-linux-${arch}-${GIT_LFS_VERSION}.tar.gz"; \
    curl -fsSL -o /tmp/git-lfs.tgz "https://github.com/git-lfs/git-lfs/releases/download/${GIT_LFS_VERSION}/${tarball}"; \
    echo "${want}  /tmp/git-lfs.tgz" | sha256sum -c -; \
    tar -xzf /tmp/git-lfs.tgz -C /tmp "git-lfs-${GIT_LFS_VERSION#v}/git-lfs"; \
    install -m 0755 "/tmp/git-lfs-${GIT_LFS_VERSION#v}/git-lfs" /usr/bin/git-lfs; \
    rm -rf /tmp/git-lfs.tgz "/tmp/git-lfs-${GIT_LFS_VERSION#v}"

# Pinned sccache binary (musl static, verified with SHA-256) so Rust builds
# share per-repo compiled artifacts through http://cache.vesper.internal/build/rust/.
ARG SCCACHE_VERSION=v0.21.0
ARG SCCACHE_SHA256_AMD64=178e37c0b0d48f8f95f72b6ea9e1f2c1327be93822dc98de36d25c851dc65c80
ARG SCCACHE_SHA256_ARM64=3665b29aa28a6bf40eb13cbc559a0597822d3cf6c868015de1dacd8372266918
RUN set -eu; \
    arch="$(dpkg --print-architecture)"; \
    case "$arch" in \
      amd64) target="x86_64-unknown-linux-musl"; want="$SCCACHE_SHA256_AMD64" ;; \
      arm64) target="aarch64-unknown-linux-musl"; want="$SCCACHE_SHA256_ARM64" ;; \
      *) echo "no sccache checksum pinned for $arch" >&2; exit 1 ;; \
    esac; \
    tarball="sccache-${SCCACHE_VERSION}-${target}.tar.gz"; \
    curl -fsSL -o /tmp/sccache.tgz "https://github.com/mozilla/sccache/releases/download/${SCCACHE_VERSION}/${tarball}"; \
    echo "${want}  /tmp/sccache.tgz" | sha256sum -c -; \
    tar -xzf /tmp/sccache.tgz -C /tmp "sccache-${SCCACHE_VERSION}-${target}/sccache"; \
    install -m 0755 "/tmp/sccache-${SCCACHE_VERSION}-${target}/sccache" /usr/local/bin/sccache; \
    rm -rf /tmp/sccache.tgz "/tmp/sccache-${SCCACHE_VERSION}-${target}"

# The node user (uid 1000) runs turns. A new named volume copies /workspace's
# ownership from the image, so the agent can write to it.
RUN mkdir -p /cache /workspace && chown node:node /cache /workspace
USER node
ENV HOME=/home/node
WORKDIR /workspace
CMD ["sh"]

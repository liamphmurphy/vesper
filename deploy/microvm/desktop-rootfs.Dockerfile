# syntax=docker/dockerfile:1
# Layered graphical Linux arm64 desktop microVM rootfs built directly on top of
# the standard agent rootfs (`vesper/agent-rootfs:dev`).
#
# Runs headless `labwc` (wlroots pixman renderer — zero host GPU/DRM kernel
# requirements) supervised by `vesper-guest-agent` PID 1 and streamed to
# Vesper's native Metal viewer over `AF_VSOCK` `PORT_DISPLAY = 2001`.
ARG ROOTFS_IMAGE=vesper/agent-rootfs:dev
FROM ${ROOTFS_IMAGE}

USER root

# Install headless Wayland desktop stack:
# - labwc: lightweight wlroots stacking compositor (screencopy, output-management,
#   virtual-pointer, virtual-keyboard, data-control clipboard)
# - foot: lightweight native Wayland terminal (no OpenGL required under pixman)
# - xwayland + dbus-user-session + fonts + icons: desktop app compatibility
# - chromium: headed browser for live web dev & Co-Pilot workflows
# - pipewire / wireplumber: audio pipeline (ready for PORT_DISPLAY Opus streaming)
RUN apt-get update && apt-get install -y --no-install-recommends \
      labwc \
      foot \
      xwayland \
      dbus-user-session \
      xdg-utils \
      wl-clipboard \
      fonts-dejavu-core \
      fonts-liberation \
      fonts-noto-color-emoji \
      adwaita-icon-theme \
      chromium \
      pipewire \
      pipewire-bin \
      pipewire-pulse \
      wireplumber \
 && rm -rf /var/lib/apt/lists/*

# Default labwc configuration (dark theme, clean decorations, keyboard shortcuts).
RUN mkdir -p /etc/xdg/labwc /run/user/1000 \
 && chmod 0700 /run/user/1000 \
 && chown 1000:1000 /run/user/1000

COPY labwc-rc.xml /etc/xdg/labwc/rc.xml
RUN chmod 0644 /etc/xdg/labwc/rc.xml

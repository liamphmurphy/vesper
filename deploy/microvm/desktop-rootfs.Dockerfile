# syntax=docker/dockerfile:1
# Layered graphical Linux arm64 desktop microVM rootfs built directly on top of
# the standard agent rootfs (`vesper/agent-rootfs:dev`).
#
# Runs headless `labwc` (wlroots pixman renderer — zero host GPU/DRM kernel
# requirements) supervised by `vesper-guest-agent` PID 1 and streamed to
# Vesper's native Metal viewer over `AF_VSOCK` `PORT_DISPLAY = 2001`.
ARG ROOTFS_IMAGE=vesper/agent-rootfs:dev
# Must match the Debian release of ROOTFS_IMAGE (bookworm) so the labwc binary
# links against the same shared libraries.
ARG LABWC_BUILDER_IMAGE=debian:bookworm-slim

# labwc is not packaged for Debian bookworm (main or backports; it first ships in
# trixie), and bookworm's wlroots (0.15) predates the virtual-pointer and
# virtual-keyboard support labwc gained in 0.6. Build labwc 0.6.6 against wlroots
# 0.16.2 (linked statically, both pinned by commit), whose dependencies bookworm
# does satisfy.
FROM ${LABWC_BUILDER_IMAGE} AS labwc-builder
ARG WLROOTS_REF=0.16.2
ARG WLROOTS_COMMIT=0a32b5a74db06a27bee55a47205951bb277a9657
ARG LABWC_REF=0.6.6
ARG LABWC_COMMIT=7af5f1d5ceea6db6529ad2beb9c3cad94f74f719
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates git build-essential meson ninja-build pkg-config \
      hwdata wayland-protocols libwayland-dev libdrm-dev libxkbcommon-dev \
      libudev-dev libpixman-1-dev libseat-dev libinput-dev libgbm-dev \
      libegl-dev libgles-dev xwayland libxcb1-dev libxcb-composite0-dev \
      libxcb-render0-dev libxcb-res0-dev libxcb-xfixes0-dev libxcb-icccm4-dev \
      libxml2-dev libglib2.0-dev libcairo2-dev libpango1.0-dev libpng-dev \
      librsvg2-dev \
 && rm -rf /var/lib/apt/lists/*
RUN git clone --depth 1 --branch "${LABWC_REF}" https://github.com/labwc/labwc.git /src/labwc \
 && test "$(git -C /src/labwc rev-parse HEAD)" = "${LABWC_COMMIT}" \
 && git clone --depth 1 --branch "${WLROOTS_REF}" https://gitlab.freedesktop.org/wlroots/wlroots.git /src/labwc/subprojects/wlroots \
 && test "$(git -C /src/labwc/subprojects/wlroots rev-parse HEAD)" = "${WLROOTS_COMMIT}"
RUN cd /src/labwc \
 && meson setup build --prefix=/usr --buildtype=release \
      -Dxwayland=enabled -Dman-pages=disabled -Dnls=disabled \
      -Dwlroots:examples=false -Dwlroots:xwayland=enabled \
 && ninja -C build \
 && DESTDIR=/out meson install -C build --skip-subprojects

FROM ${ROOTFS_IMAGE}

USER root

# Install headless Wayland desktop stack:
# - labwc: lightweight wlroots stacking compositor (screencopy, output-management,
#   virtual-pointer, virtual-keyboard, data-control clipboard); built from
#   source in labwc-builder above, so only its runtime libraries are listed
# - waybar + swaybg + wofi: native Wayland taskbar, wallpaper, and app launcher
# - foot + thunar + mousepad + chromium: terminal, file manager, editor, browser
# - xwayland + dbus-user-session + fonts + icons: desktop app compatibility
# - pipewire / wireplumber: audio pipeline (ready for PORT_DISPLAY audio streaming)
#
# dbus-user-session depends on libpam-systemd, which pulls in systemd-sysv and
# replaces /sbin/init (the vesper-guest-agent from the base rootfs) with a
# systemd symlink. The VM would then boot systemd, never start the agent, and
# time out waiting on vsock. Save the agent first and put it back afterwards.
RUN cp /sbin/init /tmp/vesper-guest-agent \
 && apt-get update && apt-get install -y --no-install-recommends \
      libwayland-server0 libdrm2 libxkbcommon0 libudev1 libpixman-1-0 \
      libseat1 libinput10 libgbm1 libegl1 libgles2 libxcb1 \
      libxcb-composite0 libxcb-render0 libxcb-res0 libxcb-xfixes0 \
      libxcb-icccm4 libxml2 libglib2.0-0 libcairo2 libpango-1.0-0 \
      libpangocairo-1.0-0 libpng16-16 librsvg2-2 \
      foot \
      waybar \
      swaybg \
      wofi \
      thunar \
      mousepad \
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
 && rm -rf /var/lib/apt/lists/* \
 && rm -f /sbin/init \
 && install -m 0755 /tmp/vesper-guest-agent /sbin/init \
 && rm -f /tmp/vesper-guest-agent
# Fail the build if anything replaced the guest agent as PID 1.
RUN test -f /sbin/init && test ! -L /sbin/init

COPY --from=labwc-builder /out/usr/ /usr/
# Fail the build if any labwc shared library is missing from the list above.
RUN ! ldd /usr/bin/labwc | grep -q 'not found'

# Default labwc + Wayland desktop shell configuration (dark theme, taskbar,
# wallpaper, app launcher, right-click menu, styled terminal, and Wayland Chromium).
RUN mkdir -p /etc/xdg/labwc /etc/xdg/waybar /etc/xdg/wofi /etc/xdg/foot \
             /etc/gtk-3.0 /usr/share/themes/VesperDark/openbox-3 \
             /usr/share/vesper /usr/share/applications /run/user/1000 \
 && chmod 0700 /run/user/1000 \
 && chown 1000:1000 /run/user/1000 \
 && python3 -c "import numpy as np; from PIL import Image; \
w, h = 1920, 1080; \
y, x = np.mgrid[0:h, 0:w].astype(np.float32); \
nx, ny = x / w, y / h; \
glow1 = np.exp(-(((nx - 0.22) ** 2) / 0.14 + ((ny - 0.18) ** 2) / 0.16)); \
glow2 = np.exp(-(((nx - 0.80) ** 2) / 0.18 + ((ny - 0.82) ** 2) / 0.20)); \
r = np.clip(14 + 10 * ny + 18 * glow1 + 26 * glow2, 0, 255); \
g = np.clip(18 + 12 * ny + 32 * glow1 + 18 * glow2, 0, 255); \
b = np.clip(28 + 18 * ny + 64 * glow1 + 48 * glow2, 0, 255); \
img = np.stack([r, g, b], axis=-1).astype(np.uint8); \
Image.fromarray(img, mode='RGB').save('/usr/share/vesper/wallpaper.png', optimize=True)"

COPY labwc-rc.xml /etc/xdg/labwc/rc.xml
COPY desktop/labwc-menu.xml /etc/xdg/labwc/menu.xml
COPY desktop/labwc-autostart /etc/xdg/labwc/autostart
COPY desktop/themerc /usr/share/themes/VesperDark/openbox-3/themerc
COPY desktop/waybar-config.json /etc/xdg/waybar/config
COPY desktop/waybar-style.css /etc/xdg/waybar/style.css
COPY desktop/wofi-config /etc/xdg/wofi/config
COPY desktop/wofi-style.css /etc/xdg/wofi/style.css
COPY desktop/foot.ini /etc/xdg/foot/foot.ini
COPY desktop/gtk3-settings.ini /etc/gtk-3.0/settings.ini
COPY desktop/vesper-browser /usr/local/bin/vesper-browser
COPY desktop/vesper-chromium.desktop /usr/share/applications/vesper-chromium.desktop
RUN chmod 0644 /etc/xdg/labwc/rc.xml /etc/xdg/labwc/menu.xml \
               /usr/share/themes/VesperDark/openbox-3/themerc \
               /etc/xdg/waybar/config /etc/xdg/waybar/style.css \
               /etc/xdg/wofi/config /etc/xdg/wofi/style.css \
               /etc/xdg/foot/foot.ini /etc/gtk-3.0/settings.ini \
               /usr/share/applications/vesper-chromium.desktop \
               /usr/share/vesper/wallpaper.png \
 && chmod 0755 /etc/xdg/labwc/autostart /usr/local/bin/vesper-browser

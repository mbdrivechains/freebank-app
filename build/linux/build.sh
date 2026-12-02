#!/bin/sh
# Inside the image: build the app from /src (read-only) at the fixed path /build, and put the program and the .deb
# in /out. SOURCE_DATE_EPOCH is the commit's time (rebuild.sh sets it).
set -eu
: "${SOURCE_DATE_EPOCH:?the commit time}"
cp -a /src /build && cd /build
export CARGO_TERM_COLOR=never
npm ci --ignore-scripts --no-audit --no-fund  # no install scripts: none is needed for a build (v0.2.5)
# BUNDLES=deb,appimage also makes the AppImage. Its tools are downloaded at build time and set a library path in its
# copy of the program, so the AppImage isn't reproducible yet; the program and the .deb are.
npx tauri build --bundles "${BUNDLES:-deb}" -- --locked
cp src-tauri/target/release/freebank /out/
# v0.7.12: the AppImage without libwayland-*. Bundled from this image (Ubuntu 22.04), they abort the app on Ubuntu 26.04
# ("Could not create default EGL display: EGL_BAD_PARAMETER", migration's COMPAT_FINDINGS 4): 26.04's Mesa needs its own
# matching libwayland-client and -server. The system's copies, which every desktop with GTK 3 or Mesa's EGL has, work
# on 22.04, 24.04 and 26.04. Tauri gives linuxdeploy no way to leave them out, so the AppImage is repacked: the same
# runtime (its first --appimage-offset bytes) and the appimagetool and mksquashfs Tauri used, offline.
for f in src-tauri/target/release/bundle/appimage/*.AppImage; do
    [ -f "$f" ] || continue
    abs="$(pwd)/$f"
    tool=$(ls "${XDG_CACHE_HOME:-$HOME/.cache}"/tauri/linuxdeploy-plugin-appimage*.AppImage 2>/dev/null | head -1)
    [ -n "$tool" ] || { echo "no linuxdeploy-plugin-appimage in Tauri's cache: can't repack the AppImage" >&2; exit 1; }
    rm -rf /tmp/repack && mkdir -p /tmp/repack/tool && cd /tmp/repack
    (cd tool && "$tool" --appimage-extract >/dev/null)
    head -c "$("$abs" --appimage-offset)" "$abs" > runtime
    "$abs" --appimage-extract >/dev/null
    rm -f squashfs-root/usr/lib/libwayland-*.so*
    chmod -R a+rX squashfs-root  # extraction leaves its folders 0700; anyone must be able to run the AppImage
    ARCH=x86_64 tool/squashfs-root/appimagetool-prefix/AppRun --no-appstream --runtime-file runtime squashfs-root repacked.AppImage >/dev/null
    # Check it: one with them inside would abort on 26.04 again.
    rm -rf squashfs-root && ./repacked.AppImage --appimage-extract >/dev/null
    if ls squashfs-root/usr/lib/libwayland-* >/dev/null 2>&1; then echo "the AppImage still bundles libwayland" >&2; exit 1; fi
    cp repacked.AppImage "/out/$(basename "$f")"
    cd /build && rm -rf /tmp/repack
done
# The release's .deb, as the release workflow makes it (dpkg-deb stamps SOURCE_DATE_EPOCH).
scripts/deb-finalize.sh src-tauri/target/release/bundle/deb/*.deb /out >/dev/null
chown -R "${HOST_UID:-0}:${HOST_GID:-0}" /out
cd /out && sha256sum freebank *.deb $(ls *.AppImage 2>/dev/null)

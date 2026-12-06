#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
if [ "$(uname -m)" != x86_64 ]; then
    printf '%s\n' 'Build on an x86-64 host.' >&2
    exit 1
fi
tool=${APPIMAGETOOL:-appimagetool}
if ! command -v "$tool" >/dev/null 2>&1; then
    printf '%s\n' 'Set APPIMAGETOOL to a trusted appimagetool executable.' >&2
    exit 1
fi
if [ -z "${MEDIADESK_BIN_DIR:-}" ]; then
    cargo build --workspace --release --locked
    MEDIADESK_BIN_DIR=target/release
fi
output=${MEDIADESK_APPIMAGE_OUTPUT:-dist/MediaDesk-x86_64.AppImage}
mkdir -p "$(dirname "$output")"
stage=$(mktemp -d)
chmod 755 "$stage"
trap 'rm -rf -- "$stage"' EXIT HUP INT TERM
install -d "$stage/usr/bin"
install -m 755 "$MEDIADESK_BIN_DIR/mediadesk" "$MEDIADESK_BIN_DIR/mediadesk-window" "$stage/usr/bin/"
sed 's/^Icon=.*/Icon=mediadesk/' packaging/mediadesk.desktop > "$stage/mediadesk.desktop"
install -m 644 packaging/mediadesk.svg "$stage/mediadesk.svg"
install -m 644 packaging/mediadesk.png "$stage/mediadesk.png"
ln -s mediadesk.png "$stage/.DirIcon"
cat > "$stage/AppRun" <<'RUN'
#!/bin/sh
set -eu
exec "$(dirname "$(readlink -f "$0")")/usr/bin/mediadesk" "$@"
RUN
chmod 755 "$stage/AppRun"
set -- "$stage" "$output"
if [ -n "${APPIMAGE_RUNTIME:-}" ]; then
    set -- --runtime-file "$APPIMAGE_RUNTIME" "$@"
fi
ARCH=x86_64 "$tool" "$@"
sha256sum "$output" > "$output.sha256"

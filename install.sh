#!/bin/sh
# Install Click for the current user: binary, app icon, and desktop entry.
set -eu

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
bin_dir="${XDG_BIN_HOME:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"

if [ ! -f "$here/click" ]; then
    echo "error: 'click' binary not found next to install.sh" >&2
    echo "Extract the release tarball first, or build with: cargo build --release" >&2
    exit 1
fi

mkdir -p "$bin_dir" "$data_dir/applications" "$data_dir/icons/hicolor/scalable/apps"

install -m 0755 "$here/click" "$bin_dir/click"
install -m 0644 "$here/click.svg" "$data_dir/icons/hicolor/scalable/apps/click.svg"
#absolute Exec path: GUI session PATH often lacks ~/.local/bin, and some
# launchers (wofi) then hide entries whose binary they cannot resolve.
sed "s|^Exec=click$|Exec=$bin_dir/click|" "$here/click.desktop" > "$data_dir/applications/click.desktop"
chmod 0644 "$data_dir/applications/click.desktop"

# hicolor needs an index.theme before gtk-update-icon-cache will index it
if [ ! -f "$data_dir/icons/hicolor/index.theme" ]; then
    cat > "$data_dir/icons/hicolor/index.theme" <<'EOF'
[Icon Theme]
Name=hicolor
Comment=Local icon theme
Directories=scalable/apps
EOF
    cat >> "$data_dir/icons/hicolor/index.theme" <<'EOF'

[scalable/apps]
Size=48
MinSize=16
MaxSize=256
Type=Scalable
EOF
fi

command -v gtk-update-icon-cache >/dev/null 2>&1 && \
    gtk-update-icon-cache -q "$data_dir/icons/hicolor" 2>/dev/null || true
command -v update-desktop-database >/dev/null 2>&1 && \
    update-desktop-database "$data_dir/applications" 2>/dev/null || true

echo "Click installed:"
echo "  $bin_dir/click"
echo "  $data_dir/applications/click.desktop"
echo "Launch it from your application menu (search 'Click') or run: click"

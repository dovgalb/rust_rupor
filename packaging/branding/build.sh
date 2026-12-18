#!/bin/sh
# Пересборка производных иконок из icon-source.png:
#   rupor.icns (macOS), icon-512.png (README/аватарка), rupor.ico (Windows).
set -eu
cd "$(dirname "$0")"

SRC=icon-source.png
TMP=$(mktemp -d)
# iconutil принимает только каталог с суффиксом .iconset
ICONSET="$TMP/rupor.iconset"
mkdir -p "$ICONSET"
trap 'rm -rf "$TMP"' EXIT

# macOS: iconutil требует точных имён файлов в .iconset
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" "$SRC" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z "$((s * 2))" "$((s * 2))" "$SRC" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o rupor.icns

# 512 PNG для README и аватарки репозитория
sips -z 512 512 "$SRC" --out icon-512.png >/dev/null

# Windows .ico
python3 png_to_ico.py "$SRC" rupor.ico

ls -la rupor.icns icon-512.png rupor.ico
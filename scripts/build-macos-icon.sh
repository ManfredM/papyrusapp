#!/bin/bash
set -euo pipefail

source_svg="${1:?usage: $0 SOURCE.svg OUTPUT.icns}"
output_icns="${2:?usage: $0 SOURCE.svg OUTPUT.icns}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
iconset="$work/Papyrus.iconset"
mkdir -p "$iconset" "$(dirname "$output_icns")"

qlmanage -t -s 1024 -o "$work" "$source_svg" >/dev/null
source_png="$work/$(basename "$source_svg").png"
test -f "$source_png"

for spec in \
  "16 icon_16x16.png" \
  "32 icon_16x16@2x.png" \
  "32 icon_32x32.png" \
  "64 icon_32x32@2x.png" \
  "128 icon_128x128.png" \
  "256 icon_128x128@2x.png" \
  "256 icon_256x256.png" \
  "512 icon_256x256@2x.png" \
  "512 icon_512x512.png" \
  "1024 icon_512x512@2x.png"; do
  size="${spec%% *}"
  name="${spec#* }"
  sips -z "$size" "$size" "$source_png" --out "$iconset/$name" >/dev/null
done

iconutil -c icns "$iconset" -o "$output_icns"

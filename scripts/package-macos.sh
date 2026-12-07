#!/bin/bash
set -euo pipefail

usage() {
  echo "usage: $0 --binary PATH --version VERSION --arch arm64|x86_64 --output-dir DIR --sparkle-dir DIR [--sign-identity IDENTITY --provisioning-profile PATH]" >&2
  exit 2
}

binary=""
version=""
arch=""
output_dir=""
sign_identity=""
provisioning_profile=""
sparkle_dir=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary) binary="$2"; shift 2 ;;
    --version) version="$2"; shift 2 ;;
    --arch) arch="$2"; shift 2 ;;
    --output-dir) output_dir="$2"; shift 2 ;;
    --sign-identity) sign_identity="$2"; shift 2 ;;
    --provisioning-profile) provisioning_profile="$2"; shift 2 ;;
    --sparkle-dir) sparkle_dir="$2"; shift 2 ;;
    *) usage ;;
  esac
done

[[ -f "$binary" && -n "$version" && -n "$output_dir" && -d "$sparkle_dir/Sparkle.framework" ]] || usage
[[ "$arch" == "arm64" || "$arch" == "x86_64" ]] || usage
if [[ -n "$sign_identity" ]]; then
  [[ -f "$provisioning_profile" ]] || {
    echo "signed packaging requires a provisioning profile" >&2
    exit 2
  }
elif [[ -n "$provisioning_profile" ]]; then
  usage
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$ ]] || {
  echo "invalid package version: $version" >&2
  exit 2
}
command -v hdiutil >/dev/null || { echo "hdiutil is required (run this on macOS)" >&2; exit 1; }
command -v lipo >/dev/null || { echo "lipo is required (run this on macOS)" >&2; exit 1; }
binary_arches="$(lipo -archs "$binary")"
[[ " $binary_arches " == *" $arch "* ]] || {
  echo "binary architecture '$binary_arches' does not include requested '$arch'" >&2
  exit 1
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
volume="$work/volume"
app="$volume/Papyrus.app"
contents="$app/Contents"
resources="$contents/Resources"
macos="$contents/MacOS"
frameworks="$contents/Frameworks"
mkdir -p "$resources" "$macos" "$frameworks" "$output_dir"

cp "$binary" "$macos/PapyrusServer"
chmod 0755 "$macos/PapyrusServer"
# REQ-PAP-431 / DET-PAP-440 (issue #1820): run_script is offered only when
# the papyrus-script helper sits beside the server, so the helper Cargo built
# with the server ships with it.
script_helper="$(dirname "$binary")/papyrus-script"
[[ -x "$script_helper" ]] || {
  echo "papyrus-script helper missing beside $binary" >&2
  exit 1
}
[[ " $(lipo -archs "$script_helper") " == *" $arch "* ]] || {
  echo "papyrus-script does not include requested '$arch'" >&2
  exit 1
}
cp "$script_helper" "$macos/papyrus-script"
chmod 0755 "$macos/papyrus-script"
scripts/build-papyrus-llama.sh "$macos/Papyrus-llama" "$arch"
# REQ-PAP-341 / DET-PAP-336: dedicated reviewed runtime for rotated Bonsai weights.
if [[ "$arch" == arm64 ]]; then
  scripts/build-papyrus-prism.sh "$macos/Papyrus-prism" "$arch"
fi
scripts/build-papyrus-sd.sh "$macos/Papyrus-sd" "$arch"
ditto "$sparkle_dir/Sparkle.framework" "$frameworks/Sparkle.framework"
target="${arch}-apple-macos13.0"
feed_url="https://pub-c7b0a68a46ac4be39b748b40344ba408.r2.dev/appcast-${arch}.xml"
env \
  CLANG_MODULE_CACHE_PATH="${TMPDIR:-/tmp}/papyrus-clang-module-cache" \
  SWIFT_MODULE_CACHE_PATH="${TMPDIR:-/tmp}/papyrus-swift-module-cache" \
  xcrun swiftc \
    -parse-as-library \
    -target "$target" \
    -F "$frameworks" \
    -framework Sparkle \
    -framework AppKit \
    -framework WebKit \
    -Xlinker -rpath \
    -Xlinker @executable_path/../Frameworks \
    packaging/macos/PapyrusApp.swift \
    packaging/macos/PapyrusServerEnvironment.swift \
    packaging/macos/PapyrusEditorWindow.swift \
    packaging/macos/PapyrusDocumentScreenshot.swift \
  packaging/macos/PapyrusFolderChooser.swift \
    packaging/macos/PapyrusWebsiteBrowser.swift \
    packaging/macos/PapyrusUpdateDelegate.swift \
    -o "$macos/Papyrus"
xcrun swiftc -parse-as-library -target "$target" \
  packaging/macos/PapyrusStorageCoordinator.swift -o "$macos/PapyrusStorageCoordinator"
env \
  CLANG_MODULE_CACHE_PATH="${TMPDIR:-/tmp}/papyrus-clang-module-cache" \
  SWIFT_MODULE_CACHE_PATH="${TMPDIR:-/tmp}/papyrus-swift-module-cache" \
  xcrun swiftc -parse-as-library -target "$target" \
    -framework AppKit -framework PDFKit \
    packaging/macos/PapyrusPDFRenderer.swift -o "$macos/PapyrusPDFRenderer"
test -x "$macos/PapyrusPDFRenderer"
# REQ-PAP-360 / DET-PAP-353: real offline image renderer beside the server.
xcrun swiftc -parse-as-library -target "$target" \
  -framework AppKit -framework WebKit \
  packaging/macos/PapyrusThumbnailRenderer.swift -o "$macos/PapyrusThumbnailRenderer"
test -x "$macos/PapyrusThumbnailRenderer"
# REQ-PAP-059 / DET-PAP-034: identical reviewed payloads in Dev and release.
python3 scripts/assemble-macos-resources.py --output "$resources"
scripts/build-nemotron.sh "$frameworks/nemotron" "$arch" "$resources/nemotron-notices"
scripts/build-macos-icon.sh design-system/logo/papyrus-mark.svg "$resources/Papyrus.icns"

cat >"$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key>
  <array>
    <string>en</string>
    <string>es</string>
    <string>fr</string>
    <string>de</string>
    <string>pt-BR</string>
    <string>ja</string>
    <string>zh-Hans</string>
    <string>ko</string>
    <string>ru</string>
  </array>
  <key>CFBundleDisplayName</key><string>Papyrus</string>
  <key>CFBundleExecutable</key><string>Papyrus</string>
  <key>CFBundleIdentifier</key><string>ch.manfredm.papyrus</string>
  <key>CFBundleIconFile</key><string>Papyrus.icns</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Papyrus</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>SUFeedURL</key><string>$feed_url</string>
  <key>SUPublicEDKey</key><string>xtEYYJ0tKjK8hU6ae7r5GmeL3nsmf/vHC74imH6wx7c=</string>
  <key>SUEnableAutomaticChecks</key><true/>
  <key>SUAllowsAutomaticUpdates</key><true/>
  <key>SUAutomaticallyUpdate</key><true/>
  <!-- DET-PAP-110 / REQ-PAP-137 (issue #217): an always-on node that is never
       quit must notice a release within a small fraction of a day, not after
       most of a day. One hour, not the former 86400 (24h). Silent auto-apply
       stays the unattended fallback via the keys above. -->
  <key>SUScheduledCheckInterval</key><integer>3600</integer>
  <key>NSMicrophoneUsageDescription</key>
  <string>Papyrus uses the microphone so you can dictate into your document.</string>
  <key>NSUbiquitousContainers</key>
  <dict>
    <key>iCloud.ch.manfredm.papyrus</key>
    <dict>
      <key>NSUbiquitousContainerIsDocumentScopePublic</key><true/>
      <key>NSUbiquitousContainerName</key><string>Papyrus</string>
      <key>NSUbiquitousContainerSupportedFolderLevels</key><string>Any</string>
    </dict>
  </dict>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key><true/>
  </dict>
</dict></plist>
EOF

# REQ-PAP-290 / DET-PAP-285: Foundation resolves an app-specific document
# container only when the bundle metadata and requested entitlement agree.
python3 scripts/check-macos-icloud-container.py \
  --app "$app" \
  --entitlements-file packaging/macos/Papyrus.entitlements

if [[ -n "$sign_identity" ]]; then
  cp "$provisioning_profile" "$contents/embedded.provisionprofile"
  codesign --force --deep --timestamp --options runtime --sign "$sign_identity" "$frameworks/Sparkle.framework"
  for library in "$frameworks/nemotron/"*.dylib; do
    codesign --force --timestamp --options runtime --sign "$sign_identity" "$library"
  done
  codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/PapyrusServer"
  # REQ-PAP-059 / DET-PAP-034: this standalone helper has no embedded
  # provisioning profile and needs no restricted app capability. Giving it
  # the app's iCloud entitlements makes AMFI kill it before main() (exit 137).
  codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/PapyrusStorageCoordinator"
  codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/PapyrusPDFRenderer"
  codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/PapyrusThumbnailRenderer"
  codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/Papyrus-llama"
  # REQ-PAP-431 (issue #1820): no entitlements; the helper needs no capability.
  codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/papyrus-script"
  if [[ -x "$macos/Papyrus-prism" ]]; then
    codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/Papyrus-prism"
  fi
  if [[ -x "$macos/Papyrus-sd" ]]; then
    codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/Papyrus-sd"
  fi
  codesign --force --timestamp --options runtime --entitlements packaging/macos/Papyrus.entitlements --sign "$sign_identity" "$macos/Papyrus"
  # REQ-PAP-059 / DET-PAP-034: the final bundle signature replaces the host
  # signature, so it must retain the microphone grant as well.
  codesign --force --timestamp --options runtime --entitlements packaging/macos/Papyrus.entitlements --sign "$sign_identity" "$app"
  codesign --verify --deep --strict --verbose=2 "$app"
  python3 scripts/check-macos-microphone-entitlement.py "$app"
  python3 scripts/check-macos-provisioning-profile.py \
    --app "$app" \
    --entitlements-file packaging/macos/Papyrus.entitlements
fi

ln -s /Applications "$volume/Applications"
if [[ -n "$sign_identity" ]]; then
  trust_label="signed"
else
  trust_label="unsigned"
fi
artifact="Papyrus-${version}-macos-${arch}-${trust_label}.dmg"
volume_size_kib="$(du -sk "$volume" | awk '{print $1}')"
[[ "$volume_size_kib" =~ ^[1-9][0-9]*$ ]] || {
  echo "could not determine assembled volume size" >&2
  exit 1
}
image_size_kib="$((volume_size_kib + 65536))"
hdiutil create \
  -volname "Papyrus $version" \
  -srcfolder "$volume" \
  -size "${image_size_kib}k" \
  -format UDZO \
  -imagekey zlib-level=9 \
  "$output_dir/$artifact"
if [[ -n "$sign_identity" ]]; then
  codesign --force --timestamp --sign "$sign_identity" "$output_dir/$artifact"
  codesign --verify --strict --verbose=2 "$output_dir/$artifact"
fi
shasum -a 256 "$output_dir/$artifact" >"$output_dir/$artifact.sha256"
echo "$output_dir/$artifact"

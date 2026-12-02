#!/usr/bin/env bash
# Build Papyrus-prism from the pinned llama.cpp source (DET-PAP-336, REQ-PAP-341).
# Never downloads a prebuilt helper. Missing source is a closed failure.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd -P)"
src="$root/third_party/prism-llama.cpp"
out="${1:-$root/target/Papyrus-prism}"
arch="${2:-}"
case "$arch" in
  "" | arm64 | x86_64) ;;
  *)
    echo "build-papyrus-prism: architecture must be arm64 or x86_64, got '$arch'" >&2
    exit 1
    ;;
esac
# DET-PAP-217: refuse any checkout other than the reviewed pin.
reviewed="5d80cff0b8cb9f2bf823cfc4e71e3abb97f290d6"

if [[ ! -f "$src/CMakeLists.txt" ]]; then
  echo "build-papyrus-prism: missing llama.cpp source at $src" >&2
  echo "clone the reviewed revision into third_party/prism-llama.cpp (git submodule update --init)" >&2
  exit 1
fi

if [[ -f "$src" && ! -d "$src" ]]; then
  echo "build-papyrus-prism: refusing a copied binary at $src" >&2
  exit 1
fi

head="$(git -C "$src" rev-parse HEAD 2>/dev/null || true)"
if [[ "$head" != "$reviewed" ]]; then
  echo "build-papyrus-prism: llama.cpp HEAD '${head:-missing}' is not the reviewed pin $reviewed" >&2
  exit 1
fi

# REQ-PAP-059 / UT-PAP-470: shared Cargo storage does not make CMake's
# source-bound cache reusable by a different worktree. Preserve old caches.
# Issue #1682: the key also names the reviewed pin and the embed recipe, so a tree
# built from an earlier pin (whose objects may hold its Metal kernels) is never reused.
source_key="$(python3 -c 'import hashlib, os, sys; print(hashlib.sha256(os.fsencode(os.path.realpath(sys.argv[1])) + b"\0" + sys.argv[2].encode() + b"\0metal-embed-1").hexdigest()[:16])' "$src" "$reviewed")"
build="$root/target/papyrus-prism-build${arch:+-$arch}-$source_key"
mkdir -p "$build" "$(dirname "$out")"
# Static so the installer can ship one Papyrus-prism next to Papyrus
# without a folder of dylibs (DET-PAP-217). A per-arch CMake tree keeps a
# host-native cache from supplying the other slice (issue #580).
cmake_args=(
  -DGGML_METAL=ON
  -DGGML_METAL_EMBED_LIBRARY=ON
  -DLLAMA_BUILD_SERVER=ON
  -DLLAMA_BUILD_UI=OFF
  -DLLAMA_USE_PREBUILT_UI=OFF
  -DLLAMA_OPENSSL=OFF
  -DGGML_RPC=OFF
  -DBUILD_SHARED_LIBS=OFF
  # Issue #1682: ggml embeds each Metal kernel source through an assembler .incbin
  # whose text never changes, so a compiler cache returns objects with old kernels.
  -DGGML_CCACHE=OFF
)
if [[ -n "$arch" ]]; then
  cmake_args+=(
    -DCMAKE_OSX_ARCHITECTURES="$arch"
    -DCMAKE_OSX_DEPLOYMENT_TARGET=13.0
    -DGGML_NATIVE=OFF
  )
fi
cmake -S "$src" -B "$build" "${cmake_args[@]}"
cmake --build "$build" --target llama-server -j
server="$(find "$build" -name llama-server -type f | head -n 1)"
if [[ -z "$server" || ! -x "$server" ]]; then
  echo "build-papyrus-prism: compile produced no llama-server" >&2
  exit 1
fi
if otool -L "$server" 2>/dev/null | grep -E 'libllama|libggml' >/dev/null; then
  echo "build-papyrus-prism: llama-server still links llama/ggml dylibs; refuse a split helper" >&2
  exit 1
fi
# Issue #1682: refuse a helper whose embedded Metal library is not this source's.
if [[ -d "$src/ggml/src/ggml-metal" ]]; then
  python3 "$root/scripts/check-metal-embed.py" --binary "$server" --source "$src/ggml/src/ggml-metal"
fi
cp "$server" "$out"
chmod 0755 "$out"
echo "built $out from $src"

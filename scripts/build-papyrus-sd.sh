#!/usr/bin/env bash
# Build Papyrus-sd from the pinned stable-diffusion.cpp source (REQ-PAP-440, DET-PAP-456).
# Never downloads a prebuilt helper. Missing source is a closed failure.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd -P)"
src="$root/third_party/stable-diffusion.cpp"
out="${1:-$root/target/Papyrus-sd}"
arch="${2:-}"
case "$arch" in
  "" | arm64 | x86_64) ;;
  *)
    echo "build-papyrus-sd: architecture must be arm64 or x86_64, got '$arch'" >&2
    exit 1
    ;;
esac
# DET-PAP-456: refuse any checkout other than the reviewed pin.
reviewed="75b3b99053bd43c93fedd9077159c1d530a5bd4c"

if [[ ! -f "$src/CMakeLists.txt" ]]; then
  echo "build-papyrus-sd: missing stable-diffusion.cpp source at $src" >&2
  echo "clone the reviewed revision into third_party/stable-diffusion.cpp (git submodule update --init --recursive)" >&2
  exit 1
fi

if [[ -f "$src" && ! -d "$src" ]]; then
  echo "build-papyrus-sd: refusing a copied binary at $src" >&2
  exit 1
fi

head="$(git -C "$src" rev-parse HEAD 2>/dev/null || true)"
if [[ "$head" != "$reviewed" ]]; then
  echo "build-papyrus-sd: stable-diffusion.cpp HEAD '${head:-missing}' is not the reviewed pin $reviewed" >&2
  exit 1
fi

source_key="$(python3 -c 'import hashlib, os, sys; print(hashlib.sha256(os.fsencode(os.path.realpath(sys.argv[1])) + b"\0" + sys.argv[2].encode() + b"\0sd-metal-embed-1").hexdigest()[:16])' "$src" "$reviewed")"
build="$root/target/papyrus-sd-build${arch:+-$arch}-$source_key"
mkdir -p "$build" "$(dirname "$out")"

cmake_args=(
  -DSD_METAL=ON
  -DGGML_METAL_EMBED_LIBRARY=ON
  -DSD_BUILD_EXAMPLES=ON
  -DSD_BUILD_SHARED_LIBS=OFF
  -DSD_BUILD_SHARED_GGML_LIB=OFF
  -DBUILD_SHARED_LIBS=OFF
  -DSD_WEBM=OFF
  -DSD_WEBP=OFF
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
cmake --build "$build" --target sd-cli -j
cli="$(find "$build" -name sd-cli -type f | head -n 1)"
if [[ -z "$cli" || ! -x "$cli" ]]; then
  echo "build-papyrus-sd: compile produced no sd-cli" >&2
  exit 1
fi
if otool -L "$cli" 2>/dev/null | grep -E 'libstable-diffusion|libggml' >/dev/null; then
  echo "build-papyrus-sd: sd-cli still links shared stable-diffusion/ggml dylibs; refuse a split helper" >&2
  exit 1
fi
if [[ -d "$src/ggml/src/ggml-metal" ]]; then
  python3 "$root/scripts/check-metal-embed.py" --binary "$cli" --source "$src/ggml/src/ggml-metal"
fi
cp "$cli" "$out"
chmod 0755 "$out"
echo "built $out from $src"

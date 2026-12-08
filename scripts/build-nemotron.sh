#!/usr/bin/env bash
# REQ-PAP-351 / DET-PAP-344: build the pinned native listening runtime and notices.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
out="${1:?usage: build-nemotron.sh OUTPUT_DIRECTORY [arm64|x86_64]}"
arch="${2:-$(uname -m)}"
notices="${3:-$out/notices}"
[[ "$(uname -s)" == Darwin && "$arch" == arm64 || "$(uname -s)" == Darwin && "$arch" == x86_64 ]] || exit 2
cache="$root/target/nemotron-$arch"
mkdir -p "$cache" "$out"
checkout() {
  local url="$1" revision="$2" directory="$3"
  if [[ ! -d "$directory/.git" ]]; then
    git init "$directory"
    git -C "$directory" remote add origin "$url"
    git -C "$directory" fetch --depth 1 origin "$revision"
    git -C "$directory" checkout --detach FETCH_HEAD
  fi
  [[ "$(git -C "$directory" rev-parse HEAD)" == "$revision" ]] || { echo "unreviewed native source revision" >&2; exit 1; }
  [[ -z "$(git -C "$directory" status --porcelain --untracked-files=no)" ]] || { echo "modified native source refused" >&2; exit 1; }
}
revision="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["runtime_revision"])' "$root/docs/nemotron-checkpoint.json")"
checkout https://github.com/NVIDIA/NeMo-Speech.cpp.git "$revision" "$cache/source"
git -C "$cache/source" submodule update --init --depth 1 ggml
ggml="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["ggml_revision"])' "$root/docs/nemotron-checkpoint.json")"
[[ "$(git -C "$cache/source/ggml" rev-parse HEAD)" == "$ggml" ]] || exit 1
[[ -z "$(git -C "$cache/source/ggml" status --porcelain --untracked-files=no)" ]] || exit 1
checkout https://github.com/google/sentencepiece.git 17d7580d6407802f85855d2cc9190634e2c95624 "$cache/sentencepiece"
cmake -S "$cache/sentencepiece" -B "$cache/sp-build" -G 'Unix Makefiles' \
  -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_OSX_ARCHITECTURES="$arch" -DCMAKE_OSX_DEPLOYMENT_TARGET=13.0 \
  -DCMAKE_INSTALL_PREFIX="$cache/prefix" -DSPM_ENABLE_SHARED=OFF -DSPM_BUILD_TEST=OFF
cmake --build "$cache/sp-build" -j4
cmake --install "$cache/sp-build"
cmake -S "$cache/source" -B "$cache/build" -G 'Unix Makefiles' \
  -DCMAKE_BUILD_TYPE=Release -DCMAKE_OSX_ARCHITECTURES="$arch" -DCMAKE_OSX_DEPLOYMENT_TARGET=13.0 \
  -DCMAKE_BUILD_WITH_INSTALL_RPATH=ON -DCMAKE_PREFIX_PATH="$cache/prefix" \
  -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DGGML_NATIVE=OFF \
  -DNEMO_SPEECH_GGML_PATCHED=OFF -DNEMO_SPEECH_BUILD_ASR=ON \
  -DNEMO_SPEECH_BUILD_CLI=OFF -DNEMO_SPEECH_BUILD_MIC_CAPTURE=OFF \
  -DNEMO_SPEECH_BUILD_DIAR=ON -DNEMO_SPEECH_BUILD_TTS=OFF -DNEMO_SPEECH_BUILD_NMT=OFF \
  -DNEMO_SPEECH_BUILD_EXAMPLES=OFF -DNEMO_SPEECH_BUILD_TESTS=OFF -DNEMO_SPEECH_BUILD_TOOLS=OFF
cmake --build "$cache/build" -j4
for library in "$cache/build/bin/"*.dylib; do
  cp -L "$library" "$out/$(basename "$library")"
done
mkdir -p "$notices"
cp "$cache/source/LICENSE" "$notices/NeMo-LICENSE"
cp "$cache/source/NOTICE" "$notices/NeMo-NOTICE"
cp "$cache/source/THIRD_PARTY_NOTICES.md" "$notices/NeMo-THIRD-PARTY-NOTICES.md"
cp "$cache/source/ggml/LICENSE" "$notices/ggml-LICENSE"
cp "$cache/sentencepiece/LICENSE" "$notices/SentencePiece-LICENSE"
cp "$root/docs/nemotron-model-license.txt" "$root/docs/nemotron-model-card.md" "$notices/"
cp "$root/docs/nemotron-checkpoint.json" "$root/docs/nemotron-asr-checkpoint.json" "$notices/"
test -f "$out/libnemo_speech_asr_c.dylib"
nm -gU "$out/libnemo_speech_asr_c.dylib" | grep -q '_nemo_speech_diar_create'
nm -gU "$out/libnemo_speech_asr_c.dylib" | grep -q '_nemo_speech_asr_create'
for library in "$out/"*.dylib; do
  lipo -verify_arch "$arch" "$library"
  # All non-system load commands must resolve beside the library, never to the build checkout.
  if otool -L "$library" | tail -n +2 | awk '{print $1}' | grep -vE '^(@rpath/|/usr/lib/|/System/Library/)' | grep .; then
    echo "nonportable native dependency: $library" >&2; exit 1
  fi
done

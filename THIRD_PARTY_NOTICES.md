# Third-party notices

Papyrus includes third-party material under the terms identified below. These
notices do not change the AGPL-3.0-only license for the Papyrus core or the MIT
license for open packages under `designs/`.

## Google Material Symbols

The `folder`, `palette`, and `share` Material Symbols are provided by Google LLC under the
Apache License 2.0.

- Upstream project: <https://github.com/google/material-design-icons>
- License: [Apache-2.0](LICENSES/Apache-2.0.txt)
- Retained source SVGs: `design-system/icons/`
- Papyrus copies/embeddings: `design-system/index.html`, `static/app.js`,
  `static/design.html`, and `static/index.html`

Papyrus changes presentation attributes such as `fill="currentColor"` and
rendered dimensions so the symbols inherit the application design tokens. The
underlying downloaded icon paths are retained.

## Merriweather Sans

The Blue color scheme sets the application chrome in Merriweather Sans, designed
by Sorkin Type, under the SIL Open Font License 1.1 with the Reserved Font Name
"Merriweather". Papyrus redistributes the upstream variable font unchanged and
serves it only to its own window; it is never loaded from the internet.

- Upstream project: <https://github.com/SorkinType/Merriweather-Sans>
- Distributed copy: `ofl/merriweathersans/MerriweatherSans[wght].ttf` of <https://github.com/google/fonts>
- License: [OFL-1.1](LICENSES/OFL-1.1-Merriweather-Sans.txt)
- Bundled copy: `design-system/fonts/MerriweatherSans-Variable.ttf` (byte-identical to the upstream file)

## Agent Plugins schemas

Papyrus embeds the canonical Agent Plugins 1.0.0 `plugin.json` and `mcp.json`
JSON Schemas under the Apache License 2.0. Their exact published bytes and
SHA-256 values are pinned so package validation remains offline and versioned.

- Upstream project: <https://github.com/agentplugins/agent-plugins-spec>
- Published schemas: <https://agent-plugins.org/schemas/1.0.0/>
- License: [Apache-2.0](LICENSES/Apache-2.0.txt)
- Embedded copies: `src/plugins/schemas/agent-plugins/1.0.0/`

## Sparkle 2

The signed macOS application redistributes Sparkle 2.9.4 and its bundled external
components. `scripts/fetch-sparkle.sh` pins the release archive by SHA-256 before
packaging.

- Upstream project: <https://github.com/sparkle-project/Sparkle>
- Release: <https://github.com/sparkle-project/Sparkle/releases/tag/2.9.4>
- License and bundled external notices: [Sparkle-2.9.4](LICENSES/Sparkle-2.9.4.txt)
- Packaged location: `Papyrus.app/Contents/Frameworks/Sparkle.framework`

## Rust dependencies

Rust dependencies retain their respective licenses as declared in their
package metadata and source distributions. `Cargo.lock` records the exact
resolved package versions and Git revisions used by a Papyrus build. Release
artifacts must carry the complete dependency-license inventory generated and
reviewed for that release.

## Playwright test tooling

The development and required-CI browser test suite uses Microsoft Playwright,
Playwright Core, and `@playwright/test` under the Apache License 2.0. The optional
macOS `fsevents` development dependency is MIT licensed. These packages and the
downloaded test browser are verification tooling and are not bundled into Papyrus.

- Upstream project: <https://github.com/microsoft/playwright>
- License: [Apache-2.0](LICENSES/Apache-2.0.txt)
- Exact versions and integrity hashes: `package-lock.json`

## PrismML llama.cpp runtime and Bonsai 2

The Apple Silicon package includes `Papyrus-prism`, built from the MIT-licensed
PrismML fork of llama.cpp at `5d80cff0b8cb9f2bf823cfc4e71e3abb97f290d6`.

- Source: <https://github.com/PrismML-Eng/llama.cpp>
- Retained copyright and licence: [Prism-llama.cpp-MIT](LICENSES/Prism-llama.cpp-MIT.txt)
- Bonsai 2 weights are a separate, explicitly approved download, not bundled software.
- Model repository: <https://huggingface.co/prism-ml/Ternary-Bonsai-2-27B-gguf>
- Model licence: Apache 2.0, retained in [Apache-2.0](LICENSES/Apache-2.0.txt).

## Inkling 2 Mini

Inkling 2 Mini (Thinking Machines Lab) runs in the bundled `Papyrus-llama`.

- Its weights are a separate, explicitly approved download, not bundled software.
- Model repository: <https://huggingface.co/ggml-org/Inkling-2-Mini-GGUF>, converted from <https://huggingface.co/thinkingmachines/Inkling-2-Mini>
- Model licence: Apache 2.0, retained in [Apache-2.0](LICENSES/Apache-2.0.txt).
- Use is also subject to the publisher's [Model Acceptable Use Policy](https://thinkingmachines.ai/model-acceptable-use-policy/).

## Qwen 4 35B

Qwen 4 35B (Qwen/Qwen4-35B-A3B) runs in the bundled `Papyrus-llama`.

- Its weights are a separate, explicitly approved download, not bundled software.
- Model repository: <https://huggingface.co/ggml-org/Qwen4-35B-A3B-GGUF>, converted from <https://huggingface.co/Qwen/Qwen4-35B-A3B>
- Model licence: Apache 2.0, retained in [Apache-2.0](LICENSES/Apache-2.0.txt).

## Qwen 4 35B Uncensored

Qwen 4 35B Uncensored (AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF, based on Qwen/Qwen4-35B-A3B) runs in the bundled `Papyrus-llama`.

- Its weights are a separate, explicitly approved download, not bundled software.
- Model repository: <https://huggingface.co/AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF>, based on <https://huggingface.co/Qwen/Qwen4-35B-A3B>
- Model licence: Apache 2.0, retained in [Apache-2.0](LICENSES/Apache-2.0.txt).

## MedGemma 2 26B A4B

MedGemma 2 26B A4B (Google) runs in the bundled `Papyrus-llama`.

- Its weights are a separate, explicitly approved download, not bundled software.
- Model repository: <https://huggingface.co/ggml-org/medgemma-2-26B-A4B-it-GGUF>, converted from <https://huggingface.co/google/medgemma-2-26B-A4B-it>
- Model licence: Google Health AI Developer Foundations Terms of Use, retained in [HAI-DEF-Terms-of-Use](LICENSES/HAI-DEF-Terms-of-Use.txt).
- Use is also subject to the [HAI-DEF Prohibited Use Policy](https://developers.google.com/health-ai-developer-foundations/prohibited-use-policy). Not intended for clinical diagnosis, treatment, or patient-care decisions without independent professional verification.

## Mistral 5 Nano

Mistral 5 Nano (Mistral AI, `NemoChonk-Nano-95B-A7B-Preview`) runs in the bundled `Papyrus-llama`.

- Its weights are a separate, explicitly approved download, not bundled software.
- Model repository: <https://huggingface.co/ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF>, converted from <https://huggingface.co/mistralai/NemoChonk-Nano-95B-A7B-Preview>
- Model licence: Mistral 5 Ecosystem Open-Weight License (modified MIT license with a separate commercial-license requirement for Model-as-a-Service providers and entities exceeding USD 1 billion in annual revenue), retained in [Mistral-5-Ecosystem-Open-Weight-License](LICENSES/Mistral-5-Ecosystem-Open-Weight-License.txt).

## Silero VAD speech detection

The Papyrus server includes the Silero VAD 6.2.0 speech-detection model (Silero
Team, MIT), in the GGML form published by whisper.cpp, compiled into the server
and run by Papyrus's own code. It tells speech from silence and noise while
listening and dictating (issue #1385). The exact file, its source and its
SHA-256 are pinned in `docs/silero-vad-checkpoint.json`.

- Source: <https://github.com/snakers4/silero-vad> (tag `v6.2`)
- Model file: <https://huggingface.co/ggml-org/whisper-vad>
- Retained copyright and licence: [Silero-VAD-MIT](LICENSES/Silero-VAD-MIT.txt)

## Nemotron local speaker listening

The macOS app includes NeMo-Speech.cpp (NVIDIA, Apache-2.0), its pinned ggml
runtime (MIT), and SentencePiece (Apache-2.0). Exact revisions are in
`docs/nemotron-checkpoint.json` and `scripts/build-nemotron.sh`. Every assembled
app preserves upstream licenses and notices in
`Contents/Resources/nemotron-notices/`.

Nemotron 3 Diarization weights are acquired separately from the pinned NVIDIA
release and verified against their SHA-256. Its OpenMDW 1.1 license and pinned
model card are included in that notices directory. No restricted preview
checkpoint is used. See `docs/nemotron-qualification.md` for evaluation scope.

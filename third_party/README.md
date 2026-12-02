# Third-party source

`llama.cpp` is pinned as a git submodule at `third_party/llama.cpp`.
`scripts/build-papyrus-llama.sh` compiles that tree into `Papyrus-llama`.
A missing checkout is a build failure, never a downloaded binary.

`prism-llama.cpp` is a separate submodule of the PrismML fork, pinned at
`5d80cff0b8cb9f2bf823cfc4e71e3abb97f290d6`. Build it with
`scripts/build-papyrus-prism.sh`; it produces `Papyrus-prism` for Bonsai 2's
rotated ternary weights. It must not replace the upstream runtime or pin.

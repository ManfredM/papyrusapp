// DET-PAP-353 (issue #1158): `Papyrus.exe --render-thumbnail` draws the first
// page of a saved document offline, speaking the macOS helper's protocol on
// standard input and output.
#pragma once

namespace papyrus {
int run_thumbnail_renderer();
}  // namespace papyrus

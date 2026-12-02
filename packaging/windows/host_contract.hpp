// DET-PAP-234 / DET-PAP-235: the Windows host's decision rules. Standard C++
// only, so the same tests run under MSVC on Windows and on the Mac.
#pragma once

#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "host_strings.inc"

namespace papyrus {
bool trusted_origin(std::wstring_view uri, std::uint16_t session_port);
bool external_uri(std::wstring_view uri);
// `fallback` replaces a fact that is empty once cleaned (DET-PAP-426: the
// host passes its localized "could not start" text).
std::wstring sanitize_recovery_fact(std::wstring_view fact,
                                   std::wstring_view fallback = L"Papyrus could not start.");
std::wstring quote_argument(std::wstring_view argument);
struct RuntimeRecord {
  std::uint32_t pid;
  std::uint16_t port;
  std::wstring token;
};
std::optional<RuntimeRecord> parse_runtime_record(std::string_view json);
// Issue #1159: the reason the server recorded in logs\startup-error.json,
// only when the record names the server this host launched.
std::optional<std::wstring> startup_failure_fact(std::string_view json, std::uint32_t launched_pid);

// DET-PAP-353 (issue #1158): the thumbnail renderer protocol, version 1, as
// the macOS helper speaks it. The request is {"protocol_version":1,"html":…};
// the HTML comes back as UTF-8.
std::optional<std::string> parse_thumbnail_request(std::string_view json);
std::string base64(std::string_view bytes);
std::string thumbnail_response(std::string_view png);
std::string thumbnail_error_response(std::string_view error);

// DET-PAP-426 (issue #1166): the host's language follows the Windows display
// language list, matched exactly as the editor matches its environment.
std::string_view choose_locale(const std::vector<std::string>& preferred);
// UTF-8 text of `id` in `locale`, English when the locale or entry is empty.
std::string_view host_text(std::string_view locale, Text id);
// A menu item's label with its shortcut, `<label>\t<key>+<letter>`; menu
// titles have no shortcut.
std::string menu_label(std::string_view locale, Text id);

// REQ-PAP-438 / DET-PAP-453: portable Windows live canvas screenshot protocol
// parsing, Retina/DPI pixel crop clamping (<= 1600 px on both edges), and
// JSON payload builders tested under UT-PAP-1122.
struct ScreenshotRect {
  double x = 0.0;
  double y = 0.0;
  double width = 0.0;
  double height = 0.0;
};

struct ScreenshotCaptureRequest {
  std::string request_id;
  std::string document_id;
  ScreenshotRect rect;
  std::optional<std::string> viewport_json;
  std::optional<std::string> document_height_json;
  bool clamped = false;
  bool moved = false;
};

enum class ScreenshotMessageKind { none, register_host, capture };

struct ParsedScreenshotMessage {
  ScreenshotMessageKind kind = ScreenshotMessageKind::none;
  std::optional<ScreenshotCaptureRequest> request;
};

struct PixelCrop {
  std::uint32_t crop_x = 0;
  std::uint32_t crop_y = 0;
  std::uint32_t crop_width = 0;
  std::uint32_t crop_height = 0;
  std::uint32_t out_width = 0;
  std::uint32_t out_height = 0;
};

std::optional<ParsedScreenshotMessage> parse_screenshot_message(std::string_view json);
std::optional<PixelCrop> compute_screenshot_crop(ScreenshotRect css_rect,
                                                 double device_pixel_ratio,
                                                 std::uint32_t surface_width,
                                                 std::uint32_t surface_height,
                                                 std::uint32_t max_edge = 1600);
std::string screenshot_capability_script(std::string_view host_id);
std::string screenshot_result_json(std::string_view png_bytes, const ScreenshotCaptureRequest& request);
std::string screenshot_error_json(std::string_view error);
}  // namespace papyrus

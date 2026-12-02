// REQ-PAP-438 / DET-PAP-453: live `#canvas` screenshot host on Windows.
// Installs the WebView2 capability script, handles registered `WebMessageReceived`
// requests on the loopback origin, crops and scales CapturePreview PNGs over
// opaque white via WIC (<= 1600 px on both edges), and POSTs with WinHTTP
// bearer auth to `/api/documents/{id}/canvas-screenshots/{request_id}`.
#pragma once

#include <cstdint>
#include <memory>
#include <string_view>

struct ICoreWebView2;

namespace papyrus {

class DocumentScreenshotHost {
 public:
  DocumentScreenshotHost();
  ~DocumentScreenshotHost();

  DocumentScreenshotHost(const DocumentScreenshotHost&) = delete;
  DocumentScreenshotHost& operator=(const DocumentScreenshotHost&) = delete;

  void attach(ICoreWebView2* webview);
  void configure(std::uint16_t port, std::wstring_view editor_url);
  void detach();

 private:
  struct Impl;
  std::shared_ptr<Impl> impl_;
};

}  // namespace papyrus

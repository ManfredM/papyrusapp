// REQ-PAP-438 / DET-PAP-453: live `#canvas` screenshot capture on Windows.
#include "screenshot.hpp"

#include "host_contract.hpp"

#include <windows.h>
#include <objbase.h>
#include <wincodec.h>
#include <winhttp.h>
#include <wrl.h>
#include <WebView2.h>

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cwchar>
#include <cwctype>
#include <mutex>
#include <optional>
#include <string>
#include <thread>
#include <vector>

using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;

namespace {

std::wstring utf8_to_wide(std::string_view utf8) {
  if (utf8.empty()) return {};
  const int size =
      MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8.data(), static_cast<int>(utf8.size()), nullptr, 0);
  if (size <= 0) return {};
  std::wstring out(static_cast<std::size_t>(size), L'\0');
  MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8.data(), static_cast<int>(utf8.size()), out.data(), size);
  return out;
}

std::string wide_to_utf8(std::wstring_view wide) {
  if (wide.empty()) return {};
  const int size =
      WideCharToMultiByte(CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), nullptr, 0, nullptr, nullptr);
  if (size <= 0) return {};
  std::string out(static_cast<std::size_t>(size), '\0');
  WideCharToMultiByte(CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), out.data(), size, nullptr, nullptr);
  return out;
}

std::string generate_uuid() {
  GUID guid{};
  if (FAILED(CoCreateGuid(&guid))) return {};
  char buffer[40]{};
  std::snprintf(buffer, sizeof(buffer), "%08lx-%04hx-%04hx-%02x%02x-%02x%02x%02x%02x%02x%02x",
                static_cast<unsigned long>(guid.Data1), guid.Data2, guid.Data3, guid.Data4[0], guid.Data4[1],
                guid.Data4[2], guid.Data4[3], guid.Data4[4], guid.Data4[5], guid.Data4[6], guid.Data4[7]);
  return std::string(buffer);
}

int hex_digit(wchar_t ch) {
  if (ch >= L'0' && ch <= L'9') return ch - L'0';
  if (ch >= L'a' && ch <= L'f') return ch - L'a' + 10;
  if (ch >= L'A' && ch <= L'F') return ch - L'A' + 10;
  return -1;
}

std::string percent_decode_utf8(std::wstring_view encoded) {
  std::string raw_bytes;
  const std::string utf8 = wide_to_utf8(encoded);
  raw_bytes.reserve(utf8.size());
  for (std::size_t i = 0; i < utf8.size(); ++i) {
    if (utf8[i] == '%' && i + 2 < utf8.size()) {
      const int hi = hex_digit(static_cast<wchar_t>(static_cast<unsigned char>(utf8[i + 1])));
      const int lo = hex_digit(static_cast<wchar_t>(static_cast<unsigned char>(utf8[i + 2])));
      if (hi >= 0 && lo >= 0) {
        raw_bytes.push_back(static_cast<char>((hi << 4) | lo));
        i += 2;
        continue;
      }
    }
    raw_bytes.push_back(utf8[i]);
  }
  return raw_bytes;
}

std::string extract_bearer_token(std::wstring_view editor_url) {
  const auto hash = editor_url.find(L'#');
  if (hash == std::wstring_view::npos) return {};
  std::wstring_view fragment = editor_url.substr(hash + 1);
  while (!fragment.empty()) {
    const auto amp = fragment.find(L'&');
    const auto part = amp == std::wstring_view::npos ? fragment : fragment.substr(0, amp);
    const auto eq = part.find(L'=');
    if (eq != std::wstring_view::npos && part.substr(0, eq) == L"token") {
      return percent_decode_utf8(part.substr(eq + 1));
    }
    if (amp == std::wstring_view::npos) break;
    fragment.remove_prefix(amp + 1);
  }
  return {};
}

double parse_device_pixel_ratio(LPCWSTR script_json) {
  if (!script_json) return 1.0;
  wchar_t* end = nullptr;
  const double value = std::wcstod(script_json, &end);
  if (!end || end == script_json || !std::isfinite(value) || value <= 0.0 || value > 16.0) return 1.0;
  return value;
}

struct WinHttpHandle {
  HINTERNET handle = nullptr;
  explicit WinHttpHandle(HINTERNET raw = nullptr) : handle(raw) {}
  ~WinHttpHandle() {
    if (handle) WinHttpCloseHandle(handle);
  }
  WinHttpHandle(const WinHttpHandle&) = delete;
  WinHttpHandle& operator=(const WinHttpHandle&) = delete;
};

void post_loopback_json(std::uint16_t port, std::string token, std::string path, std::string body) {
  if (port == 0 || token.empty() || path.empty()) return;
  std::thread([port, token = std::move(token), path = std::move(path), body = std::move(body)] {
    WinHttpHandle session(
        WinHttpOpen(L"Papyrus/1.0", WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0));
    if (!session.handle) return;
    WinHttpSetTimeouts(session.handle, 2000, 2000, 10000, 10000);
    WinHttpHandle connection(WinHttpConnect(session.handle, L"127.0.0.1", static_cast<INTERNET_PORT>(port), 0));
    if (!connection.handle) return;
    const std::wstring wide_path = utf8_to_wide(path);
    WinHttpHandle request(WinHttpOpenRequest(connection.handle, L"POST", wide_path.c_str(), nullptr,
                                             WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, 0));
    if (!request.handle) return;
    const std::wstring headers =
        L"Authorization: Bearer " + utf8_to_wide(token) + L"\r\nContent-Type: application/json\r\n";
    if (!WinHttpSendRequest(request.handle, headers.c_str(), static_cast<DWORD>(headers.size()),
                            body.empty() ? WINHTTP_NO_REQUEST_DATA : const_cast<char*>(body.data()),
                            static_cast<DWORD>(body.size()), static_cast<DWORD>(body.size()), 0)) {
      return;
    }
    WinHttpReceiveResponse(request.handle, nullptr);
  }).detach();
}

std::optional<std::string> crop_and_encode_png(IStream* capture,
                                               const papyrus::ScreenshotRect& rect,
                                               double device_pixel_ratio) {
  ComPtr<IWICImagingFactory> factory;
  if (FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&factory)))) {
    return std::nullopt;
  }
  LARGE_INTEGER zero{};
  capture->Seek(zero, STREAM_SEEK_SET, nullptr);
  ComPtr<IWICBitmapDecoder> decoder;
  ComPtr<IWICBitmapFrameDecode> frame;
  UINT surface_width = 0;
  UINT surface_height = 0;
  if (FAILED(factory->CreateDecoderFromStream(capture, nullptr, WICDecodeMetadataCacheOnDemand, &decoder)) ||
      FAILED(decoder->GetFrame(0, &frame)) || FAILED(frame->GetSize(&surface_width, &surface_height))) {
    return std::nullopt;
  }
  const auto crop = papyrus::compute_screenshot_crop(rect, device_pixel_ratio, surface_width, surface_height, 1600);
  if (!crop) return std::nullopt;

  ComPtr<IWICBitmapClipper> clipper;
  WICRect wic_rect{static_cast<INT>(crop->crop_x), static_cast<INT>(crop->crop_y),
                   static_cast<INT>(crop->crop_width), static_cast<INT>(crop->crop_height)};
  if (FAILED(factory->CreateBitmapClipper(&clipper)) || FAILED(clipper->Initialize(frame.Get(), &wic_rect))) {
    return std::nullopt;
  }

  ComPtr<IWICFormatConverter> converter;
  if (FAILED(factory->CreateFormatConverter(&converter)) ||
      FAILED(converter->Initialize(clipper.Get(), GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr,
                                   0.0, WICBitmapPaletteTypeCustom))) {
    return std::nullopt;
  }

  ComPtr<IWICBitmapScaler> scaler;
  if (FAILED(factory->CreateBitmapScaler(&scaler)) ||
      FAILED(scaler->Initialize(converter.Get(), crop->out_width, crop->out_height, WICBitmapInterpolationModeFant))) {
    return std::nullopt;
  }

  const UINT stride = crop->out_width * 4;
  std::vector<BYTE> pixels(static_cast<std::size_t>(stride) * crop->out_height);
  if (FAILED(scaler->CopyPixels(nullptr, stride, static_cast<UINT>(pixels.size()), pixels.data()))) {
    return std::nullopt;
  }

  // Composite premultiplied alpha over opaque white matching macOS PNG output.
  for (std::size_t at = 0; at < pixels.size(); at += 4) {
    const BYTE alpha = pixels[at + 3];
    for (std::size_t channel = 0; channel < 3; ++channel) {
      pixels[at + channel] = static_cast<BYTE>(std::min(255, pixels[at + channel] + (255 - alpha)));
    }
    pixels[at + 3] = 255;
  }

  ComPtr<IStream> output;
  ComPtr<IWICBitmapEncoder> encoder;
  ComPtr<IWICBitmapFrameEncode> target;
  WICPixelFormatGUID format = GUID_WICPixelFormat32bppBGRA;
  if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, &output)) ||
      FAILED(factory->CreateEncoder(GUID_ContainerFormatPng, nullptr, &encoder)) ||
      FAILED(encoder->Initialize(output.Get(), WICBitmapEncoderNoCache)) ||
      FAILED(encoder->CreateNewFrame(&target, nullptr)) || FAILED(target->Initialize(nullptr)) ||
      FAILED(target->SetSize(crop->out_width, crop->out_height)) || FAILED(target->SetPixelFormat(&format)) ||
      format != GUID_WICPixelFormat32bppBGRA ||
      FAILED(target->WritePixels(crop->out_height, stride, static_cast<UINT>(pixels.size()), pixels.data())) ||
      FAILED(target->Commit()) || FAILED(encoder->Commit())) {
    return std::nullopt;
  }

  STATSTG stat{};
  if (FAILED(output->Stat(&stat, STATFLAG_NONAME)) || stat.cbSize.QuadPart == 0 ||
      stat.cbSize.QuadPart > 16ull * 1024 * 1024) {
    return std::nullopt;
  }
  std::string png(static_cast<std::size_t>(stat.cbSize.QuadPart), '\0');
  output->Seek(zero, STREAM_SEEK_SET, nullptr);
  ULONG read = 0;
  if (FAILED(output->Read(png.data(), static_cast<ULONG>(png.size()), &read)) || read != png.size()) {
    return std::nullopt;
  }
  return png;
}

}  // namespace

namespace papyrus {

struct DocumentScreenshotHost::Impl : std::enable_shared_from_this<Impl> {
  std::atomic_bool alive{true};
  std::mutex mutex;
  std::string host_id = generate_uuid();
  std::uint16_t port = 0;
  std::string bearer_token;
  ComPtr<ICoreWebView2> webview;
  EventRegistrationToken message_token{};
  bool message_registered = false;

  void post_register() {
    std::uint16_t current_port = 0;
    std::string token;
    std::string id;
    {
      std::lock_guard<std::mutex> lock(mutex);
      current_port = port;
      token = bearer_token;
      id = host_id;
    }
    if (current_port == 0 || token.empty() || id.empty()) return;
    post_loopback_json(current_port, std::move(token), "/api/document-screenshot-hosts/" + id,
                       "{\"protocol_version\":1}");
  }

  void post_capture_reply(const ScreenshotCaptureRequest& request, std::string json_body) {
    std::uint16_t current_port = 0;
    std::string token;
    {
      std::lock_guard<std::mutex> lock(mutex);
      current_port = port;
      token = bearer_token;
    }
    if (current_port == 0 || token.empty()) return;
    post_loopback_json(current_port, std::move(token),
                       "/api/documents/" + request.document_id + "/canvas-screenshots/" + request.request_id,
                       std::move(json_body));
  }

  void handle_capture(ScreenshotCaptureRequest request) {
    ComPtr<ICoreWebView2> current_webview;
    {
      std::lock_guard<std::mutex> lock(mutex);
      current_webview = webview;
    }
    if (!current_webview) {
      post_capture_reply(request, screenshot_error_json("canvas_unavailable"));
      return;
    }
    const auto self = shared_from_this();
    const HRESULT dpr_started = current_webview->ExecuteScript(
        L"window.devicePixelRatio || 1",
        Callback<ICoreWebView2ExecuteScriptCompletedHandler>([self, current_webview, request](HRESULT dpr_result,
                                                                                            LPCWSTR dpr_json) -> HRESULT {
          if (!self->alive.load()) return S_OK;
          const double dpr = SUCCEEDED(dpr_result) ? parse_device_pixel_ratio(dpr_json) : 1.0;
          ComPtr<IStream> stream;
          if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, &stream))) {
            self->post_capture_reply(request, screenshot_error_json("canvas_unavailable"));
            return S_OK;
          }
          const HRESULT capture_started = current_webview->CapturePreview(
              COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, stream.Get(),
              Callback<ICoreWebView2CapturePreviewCompletedHandler>(
                  [self, stream, request, dpr](HRESULT capture_result) -> HRESULT {
                    if (!self->alive.load()) return S_OK;
                    if (FAILED(capture_result)) {
                      self->post_capture_reply(request, screenshot_error_json("canvas_unavailable"));
                      return S_OK;
                    }
                    const auto png = crop_and_encode_png(stream.Get(), request.rect, dpr);
                    if (!png) {
                      self->post_capture_reply(request, screenshot_error_json("canvas_unavailable"));
                      return S_OK;
                    }
                    self->post_capture_reply(request, screenshot_result_json(*png, request));
                    return S_OK;
                  })
                  .Get());
          if (FAILED(capture_started)) {
            self->post_capture_reply(request, screenshot_error_json("canvas_unavailable"));
          }
          return S_OK;
        }).Get());
    if (FAILED(dpr_started)) {
      post_capture_reply(request, screenshot_error_json("canvas_unavailable"));
    }
  }
};

DocumentScreenshotHost::DocumentScreenshotHost() : impl_(std::make_shared<Impl>()) {}

DocumentScreenshotHost::~DocumentScreenshotHost() { detach(); }

void DocumentScreenshotHost::attach(ICoreWebView2* target) {
  if (!target || !impl_) return;
  std::wstring capability_script;
  {
    std::lock_guard<std::mutex> lock(impl_->mutex);
    if (impl_->webview && impl_->message_registered) {
      impl_->webview->remove_WebMessageReceived(impl_->message_token);
      impl_->message_registered = false;
    }
    impl_->webview = target;
    if (impl_->host_id.empty()) impl_->host_id = generate_uuid();
    capability_script = utf8_to_wide(screenshot_capability_script(impl_->host_id));
  }
  if (!capability_script.empty()) {
    target->AddScriptToExecuteOnDocumentCreated(capability_script.c_str(), nullptr);
  }
  const auto self = impl_;
  EventRegistrationToken token{};
  if (SUCCEEDED(target->add_WebMessageReceived(
          Callback<ICoreWebView2WebMessageReceivedEventHandler>(
              [self](ICoreWebView2*, ICoreWebView2WebMessageReceivedEventArgs* args) -> HRESULT {
                if (!self->alive.load() || !args) return S_OK;
                LPWSTR source = nullptr;
                args->get_Source(&source);
                const std::wstring origin = source ? source : L"";
                CoTaskMemFree(source);

                std::uint16_t current_port = 0;
                {
                  std::lock_guard<std::mutex> lock(self->mutex);
                  current_port = self->port;
                }
                if (!trusted_origin(origin, current_port)) return S_OK;

                LPWSTR json = nullptr;
                if (FAILED(args->get_WebMessageAsJson(&json)) || !json) {
                  CoTaskMemFree(json);
                  return S_OK;
                }
                const std::string utf8 = wide_to_utf8(json);
                CoTaskMemFree(json);

                const auto parsed = parse_screenshot_message(utf8);
                if (!parsed) return S_OK;
                if (parsed->kind == ScreenshotMessageKind::register_host) {
                  self->post_register();
                } else if (parsed->kind == ScreenshotMessageKind::capture && parsed->request) {
                  self->handle_capture(*parsed->request);
                }
                return S_OK;
              })
              .Get(),
          &token))) {
    std::lock_guard<std::mutex> lock(impl_->mutex);
    impl_->message_token = token;
    impl_->message_registered = true;
  }
}

void DocumentScreenshotHost::configure(std::uint16_t port, std::wstring_view editor_url) {
  if (!impl_) return;
  {
    std::lock_guard<std::mutex> lock(impl_->mutex);
    impl_->port = port;
    impl_->bearer_token = extract_bearer_token(editor_url);
  }
  impl_->post_register();
}

void DocumentScreenshotHost::detach() {
  if (!impl_) return;
  impl_->alive.store(false);
  ComPtr<ICoreWebView2> target;
  EventRegistrationToken token{};
  bool registered = false;
  {
    std::lock_guard<std::mutex> lock(impl_->mutex);
    target = std::move(impl_->webview);
    token = impl_->message_token;
    registered = impl_->message_registered;
    impl_->message_registered = false;
  }
  if (target && registered) target->remove_WebMessageReceived(token);
}

}  // namespace papyrus

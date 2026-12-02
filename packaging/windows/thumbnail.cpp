// REQ-PAP-360 / DET-PAP-353 (issue #1158): offline first-page pixels on
// Windows. The server starts `Papyrus.exe --render-thumbnail`, writes one
// protocol-1 request to standard input and reads one answer from standard
// output, exactly as with the macOS helper.
#include "thumbnail.hpp"

#include "host_contract.hpp"

#include <windows.h>
#include <objbase.h>
#include <wincodec.h>
#include <wrl.h>
#include <WebView2.h>
#include <WebView2EnvironmentOptions.h>

#include <algorithm>
#include <filesystem>
#include <optional>
#include <string>
#include <system_error>
#include <vector>

using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Make;

namespace {
constexpr wchar_t kWindowClass[] = L"ManfredM.Papyrus.Thumbnail";
constexpr wchar_t kPage[] = L"https://papyrus-thumbnail.invalid/page.html";
// The policy the macOS helper inserts into the page (DET-PAP-353).
constexpr wchar_t kHeaders[] =
    L"Content-Type: text/html; charset=utf-8\r\n"
    L"Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; "
    L"base-uri 'none'; form-action 'none'";
constexpr int kPageWidth = 794;
constexpr int kPageHeight = 1123;
constexpr UINT kThumbWidth = 424;
constexpr UINT kThumbHeight = 600;
constexpr UINT_PTR kTimeoutTimer = 1;
constexpr UINT_PTR kFontsTimer = 2;
constexpr UINT_PTR kCaptureTimer = 3;
constexpr UINT kTimeoutMs = 25000;

struct Renderer {
  std::string html;
  HWND window = nullptr;
  ComPtr<ICoreWebView2Environment> environment;
  ComPtr<ICoreWebView2Controller> controller;
  ComPtr<ICoreWebView2> webview;
  bool navigated = false;
  bool finished = false;
  bool browser_exited = false;
  std::string answer;
  int exit_code = 1;
};

Renderer* active = nullptr;

void write_stdout(const std::string& text) {
  HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
  if (!out || out == INVALID_HANDLE_VALUE) return;
  std::size_t written = 0;
  while (written < text.size()) {
    DWORD chunk = 0;
    const auto remaining = static_cast<DWORD>(std::min<std::size_t>(text.size() - written, 1 << 20));
    if (!WriteFile(out, text.data() + written, remaining, &chunk, nullptr) || chunk == 0) return;
    written += chunk;
  }
}

std::optional<std::string> read_stdin() {
  HANDLE in = GetStdHandle(STD_INPUT_HANDLE);
  if (!in || in == INVALID_HANDLE_VALUE) return std::nullopt;
  std::string data;
  std::vector<char> buffer(1 << 16);
  for (;;) {
    DWORD read = 0;
    if (!ReadFile(in, buffer.data(), static_cast<DWORD>(buffer.size()), &read, nullptr)) {
      if (GetLastError() == ERROR_BROKEN_PIPE) break;
      return std::nullopt;
    }
    if (read == 0) break;
    data.append(buffer.data(), read);
  }
  return data;
}

void finish(std::string answer, int code) {
  if (!active || active->finished) return;
  active->finished = true;
  active->answer = std::move(answer);
  active->exit_code = code;
}

void fail(const char* error) { finish(papyrus::thumbnail_error_response(error), 1); }

// The capture is 794 x 1123; draw it into a 424 x 600 white page, as the macOS
// helper does, and encode that as PNG.
std::optional<std::string> scale_to_thumbnail(IStream* capture) {
  ComPtr<IWICImagingFactory> factory;
  if (FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&factory))))
    return std::nullopt;
  LARGE_INTEGER zero{};
  capture->Seek(zero, STREAM_SEEK_SET, nullptr);
  ComPtr<IWICBitmapDecoder> decoder;
  ComPtr<IWICBitmapFrameDecode> frame;
  ComPtr<IWICFormatConverter> converter;
  ComPtr<IWICBitmapScaler> scaler;
  if (FAILED(factory->CreateDecoderFromStream(capture, nullptr, WICDecodeMetadataCacheOnDemand, &decoder)) ||
      FAILED(decoder->GetFrame(0, &frame)) || FAILED(factory->CreateFormatConverter(&converter)) ||
      FAILED(converter->Initialize(frame.Get(), GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr,
                                   0.0, WICBitmapPaletteTypeCustom)) ||
      FAILED(factory->CreateBitmapScaler(&scaler)) ||
      FAILED(scaler->Initialize(converter.Get(), kThumbWidth, kThumbHeight, WICBitmapInterpolationModeFant)))
    return std::nullopt;
  const UINT stride = kThumbWidth * 4;
  std::vector<BYTE> pixels(static_cast<std::size_t>(stride) * kThumbHeight);
  if (FAILED(scaler->CopyPixels(nullptr, stride, static_cast<UINT>(pixels.size()), pixels.data())))
    return std::nullopt;
  // Premultiplied colour over white: c + (255 - alpha), then opaque.
  for (std::size_t at = 0; at < pixels.size(); at += 4) {
    const BYTE alpha = pixels[at + 3];
    for (std::size_t channel = 0; channel < 3; ++channel)
      pixels[at + channel] = static_cast<BYTE>(std::min(255, pixels[at + channel] + (255 - alpha)));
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
      FAILED(target->SetSize(kThumbWidth, kThumbHeight)) || FAILED(target->SetPixelFormat(&format)) ||
      format != GUID_WICPixelFormat32bppBGRA ||
      FAILED(target->WritePixels(kThumbHeight, stride, static_cast<UINT>(pixels.size()), pixels.data())) ||
      FAILED(target->Commit()) || FAILED(encoder->Commit()))
    return std::nullopt;
  STATSTG stat{};
  if (FAILED(output->Stat(&stat, STATFLAG_NONAME)) || stat.cbSize.QuadPart == 0 ||
      stat.cbSize.QuadPart > 64ull * 1024 * 1024)
    return std::nullopt;
  std::string png(static_cast<std::size_t>(stat.cbSize.QuadPart), '\0');
  output->Seek(zero, STREAM_SEEK_SET, nullptr);
  ULONG read = 0;
  if (FAILED(output->Read(png.data(), static_cast<ULONG>(png.size()), &read)) || read != png.size())
    return std::nullopt;
  return png;
}

void capture() {
  ComPtr<IStream> stream;
  if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, &stream))) return fail("Cannot capture saved page");
  const HRESULT started = active->webview->CapturePreview(
      COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, stream.Get(),
      Callback<ICoreWebView2CapturePreviewCompletedHandler>([stream](HRESULT result) -> HRESULT {
        if (FAILED(result)) {
          fail("Cannot capture saved page");
          return S_OK;
        }
        const auto png = scale_to_thumbnail(stream.Get());
        if (!png) {
          fail("Cannot encode page pixels");
          return S_OK;
        }
        finish(papyrus::thumbnail_response(*png), 0);
        return S_OK;
      }).Get());
  if (FAILED(started)) fail("Cannot capture saved page");
}

// Application-owned inspection only: `ExecuteScript` runs even though the
// page's own script is off.
void await_fonts() {
  const HRESULT started = active->webview->ExecuteScript(
      L"document.fonts.status",
      Callback<ICoreWebView2ExecuteScriptCompletedHandler>([](HRESULT result, LPCWSTR json) -> HRESULT {
        if (!active || active->finished) return S_OK;
        if (FAILED(result)) {
          fail("Cannot settle page layout");
          return S_OK;
        }
        const bool loaded = json && std::wstring_view(json) == L"\"loaded\"";
        SetTimer(active->window, loaded ? kCaptureTimer : kFontsTimer, loaded ? 150 : 50, nullptr);
        return S_OK;
      }).Get());
  if (FAILED(started)) fail("Cannot settle page layout");
}

std::wstring uri_of(ICoreWebView2WebResourceRequestedEventArgs* args) {
  ComPtr<ICoreWebView2WebResourceRequest> request;
  LPWSTR raw = nullptr;
  if (SUCCEEDED(args->get_Request(&request)) && request) request->get_Uri(&raw);
  std::wstring uri = raw ? raw : L"";
  CoTaskMemFree(raw);
  return uri;
}

HRESULT serve(ICoreWebView2WebResourceRequestedEventArgs* args) {
  ComPtr<ICoreWebView2WebResourceResponse> response;
  if (uri_of(args) == kPage) {
    ComPtr<IStream> body;
    if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, &body))) return S_OK;
    ULONG written = 0;
    body->Write(active->html.data(), static_cast<ULONG>(active->html.size()), &written);
    LARGE_INTEGER zero{};
    body->Seek(zero, STREAM_SEEK_SET, nullptr);
    active->environment->CreateWebResourceResponse(body.Get(), 200, L"OK", kHeaders, &response);
  } else {
    // Offline: nothing but the page itself is ever loaded.
    active->environment->CreateWebResourceResponse(nullptr, 403, L"Forbidden", L"", &response);
  }
  if (response) args->put_Response(response.Get());
  return S_OK;
}

void configure() {
  ComPtr<ICoreWebView2Settings> settings;
  active->webview->get_Settings(&settings);
  settings->put_IsScriptEnabled(FALSE);
  settings->put_AreDevToolsEnabled(FALSE);
  settings->put_AreDefaultContextMenusEnabled(FALSE);
  settings->put_IsStatusBarEnabled(FALSE);
  settings->put_IsZoomControlEnabled(FALSE);
  ComPtr<ICoreWebView2Settings3> accelerators;
  if (SUCCEEDED(settings.As(&accelerators))) accelerators->put_AreBrowserAcceleratorKeysEnabled(FALSE);

  // One canonical appearance, independent of the system theme (DET-PAP-353).
  ComPtr<ICoreWebView2_13> with_profile;
  ComPtr<ICoreWebView2Profile> profile;
  if (SUCCEEDED(active->webview.As(&with_profile)) && SUCCEEDED(with_profile->get_Profile(&profile)) && profile)
    profile->put_PreferredColorScheme(COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT);

  ComPtr<ICoreWebView2Controller3> scaled;
  if (SUCCEEDED(active->controller.As(&scaled))) {
    scaled->put_ShouldDetectMonitorScaleChanges(FALSE);
    scaled->put_RasterizationScale(1.0);
  }
  active->controller->put_Bounds(RECT{0, 0, kPageWidth, kPageHeight});
  active->controller->put_IsVisible(TRUE);

  EventRegistrationToken token{};
  active->webview->AddWebResourceRequestedFilter(L"*", COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL);
  active->webview->add_WebResourceRequested(
      Callback<ICoreWebView2WebResourceRequestedEventHandler>(
          [](ICoreWebView2*, ICoreWebView2WebResourceRequestedEventArgs* args) -> HRESULT { return serve(args); })
          .Get(),
      &token);
  active->webview->add_NavigationStarting(
      Callback<ICoreWebView2NavigationStartingEventHandler>(
          [](ICoreWebView2*, ICoreWebView2NavigationStartingEventArgs* args) -> HRESULT {
            LPWSTR raw = nullptr;
            args->get_Uri(&raw);
            const bool page = raw && std::wstring_view(raw) == kPage && !active->navigated;
            CoTaskMemFree(raw);
            if (page) active->navigated = true;
            else args->put_Cancel(TRUE);
            return S_OK;
          })
          .Get(),
      &token);
  active->webview->add_NewWindowRequested(
      Callback<ICoreWebView2NewWindowRequestedEventHandler>(
          [](ICoreWebView2*, ICoreWebView2NewWindowRequestedEventArgs* args) -> HRESULT {
            args->put_Handled(TRUE);
            return S_OK;
          })
          .Get(),
      &token);
  active->webview->add_PermissionRequested(
      Callback<ICoreWebView2PermissionRequestedEventHandler>(
          [](ICoreWebView2*, ICoreWebView2PermissionRequestedEventArgs* args) -> HRESULT {
            args->put_State(COREWEBVIEW2_PERMISSION_STATE_DENY);
            return S_OK;
          })
          .Get(),
      &token);
  active->webview->add_NavigationCompleted(
      Callback<ICoreWebView2NavigationCompletedEventHandler>(
          [](ICoreWebView2*, ICoreWebView2NavigationCompletedEventArgs* args) -> HRESULT {
            BOOL success = FALSE;
            args->get_IsSuccess(&success);
            if (!success) fail("Cannot load saved page");
            else await_fonts();
            return S_OK;
          })
          .Get(),
      &token);
  active->webview->add_ProcessFailed(
      Callback<ICoreWebView2ProcessFailedEventHandler>(
          [](ICoreWebView2*, ICoreWebView2ProcessFailedEventArgs*) -> HRESULT {
            fail("Thumbnail content process ended");
            return S_OK;
          })
          .Get(),
      &token);
  if (FAILED(active->webview->Navigate(kPage))) fail("Cannot load saved page");
}

LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
  if (message == WM_TIMER && active) {
    KillTimer(window, wparam);
    if (wparam == kTimeoutTimer) fail("Thumbnail renderer timed out");
    else if (wparam == kFontsTimer) await_fonts();
    else if (wparam == kCaptureTimer) capture();
    return 0;
  }
  if (message == WM_MOUSEACTIVATE) return MA_NOACTIVATE;
  return DefWindowProcW(window, message, wparam, lparam);
}

std::filesystem::path user_data_folder() {
  std::wstring temp(MAX_PATH + 1, L'\0');
  const DWORD size = GetTempPathW(static_cast<DWORD>(temp.size()), temp.data());
  temp.resize(size);
  return std::filesystem::path(temp) / (L"papyrus-thumbnail-" + std::to_wstring(GetCurrentProcessId()) + L"-" +
                                        std::to_wstring(GetTickCount64()));
}

int render(Renderer& renderer, const std::filesystem::path& user_data) {
  HINSTANCE instance = GetModuleHandleW(nullptr);
  WNDCLASSEXW klass{};
  klass.cbSize = sizeof(klass);
  klass.hInstance = instance;
  klass.lpfnWndProc = window_proc;
  klass.lpszClassName = kWindowClass;
  RegisterClassExW(&klass);
  // Off screen, never activated and never on the taskbar.
  renderer.window = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, kWindowClass, L"", WS_POPUP, -10000, -10000,
                                    kPageWidth, kPageHeight, nullptr, nullptr, instance, nullptr);
  if (!renderer.window) {
    fail("Cannot create the page view");
    return 1;
  }
  ShowWindow(renderer.window, SW_SHOWNOACTIVATE);
  SetTimer(renderer.window, kTimeoutTimer, kTimeoutMs, nullptr);

  auto options = Make<CoreWebView2EnvironmentOptions>();
  // An off-screen window counts as hidden, and Chromium stops painting it.
  options->put_AdditionalBrowserArguments(L"--disable-features=CalculateNativeWinOcclusion");
  const HRESULT started = CreateCoreWebView2EnvironmentWithOptions(
      nullptr, user_data.c_str(), options.Get(),
      Callback<ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler>(
          [](HRESULT result, ICoreWebView2Environment* environment) -> HRESULT {
            if (FAILED(result) || !environment) {
              fail("Microsoft Edge WebView2 Runtime is unavailable");
              return S_OK;
            }
            active->environment = environment;
            ComPtr<ICoreWebView2Environment5> with_exit;
            if (SUCCEEDED(active->environment.As(&with_exit))) {
              EventRegistrationToken token{};
              with_exit->add_BrowserProcessExited(
                  Callback<ICoreWebView2BrowserProcessExitedEventHandler>(
                      [](ICoreWebView2Environment*, ICoreWebView2BrowserProcessExitedEventArgs*) -> HRESULT {
                        if (active) active->browser_exited = true;
                        return S_OK;
                      })
                      .Get(),
                  &token);
            }
            return environment->CreateCoreWebView2Controller(
                active->window,
                Callback<ICoreWebView2CreateCoreWebView2ControllerCompletedHandler>(
                    [](HRESULT created, ICoreWebView2Controller* controller) -> HRESULT {
                      if (FAILED(created) || !controller) {
                        fail("Cannot create the page view");
                        return S_OK;
                      }
                      active->controller = controller;
                      active->controller->get_CoreWebView2(&active->webview);
                      configure();
                      return S_OK;
                    })
                    .Get());
          })
          .Get());
  if (FAILED(started)) fail("Microsoft Edge WebView2 Runtime is unavailable");

  MSG message{};
  while (!renderer.finished && GetMessageW(&message, nullptr, 0, 0) > 0) {
    TranslateMessage(&message);
    DispatchMessageW(&message);
  }
  return renderer.exit_code;
}
}  // namespace

namespace papyrus {
int run_thumbnail_renderer() {
  // Bounds are physical pixels; with rasterization scale 1 they are CSS pixels.
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  const auto input = read_stdin();
  const auto html = input ? parse_thumbnail_request(*input) : std::nullopt;
  if (!html) {
    write_stdout(thumbnail_error_response("Invalid thumbnail protocol"));
    return 1;
  }
  if (FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) {
    write_stdout(thumbnail_error_response("Cannot start the page view"));
    return 1;
  }
  Renderer renderer;
  renderer.html = *html;
  active = &renderer;
  const auto user_data = user_data_folder();
  const int code = render(renderer, user_data);
  write_stdout(renderer.answer.empty() ? thumbnail_error_response("Thumbnail rendering failed") : renderer.answer);

  // Close the view, let its browser processes end, then remove the per-process
  // profile so nothing of the document stays behind.
  if (renderer.controller) renderer.controller->Close();
  renderer.webview.Reset();
  renderer.controller.Reset();
  const ULONGLONG deadline = GetTickCount64() + 5000;
  MSG message{};
  while (renderer.environment && !renderer.browser_exited && GetTickCount64() < deadline) {
    while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
      TranslateMessage(&message);
      DispatchMessageW(&message);
    }
    Sleep(20);
  }
  renderer.environment.Reset();
  if (renderer.window) DestroyWindow(renderer.window);
  for (int attempt = 0; attempt < 50; ++attempt) {
    std::error_code error;
    std::filesystem::remove_all(user_data, error);
    if (!error && !std::filesystem::exists(user_data, error)) break;
    Sleep(100);
  }
  active = nullptr;
  CoUninitialize();
  return code;
}
}  // namespace papyrus

// REQ-PAP-250 / REQ-PAP-251 / DET-PAP-234 / DET-PAP-235: the Papyrus window on
// Windows. It owns one PapyrusServer.exe inside a kill-on-close Job Object and
// shows the editor only on that server's authenticated loopback origin.
#include "host_contract.hpp"
#include "screenshot.hpp"
#include "thumbnail.hpp"

#include <windows.h>
#include <commctrl.h>
#include <objbase.h>
#include <roapi.h>
#include <shellapi.h>
#include <winhttp.h>
#include <winstring.h>
#include <wrl.h>
#include <WebView2.h>
#include <windows.applicationmodel.h>
#include <windows.foundation.h>

#include <algorithm>
#include <atomic>
#include <cwchar>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <memory>
#include <optional>
#include <string>
#include <thread>
#include <vector>

// TaskDialogIndirect exists only in Common Controls 6; without this manifest
// dependency the loader resolves version 5 and the host cannot start.
#pragma comment(linker, "\"/manifestdependency:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'\"")

using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;

namespace {
constexpr wchar_t kWindowClass[] = L"ManfredM.Papyrus.Window";
constexpr wchar_t kMutex[] = L"Local\\ManfredM.Papyrus.Host";
constexpr wchar_t kReactivate[] = L"ManfredM.Papyrus.Reactivate";
constexpr wchar_t kShutdownEvent[] = L"Local\\ManfredM.Papyrus.ServerShutdown";
constexpr wchar_t kPackageRuntimeClass[] = L"Windows.ApplicationModel.Package";
constexpr UINT kRuntimeReady = WM_APP + 1;
constexpr UINT kUpdateAvailable = WM_APP + 2;
constexpr UINT_PTR kUpdateTimerId = 1;
constexpr UINT kUpdateCheckIntervalMs = 60U * 60U * 1000U;
constexpr DWORD kShutdownWaitMs = 8000;
constexpr ULONGLONG kReadinessTimeoutMs = 15000;
constexpr DWORD kUpdateHttpTimeoutMs = 10000;
constexpr std::size_t kMaxAppInstallerBytes = 65536;
constexpr int kRecoveryCheckForUpdates = 100;
constexpr int kUpdateInstallButton = 101;
constexpr int kUpdateLaterButton = 102;

UINT reactivate_message = 0;
ComPtr<ICoreWebView2Controller> controller;
ComPtr<ICoreWebView2> webview;
HANDLE server_job = nullptr;
HANDLE server_process = nullptr;
HANDLE shutdown_event = nullptr;
DWORD server_pid = 0;
std::uint16_t session_port = 0;
EventRegistrationToken navigation_token{};
EventRegistrationToken new_window_token{};
EventRegistrationToken permission_token{};
EventRegistrationToken accelerator_token{};
papyrus::DocumentScreenshotHost document_screenshot;
std::string_view locale = "en";
std::atomic<bool> update_check_in_flight{false};
std::optional<papyrus::FourPartVersion> last_prompted_version;

// DET-PAP-426: menu command ids.
enum Command : UINT { kPrint = 1001, kCheckForUpdates, kExit, kCut, kCopy, kPaste, kSelectAll };

std::wstring widen(std::string_view utf8) {
  if (utf8.empty()) return {};
  const int size = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8.data(), static_cast<int>(utf8.size()), nullptr, 0);
  if (size <= 0) return {};
  std::wstring wide(static_cast<std::size_t>(size), L'\0');
  MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8.data(), static_cast<int>(utf8.size()), wide.data(), size);
  return wide;
}

std::wstring text(papyrus::Text id) { return widen(papyrus::host_text(locale, id)); }

// The Windows display languages, most preferred first.
std::vector<std::string> preferred_languages() {
  ULONG count = 0;
  ULONG length = 0;
  if (!GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &count, nullptr, &length) || length == 0) return {};
  std::wstring buffer(length, L'\0');
  if (!GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &count, buffer.data(), &length)) return {};
  std::vector<std::string> languages;
  for (const wchar_t* name = buffer.c_str(); *name; name += wcslen(name) + 1) {
    const int size = WideCharToMultiByte(CP_UTF8, 0, name, -1, nullptr, 0, nullptr, nullptr);
    if (size <= 1) continue;
    std::string tag(static_cast<std::size_t>(size - 1), '\0');
    WideCharToMultiByte(CP_UTF8, 0, name, -1, tag.data(), size, nullptr, nullptr);
    languages.push_back(tag);
  }
  return languages;
}

HMENU build_menu() {
  using papyrus::Text;
  auto item = [](HMENU menu, UINT id, Text label) {
    AppendMenuW(menu, MF_STRING, id, widen(papyrus::menu_label(locale, label)).c_str());
  };
  HMENU file = CreatePopupMenu();
  item(file, kPrint, Text::menu_print);
  AppendMenuW(file, MF_SEPARATOR, 0, nullptr);
  item(file, kCheckForUpdates, Text::menu_check_for_updates);
  AppendMenuW(file, MF_SEPARATOR, 0, nullptr);
  item(file, kExit, Text::menu_exit);
  HMENU edit = CreatePopupMenu();
  item(edit, kCut, Text::menu_cut);
  item(edit, kCopy, Text::menu_copy);
  item(edit, kPaste, Text::menu_paste);
  AppendMenuW(edit, MF_SEPARATOR, 0, nullptr);
  item(edit, kSelectAll, Text::menu_select_all);
  HMENU bar = CreateMenu();
  AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(file), widen(papyrus::menu_label(locale, Text::menu_file)).c_str());
  AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(edit), widen(papyrus::menu_label(locale, Text::menu_edit)).c_str());
  return bar;
}

// REQ-PAP-048 / DET-PAP-234 (issue #1158): print the document alone, as the
// macOS File → Print does; the button exists only while a document is open.
void print_document() {
  if (webview)
    webview->ExecuteScript(L"document.getElementById('print-btn') && document.getElementById('print-btn').click()",
                           nullptr);
}

// DET-PAP-426: a menu item does exactly what its shortcut does. Focus goes
// back to the editor, then the same Ctrl chord reaches WebView2, which acts in
// whatever frame has focus as it does for the keyboard.
void send_chord(WORD key) {
  if (!controller) return;
  controller->MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
  INPUT inputs[4]{};
  for (auto& input : inputs) input.type = INPUT_KEYBOARD;
  inputs[0].ki.wVk = VK_CONTROL;
  inputs[1].ki.wVk = key;
  inputs[2].ki.wVk = key;
  inputs[2].ki.dwFlags = KEYEVENTF_KEYUP;
  inputs[3].ki.wVk = VK_CONTROL;
  inputs[3].ki.dwFlags = KEYEVENTF_KEYUP;
  SendInput(4, inputs, sizeof(INPUT));
}

struct InstalledPackageInfo {
  std::optional<papyrus::FourPartVersion> version;
  std::wstring app_installer_uri;
};

struct WinRtScope {
  bool uninitialize = false;
  explicit WinRtScope(RO_INIT_TYPE mode) {
    const HRESULT hr = RoInitialize(mode);
    uninitialize = (hr == S_OK || hr == S_FALSE);
  }
  ~WinRtScope() {
    if (uninitialize) RoUninitialize();
  }
};

struct WinHttpHandle {
  HINTERNET handle = nullptr;
  ~WinHttpHandle() {
    if (handle) WinHttpCloseHandle(handle);
  }
};

InstalledPackageInfo installed_package_info(RO_INIT_TYPE mode = RO_INIT_SINGLETHREADED) {
  InstalledPackageInfo info{};
  WinRtScope winrt(mode);
  HSTRING_HEADER class_header{};
  HSTRING class_name = nullptr;
  if (FAILED(WindowsCreateStringReference(kPackageRuntimeClass,
                                          static_cast<UINT32>(std::size(kPackageRuntimeClass) - 1),
                                          &class_header, &class_name))) {
    return info;
  }
  ComPtr<ABI::Windows::ApplicationModel::IPackageStatics> statics;
  if (FAILED(RoGetActivationFactory(class_name, IID_PPV_ARGS(&statics))) || !statics) return info;
  ComPtr<ABI::Windows::ApplicationModel::IPackage> package;
  if (FAILED(statics->get_Current(&package)) || !package) return info;
  ComPtr<ABI::Windows::ApplicationModel::IPackageId> package_id;
  if (SUCCEEDED(package->get_Id(&package_id)) && package_id) {
    ABI::Windows::ApplicationModel::PackageVersion ver{};
    if (SUCCEEDED(package_id->get_Version(&ver))) {
      info.version = papyrus::FourPartVersion{ver.Major, ver.Minor, ver.Build, ver.Revision};
    }
  }
  ComPtr<ABI::Windows::ApplicationModel::IPackage6> package6;
  if (SUCCEEDED(package.As(&package6)) && package6) {
    ComPtr<ABI::Windows::ApplicationModel::IAppInstallerInfo> installer_info;
    if (SUCCEEDED(package6->GetAppInstallerInfo(&installer_info)) && installer_info) {
      ComPtr<ABI::Windows::Foundation::IUriRuntimeClass> uri;
      if (SUCCEEDED(installer_info->get_Uri(&uri)) && uri) {
        HSTRING raw_uri = nullptr;
        if (SUCCEEDED(uri->get_RawUri(&raw_uri)) && raw_uri) {
          UINT32 length = 0;
          const wchar_t* text_ptr = WindowsGetStringRawBuffer(raw_uri, &length);
          if (text_ptr && length > 0) info.app_installer_uri.assign(text_ptr, length);
          WindowsDeleteString(raw_uri);
        }
      }
    }
  }
  return info;
}

void open_update_check() {
  const auto info = installed_package_info();
  const std::wstring launch_uri = papyrus::app_installer_launch_uri(info.app_installer_uri);
  const auto opened = reinterpret_cast<INT_PTR>(
      ShellExecuteW(nullptr, L"open", launch_uri.c_str(), nullptr, nullptr, SW_SHOWNORMAL));
  if (opened <= 32) {
    const std::wstring feed_uri(papyrus::resolve_update_feed_uri(info.app_installer_uri));
    ShellExecuteW(nullptr, L"open", feed_uri.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
  }
}

std::string fetch_feed_xml(std::wstring_view feed_uri) {
  URL_COMPONENTS uc{};
  uc.dwStructSize = sizeof(uc);
  wchar_t host[256]{};
  wchar_t path[512]{};
  uc.lpszHostName = host;
  uc.dwHostNameLength = static_cast<DWORD>(std::size(host));
  uc.lpszUrlPath = path;
  uc.dwUrlPathLength = static_cast<DWORD>(std::size(path));
  if (!WinHttpCrackUrl(feed_uri.data(), static_cast<DWORD>(feed_uri.size()), 0, &uc)) return {};
  if (uc.nScheme != INTERNET_SCHEME_HTTPS || uc.dwHostNameLength == 0 || uc.dwUrlPathLength == 0) return {};

  WinHttpHandle session{WinHttpOpen(L"Papyrus/1.0", WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                                    WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0)};
  if (!session.handle) return {};
  WinHttpSetTimeouts(session.handle, kUpdateHttpTimeoutMs, kUpdateHttpTimeoutMs,
                     kUpdateHttpTimeoutMs, kUpdateHttpTimeoutMs);
  WinHttpHandle connection{WinHttpConnect(session.handle, host, uc.nPort, 0)};
  if (!connection.handle) return {};
  WinHttpHandle request{WinHttpOpenRequest(connection.handle, L"GET", path, nullptr,
                                           WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, WINHTTP_FLAG_SECURE)};
  if (!request.handle) return {};
  if (!WinHttpSendRequest(request.handle, WINHTTP_NO_ADDITIONAL_HEADERS, 0, WINHTTP_NO_REQUEST_DATA, 0, 0, 0)) {
    return {};
  }
  if (!WinHttpReceiveResponse(request.handle, nullptr)) return {};

  DWORD status_code = 0;
  DWORD status_size = sizeof(status_code);
  if (!WinHttpQueryHeaders(request.handle, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                           WINHTTP_HEADER_NAME_BY_INDEX, &status_code, &status_size, WINHTTP_NO_HEADER_INDEX) ||
      status_code != 200) {
    return {};
  }

  std::string body;
  for (;;) {
    DWORD available = 0;
    if (!WinHttpQueryDataAvailable(request.handle, &available)) return {};
    if (available == 0) break;
    const std::size_t remaining = kMaxAppInstallerBytes - body.size();
    if (remaining == 0) return {};
    const DWORD chunk_size = static_cast<DWORD>(std::min<std::size_t>(available, remaining));
    std::string chunk(chunk_size, '\0');
    DWORD read = 0;
    if (!WinHttpReadData(request.handle, chunk.data(), chunk_size, &read)) return {};
    if (read == 0) break;
    body.append(chunk.data(), read);
  }
  return body;
}

void check_for_updates_async(HWND window) {
  if (update_check_in_flight.exchange(true)) return;
  std::thread([window] {
    struct ResetFlight {
      std::atomic<bool>& flag;
      ~ResetFlight() { flag.store(false); }
    } reset{update_check_in_flight};
    const auto info = installed_package_info(RO_INIT_MULTITHREADED);
    if (!info.version) return;
    const auto feed_uri = papyrus::resolve_update_feed_uri(info.app_installer_uri);
    const std::string xml = fetch_feed_xml(feed_uri);
    if (xml.empty()) return;
    const auto candidate = papyrus::parse_app_installer_update_available(xml, *info.version);
    if (candidate && IsWindow(window)) {
      PostMessageW(window, kUpdateAvailable, 0,
                   reinterpret_cast<LPARAM>(new papyrus::FourPartVersion(*candidate)));
    }
  }).detach();
}

// A fact for the recovery message: a localized one of the host's own, or the
// reason the server recorded for this launch (issue #1159), as the server wrote it.
void recovery(HWND owner, std::wstring_view fact) {
  const auto message = papyrus::sanitize_recovery_fact(fact, text(papyrus::Text::recovery_fallback));
  const auto title = text(papyrus::Text::recovery_title);
  const auto check_label = text(papyrus::Text::recovery_check_for_updates);
  const TASKDIALOG_BUTTON buttons[] = {
      {kRecoveryCheckForUpdates, check_label.c_str()},
  };
  TASKDIALOGCONFIG config{};
  config.cbSize = sizeof(config);
  config.hwndParent = owner;
  config.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION;
  config.pszWindowTitle = L"Papyrus";
  config.pszMainInstruction = title.c_str();
  config.pszContent = message.c_str();
  config.dwCommonButtons = TDCBF_CLOSE_BUTTON;
  config.pButtons = buttons;
  config.cButtons = 1;
  config.nDefaultButton = IDCLOSE;
  int pressed = 0;
  if (SUCCEEDED(TaskDialogIndirect(&config, &pressed, nullptr, nullptr)) && pressed == kRecoveryCheckForUpdates) {
    open_update_check();
  }
}

void recovery(HWND owner, papyrus::Text id) { recovery(owner, text(id)); }

std::optional<std::wstring> environment_variable(const wchar_t* name) {
  const DWORD capacity = GetEnvironmentVariableW(name, nullptr, 0);
  if (capacity == 0) return std::nullopt;
  std::wstring value(capacity, L'\0');
  const DWORD written = GetEnvironmentVariableW(name, value.data(), capacity);
  if (written == 0 || written >= capacity) return std::nullopt;
  value.resize(written);
  return value;
}

std::filesystem::path executable_directory() {
  std::wstring buffer(32768, L'\0');
  const DWORD size = GetModuleFileNameW(nullptr, buffer.data(), static_cast<DWORD>(buffer.size()));
  buffer.resize(size);
  return std::filesystem::path(buffer).parent_path();
}

void open_externally(const std::wstring& uri) {
  if (papyrus::external_uri(uri)) ShellExecuteW(nullptr, L"open", uri.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
}

bool start_server(HWND window) {
  server_job = CreateJobObjectW(nullptr, nullptr);
  if (!server_job) return false;
  JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
  limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
  if (!SetInformationJobObject(server_job, JobObjectExtendedLimitInformation, &limits, sizeof(limits))) return false;
  shutdown_event = CreateEventW(nullptr, TRUE, FALSE, kShutdownEvent);
  if (!shutdown_event) return false;

  const auto directory = executable_directory();
  const auto server = directory / L"PapyrusServer.exe";
  std::wstring command = papyrus::quote_argument(server.wstring());
  bool test_env_flag = false;
  if (const wchar_t* raw_cmd = GetCommandLineW()) {
    int argc = 0;
    if (LPWSTR* argv = CommandLineToArgvW(raw_cmd, &argc)) {
      for (int i = 1; i < argc; ++i) {
        if (wcscmp(argv[i], L"--test-provider-environment") == 0) {
          test_env_flag = true;
          break;
        }
      }
      LocalFree(argv);
    }
  }
  if (test_env_flag) {
    command += L" --test-provider-environment";
  } else {
    // REQ-PAP-064 / DET-PAP-038 (issues #1845, #2009): scrub every ambient
    // PAPYRUS_* override before spawning PapyrusServer.exe in production launches.
    if (LPWCH env_block = GetEnvironmentStringsW()) {
      std::vector<std::wstring> to_unset;
      for (const wchar_t* cursor = env_block; *cursor != L'\0'; cursor += wcslen(cursor) + 1) {
        const std::wstring entry(cursor);
        const size_t eq = entry.find(L'=');
        if (eq == 0 || eq == std::wstring::npos) continue;
        const std::wstring name = entry.substr(0, eq);
        if (name.size() >= 8 && _wcsnicmp(name.c_str(), L"PAPYRUS_", 8) == 0) {
          to_unset.push_back(name);
        }
      }
      FreeEnvironmentStringsW(env_block);
      for (const auto& name : to_unset) {
        SetEnvironmentVariableW(name.c_str(), nullptr);
      }
    }
  }
  SetEnvironmentVariableW(L"PAPYRUS_SHUTDOWN_EVENT", kShutdownEvent);
  // DET-PAP-234 / DET-PAP-238 (issue #1159): the server's folder chooser
  // belongs to this window.
  const auto window_handle = std::to_wstring(reinterpret_cast<std::uintptr_t>(window));
  SetEnvironmentVariableW(L"PAPYRUS_HOST_WINDOW", window_handle.c_str());
  STARTUPINFOW startup{};
  startup.cb = sizeof(startup);
  PROCESS_INFORMATION process{};
  const BOOL created = CreateProcessW(server.c_str(), command.data(), nullptr, nullptr, FALSE,
                                      CREATE_NO_WINDOW | CREATE_SUSPENDED, nullptr, directory.c_str(), &startup,
                                      &process);
  SetEnvironmentVariableW(L"PAPYRUS_SHUTDOWN_EVENT", nullptr);
  SetEnvironmentVariableW(L"PAPYRUS_HOST_WINDOW", nullptr);
  if (!created) return false;
  if (!AssignProcessToJobObject(server_job, process.hProcess)) {
    TerminateProcess(process.hProcess, 1);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    return false;
  }
  server_process = process.hProcess;
  server_pid = process.dwProcessId;
  // A chooser the server opens may come to the front, as this window would.
  AllowSetForegroundWindow(server_pid);
  ResumeThread(process.hThread);
  CloseHandle(process.hThread);
  return true;
}

bool authenticate_runtime(const papyrus::RuntimeRecord& record) {
  constexpr DWORD kAuthTimeoutMs = 2000;
  constexpr std::size_t kMaxNodeResponseBytes = 64 * 1024;

  WinHttpHandle session{WinHttpOpen(L"Papyrus/1.0", WINHTTP_ACCESS_TYPE_NO_PROXY,
                                    WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0)};
  if (!session.handle) return false;
  WinHttpSetTimeouts(session.handle, kAuthTimeoutMs, kAuthTimeoutMs, kAuthTimeoutMs, kAuthTimeoutMs);
  WinHttpHandle connection{WinHttpConnect(session.handle, L"127.0.0.1", record.port, 0)};
  if (!connection.handle) return false;
  WinHttpHandle request{WinHttpOpenRequest(connection.handle, L"GET", L"/api/node", nullptr,
                                           WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, 0)};
  if (!request.handle) return false;

  DWORD redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
  WinHttpSetOption(request.handle, WINHTTP_OPTION_REDIRECT_POLICY, &redirect_policy,
                   sizeof(redirect_policy));

  const std::wstring auth_header = L"Authorization: Bearer " + record.token + L"\r\n";
  if (!WinHttpSendRequest(request.handle, auth_header.c_str(),
                          static_cast<DWORD>(auth_header.size()), WINHTTP_NO_REQUEST_DATA, 0, 0, 0)) {
    return false;
  }
  if (!WinHttpReceiveResponse(request.handle, nullptr)) return false;

  DWORD status_code = 0;
  DWORD status_size = sizeof(status_code);
  if (!WinHttpQueryHeaders(request.handle, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                           WINHTTP_HEADER_NAME_BY_INDEX, &status_code, &status_size, WINHTTP_NO_HEADER_INDEX) ||
      status_code != 200) {
    return false;
  }

  std::string body;
  for (;;) {
    DWORD available = 0;
    if (!WinHttpQueryDataAvailable(request.handle, &available)) return false;
    if (available == 0) break;
    const std::size_t remaining = kMaxNodeResponseBytes - body.size();
    if (remaining == 0) return false;
    const DWORD chunk_size = static_cast<DWORD>(std::min<std::size_t>(available, remaining));
    std::string chunk(chunk_size, '\0');
    DWORD read = 0;
    if (!WinHttpReadData(request.handle, chunk.data(), chunk_size, &read)) return false;
    if (read == 0) break;
    body.append(chunk.data(), read);
  }
  return papyrus::valid_node_identity_response(body);
}

// Polls the runtime record of the server this host started; posts the launch
// URL to the window, or no URL when the server exits or never becomes ready.
void await_runtime(HWND window) {
  std::thread([window] {
    const auto local = environment_variable(L"LOCALAPPDATA");
    if (!local) {
      PostMessageW(window, kRuntimeReady, 0, 0);
      return;
    }
    const auto runtime = std::filesystem::path(*local) / L"Papyrus" / L".runtime-session.json";
    const auto deadline = GetTickCount64() + kReadinessTimeoutMs;
    while (GetTickCount64() < deadline) {
      if (WaitForSingleObject(server_process, 0) == WAIT_OBJECT_0) {
        // Issue #1159: the reason the server recorded for this launch, if any.
        std::ifstream stream(std::filesystem::path(*local) / L"Papyrus" / L"logs" / L"startup-error.json",
                             std::ios::binary);
        const std::string json((std::istreambuf_iterator<char>(stream)), std::istreambuf_iterator<char>());
        if (auto reason = papyrus::startup_failure_fact(json, server_pid)) {
          PostMessageW(window, kRuntimeReady, 0, reinterpret_cast<LPARAM>(new std::wstring(std::move(*reason))));
          return;
        }
        break;
      }
      std::ifstream stream(runtime, std::ios::binary);
      const std::string json((std::istreambuf_iterator<char>(stream)), std::istreambuf_iterator<char>());
      const auto record = papyrus::parse_runtime_record(json);
      if (record && record->pid == server_pid && authenticate_runtime(*record)) {
        auto* url = new std::wstring(L"http://127.0.0.1:" + std::to_wstring(record->port) + L"/#token=" + record->token);
        PostMessageW(window, kRuntimeReady, record->port, reinterpret_cast<LPARAM>(url));
        return;
      }
      Sleep(100);
    }
    PostMessageW(window, kRuntimeReady, 0, 0);
  }).detach();
}

void configure_webview(HWND window) {
  ComPtr<ICoreWebView2Settings> settings;
  webview->get_Settings(&settings);
  settings->put_AreDevToolsEnabled(FALSE);
  settings->put_AreDefaultContextMenusEnabled(FALSE);
  RECT bounds{};
  GetClientRect(window, &bounds);
  controller->put_Bounds(bounds);
  webview->add_NavigationStarting(
      Callback<ICoreWebView2NavigationStartingEventHandler>(
          [](ICoreWebView2*, ICoreWebView2NavigationStartingEventArgs* args) -> HRESULT {
            LPWSTR raw = nullptr;
            args->get_Uri(&raw);
            const std::wstring uri = raw ? raw : L"";
            CoTaskMemFree(raw);
            if (papyrus::trusted_origin(uri, session_port)) return S_OK;
            BOOL user_initiated = FALSE;
            args->get_IsUserInitiated(&user_initiated);
            args->put_Cancel(TRUE);
            if (papyrus::should_open_externally(uri, user_initiated == TRUE)) open_externally(uri);
            return S_OK;
          })
          .Get(),
      &navigation_token);
  webview->add_NewWindowRequested(
      Callback<ICoreWebView2NewWindowRequestedEventHandler>(
          [](ICoreWebView2*, ICoreWebView2NewWindowRequestedEventArgs* args) -> HRESULT {
            LPWSTR raw = nullptr;
            args->get_Uri(&raw);
            const std::wstring uri = raw ? raw : L"";
            CoTaskMemFree(raw);
            BOOL user_initiated = FALSE;
            args->get_IsUserInitiated(&user_initiated);
            args->put_Handled(TRUE);
            if (papyrus::should_open_externally(uri, user_initiated == TRUE)) open_externally(uri);
            return S_OK;
          })
          .Get(),
      &new_window_token);
  // REQ-PAP-256: stage 1 denies every WebView2 permission request unconditionally.
  webview->add_PermissionRequested(
      Callback<ICoreWebView2PermissionRequestedEventHandler>(
          [](ICoreWebView2*, ICoreWebView2PermissionRequestedEventArgs* args) -> HRESULT {
            args->put_State(COREWEBVIEW2_PERMISSION_STATE_DENY);
            return S_OK;
          })
          .Get(),
      &permission_token);
  // REQ-PAP-048 / DET-PAP-234 (issue #1158): Ctrl+P prints the document alone,
  // even when focus is inside the document's frame, where the editor's own
  // keydown handler never sees it; WebView2's whole-page print never runs.
  controller->add_AcceleratorKeyPressed(
      Callback<ICoreWebView2AcceleratorKeyPressedEventHandler>(
          [](ICoreWebView2Controller*, ICoreWebView2AcceleratorKeyPressedEventArgs* args) -> HRESULT {
            COREWEBVIEW2_KEY_EVENT_KIND kind{};
            UINT key = 0;
            args->get_KeyEventKind(&kind);
            args->get_VirtualKey(&key);
            const bool control = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
            const bool alt = (GetKeyState(VK_MENU) & 0x8000) != 0;
            if ((kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN) &&
                key == static_cast<UINT>('P') && control && !alt) {
              args->put_Handled(TRUE);
              print_document();
            }
            return S_OK;
          })
          .Get(),
      &accelerator_token);
  document_screenshot.attach(webview.Get());
}

LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
  if (message == reactivate_message) {
    ShowWindow(window, SW_RESTORE);
    SetForegroundWindow(window);
    return 0;
  }
  switch (message) {
    case kRuntimeReady: {
      std::unique_ptr<std::wstring> url(reinterpret_cast<std::wstring*>(lparam));
      if (!wparam) {
        // Without a port, a message is the reason the server recorded.
        if (url) recovery(window, *url);
        else recovery(window, papyrus::Text::recovery_server_not_ready);
        return 0;
      }
      if (!url || !webview) {
        recovery(window, papyrus::Text::recovery_server_not_ready);
        return 0;
      }
      session_port = static_cast<std::uint16_t>(wparam);
      document_screenshot.configure(session_port, *url);
      webview->Navigate(url->c_str());
      return 0;
    }
    case kUpdateAvailable: {
      std::unique_ptr<papyrus::FourPartVersion> candidate(reinterpret_cast<papyrus::FourPartVersion*>(lparam));
      if (!candidate) return 0;
      if (last_prompted_version && !papyrus::is_newer_version(*candidate, *last_prompted_version)) return 0;
      last_prompted_version = *candidate;
      const auto title = text(papyrus::Text::update_title);
      const auto body = text(papyrus::Text::update_body);
      const auto install_label = text(papyrus::Text::update_install);
      const auto later_label = text(papyrus::Text::update_later);
      const TASKDIALOG_BUTTON buttons[] = {
          {kUpdateInstallButton, install_label.c_str()},
          {kUpdateLaterButton, later_label.c_str()},
      };
      TASKDIALOGCONFIG config{};
      config.cbSize = sizeof(config);
      config.hwndParent = window;
      config.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION;
      config.pszWindowTitle = L"Papyrus";
      config.pszMainInstruction = title.c_str();
      config.pszContent = body.c_str();
      config.pButtons = buttons;
      config.cButtons = 2;
      config.nDefaultButton = kUpdateInstallButton;
      int pressed = 0;
      if (SUCCEEDED(TaskDialogIndirect(&config, &pressed, nullptr, nullptr)) && pressed == kUpdateInstallButton) {
        open_update_check();
      }
      return 0;
    }
    case WM_TIMER:
      if (wparam == kUpdateTimerId) {
        check_for_updates_async(window);
        return 0;
      }
      return DefWindowProcW(window, message, wparam, lparam);
    case WM_COMMAND:
      switch (LOWORD(wparam)) {
        case kPrint: print_document(); return 0;
        case kCheckForUpdates: open_update_check(); return 0;
        case kExit: PostMessageW(window, WM_CLOSE, 0, 0); return 0;
        case kCut: send_chord('X'); return 0;
        case kCopy: send_chord('C'); return 0;
        case kPaste: send_chord('V'); return 0;
        case kSelectAll: send_chord('A'); return 0;
        default: return DefWindowProcW(window, message, wparam, lparam);
      }
    case WM_SIZE:
      if (controller) {
        RECT bounds{};
        GetClientRect(window, &bounds);
        controller->put_Bounds(bounds);
      }
      return 0;
    case WM_CLOSE:
      KillTimer(window, kUpdateTimerId);
      if (server_process) {
        // The event asks the server to drain peers and exit; closing the Job
        // is the bounded backstop.
        if (shutdown_event) SetEvent(shutdown_event);
        if (WaitForSingleObject(server_process, kShutdownWaitMs) == WAIT_TIMEOUT && server_job)
          TerminateJobObject(server_job, 0);
      }
      DestroyWindow(window);
      return 0;
    case WM_DESTROY:
      document_screenshot.detach();
      PostQuitMessage(0);
      return 0;
    default:
      return DefWindowProcW(window, message, wparam, lparam);
  }
}

void create_webview(HWND window) {
  LPWSTR version = nullptr;
  if (FAILED(GetAvailableCoreWebView2BrowserVersionString(nullptr, &version)) || !version) {
    recovery(window, papyrus::Text::recovery_web_view2_required);
    DestroyWindow(window);
    return;
  }
  CoTaskMemFree(version);
  const auto local = environment_variable(L"LOCALAPPDATA");
  if (!local) {
    recovery(window, papyrus::Text::recovery_app_data_unavailable);
    DestroyWindow(window);
    return;
  }
  const std::filesystem::path user_data = std::filesystem::path(*local) / L"Papyrus" / L"WebView2";
  CreateCoreWebView2EnvironmentWithOptions(
      nullptr, user_data.c_str(), nullptr,
      Callback<ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler>(
          [window](HRESULT result, ICoreWebView2Environment* environment) -> HRESULT {
            if (FAILED(result) || !environment) {
              recovery(window, papyrus::Text::recovery_web_view2_init_failed);
              return S_OK;
            }
            return environment->CreateCoreWebView2Controller(
                window, Callback<ICoreWebView2CreateCoreWebView2ControllerCompletedHandler>(
                            [window](HRESULT created, ICoreWebView2Controller* value) -> HRESULT {
                              if (FAILED(created) || !value) {
                                recovery(window, papyrus::Text::recovery_web_view2_controller_failed);
                                return S_OK;
                              }
                              controller = value;
                              controller->get_CoreWebView2(&webview);
                              configure_webview(window);
                              await_runtime(window);
                              return S_OK;
                            })
                            .Get());
          })
          .Get());
}
}  // namespace

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE, PWSTR, int show) {
  // DET-PAP-353 (issue #1158): the server starts this same executable to draw
  // a Library preview; that mode never touches the window or its mutex.
  {
    int count = 0;
    LPWSTR* arguments = CommandLineToArgvW(GetCommandLineW(), &count);
    const bool thumbnail = arguments && count == 2 && std::wstring_view(arguments[1]) == L"--render-thumbnail";
    if (arguments) LocalFree(arguments);
    if (thumbnail) return papyrus::run_thumbnail_renderer();
  }
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  reactivate_message = RegisterWindowMessageW(kReactivate);
  HANDLE mutex = CreateMutexW(nullptr, TRUE, kMutex);
  if (!mutex) return 1;
  if (GetLastError() == ERROR_ALREADY_EXISTS) {
    if (HWND existing = FindWindowW(kWindowClass, nullptr))
      SendMessageTimeoutW(existing, reactivate_message, 0, 0, SMTO_ABORTIFHUNG, 2000, nullptr);
    CloseHandle(mutex);
    return 0;
  }
  if (FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) {
    CloseHandle(mutex);
    return 1;
  }
  WNDCLASSEXW klass{};
  klass.cbSize = sizeof(klass);
  klass.hInstance = instance;
  klass.lpfnWndProc = window_proc;
  klass.lpszClassName = kWindowClass;
  klass.hCursor = LoadCursorW(nullptr, IDC_ARROW);
  klass.hIcon = LoadIconW(instance, MAKEINTRESOURCEW(1));
  if (!klass.hIcon) klass.hIcon = LoadIconW(nullptr, IDI_APPLICATION);
  RegisterClassExW(&klass);
  locale = papyrus::choose_locale(preferred_languages());
  HMENU menu = build_menu();
  HWND window = CreateWindowExW(0, kWindowClass, L"Papyrus", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 1280,
                                800, nullptr, menu, instance, nullptr);
  if (!window) {
    DestroyMenu(menu);
    CoUninitialize();
    CloseHandle(mutex);
    return 1;
  }
  ShowWindow(window, show);
  if (!start_server(window)) {
    recovery(window, papyrus::Text::recovery_server_not_started);
    DestroyWindow(window);
  } else {
    SetTimer(window, kUpdateTimerId, kUpdateCheckIntervalMs, nullptr);
    create_webview(window);
  }

  MSG message{};
  while (GetMessageW(&message, nullptr, 0, 0) > 0) {
    TranslateMessage(&message);
    DispatchMessageW(&message);
  }
  webview.Reset();
  controller.Reset();
  if (server_process) CloseHandle(server_process);
  if (shutdown_event) CloseHandle(shutdown_event);
  if (server_job) CloseHandle(server_job);
  CoUninitialize();
  ReleaseMutex(mutex);
  CloseHandle(mutex);
  return 0;
}

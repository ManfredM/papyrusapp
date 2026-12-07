// UT-PAP-370 / UT-PAP-1049: compiled by CTest on Windows and by tests/windows-host.test.mjs
// on the Mac. Checks never compile out, unlike assert() in Release builds.
#include "host_contract.hpp"

#include <cstdio>
#include <string>

namespace {
int failures = 0;
int checks = 0;

void check(bool condition, const char* label) {
  ++checks;
  if (!condition) {
    ++failures;
    std::printf("FAIL %s\n", label);
  }
}
}  // namespace

int main() {
  using namespace papyrus;
  // CONFORMANCE: REQ-PAP-250 / UT-PAP-370
  // COUNTEREXAMPLE: http://127.0.0.1:12345/ is trusted for session port 1234,
  // or a recovery message prints #token= followed by the session token.
  check(trusted_origin(L"http://127.0.0.1:1234", 1234), "origin without path");
  check(trusted_origin(L"http://127.0.0.1:1234/", 1234), "origin with slash");
  check(trusted_origin(L"HTTP://127.0.0.1:1234/#token=x", 1234), "origin in another case");
  check(trusted_origin(L"http://127.0.0.1:1234?x=1", 1234), "origin with query");
  check(!trusted_origin(L"http://127.0.0.1:12345/", 1234), "longer port with same prefix");
  check(!trusted_origin(L"http://127.0.0.1:1235/", 1234), "other port");
  check(!trusted_origin(L"http://127.0.0.1:1234@evil.example/", 1234), "userinfo trick");
  check(!trusted_origin(L"http://localhost:1234/", 1234), "localhost name");
  check(!trusted_origin(L"https://127.0.0.1:1234/", 1234), "https scheme");
  check(!trusted_origin(L"http://127.0.0.1:0/", 0), "port zero");

  check(external_uri(L"https://www.papyrusapp.net/"), "https link");
  check(external_uri(L"MAILTO:someone@example.test"), "mailto link in another case");
  // Issue #1159: as on macOS, web links open unless they point back at this computer.
  check(external_uri(L"http://example.test/"), "plain http");
  check(external_uri(L"HTTP://Example.test:8080/page?q=1"), "http with port in another case");
  check(external_uri(L"tel:+41611234567"), "telephone link");
  check(!external_uri(L"http://127.0.0.1:7407/"), "loopback address");
  check(!external_uri(L"http://127.1.2.3/"), "any 127 address");
  check(!external_uri(L"https://LOCALHOST/"), "localhost in another case");
  check(!external_uri(L"http://localhost./"), "localhost with trailing dot");
  check(!external_uri(L"http://app.localhost/"), "localhost subdomain");
  check(!external_uri(L"http://[::1]:7407/"), "IPv6 loopback");
  check(!external_uri(L"http://user@127.0.0.1/"), "userinfo before loopback");
  check(external_uri(L"http://127.0.0.1@example.test/"), "loopback only as userinfo");
  check(!external_uri(L"http://"), "no host");
  check(!external_uri(L"file:///C:/secret.txt"), "file link");
  check(!external_uri(L"javascript:alert(1)"), "javascript link");
  check(!external_uri(L"ms-appinstaller:?source=https://example.test/a.appinstaller"), "app installer protocol");

  check(sanitize_recovery_fact(L"failed #token=0123") == L"failed ", "fragment token removed");
  check(sanitize_recovery_fact(L"bad token=abc") == L"bad ", "token parameter removed");
  check(sanitize_recovery_fact(L"Authorization: Bearer abc") == L"Authorization: ", "bearer removed");
  check(sanitize_recovery_fact(L"line\nbreak\x7f") == L"linebreak", "control characters removed");
  check(sanitize_recovery_fact(std::wstring(300, L'a')).size() == 240, "truncated to 240");
  check(sanitize_recovery_fact(L"") == L"Papyrus could not start.", "empty becomes the default");
  // DET-PAP-426: the host passes its localized fallback.
  check(sanitize_recovery_fact(L"#token=abc", L"Papyrus konnte nicht starten.") == L"Papyrus konnte nicht starten.",
        "empty becomes the localized fallback");

  // CONFORMANCE: REQ-PAP-251 / UT-PAP-370
  // COUNTEREXAMPLE: spaces, quotes or trailing backslashes merge or split
  // child arguments, or a record for another process authenticates the window.
  check(quote_argument(L"plain") == L"plain", "plain argument unchanged");
  check(quote_argument(L"") == L"\"\"", "empty argument quoted");
  check(quote_argument(L"two words") == L"\"two words\"", "space quoted");
  check(quote_argument(L"a\"b") == L"\"a\\\"b\"", "quote escaped");
  check(quote_argument(L"C:\\Program Files\\") == L"\"C:\\Program Files\\\\\"", "trailing backslash doubled");
  check(quote_argument(L"trail\\") == L"trail\\", "backslash without quoting unchanged");

  const std::string token(64, 'a');
  const auto record = parse_runtime_record("{\"port\":7407,\"token\":\"" + token + "\",\"pid\":42}");
  check(record && record->pid == 42 && record->port == 7407 && record->token == std::wstring(64, L'a'),
        "valid record");
  check(!parse_runtime_record("{\"port\":7407,\"token\":\"" + token + "\",\"pid\":0}"), "pid zero");
  check(!parse_runtime_record("{\"port\":0,\"token\":\"" + token + "\",\"pid\":42}"), "port zero");
  check(!parse_runtime_record("{\"port\":65536,\"token\":\"" + token + "\",\"pid\":42}"), "port too large");
  check(!parse_runtime_record("{\"port\":7407,\"token\":\"" + std::string(63, 'a') + "\",\"pid\":42}"), "short token");
  check(!parse_runtime_record("{\"port\":7407,\"token\":\"" + std::string(65, 'a') + "\",\"pid\":42}"), "long token");
  check(!parse_runtime_record("{\"port\":7407,\"token\":\"" + std::string(64, 'A') + "\",\"pid\":42}"), "uppercase token");
  check(!parse_runtime_record("{\"port\":7407,\"pid\":42}"), "missing token");
  check(!parse_runtime_record("{\"token\":\"" + token + "\",\"pid\":42}"), "missing port");

  // Issue #1159: the recorded startup reason of exactly this launch.
  check(startup_failure_fact("{\"pid\":42,\"reason\":\"cannot open the library\"}", 42) == L"cannot open the library",
        "reason of the launched server");
  check(!startup_failure_fact("{\"pid\":41,\"reason\":\"old launch\"}", 42), "reason of another launch");
  check(!startup_failure_fact("{\"pid\":42}", 42), "no reason");
  check(!startup_failure_fact("not json", 42), "malformed record");
  check(!startup_failure_fact("", 42), "no record");
  check(!startup_failure_fact("{\"pid\":42,\"reason\":\"x\"}", 0), "no launched server");
  check(startup_failure_fact("{\"pid\":42,\"reason\":\"Gr\xc3\xbc\xc3\x9f" "e \\\"x\\\" \\u00e9\"}", 42) == L"Gr\u00fc\u00dfe \"x\" \u00e9",
        "UTF-8 and escapes");
  check(sanitize_recovery_fact(*startup_failure_fact("{\"pid\":42,\"reason\":\"failed token=abc\"}", 42)) == L"failed ",
        "a token in the reason is still removed");
  // UT-PAP-1037 (DET-PAP-353, issue #1158): the thumbnail renderer protocol.
  // CONFORMANCE: REQ-PAP-360 / UT-PAP-1037
  // COUNTEREXAMPLE: a document holding \" or an emoji ends the HTML early or
  // corrupts it, or the answer is one the server's strict parser refuses.
  {
    const auto plain = parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"<p>x</p>\"}");
    check(plain && *plain == "<p>x</p>", "thumbnail request");
    const auto swapped = parse_thumbnail_request(" { \"html\" : \"a\" ,\n \"protocol_version\" : 1 } ");
    check(swapped && *swapped == "a", "thumbnail request in another key order with whitespace");
    const auto escaped = parse_thumbnail_request(
        "{\"protocol_version\":1,\"html\":\"\\\" \\\\ \\/ \\b \\f \\n \\r \\t \\u00e9 \\ud83d\\ude00\"}");
    check(escaped && *escaped == "\" \\ / \b \f \n \r \t \xC3\xA9 \xF0\x9F\x98\x80", "every JSON escape");
    const auto raw = parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"\xC3\xA9\xE2\x82\xAC\"}");
    check(raw && *raw == "\xC3\xA9\xE2\x82\xAC", "raw UTF-8 kept");
    const auto empty = parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"\"}");
    check(empty && empty->empty(), "empty page");
    check(!parse_thumbnail_request("{\"protocol_version\":2,\"html\":\"a\"}"), "version 2 refused");
    check(!parse_thumbnail_request("{\"protocol_version\":1}"), "missing html refused");
    check(!parse_thumbnail_request("{\"protocol_version\":1,\"html\":3}"), "non-string html refused");
    check(!parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"a"), "unterminated string refused");
    check(!parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"\\ud83d\"}"), "lone high surrogate refused");
    check(!parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"\\ude00\"}"), "lone low surrogate refused");
    check(!parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"a\"} x"), "trailing garbage refused");
    check(!parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"a\",\"extra\":1}"), "unknown key refused");
    check(!parse_thumbnail_request("{\"protocol_version\":1,\"html\":\"a\nb\"}"), "raw control character refused");

    check(base64("") == "", "base64 empty");
    check(base64("f") == "Zg==", "base64 one byte");
    check(base64("fo") == "Zm8=", "base64 two bytes");
    check(base64("foo") == "Zm9v", "base64 three bytes");
    check(base64("foobar") == "Zm9vYmFy", "base64 six bytes");
    check(base64(std::string("\xFF\xFE\x00", 3)) == "//4A", "base64 high bytes");
    check(thumbnail_response("foo") ==
              "{\"data_base64\":\"Zm9v\",\"error\":null,\"height\":600,\"protocol_version\":1,\"width\":424}",
          "thumbnail answer");
    check(thumbnail_error_response("a \"b\"\n\x01") ==
              "{\"error\":\"a \\\"b\\\"\\n\\u0001\",\"protocol_version\":1}",
          "thumbnail error answer escaped");
    check(thumbnail_error_response("") == "{\"error\":\"Thumbnail rendering failed\",\"protocol_version\":1}",
          "empty error named");
  }
  // UT-PAP-1049 (issue #1166): the host's language and menu labels.
  // CONFORMANCE: REQ-PAP-421 / UT-PAP-1049
  // COUNTEREXAMPLE: a Swiss German Windows shows the English menu, or the
  // German menu says "Ctrl" where Windows says "Strg".
  check(choose_locale({"de-CH"}) == "de", "regional German falls back to German");
  check(choose_locale({"pt-PT"}) == "pt-BR", "European Portuguese uses pt-BR");
  check(choose_locale({"zh-TW"}) == "zh-Hans", "traditional Chinese uses zh-Hans");
  check(choose_locale({"zh-Hant-TW"}) == "zh-Hans", "script-tagged Chinese uses zh-Hans");
  check(choose_locale({"xx-YY", "ja-JP"}) == "ja", "first matching language wins");
  check(choose_locale({"FR-ca"}) == "fr", "matching ignores case");
  check(choose_locale({}) == "en", "no language gives English");
  check(choose_locale({"tlh"}) == "en", "an unsupported language gives English");
  check(choose_locale({"en-GB", "de"}) == "en", "English is chosen when it comes first");
  check(menu_label("de", Text::menu_print) == "&Drucken\xE2\x80\xA6\tStrg+P", "German print label");
  check(menu_label("en", Text::menu_print) == "&Print\xE2\x80\xA6\tCtrl+P", "English print label");
  check(menu_label("en", Text::menu_exit) == "E&xit\tAlt+F4", "exit shows Alt+F4");
  check(menu_label("en", Text::menu_paste) == "&Paste\tCtrl+V", "paste shows Ctrl+V");
  check(menu_label("fr", Text::menu_file) == "&Fichier", "menu titles have no shortcut");
  check(host_text("xx", Text::menu_edit) == "&Edit", "an unknown locale reads English");
  bool complete = true;
  for (const auto locale : kLocales) {
    for (std::size_t id = 0; id < kTextCount; ++id) {
      if (host_text(locale, static_cast<Text>(id)).empty()) complete = false;
    }
  }
  check(complete, "every message has text in every locale");

  // UT-PAP-1123 (DET-PAP-453, issue #1889): Windows WebView2 screenshot protocol & DPI crop.
  // CONFORMANCE: REQ-PAP-438 / UT-PAP-1123
  // COUNTEREXAMPLE: an unrelated channel or overloaded `type` triggers capture,
  // or a high-DPI crop emits >1600 px on width or height.
  {
    const auto reg = parse_screenshot_message("{\"channel\":\"papyrus-document-screenshot\",\"type\":\"register\"}");
    check(reg && reg->kind == ScreenshotMessageKind::register_host && !reg->request, "register envelope accepted");

    const auto wrong_channel =
        parse_screenshot_message("{\"channel\":\"other-channel\",\"type\":\"register\"}");
    check(!wrong_channel, "other WebView2 channel ignored");

    const auto missing_channel =
        parse_screenshot_message("{\"type\":\"capture\",\"request\":{\"protocol_version\":1,\"request_id\":\"r1\",\"document_id\":\"d1\",\"rect\":{\"x\":0,\"y\":0,\"width\":100,\"height\":100}}}");
    check(!missing_channel, "missing screenshot channel rejected");

    const auto cap = parse_screenshot_message(
        "{\"channel\":\"papyrus-document-screenshot\",\"type\":\"capture\",\"request\":{"
        "\"protocol_version\":1,\"request_id\":\"req-1\",\"document_id\":\"doc-1\","
        "\"rect\":{\"x\":12.5,\"y\":24,\"width\":640,\"height\":480},"
        "\"viewport\":{\"scroll_y\":120,\"viewport_height\":480},"
        "\"document_height\":1800,\"clamped\":true,\"moved\":true}}");
    check(cap && cap->kind == ScreenshotMessageKind::capture && cap->request, "capture envelope parsed");
    check(cap && cap->request && cap->request->request_id == "req-1", "request_id preserved");
    check(cap && cap->request && cap->request->document_id == "doc-1", "document_id preserved");
    check(cap && cap->request && cap->request->rect.x == 12.5 && cap->request->rect.width == 640.0,
          "rect coordinates preserved");
    check(cap && cap->request && cap->request->clamped && cap->request->moved, "flags preserved");
    check(cap && cap->request && cap->request->viewport_json == "{\"scroll_y\":120,\"viewport_height\":480}",
          "viewport JSON preserved");
    check(cap && cap->request && cap->request->document_height_json == "1800", "document_height preserved");

    const auto bad_doc_id = parse_screenshot_message(
        "{\"channel\":\"papyrus-document-screenshot\",\"type\":\"capture\",\"request\":{"
        "\"protocol_version\":1,\"request_id\":\"req-1\",\"document_id\":\"../etc\","
        "\"rect\":{\"x\":0,\"y\":0,\"width\":100,\"height\":100}}}");
    check(!bad_doc_id, "path traversal document_id rejected");

    const auto bad_version = parse_screenshot_message(
        "{\"channel\":\"papyrus-document-screenshot\",\"type\":\"capture\",\"request\":{"
        "\"protocol_version\":2,\"request_id\":\"req-1\",\"document_id\":\"doc-1\","
        "\"rect\":{\"x\":0,\"y\":0,\"width\":100,\"height\":100}}}");
    check(!bad_version, "unsupported protocol_version rejected");

    const auto crop_1x = compute_screenshot_crop(ScreenshotRect{10.0, 20.0, 600.0, 400.0}, 1.0, 1280, 900);
    check(crop_1x && crop_1x->crop_x == 10 && crop_1x->crop_y == 20 && crop_1x->crop_width == 600 &&
              crop_1x->crop_height == 400 && crop_1x->out_width == 600 && crop_1x->out_height == 400,
          "1x crop matches CSS rect");

    const auto crop_dpi = compute_screenshot_crop(ScreenshotRect{0.0, 0.0, 900.0, 1000.0}, 2.0, 2000, 2200);
    check(crop_dpi && crop_dpi->crop_width == 1800 && crop_dpi->crop_height == 2000 && crop_dpi->out_width == 1440 &&
              crop_dpi->out_height == 1600,
          "2x DPI crop proportionally clamped to 1600 on longest edge");

    const auto crop_clipped = compute_screenshot_crop(ScreenshotRect{-20.0, 50.0, 500.0, 400.0}, 1.5, 600, 600);
    check(crop_clipped && crop_clipped->crop_x == 0 && crop_clipped->crop_y == 75 && crop_clipped->crop_width == 600 &&
              crop_clipped->crop_height == 525,
          "crop clamped to WebView surface bounds");

    check(!compute_screenshot_crop(ScreenshotRect{700.0, 0.0, 200.0, 200.0}, 1.0, 600, 600),
          "off-surface rect returns nullopt");
    check(!compute_screenshot_crop(ScreenshotRect{0.0, 0.0, 0.5, 100.0}, 1.0, 600, 600),
          "sub-pixel rect returns nullopt");

    const auto script = screenshot_capability_script("host-123");
    check(script.find("channel:\"papyrus-document-screenshot\"") != std::string::npos &&
              script.find("host:\"host-123\"") != std::string::npos,
          "capability script injects host id and registers on dedicated channel");

    const auto result_json = screenshot_result_json("png", *cap->request);
    check(result_json.find("\"data_base64\":\"cG5n\"") != std::string::npos &&
              result_json.find("\"document_height\":1800") != std::string::npos &&
              result_json.find("\"moved\":true") != std::string::npos,
          "result JSON encodes base64 PNG and metadata");
    check(screenshot_error_json("") == "{\"error\":\"canvas_unavailable\"}", "empty screenshot error defaulted");
  }

  // UT-PAP-1163 (DET-PAP-242, issue #1957): Windows auto-update feed allowlist and forward-only version check.
  // CONFORMANCE: REQ-PAP-258 / UT-PAP-1163
  // COUNTEREXAMPLE: an untrusted installed feed URI redirects the host to an attacker domain,
  // or a downgrade/equal feed version prompts an update.
  {
    check(resolve_update_feed_uri(L"") == kPreviewUpdateFeedUri, "empty feed defaults to preview feed");
    check(resolve_update_feed_uri(L"  " + std::wstring(kPreviewUpdateFeedUri) + L" \n") == kPreviewUpdateFeedUri,
          "exact preview feed accepted");
    check(resolve_update_feed_uri(kStableUpdateFeedUri) == kStableUpdateFeedUri, "exact stable feed accepted");
    check(resolve_update_feed_uri(L"HTTPS://PUB-C7B0A68A46AC4BE39B748B40344BA408.R2.DEV/Papyrus.appinstaller") ==
              kStableUpdateFeedUri,
          "scheme and host normalization keeps exact stable feed");
    check(resolve_update_feed_uri(L"http://pub-c7b0a68a46ac4be39b748b40344ba408.r2.dev/Papyrus.appinstaller") ==
              kPreviewUpdateFeedUri,
          "insecure http feed rejected to allowlisted fallback");
    check(resolve_update_feed_uri(L"https://evil.example/Papyrus.appinstaller") == kPreviewUpdateFeedUri,
          "foreign host rejected to allowlisted fallback");
    check(resolve_update_feed_uri(L"https://pub-c7b0a68a46ac4be39b748b40344ba408.r2.dev/Papyrus.appinstaller?x=1") ==
              kPreviewUpdateFeedUri,
          "query smuggling rejected");
    check(resolve_update_feed_uri(L"https://pub-c7b0a68a46ac4be39b748b40344ba408.r2.dev/papyrus.appinstaller") ==
              kPreviewUpdateFeedUri,
          "wrong path case rejected");

    check(app_installer_launch_uri(kStableUpdateFeedUri) ==
              L"ms-appinstaller:?source=" + std::wstring(kStableUpdateFeedUri),
          "launch URI wraps allowlisted stable feed");
    check(app_installer_launch_uri(L"https://evil.example/evil.appinstaller") ==
              L"ms-appinstaller:?source=" + std::wstring(kPreviewUpdateFeedUri),
          "launch URI ignores attacker feed");
    check(!external_uri(app_installer_launch_uri(kStableUpdateFeedUri)),
          "web content still cannot navigate to ms-appinstaller protocol");

    const std::string valid_xml =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n"
        "<AppInstaller xmlns=\"http://schemas.microsoft.com/appx/appinstaller/2017/2\" Version=\"0.22.2.0\" "
        "Uri=\"https://pub-c7b0a68a46ac4be39b748b40344ba408.r2.dev/Papyrus-Preview.appinstaller\">\n"
        "</AppInstaller>\n";
    const auto parsed = parse_app_installer_version(valid_xml);
    check(parsed && *parsed == FourPartVersion{0, 22, 2, 0}, "four-part AppInstaller version parsed");

    const FourPartVersion current{0, 22, 1, 0};
    check(is_newer_version(FourPartVersion{1, 0, 0, 0}, current), "newer major");
    check(is_newer_version(FourPartVersion{0, 23, 0, 0}, current), "newer minor");
    check(is_newer_version(FourPartVersion{0, 22, 2, 0}, current), "newer patch");
    check(is_newer_version(FourPartVersion{0, 22, 1, 1}, current), "newer revision");
    check(!is_newer_version(current, current), "equal version is not newer");
    check(!is_newer_version(FourPartVersion{0, 22, 0, 9}, current), "older version is not newer");

    const auto available = parse_app_installer_update_available(valid_xml, current);
    check(available && *available == FourPartVersion{0, 22, 2, 0}, "update detected when newer");
    check(!parse_app_installer_update_available(valid_xml, FourPartVersion{0, 22, 2, 0}),
          "equal feed suppresses update prompt");
    check(!parse_app_installer_update_available(valid_xml, FourPartVersion{0, 22, 3, 0}),
          "older feed suppresses update prompt");

    const std::string downgrade_xml =
        "<AppInstaller Version=\"9.9.9.0\"><UpdateSettings>"
        "<ForceUpdateFromAnyVersion>true</ForceUpdateFromAnyVersion>"
        "</UpdateSettings></AppInstaller>";
    check(!parse_app_installer_version(downgrade_xml), "downgrade override feed rejected");
    check(!parse_app_installer_version("<AppInstaller Version=\"0.22.2\"></AppInstaller>"),
          "three-part version rejected");
    check(!parse_app_installer_version("<AppInstaller Version=\"0.22.2.0.1\"></AppInstaller>"),
          "five-part version rejected");
    check(!parse_app_installer_version("<AppInstaller Version=\"0.70000.2.0\"></AppInstaller>"),
          "uint16 overflow rejected");
    check(!parse_app_installer_version("<AppInstallerOther Version=\"0.22.2.0\"></AppInstallerOther>"),
          "wrong root element rejected");

    check(menu_label("en", Text::menu_check_for_updates) == "Check for &Updates\xE2\x80\xA6",
          "English check-for-updates menu label");
    check(menu_label("de", Text::menu_check_for_updates) == "Nach &Updates suchen\xE2\x80\xA6",
          "German check-for-updates menu label");
  }

  {
    // CONFORMANCE: REQ-PAP-030 / UT-PAP-370
    // COUNTEREXAMPLE: script-initiated navigation or popup without user
    // activation launches ShellExecuteW, or loopback opens externally.
    check(!should_open_externally(L"https://example.com/", false),
          "non-user-initiated https suppressed");
    check(!should_open_externally(L"mailto:a@b.test", false),
          "non-user-initiated mailto suppressed");
    check(!should_open_externally(L"tel:+123", false),
          "non-user-initiated tel suppressed");
    check(should_open_externally(L"https://example.com/", true),
          "user-initiated https opens externally");
    check(should_open_externally(L"mailto:a@b.test", true),
          "user-initiated mailto opens externally");
    check(should_open_externally(L"tel:+123", true),
          "user-initiated tel opens externally");
    check(!should_open_externally(L"http://127.0.0.1:7407/", true),
          "user-initiated loopback never opens externally");
    check(!should_open_externally(L"http://localhost/", true),
          "user-initiated localhost never opens externally");
    check(!should_open_externally(L"http://[::1]/", true),
          "user-initiated IPv6 loopback never opens externally");
    check(!should_open_externally(L"http://0.0.0.0/", true),
          "user-initiated 0.0.0.0 never opens externally");
    check(!should_open_externally(L"http://[::]/", true),
          "user-initiated [::] never opens externally");
    check(!should_open_externally(L"javascript:alert(1)", true),
          "user-initiated javascript never opens externally");
  }

  {
    // CONFORMANCE: REQ-PAP-251 / UT-PAP-370
    // COUNTEREXAMPLE: a non-Ed25519 or empty-fingerprint /api/node response
    // passes Windows await_runtime verification.
    check(valid_node_identity_response("{\"fingerprint\":\"abcd1234\",\"algorithm\":\"ed25519\"}"),
          "valid ed25519 node response accepted");
    check(valid_node_identity_response("{ \"algorithm\" : \"ed25519\" , \"fingerprint\" : \"deadbeef\" }"),
          "valid node response with whitespace accepted");
    check(!valid_node_identity_response("{\"fingerprint\":\"abcd1234\",\"algorithm\":\"rsa\"}"),
          "non-ed25519 algorithm rejected");
    check(!valid_node_identity_response("{\"fingerprint\":\"\",\"algorithm\":\"ed25519\"}"),
          "empty fingerprint rejected");
    check(!valid_node_identity_response("{\"algorithm\":\"ed25519\"}"),
          "missing fingerprint rejected");
    check(!valid_node_identity_response("{\"fingerprint\":123,\"algorithm\":\"ed25519\"}"),
          "non-string fingerprint rejected");
    check(!valid_node_identity_response("not json"), "malformed node JSON rejected");
  }

  std::printf("%d checks, %d failures\n", checks, failures);
  return failures == 0 ? 0 : 1;
}

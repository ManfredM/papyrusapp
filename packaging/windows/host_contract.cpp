// DET-PAP-234 / DET-PAP-235: trusted origin, external links, recovery text,
// command-line quoting and runtime-record parsing for the Windows host.
#include "host_contract.hpp"

#include <algorithm>
#include <cerrno>
#include <charconv>
#include <cmath>
#include <cstdlib>
#include <cwctype>

namespace {
bool starts_with_ci(std::wstring_view value, std::wstring_view prefix) {
  return value.size() >= prefix.size() &&
         std::equal(prefix.begin(), prefix.end(), value.begin(), [](wchar_t left, wchar_t right) {
           return std::towlower(left) == std::towlower(right);
         });
}
}  // namespace

namespace papyrus {
bool trusted_origin(std::wstring_view uri, std::uint16_t session_port) {
  if (session_port == 0) return false;
  const std::wstring prefix = L"http://127.0.0.1:" + std::to_wstring(session_port);
  if (!starts_with_ci(uri, prefix)) return false;
  if (uri.size() == prefix.size()) return true;
  const wchar_t boundary = uri[prefix.size()];
  return boundary == L'/' || boundary == L'#' || boundary == L'?';
}

// Issue #1159: as on macOS, web links open unless they point at this
// computer's loopback, and mail and telephone links always open.
bool external_uri(std::wstring_view uri) {
  if (starts_with_ci(uri, L"mailto:") || starts_with_ci(uri, L"tel:")) return true;
  std::wstring_view rest;
  if (starts_with_ci(uri, L"https://")) {
    rest = uri.substr(8);
  } else if (starts_with_ci(uri, L"http://")) {
    rest = uri.substr(7);
  } else {
    return false;
  }
  auto authority = rest.substr(0, rest.find_first_of(L"/?#\\"));
  if (const auto at = authority.rfind(L'@'); at != std::wstring_view::npos) authority = authority.substr(at + 1);
  std::wstring host;
  if (!authority.empty() && authority.front() == L'[') {
    const auto close = authority.find(L']');
    if (close == std::wstring_view::npos) return false;
    host = std::wstring(authority.substr(0, close + 1));
  } else {
    host = std::wstring(authority.substr(0, authority.find(L':')));
  }
  std::transform(host.begin(), host.end(), host.begin(), [](wchar_t value) { return static_cast<wchar_t>(std::towlower(value)); });
  while (!host.empty() && host.back() == L'.') host.pop_back();
  if (host.empty()) return false;
  const auto ends_with = [&host](std::wstring_view suffix) {
    return host.size() >= suffix.size() && host.compare(host.size() - suffix.size(), suffix.size(), suffix) == 0;
  };
  if (host == L"localhost" || ends_with(L".localhost") || host == L"[::1]" || host == L"[::]" || host == L"0.0.0.0" ||
      host.rfind(L"127.", 0) == 0)
    return false;
  return true;
}

bool should_open_externally(std::wstring_view uri, bool user_initiated) {
  return user_initiated && external_uri(uri);
}

std::wstring sanitize_recovery_fact(std::wstring_view fact, std::wstring_view fallback) {
  std::wstring clean;
  clean.reserve(std::min<std::size_t>(fact.size(), 240));
  for (wchar_t character : fact) {
    if (clean.size() == 240) break;
    if (character >= L' ' && character != 0x7f) clean.push_back(character);
  }
  for (const auto marker : {L"#token=", L"token=", L"Bearer "}) {
    if (const auto at = clean.find(marker); at != std::wstring::npos) clean.erase(at);
  }
  return clean.empty() ? std::wstring(fallback) : clean;
}

std::wstring quote_argument(std::wstring_view argument) {
  if (!argument.empty() && argument.find_first_of(L" \t\n\v\"") == std::wstring_view::npos)
    return std::wstring(argument);
  std::wstring result(1, L'"');
  std::size_t slashes = 0;
  for (wchar_t character : argument) {
    if (character == L'\\') {
      ++slashes;
      continue;
    }
    if (character == L'"') {
      result.append(slashes * 2 + 1, L'\\');
      result.push_back(L'"');
    } else {
      result.append(slashes, L'\\');
      result.push_back(character);
    }
    slashes = 0;
  }
  result.append(slashes * 2, L'\\');
  result.push_back(L'"');
  return result;
}

std::optional<RuntimeRecord> parse_runtime_record(std::string_view json) {
  const auto number = [json](std::string_view key) -> std::optional<std::uint32_t> {
    const auto at = json.find(key);
    if (at == std::string_view::npos) return std::nullopt;
    const auto begin = at + key.size();
    const auto end = json.find_first_not_of("0123456789", begin);
    const auto last = end == std::string_view::npos ? json.size() : end;
    if (last == begin) return std::nullopt;
    std::uint32_t value = 0;
    const auto parsed = std::from_chars(json.data() + begin, json.data() + last, value);
    if (parsed.ec != std::errc{} || parsed.ptr != json.data() + last) return std::nullopt;
    return value;
  };
  const auto pid = number("\"pid\":");
  const auto port = number("\"port\":");
  const auto token_at = json.find("\"token\":\"");
  if (!pid || *pid == 0 || !port || *port == 0 || *port > 65535 || token_at == std::string_view::npos)
    return std::nullopt;
  const auto token_begin = token_at + 9;
  const auto token_end = json.find('"', token_begin);
  if (token_end == std::string_view::npos || token_end - token_begin != 64) return std::nullopt;
  const auto token = json.substr(token_begin, 64);
  if (!std::all_of(token.begin(), token.end(),
                   [](char value) { return (value >= '0' && value <= '9') || (value >= 'a' && value <= 'f'); }))
    return std::nullopt;
  return RuntimeRecord{*pid, static_cast<std::uint16_t>(*port), std::wstring(token.begin(), token.end())};
}

namespace {
void append_code_point(std::wstring& out, std::uint32_t code) {
  if (code >= 0x10000) {
    code -= 0x10000;
    out.push_back(static_cast<wchar_t>(0xD800 + (code >> 10)));
    out.push_back(static_cast<wchar_t>(0xDC00 + (code & 0x3FF)));
  } else {
    out.push_back(static_cast<wchar_t>(code));
  }
}

// One JSON string body (after the opening quote), UTF-8 in, UTF-16 out.
std::optional<std::wstring> json_string(std::string_view json, std::size_t begin) {
  std::wstring out;
  std::size_t at = begin;
  const auto hex4 = [&json](std::size_t from) -> std::optional<std::uint32_t> {
    if (from + 4 > json.size()) return std::nullopt;
    std::uint32_t value = 0;
    const auto parsed = std::from_chars(json.data() + from, json.data() + from + 4, value, 16);
    if (parsed.ec != std::errc{} || parsed.ptr != json.data() + from + 4) return std::nullopt;
    return value;
  };
  while (at < json.size()) {
    const auto byte = static_cast<unsigned char>(json[at]);
    if (byte == '"') return out;
    if (byte == '\\') {
      if (at + 1 >= json.size()) return std::nullopt;
      const char escape = json[at + 1];
      at += 2;
      switch (escape) {
        case '"': out.push_back(L'"'); break;
        case '\\': out.push_back(L'\\'); break;
        case '/': out.push_back(L'/'); break;
        case 'b': case 'f': case 'n': case 'r': case 't': out.push_back(L' '); break;
        case 'u': {
          const auto unit = hex4(at);
          if (!unit) return std::nullopt;
          at += 4;
          out.push_back(static_cast<wchar_t>(*unit));
          break;
        }
        default: return std::nullopt;
      }
      continue;
    }
    std::uint32_t code = 0;
    std::size_t length = 0;
    if (byte < 0x80) { code = byte; length = 1; }
    else if ((byte & 0xE0) == 0xC0) { code = byte & 0x1F; length = 2; }
    else if ((byte & 0xF0) == 0xE0) { code = byte & 0x0F; length = 3; }
    else if ((byte & 0xF8) == 0xF0) { code = byte & 0x07; length = 4; }
    else return std::nullopt;
    if (at + length > json.size()) return std::nullopt;
    for (std::size_t index = 1; index < length; ++index) {
      const auto next = static_cast<unsigned char>(json[at + index]);
      if ((next & 0xC0) != 0x80) return std::nullopt;
      code = (code << 6) | (next & 0x3F);
    }
    append_code_point(out, code);
    at += length;
  }
  return std::nullopt;
}
}  // namespace

std::optional<std::wstring> startup_failure_fact(std::string_view json, std::uint32_t launched_pid) {
  if (launched_pid == 0) return std::nullopt;
  const auto pid_at = json.find("\"pid\":");
  if (pid_at == std::string_view::npos) return std::nullopt;
  const auto pid_begin = pid_at + 6;
  std::uint32_t pid = 0;
  const auto parsed = std::from_chars(json.data() + pid_begin, json.data() + json.size(), pid);
  if (parsed.ec != std::errc{} || pid != launched_pid) return std::nullopt;
  const auto reason_at = json.find("\"reason\":\"");
  if (reason_at == std::string_view::npos) return std::nullopt;
  auto reason = json_string(json, reason_at + 10);
  if (!reason || reason->empty()) return std::nullopt;
  return reason;
}
}  // namespace papyrus

// DET-PAP-353 (issue #1158): the thumbnail renderer protocol.
namespace {
class JsonReader {
 public:
  explicit JsonReader(std::string_view text) : text_(text) {}

  void skip_space() {
    while (at_ < text_.size() &&
           (text_[at_] == ' ' || text_[at_] == '\t' || text_[at_] == '\n' || text_[at_] == '\r'))
      ++at_;
  }
  bool take(char expected) {
    skip_space();
    if (at_ >= text_.size() || text_[at_] != expected) return false;
    ++at_;
    return true;
  }
  bool peek(char expected) {
    skip_space();
    return at_ < text_.size() && text_[at_] == expected;
  }
  bool done() {
    skip_space();
    return at_ == text_.size();
  }

  std::optional<std::string> string() {
    if (!take('"')) return std::nullopt;
    std::string out;
    while (at_ < text_.size()) {
      const char c = text_[at_++];
      if (c == '"') return out;
      if (static_cast<unsigned char>(c) < 0x20) return std::nullopt;
      if (c != '\\') {
        out.push_back(c);
        continue;
      }
      if (at_ >= text_.size()) return std::nullopt;
      const char escape = text_[at_++];
      switch (escape) {
        case '"': out.push_back('"'); break;
        case '\\': out.push_back('\\'); break;
        case '/': out.push_back('/'); break;
        case 'b': out.push_back('\b'); break;
        case 'f': out.push_back('\f'); break;
        case 'n': out.push_back('\n'); break;
        case 'r': out.push_back('\r'); break;
        case 't': out.push_back('\t'); break;
        case 'u': {
          auto unit = hex4();
          if (!unit) return std::nullopt;
          std::uint32_t code = *unit;
          if (code >= 0xD800 && code <= 0xDBFF) {
            if (at_ + 2 > text_.size() || text_[at_] != '\\' || text_[at_ + 1] != 'u') return std::nullopt;
            at_ += 2;
            auto low = hex4();
            if (!low || *low < 0xDC00 || *low > 0xDFFF) return std::nullopt;
            code = 0x10000 + ((code - 0xD800) << 10) + (*low - 0xDC00);
          } else if (code >= 0xDC00 && code <= 0xDFFF) {
            return std::nullopt;
          }
          utf8(out, code);
          break;
        }
        default: return std::nullopt;
      }
    }
    return std::nullopt;
  }

  std::optional<std::uint32_t> integer() {
    skip_space();
    const auto begin = at_;
    while (at_ < text_.size() && text_[at_] >= '0' && text_[at_] <= '9') ++at_;
    if (at_ == begin || at_ - begin > 9) return std::nullopt;
    std::uint32_t value = 0;
    const auto parsed = std::from_chars(text_.data() + begin, text_.data() + at_, value);
    if (parsed.ec != std::errc{}) return std::nullopt;
    return value;
  }

  std::optional<double> number() {
    skip_space();
    const auto start = at_;
    if (at_ < text_.size() && text_[at_] == '-') ++at_;
    const auto int_start = at_;
    while (at_ < text_.size() && text_[at_] >= '0' && text_[at_] <= '9') ++at_;
    if (at_ == int_start) return std::nullopt;
    if (at_ - int_start > 1 && text_[int_start] == '0') return std::nullopt;
    if (at_ < text_.size() && text_[at_] == '.') {
      ++at_;
      const auto frac_start = at_;
      while (at_ < text_.size() && text_[at_] >= '0' && text_[at_] <= '9') ++at_;
      if (at_ == frac_start) return std::nullopt;
    }
    if (at_ < text_.size() && (text_[at_] == 'e' || text_[at_] == 'E')) {
      ++at_;
      if (at_ < text_.size() && (text_[at_] == '+' || text_[at_] == '-')) ++at_;
      const auto exp_start = at_;
      while (at_ < text_.size() && text_[at_] >= '0' && text_[at_] <= '9') ++at_;
      if (at_ == exp_start) return std::nullopt;
    }
    std::string buffer(text_.substr(start, at_ - start));
    errno = 0;
    char* end = nullptr;
    const double value = std::strtod(buffer.c_str(), &end);
    if (errno == ERANGE || end != buffer.c_str() + buffer.size() || !std::isfinite(value)) return std::nullopt;
    return value;
  }

  std::optional<bool> boolean() {
    skip_space();
    if (text_.substr(at_).rfind("true", 0) == 0) {
      at_ += 4;
      return true;
    }
    if (text_.substr(at_).rfind("false", 0) == 0) {
      at_ += 5;
      return false;
    }
    return std::nullopt;
  }

  bool take_null() {
    skip_space();
    if (text_.substr(at_).rfind("null", 0) != 0) return false;
    at_ += 4;
    return true;
  }

  std::optional<std::string_view> capture_value(int depth = 0) {
    if (depth > 32) return std::nullopt;
    skip_space();
    if (at_ >= text_.size()) return std::nullopt;
    const auto start = at_;
    const char head = text_[at_];
    if (head == '"') {
      if (!string()) return std::nullopt;
      return text_.substr(start, at_ - start);
    }
    if (head == '{') {
      ++at_;
      if (!peek('}')) {
        do {
          if (!string() || !take(':') || !capture_value(depth + 1)) return std::nullopt;
        } while (take(','));
      }
      if (!take('}')) return std::nullopt;
      return text_.substr(start, at_ - start);
    }
    if (head == '[') {
      ++at_;
      if (!peek(']')) {
        do {
          if (!capture_value(depth + 1)) return std::nullopt;
        } while (take(','));
      }
      if (!take(']')) return std::nullopt;
      return text_.substr(start, at_ - start);
    }
    if (head == 't' || head == 'f') {
      if (!boolean()) return std::nullopt;
      return text_.substr(start, at_ - start);
    }
    if (head == 'n') {
      if (!take_null()) return std::nullopt;
      return text_.substr(start, at_ - start);
    }
    if (!number()) return std::nullopt;
    return text_.substr(start, at_ - start);
  }

 private:
  std::optional<std::uint32_t> hex4() {
    if (at_ + 4 > text_.size()) return std::nullopt;
    std::uint32_t value = 0;
    for (int i = 0; i < 4; ++i) {
      const char c = text_[at_++];
      value <<= 4;
      if (c >= '0' && c <= '9') value |= static_cast<std::uint32_t>(c - '0');
      else if (c >= 'a' && c <= 'f') value |= static_cast<std::uint32_t>(c - 'a' + 10);
      else if (c >= 'A' && c <= 'F') value |= static_cast<std::uint32_t>(c - 'A' + 10);
      else return std::nullopt;
    }
    return value;
  }
  static void utf8(std::string& out, std::uint32_t code) {
    if (code < 0x80) {
      out.push_back(static_cast<char>(code));
    } else if (code < 0x800) {
      out.push_back(static_cast<char>(0xC0 | (code >> 6)));
      out.push_back(static_cast<char>(0x80 | (code & 0x3F)));
    } else if (code < 0x10000) {
      out.push_back(static_cast<char>(0xE0 | (code >> 12)));
      out.push_back(static_cast<char>(0x80 | ((code >> 6) & 0x3F)));
      out.push_back(static_cast<char>(0x80 | (code & 0x3F)));
    } else {
      out.push_back(static_cast<char>(0xF0 | (code >> 18)));
      out.push_back(static_cast<char>(0x80 | ((code >> 12) & 0x3F)));
      out.push_back(static_cast<char>(0x80 | ((code >> 6) & 0x3F)));
      out.push_back(static_cast<char>(0x80 | (code & 0x3F)));
    }
  }

  std::string_view text_;
  std::size_t at_ = 0;
};

std::string json_quoted(std::string_view value) {
  static constexpr char kHex[] = "0123456789abcdef";
  std::string out = "\"";
  for (const char c : value) {
    const auto byte = static_cast<unsigned char>(c);
    if (c == '"') out += "\\\"";
    else if (c == '\\') out += "\\\\";
    else if (c == '\n') out += "\\n";
    else if (c == '\r') out += "\\r";
    else if (c == '\t') out += "\\t";
    else if (byte < 0x20) {
      out += "\\u00";
      out.push_back(kHex[byte >> 4]);
      out.push_back(kHex[byte & 0xF]);
    } else {
      out.push_back(c);
    }
  }
  out.push_back('"');
  return out;
}
}  // namespace

namespace papyrus {
bool valid_node_identity_response(std::string_view json) {
  JsonReader reader(json);
  if (!reader.take('{')) return false;
  std::optional<std::string> algorithm;
  std::optional<std::string> fingerprint;
  if (!reader.peek('}')) {
    do {
      const auto key = reader.string();
      if (!key || !reader.take(':')) return false;
      if (*key == "algorithm") {
        if (algorithm) return false;
        algorithm = reader.string();
        if (!algorithm) return false;
      } else if (*key == "fingerprint") {
        if (fingerprint) return false;
        fingerprint = reader.string();
        if (!fingerprint) return false;
      } else {
        if (!reader.capture_value()) return false;
      }
    } while (reader.take(','));
  }
  if (!reader.take('}') || !reader.done()) return false;
  return algorithm && *algorithm == "ed25519" && fingerprint && !fingerprint->empty();
}

std::optional<std::string> parse_thumbnail_request(std::string_view json) {
  JsonReader reader(json);
  if (!reader.take('{')) return std::nullopt;
  std::optional<std::uint32_t> version;
  std::optional<std::string> html;
  if (!reader.peek('}')) {
    do {
      const auto key = reader.string();
      if (!key || !reader.take(':')) return std::nullopt;
      if (*key == "protocol_version" && !version) {
        version = reader.integer();
        if (!version) return std::nullopt;
      } else if (*key == "html" && !html) {
        html = reader.string();
        if (!html) return std::nullopt;
      } else {
        return std::nullopt;
      }
    } while (reader.take(','));
  }
  if (!reader.take('}') || !reader.done() || version != 1u || !html) return std::nullopt;
  return html;
}

std::string base64(std::string_view bytes) {
  static constexpr char kAlphabet[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const auto byte = [bytes](std::size_t index) -> std::uint32_t {
    return static_cast<std::uint32_t>(static_cast<unsigned char>(bytes[index]));
  };
  std::string out;
  out.reserve((bytes.size() + 2) / 3 * 4);
  std::size_t i = 0;
  for (; i + 2 < bytes.size(); i += 3) {
    const std::uint32_t n = (byte(i) << 16) | (byte(i + 1) << 8) | byte(i + 2);
    out.push_back(kAlphabet[(n >> 18) & 63]);
    out.push_back(kAlphabet[(n >> 12) & 63]);
    out.push_back(kAlphabet[(n >> 6) & 63]);
    out.push_back(kAlphabet[n & 63]);
  }
  if (i < bytes.size()) {
    std::uint32_t n = byte(i) << 16;
    if (i + 1 < bytes.size()) n |= byte(i + 1) << 8;
    out.push_back(kAlphabet[(n >> 18) & 63]);
    out.push_back(kAlphabet[(n >> 12) & 63]);
    out.push_back(i + 1 < bytes.size() ? kAlphabet[(n >> 6) & 63] : '=');
    out.push_back('=');
  }
  return out;
}

std::string thumbnail_response(std::string_view png) {
  return "{\"data_base64\":\"" + base64(png) + "\",\"error\":null,\"height\":600,\"protocol_version\":1,\"width\":424}";
}

std::string thumbnail_error_response(std::string_view error) {
  return "{\"error\":" + json_quoted(error.empty() ? std::string_view("Thumbnail rendering failed") : error) +
         ",\"protocol_version\":1}";
}

namespace {
std::string lower(std::string_view text) {
  std::string result(text);
  for (auto& c : result) {
    if (c >= 'A' && c <= 'Z') c = static_cast<char>(c - 'A' + 'a');
  }
  return result;
}

// The editor's VARIANT_FALLBACK (static/i18n.js, DET-PAP-075).
std::string_view variant_fallback(std::string_view tag) {
  if (tag == "pt" || tag == "pt-pt") return "pt-BR";
  if (tag == "zh" || tag == "zh-hant" || tag == "zh-tw" || tag == "zh-hk" || tag == "zh-mo") return "zh-Hans";
  return {};
}

std::string_view match_tag(std::string_view requested) {
  const auto start = requested.find_first_not_of(" \t");
  if (start == std::string_view::npos) return {};
  const auto end = requested.find_last_not_of(" \t");
  const std::string tag = lower(requested.substr(start, end - start + 1));
  for (const auto locale : kLocales) {
    if (lower(locale) == tag) return locale;
  }
  if (const auto variant = variant_fallback(tag); !variant.empty()) return variant;
  const std::string primary = tag.substr(0, tag.find('-'));
  for (const auto locale : kLocales) {
    if (lower(locale) == primary) return locale;
  }
  return variant_fallback(primary);
}

std::size_t locale_row(std::string_view locale) {
  for (std::size_t row = 0; row < kLocaleCount; ++row) {
    if (kLocales[row] == locale) return row;
  }
  return 0;
}
}  // namespace

std::string_view choose_locale(const std::vector<std::string>& preferred) {
  for (const auto& tag : preferred) {
    if (const auto locale = match_tag(tag); !locale.empty()) return locale;
  }
  return kLocales[0];
}

std::string_view host_text(std::string_view locale, Text id) {
  const auto column = static_cast<std::size_t>(id);
  if (column >= kTextCount) return {};
  const auto text = kTexts[locale_row(locale)][column];
  return text.empty() ? kTexts[0][column] : text;
}

std::string menu_label(std::string_view locale, Text id) {
  std::string label(host_text(locale, id));
  const auto ctrl = [&](char letter) {
    return label + "\t" + std::string(host_text(locale, Text::key_ctrl)) + "+" + letter;
  };
  switch (id) {
    case Text::menu_print: return ctrl('P');
    case Text::menu_cut: return ctrl('X');
    case Text::menu_copy: return ctrl('C');
    case Text::menu_paste: return ctrl('V');
    case Text::menu_select_all: return ctrl('A');
    case Text::menu_exit: return label + "\t" + std::string(host_text(locale, Text::key_alt)) + "+F4";
    default: return label;
  }
}

namespace {
bool is_safe_path_segment(std::string_view value) {
  if (value.empty() || value.size() > 256 || value == "." || value == "..") return false;
  for (const unsigned char ch : std::string_view(value)) {
    if (ch <= 0x20 || ch >= 0x7F || ch == '/' || ch == '\\' || ch == '?' || ch == '#' || ch == '%') return false;
  }
  return true;
}

std::optional<papyrus::ScreenshotRect> parse_screenshot_rect(std::string_view json) {
  JsonReader reader(json);
  if (!reader.take('{')) return std::nullopt;
  std::optional<double> x;
  std::optional<double> y;
  std::optional<double> width;
  std::optional<double> height;
  if (!reader.peek('}')) {
    do {
      const auto key = reader.string();
      if (!key || !reader.take(':')) return std::nullopt;
      if (*key == "x") {
        x = reader.number();
        if (!x) return std::nullopt;
      } else if (*key == "y") {
        y = reader.number();
        if (!y) return std::nullopt;
      } else if (*key == "width") {
        width = reader.number();
        if (!width) return std::nullopt;
      } else if (*key == "height") {
        height = reader.number();
        if (!height) return std::nullopt;
      } else if (!reader.capture_value()) {
        return std::nullopt;
      }
    } while (reader.take(','));
  }
  if (!reader.take('}') || !reader.done() || !x || !y || !width || !height) return std::nullopt;
  return papyrus::ScreenshotRect{*x, *y, *width, *height};
}

std::optional<papyrus::ScreenshotCaptureRequest> parse_screenshot_request(std::string_view json) {
  JsonReader reader(json);
  if (!reader.take('{')) return std::nullopt;
  std::optional<std::uint32_t> version;
  papyrus::ScreenshotCaptureRequest out;
  bool has_request_id = false;
  bool has_document_id = false;
  bool has_rect = false;
  if (!reader.peek('}')) {
    do {
      const auto key = reader.string();
      if (!key || !reader.take(':')) return std::nullopt;
      if (*key == "protocol_version") {
        version = reader.integer();
        if (!version) return std::nullopt;
      } else if (*key == "request_id") {
        const auto id = reader.string();
        if (!id || !is_safe_path_segment(*id)) return std::nullopt;
        out.request_id = *id;
        has_request_id = true;
      } else if (*key == "document_id") {
        const auto id = reader.string();
        if (!id || !is_safe_path_segment(*id)) return std::nullopt;
        out.document_id = *id;
        has_document_id = true;
      } else if (*key == "rect") {
        const auto raw = reader.capture_value();
        if (!raw) return std::nullopt;
        const auto parsed = parse_screenshot_rect(*raw);
        if (!parsed) return std::nullopt;
        out.rect = *parsed;
        has_rect = true;
      } else if (*key == "viewport") {
        if (!reader.take_null()) {
          const auto raw = reader.capture_value();
          if (!raw || raw->empty() || raw->front() != '{') return std::nullopt;
          out.viewport_json = std::string(*raw);
        }
      } else if (*key == "document_height") {
        if (!reader.take_null()) {
          const auto start = reader.capture_value();
          if (!start) return std::nullopt;
          JsonReader check(*start);
          if (!check.number() || !check.done()) return std::nullopt;
          out.document_height_json = std::string(*start);
        }
      } else if (*key == "clamped") {
        const auto flag = reader.boolean();
        if (!flag) return std::nullopt;
        out.clamped = *flag;
      } else if (*key == "moved") {
        const auto flag = reader.boolean();
        if (!flag) return std::nullopt;
        out.moved = *flag;
      } else if (!reader.capture_value()) {
        return std::nullopt;
      }
    } while (reader.take(','));
  }
  if (!reader.take('}') || !reader.done() || version != 1u || !has_request_id || !has_document_id || !has_rect) {
    return std::nullopt;
  }
  return out;
}
}  // namespace

std::optional<ParsedScreenshotMessage> parse_screenshot_message(std::string_view json) {
  JsonReader reader(json);
  if (!reader.take('{')) return std::nullopt;
  std::optional<std::string> channel;
  std::optional<std::string> type;
  std::optional<std::string_view> request_raw;
  if (!reader.peek('}')) {
    do {
      const auto key = reader.string();
      if (!key || !reader.take(':')) return std::nullopt;
      if (*key == "channel") {
        channel = reader.string();
        if (!channel) return std::nullopt;
      } else if (*key == "type") {
        type = reader.string();
        if (!type) return std::nullopt;
      } else if (*key == "request") {
        request_raw = reader.capture_value();
        if (!request_raw) return std::nullopt;
      } else if (!reader.capture_value()) {
        return std::nullopt;
      }
    } while (reader.take(','));
  }
  if (!reader.take('}') || !reader.done()) return std::nullopt;
  if (channel != "papyrus-document-screenshot" || !type) return std::nullopt;
  if (*type == "register") {
    return ParsedScreenshotMessage{ScreenshotMessageKind::register_host, std::nullopt};
  }
  if (*type == "capture" && request_raw) {
    auto parsed = parse_screenshot_request(*request_raw);
    if (!parsed) return std::nullopt;
    return ParsedScreenshotMessage{ScreenshotMessageKind::capture, std::move(*parsed)};
  }
  return std::nullopt;
}

std::optional<PixelCrop> compute_screenshot_crop(ScreenshotRect css_rect,
                                                 double device_pixel_ratio,
                                                 std::uint32_t surface_width,
                                                 std::uint32_t surface_height,
                                                 std::uint32_t max_edge) {
  if (!std::isfinite(css_rect.x) || !std::isfinite(css_rect.y) || !std::isfinite(css_rect.width) ||
      !std::isfinite(css_rect.height) || !std::isfinite(device_pixel_ratio) || device_pixel_ratio <= 0.0 ||
      css_rect.width < 1.0 || css_rect.height < 1.0 || surface_width == 0 || surface_height == 0 || max_edge == 0) {
    return std::nullopt;
  }
  const double raw_left = std::floor(css_rect.x * device_pixel_ratio);
  const double raw_top = std::floor(css_rect.y * device_pixel_ratio);
  const double raw_right = std::ceil((css_rect.x + css_rect.width) * device_pixel_ratio);
  const double raw_bottom = std::ceil((css_rect.y + css_rect.height) * device_pixel_ratio);
  const double clipped_left = std::clamp(raw_left, 0.0, static_cast<double>(surface_width));
  const double clipped_top = std::clamp(raw_top, 0.0, static_cast<double>(surface_height));
  const double clipped_right = std::clamp(raw_right, 0.0, static_cast<double>(surface_width));
  const double clipped_bottom = std::clamp(raw_bottom, 0.0, static_cast<double>(surface_height));
  if (clipped_right <= clipped_left || clipped_bottom <= clipped_top) return std::nullopt;

  const auto crop_x = static_cast<std::uint32_t>(clipped_left);
  const auto crop_y = static_cast<std::uint32_t>(clipped_top);
  const auto crop_width = static_cast<std::uint32_t>(clipped_right - clipped_left);
  const auto crop_height = static_cast<std::uint32_t>(clipped_bottom - clipped_top);
  if (crop_width == 0 || crop_height == 0) return std::nullopt;

  const std::uint32_t longest = std::max(crop_width, crop_height);
  double ratio = 1.0;
  if (longest > max_edge) ratio = static_cast<double>(max_edge) / static_cast<double>(longest);
  const auto out_width = std::clamp<std::uint32_t>(
      static_cast<std::uint32_t>(std::llround(static_cast<double>(crop_width) * ratio)), 1u, max_edge);
  const auto out_height = std::clamp<std::uint32_t>(
      static_cast<std::uint32_t>(std::llround(static_cast<double>(crop_height) * ratio)), 1u, max_edge);
  return PixelCrop{crop_x, crop_y, crop_width, crop_height, out_width, out_height};
}

std::string screenshot_capability_script(std::string_view host_id) {
  return "window.__PAPYRUS_NATIVE_CAPABILITIES__=Object.assign(window.__PAPYRUS_NATIVE_CAPABILITIES__||{},"
         "{documentScreenshot:{version:1,host:" +
         json_quoted(host_id) +
         "}});window.chrome.webview.postMessage({channel:\"papyrus-document-screenshot\",type:\"register\"});";
}

std::string screenshot_result_json(std::string_view png_bytes, const ScreenshotCaptureRequest& request) {
  std::string out = "{\"protocol_version\":1,\"data_base64\":\"" + base64(png_bytes) +
                    "\",\"clamped\":" + (request.clamped ? "true" : "false") +
                    ",\"moved\":" + (request.moved ? "true" : "false");
  if (request.viewport_json) out += ",\"viewport\":" + *request.viewport_json;
  if (request.document_height_json) out += ",\"document_height\":" + *request.document_height_json;
  out.push_back('}');
  return out;
}

std::string screenshot_error_json(std::string_view error) {
  return "{\"error\":" + json_quoted(error.empty() ? std::string_view("canvas_unavailable") : error) + "}";
}

namespace {
std::wstring_view trim_ascii_whitespace(std::wstring_view value) {
  while (!value.empty() && (value.front() == L' ' || value.front() == L'\t' || value.front() == L'\r' || value.front() == L'\n')) {
    value.remove_prefix(1);
  }
  while (!value.empty() && (value.back() == L' ' || value.back() == L'\t' || value.back() == L'\r' || value.back() == L'\n')) {
    value.remove_suffix(1);
  }
  return value;
}

bool is_ascii_space(char ch) {
  return ch == ' ' || ch == '\t' || ch == '\r' || ch == '\n';
}

std::optional<FourPartVersion> parse_four_part_digits(std::string_view text) {
  if (text.empty()) return std::nullopt;
  std::uint16_t parts[4]{};
  std::size_t pos = 0;
  for (int i = 0; i < 4; ++i) {
    const std::size_t dot = text.find('.', pos);
    if (i < 3 && dot == std::string_view::npos) return std::nullopt;
    if (i == 3 && dot != std::string_view::npos) return std::nullopt;
    const std::size_t end = (dot == std::string_view::npos) ? text.size() : dot;
    if (end == pos) return std::nullopt;
    for (std::size_t k = pos; k < end; ++k) {
      if (text[k] < '0' || text[k] > '9') return std::nullopt;
    }
    std::uint16_t component = 0;
    const auto parsed = std::from_chars(text.data() + pos, text.data() + end, component, 10);
    if (parsed.ec != std::errc{} || parsed.ptr != text.data() + end) return std::nullopt;
    parts[i] = component;
    pos = end + 1;
  }
  return FourPartVersion{parts[0], parts[1], parts[2], parts[3]};
}
}  // namespace

std::wstring_view resolve_update_feed_uri(std::wstring_view installed_feed_uri) {
  const auto trimmed = trim_ascii_whitespace(installed_feed_uri);
  constexpr std::wstring_view kOrigin = L"https://pub-c7b0a68a46ac4be39b748b40344ba408.r2.dev/";
  if (starts_with_ci(trimmed, kOrigin)) {
    const auto suffix = trimmed.substr(kOrigin.size());
    if (suffix == L"Papyrus.appinstaller") return kStableUpdateFeedUri;
    if (suffix == L"Papyrus-Preview.appinstaller") return kPreviewUpdateFeedUri;
  }
  return kPreviewUpdateFeedUri;
}

std::wstring app_installer_launch_uri(std::wstring_view installed_feed_uri) {
  return L"ms-appinstaller:?source=" + std::wstring(resolve_update_feed_uri(installed_feed_uri));
}

std::optional<FourPartVersion> parse_app_installer_version(std::string_view xml) {
  if (xml.find("ForceUpdateFromAnyVersion") != std::string_view::npos) return std::nullopt;
  std::size_t pos = 0;
  std::size_t tag_start = std::string_view::npos;
  while ((pos = xml.find("<AppInstaller", pos)) != std::string_view::npos) {
    const std::size_t after = pos + 13;
    if (after < xml.size() && (is_ascii_space(xml[after]) || xml[after] == '>')) {
      tag_start = pos;
      break;
    }
    pos = after;
  }
  if (tag_start == std::string_view::npos) return std::nullopt;
  const std::size_t tag_end = xml.find('>', tag_start);
  if (tag_end == std::string_view::npos) return std::nullopt;
  const std::string_view tag = xml.substr(tag_start, tag_end - tag_start);

  constexpr std::string_view kAttr = "Version=\"";
  std::size_t attr_pos = 0;
  while ((attr_pos = tag.find(kAttr, attr_pos)) != std::string_view::npos) {
    if (attr_pos > 0 && is_ascii_space(tag[attr_pos - 1])) {
      const std::size_t value_begin = attr_pos + kAttr.size();
      const std::size_t value_end = tag.find('"', value_begin);
      if (value_end == std::string_view::npos) return std::nullopt;
      return parse_four_part_digits(tag.substr(value_begin, value_end - value_begin));
    }
    attr_pos += kAttr.size();
  }
  return std::nullopt;
}

bool is_newer_version(FourPartVersion candidate, FourPartVersion installed) {
  if (candidate.major != installed.major) return candidate.major > installed.major;
  if (candidate.minor != installed.minor) return candidate.minor > installed.minor;
  if (candidate.patch != installed.patch) return candidate.patch > installed.patch;
  return candidate.revision > installed.revision;
}

std::optional<FourPartVersion> parse_app_installer_update_available(std::string_view xml, FourPartVersion installed) {
  if (const auto candidate = parse_app_installer_version(xml)) {
    if (is_newer_version(*candidate, installed)) return *candidate;
  }
  return std::nullopt;
}

}  // namespace papyrus

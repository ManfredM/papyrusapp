// Stateless SSRF-hardened Fetch & Model CORS Relay Worker for Papyrus Web
// (REQ-PAP-445, SYS-PAP-248, DET-PAP-466, IT-PAP-389, issue #1940).
// Plain ES module running both in Cloudflare Workers and directly in Node tests.

export const DEFAULT_WEB_APP_ORIGIN = "https://app.papyrusapp.net";
export const MAX_FETCH_BYTES = 5 * 1024 * 1024;
export const MAX_MODEL_REQUEST_BYTES = 10 * 1024 * 1024;
export const MAX_REDIRECTS = 3;

const OPENAI_ALLOWED_ENDPOINTS = new Set(["POST /v1/chat/completions", "POST /v1/responses", "GET /v1/models"]);
const XAI_ALLOWED_ENDPOINTS = new Set(["POST /v1/chat/completions", "GET /v1/language-models", "GET /v1/models"]);
const MOONSHOT_ALLOWED_ENDPOINTS = new Set(["POST /v1/chat/completions", "GET /v1/models"]);

export const ALLOWED_MODEL_ORIGINS = new Set([
  "https://api.openai.com",
  "https://us.api.openai.com",
  "https://eu.api.openai.com",
  "https://au.api.openai.com",
  "https://in.api.openai.com",
  "https://jp.api.openai.com",
  "https://api.anthropic.com",
  "https://generativelanguage.googleapis.com",
  "https://api.x.ai",
  "https://us.api.x.ai",
  "https://eu-west-1.api.x.ai",
  "https://api.moonshot.ai",
  "https://api.moonshot.cn",
  "https://api.deepseek.com",
  "https://ollama.com",
]);

const ALLOWED_MODEL_ENDPOINTS = new Map([
  ["https://api.openai.com", OPENAI_ALLOWED_ENDPOINTS],
  ["https://us.api.openai.com", OPENAI_ALLOWED_ENDPOINTS],
  ["https://eu.api.openai.com", OPENAI_ALLOWED_ENDPOINTS],
  ["https://au.api.openai.com", OPENAI_ALLOWED_ENDPOINTS],
  ["https://in.api.openai.com", OPENAI_ALLOWED_ENDPOINTS],
  ["https://jp.api.openai.com", OPENAI_ALLOWED_ENDPOINTS],
  ["https://api.anthropic.com", new Set(["POST /v1/messages", "GET /v1/models"])],
  ["https://generativelanguage.googleapis.com", new Set(["POST /v1beta/openai/chat/completions", "GET /v1beta/models"])],
  ["https://api.x.ai", XAI_ALLOWED_ENDPOINTS],
  ["https://us.api.x.ai", XAI_ALLOWED_ENDPOINTS],
  ["https://eu-west-1.api.x.ai", XAI_ALLOWED_ENDPOINTS],
  ["https://api.moonshot.ai", MOONSHOT_ALLOWED_ENDPOINTS],
  ["https://api.moonshot.cn", MOONSHOT_ALLOWED_ENDPOINTS],
  ["https://api.deepseek.com", new Set(["POST /chat/completions", "POST /v1/chat/completions", "GET /models", "GET /v1/models"])],
  ["https://ollama.com", new Set(["POST /v1/chat/completions", "GET /api/tags"])],
]);

const ALLOWED_MODEL_FORWARD_HEADERS = [
  "content-type",
  "accept",
  "authorization",
  "x-api-key",
  "x-goog-api-key",
  "anthropic-version",
  "anthropic-dangerous-direct-browser-access",
];

const ALLOWED_MODEL_RESPONSE_TYPES = new Set([
  "application/json",
  "text/event-stream",
  "text/plain",
]);

function withRelayIsolationHeaders(headers) {
  headers.set("x-content-type-options", "nosniff");
  headers.set("content-security-policy", "default-src 'none'; sandbox");
  return headers;
}

function allowedOrigins(env) {
  const set = new Set([DEFAULT_WEB_APP_ORIGIN]);
  const raw = typeof env?.WEB_APP_ORIGINS === "string" ? env.WEB_APP_ORIGINS : "";
  for (const part of raw.split(",")) {
    const trimmed = part.trim();
    if (!trimmed || trimmed === "*") continue;
    try {
      const parsed = new URL(trimmed);
      if (parsed.protocol === "https:" || parsed.protocol === "http:") {
        set.add(parsed.origin);
      }
    } catch {
      // Ignore malformed origin config values.
    }
  }
  return set;
}

function corsHeaders(request, env) {
  const origin = request.headers.get("origin");
  const headers = new Headers({ vary: "Origin", "cache-control": "no-store" });
  if (!origin) return { headers, allowed: true, hasOrigin: false };
  if (!allowedOrigins(env).has(origin)) {
    return { headers, allowed: false, hasOrigin: true };
  }
  headers.set("access-control-allow-origin", origin);
  headers.set("access-control-allow-methods", "POST, OPTIONS");
  headers.set("access-control-allow-headers", "Content-Type, Authorization, X-API-Key, X-Goog-Api-Key, Anthropic-Version");
  headers.set("access-control-max-age", "600");
  return { headers, allowed: true, hasOrigin: true };
}

function jsonError(code, message, status, cors, extraHeaders = null) {
  const headers = new Headers(cors);
  headers.set("content-type", "application/json");
  if (extraHeaders) {
    for (const [k, v] of Object.entries(extraHeaders)) headers.set(k, v);
  }
  withRelayIsolationHeaders(headers);
  return new Response(JSON.stringify({ error: code, message }), { status, headers });
}

function parseIpv4Octets(host) {
  const parts = host.split(".");
  if (parts.length !== 4) return null;
  const octets = [];
  for (const part of parts) {
    if (!/^\d{1,3}$/.test(part)) return null;
    if (part.length > 1 && part.startsWith("0")) return null;
    const n = Number(part);
    if (!Number.isInteger(n) || n < 0 || n > 255) return null;
    octets.push(n);
  }
  return octets;
}

function isDisallowedIpv4Octets([a, b, c]) {
  if (a === 0) return true; // 0.0.0.0/8 ("this network")
  if (a === 10) return true; // 10.0.0.0/8 RFC 1918
  if (a === 100 && b >= 64 && b <= 127) return true; // 100.64.0.0/10 CGNAT
  if (a === 127) return true; // 127.0.0.0/8 loopback
  if (a === 169 && b === 254) return true; // 169.254.0.0/16 link-local & cloud metadata
  if (a === 172 && b >= 16 && b <= 31) return true; // 172.16.0.0/12 RFC 1918
  if (a === 192 && b === 0 && c === 0) return true; // 192.0.0.0/24 IETF protocol assignments
  if (a === 192 && b === 0 && c === 2) return true; // 192.0.2.0/24 TEST-NET-1
  if (a === 192 && b === 88 && c === 99) return true; // 192.88.99.0/24 6to4 relay anycast
  if (a === 192 && b === 168) return true; // 192.168.0.0/16 RFC 1918
  if (a === 198 && (b === 18 || b === 19)) return true; // 198.18.0.0/15 benchmarking
  if (a === 198 && b === 51 && c === 100) return true; // 198.51.100.0/24 TEST-NET-2
  if (a === 203 && b === 0 && c === 113) return true; // 203.0.113.0/24 TEST-NET-3
  if (a >= 224) return true; // multicast & reserved
  return false;
}

function expandIpv6(raw) {
  let host = raw;
  const zoneIdx = host.indexOf("%");
  if (zoneIdx !== -1) host = host.slice(0, zoneIdx);
  if (host.includes(".")) {
    const lastColon = host.lastIndexOf(":");
    if (lastColon === -1) return null;
    const octets = parseIpv4Octets(host.slice(lastColon + 1));
    if (!octets) return null;
    const hi = ((octets[0] << 8) | octets[1]).toString(16);
    const lo = ((octets[2] << 8) | octets[3]).toString(16);
    host = `${host.slice(0, lastColon)}:${hi}:${lo}`;
  }
  const halves = host.split("::");
  if (halves.length > 2) return null;
  const left = halves[0] ? halves[0].split(":").filter(Boolean) : [];
  const right = halves.length === 2 && halves[1] ? halves[1].split(":").filter(Boolean) : [];
  if (halves.length === 1 && left.length !== 8) return null;
  const fill = 8 - (left.length + right.length);
  if (fill < 0) return null;
  const full = halves.length === 2 ? [...left, ...Array(fill).fill("0"), ...right] : left;
  if (full.length !== 8) return null;
  const groups = [];
  for (const part of full) {
    if (!/^[0-9a-f]{1,4}$/i.test(part)) return null;
    groups.push(Number.parseInt(part, 16));
  }
  return groups;
}

export function isDisallowedHostOrIp(rawHostname) {
  if (typeof rawHostname !== "string" || !rawHostname) return true;
  let host = rawHostname.trim().toLowerCase().replace(/\.+$/, "");
  if (host.startsWith("[") && host.endsWith("]")) {
    host = host.slice(1, -1);
  }
  if (!host) return true;

  if (
    host === "localhost"
    || host.endsWith(".localhost")
    || host.endsWith(".local")
    || host.endsWith(".internal")
    || host.endsWith(".home.arpa")
  ) {
    return true;
  }

  // Reject single-label hostnames and integer/octal/hex IP aliases (e.g. 2130706433, 0x7f000001).
  if (/^(0x[0-9a-f]+|0[0-7]+|\d+)$/.test(host)) return true;
  if (host.split(".").every((label) => /^(0x[0-9a-f]+|0[0-7]+|\d+)$/.test(label))) {
    const v4 = parseIpv4Octets(host);
    if (!v4) return true; // Catch octal/hex/partial numeric forms like 0177.0.0.1 or 127.1
    return isDisallowedIpv4Octets(v4);
  }

  if (host.includes(":")) {
    const groups = expandIpv6(host);
    if (!groups) return true;
    // ::, ::1, and all IPv4-compatible ::/96 addresses (e.g. ::127.0.0.1)
    if (groups.slice(0, 6).every((g) => g === 0)) return true;
    // ::ffff:0:0:0/96 IPv4-translated
    if (groups.slice(0, 4).every((g) => g === 0) && groups[4] === 0xffff && groups[5] === 0) return true;
    // ::ffff:0:0/96 IPv4-mapped IPv6
    if (groups.slice(0, 5).every((g) => g === 0) && groups[5] === 0xffff) {
      const a = (groups[6] >> 8) & 0xff;
      const b = groups[6] & 0xff;
      const c = (groups[7] >> 8) & 0xff;
      return isDisallowedIpv4Octets([a, b, c]);
    }
    if ((groups[0] & 0xfe00) === 0xfc00) return true; // fc00::/7 ULA
    if ((groups[0] & 0xffc0) === 0xfe80) return true; // fe80::/10 link-local
    if ((groups[0] & 0xffc0) === 0xfec0) return true; // fec0::/10 deprecated site-local
    if ((groups[0] & 0xff00) === 0xff00) return true; // ff00::/8 multicast
    if (groups[0] === 0x0064 && groups[1] === 0xff9b) return true; // 64:ff9b::/96 NAT64
    if (groups[0] === 0x0100 && groups[1] === 0 && groups[2] === 0 && groups[3] === 0) return true; // 100::/64 discard
    if (groups[0] === 0x2001 && groups[1] === 0x0000) return true; // 2001::/32 Teredo
    if (groups[0] === 0x2001 && groups[1] === 0x0db8) return true; // 2001:db8::/32 documentation
    if (groups[0] === 0x2002) return true; // 2002::/16 6to4
    return false;
  }

  const ipv4 = parseIpv4Octets(host);
  if (ipv4) return isDisallowedIpv4Octets(ipv4);
  if (!host.includes(".")) return true; // Require FQDN for non-IP hostnames.
  return false;
}

export function validateFetchTargetUrl(rawUrl) {
  let parsed;
  try {
    parsed = new URL(String(rawUrl));
  } catch {
    return { ok: false, code: "bad_url", message: "Invalid target URL" };
  }
  if (parsed.protocol !== "https:") {
    return { ok: false, code: "https_required", message: "Only HTTPS URLs are permitted" };
  }
  if (parsed.port !== "" && parsed.port !== "443") {
    return { ok: false, code: "ssrf_blocked", message: "Only default HTTPS port 443 is permitted" };
  }
  if (parsed.username || parsed.password) {
    return { ok: false, code: "ssrf_blocked", message: "Embedded URL credentials are forbidden" };
  }
  if (isDisallowedHostOrIp(parsed.hostname)) {
    return { ok: false, code: "ssrf_blocked", message: "Target host or IP range is blocked" };
  }
  return { ok: true, url: parsed };
}

export function validateModelTargetUrl(rawUrl, method = "POST") {
  const base = validateFetchTargetUrl(rawUrl);
  if (!base.ok) return base;
  if (!ALLOWED_MODEL_ORIGINS.has(base.url.origin)) {
    return { ok: false, code: "provider_not_allowlisted", message: "Hosted model origin is not allowlisted" };
  }
  const lowerRaw = String(rawUrl || "").toLowerCase();
  if (lowerRaw.includes("..") || lowerRaw.includes("%2f") || lowerRaw.includes("%5c")) {
    return { ok: false, code: "endpoint_not_allowlisted", message: "Hosted model endpoint path is not allowlisted" };
  }
  const allowedEndpoints = ALLOWED_MODEL_ENDPOINTS.get(base.url.origin);
  const endpointKey = `${String(method || "POST").toUpperCase()} ${base.url.pathname}`;
  if (!allowedEndpoints || !allowedEndpoints.has(endpointKey)) {
    return { ok: false, code: "endpoint_not_allowlisted", message: "Hosted model endpoint path or method is not allowlisted" };
  }
  return base;
}

function sanitizedForwardHeaders(rawHeaders, extraAllowed = []) {
  const out = new Headers();
  if (!rawHeaders || typeof rawHeaders !== "object") return out;
  const blocked = new Set(["host", "connection", "content-length", "cookie", "x-forwarded-for", "cf-connecting-ip"]);
  const allowExtra = new Set(extraAllowed.map((h) => h.toLowerCase()));
  for (const [k, v] of Object.entries(rawHeaders)) {
    const lower = String(k).toLowerCase();
    if (blocked.has(lower)) continue;
    if (extraAllowed.length > 0 && !allowExtra.has(lower)) continue;
    out.set(lower, String(v));
  }
  return out;
}

async function readLimitedBytes(response, maxBytes) {
  const contentLength = response.headers.get("content-length");
  if (contentLength !== null && /^\d+$/.test(contentLength) && Number(contentLength) > maxBytes) {
    return { tooLarge: true };
  }
  if (!response.body || typeof response.body.getReader !== "function") {
    const buf = new Uint8Array(await response.arrayBuffer());
    return buf.byteLength > maxBytes ? { tooLarge: true } : { bytes: buf };
  }
  const reader = response.body.getReader();
  const chunks = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > maxBytes) {
      await reader.cancel().catch(() => {});
      return { tooLarge: true };
    }
    chunks.push(value);
  }
  const combined = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return { bytes: combined };
}

async function handleRelayFetch(request, cors, fetcher) {
  let payload;
  try {
    payload = await request.json();
  } catch {
    return jsonError("bad_request", "Malformed JSON body", 400, cors);
  }
  const method = String(payload?.method || "GET").toUpperCase();
  if (method !== "GET" && method !== "HEAD") {
    return jsonError("method_not_allowed", "Relay fetch permits only GET or HEAD", 405, cors);
  }
  const maxBytes = Math.min(Number(payload?.maxBytes) || MAX_FETCH_BYTES, MAX_FETCH_BYTES);

  let check = validateFetchTargetUrl(payload?.url);
  if (!check.ok) {
    return jsonError(check.code, check.message, 403, cors);
  }
  let currentUrl = check.url.toString();
  const fwdHeaders = sanitizedForwardHeaders(payload?.headers, ["accept", "accept-language", "user-agent"]);

  for (let hop = 0; hop <= MAX_REDIRECTS; hop += 1) {
    const upstream = await fetcher(currentUrl, { method, headers: fwdHeaders, redirect: "manual" });
    if (upstream.status >= 300 && upstream.status < 400) {
      const loc = upstream.headers.get("location");
      if (!loc) return jsonError("bad_gateway", "Redirect missing Location header", 502, cors);
      let resolved;
      try {
        resolved = new URL(loc, currentUrl).toString();
      } catch {
        return jsonError("bad_gateway", "Malformed redirect Location header", 502, cors);
      }
      check = validateFetchTargetUrl(resolved);
      if (!check.ok) {
        return jsonError(check.code, `Redirect target blocked: ${check.message}`, 403, cors);
      }
      currentUrl = check.url.toString();
      continue;
    }

    const bodyResult = await readLimitedBytes(upstream, maxBytes);
    if (bodyResult.tooLarge) {
      return jsonError("payload_too_large", "Response exceeded 5 MiB relay cap", 413, cors);
    }
    const resHeaders = new Headers(cors);
    const ct = upstream.headers.get("content-type");
    if (ct) resHeaders.set("content-type", ct);
    resHeaders.set("x-papyrus-relay-final-url", currentUrl);
    withRelayIsolationHeaders(resHeaders);
    return new Response(method === "HEAD" ? null : bodyResult.bytes, {
      status: upstream.status,
      headers: resHeaders,
    });
  }
  return jsonError("too_many_redirects", "Exceeded maximum redirect hops", 502, cors);
}

async function handleRelayModel(request, env, cors, fetcher) {
  if (env?.RELAY_MODEL_LIMIT && typeof env.RELAY_MODEL_LIMIT.limit === "function") {
    const clientIp = request.headers.get("cf-connecting-ip") || "unknown";
    const { success } = await env.RELAY_MODEL_LIMIT.limit({ key: `relay-model:${clientIp}` });
    if (!success) {
      return jsonError("too_many_requests", "Rate limit exceeded", 429, cors, { "retry-after": "60" });
    }
  }
  const rawReq = await readLimitedBytes(request, MAX_MODEL_REQUEST_BYTES);
  if (rawReq.tooLarge) {
    return jsonError("payload_too_large", "Request exceeded 10 MiB model relay cap", 413, cors);
  }
  let payload;
  try {
    payload = JSON.parse(new TextDecoder().decode(rawReq.bytes));
  } catch {
    return jsonError("bad_request", "Malformed JSON body", 400, cors);
  }
  const method = String(payload?.method || "POST").toUpperCase();
  if (method !== "POST" && method !== "GET") {
    return jsonError("method_not_allowed", "Model relay permits only POST or GET", 405, cors);
  }
  const check = validateModelTargetUrl(payload?.url, method);
  if (!check.ok) {
    return jsonError(check.code, check.message, 403, cors);
  }
  const fwdHeaders = sanitizedForwardHeaders(payload?.headers, ALLOWED_MODEL_FORWARD_HEADERS);
  const body = method === "GET"
    ? undefined
    : (typeof payload?.body === "string" ? payload.body : JSON.stringify(payload?.body ?? {}));

  const upstream = await fetcher(check.url.toString(), {
    method,
    headers: fwdHeaders,
    body,
    redirect: "error",
  });
  const resHeaders = new Headers(cors);
  const rawCt = upstream.headers.get("content-type") || "";
  const mediaType = rawCt.split(";")[0].trim().toLowerCase();
  if (rawCt) {
    resHeaders.set(
      "content-type",
      ALLOWED_MODEL_RESPONSE_TYPES.has(mediaType) ? rawCt : "application/octet-stream",
    );
  }
  withRelayIsolationHeaders(resHeaders);
  return new Response(upstream.body, {
    status: upstream.status,
    headers: resHeaders,
  });
}

export const APP_CSP_HEADER =
  "default-src 'self'; script-src 'self' 'wasm-unsafe-eval' blob:; style-src 'self' 'unsafe-inline' data:; font-src 'self' data:; img-src 'self' data: blob:; connect-src 'self' https:; worker-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

export function buildAppCsp(origin = "", { frameAncestors = "'none'" } = {}) {
  let cleanOrigin = "";
  try {
    const parsed = new URL(String(origin || ""));
    if (parsed.protocol === "https:" || parsed.protocol === "http:") {
      cleanOrigin = parsed.origin;
    }
  } catch {
    cleanOrigin = "";
  }
  const fa = frameAncestors === "'self'" ? "'self'" : "'none'";
  if (!cleanOrigin) return `default-src 'self'; script-src 'self' 'wasm-unsafe-eval' blob:; style-src 'self' 'unsafe-inline' data:; font-src 'self' data:; img-src 'self' data: blob:; connect-src 'self' https:; worker-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors ${fa}`;
  return `default-src 'self'; script-src 'self' 'wasm-unsafe-eval' blob: ${cleanOrigin}; style-src 'self' 'unsafe-inline' data: ${cleanOrigin}; font-src 'self' data: ${cleanOrigin}; img-src 'self' data: blob:; connect-src 'self' https:; worker-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors ${fa}`;
}

export async function handle(request, env = {}, { fetcher = fetch } = {}) {
  const { headers: cors, allowed, hasOrigin } = corsHeaders(request, env);
  const url = new URL(request.url);
  const path = url.pathname.replace(/\/+$/, "");

  if (request.method === "OPTIONS") {
    if (hasOrigin && !allowed) {
      return new Response(null, { status: 403, headers: { vary: "Origin" } });
    }
    return new Response(null, { status: 204, headers: cors });
  }
  if (hasOrigin && !allowed) {
    return jsonError("origin_forbidden", "Origin is not allowlisted for relay access", 403, cors);
  }
  if (request.method === "GET" && path === "/web-config.json") {
    return new Response(
      JSON.stringify({
        storeOrigin: env.STORE_ORIGIN || "https://store.papyrusapp.net",
        relayOrigin: env.RELAY_ORIGIN || url.origin,
        environment: env.ENVIRONMENT || "production",
      }),
      {
        status: 200,
        headers: {
          "content-type": "application/json",
          "cache-control": "no-store",
        },
      },
    );
  }
  if (path === "/v1/relay/fetch" || path === "/v1/relay/model") {
    if (!hasOrigin || !allowed) {
      return jsonError("origin_forbidden", "Allowlisted Origin header is required for relay access", 403, cors);
    }
    if (request.method === "POST") {
      const contentType = (request.headers.get("content-type") || "").split(";")[0].trim().toLowerCase();
      if (contentType !== "application/json") {
        return jsonError("unsupported_media_type", "Content-Type: application/json is required", 415, cors);
      }
      if (path === "/v1/relay/fetch") {
        const fetchEnabled = env?.ENABLE_RELAY_FETCH === "1" || env?.ENABLE_RELAY_FETCH === true;
        if (!fetchEnabled) {
          return jsonError("not_found", "Relay fetch is disabled in production", 404, cors);
        }
        return handleRelayFetch(request, cors, fetcher);
      }
      return handleRelayModel(request, env, cors, fetcher);
    }
  }
  if (env?.ASSETS && typeof env.ASSETS.fetch === "function" && (request.method === "GET" || request.method === "HEAD")) {
    const isDropRoute = /^\/drop(?:\/[A-Za-z0-9_-]{22})?\/?$/.test(path) || path === "/drop.html";
    const assetRequest = isDropRoute
      ? new Request(new URL("/drop.html", url.origin).toString(), { method: request.method, headers: request.headers })
      : request;
    const assetRes = await env.ASSETS.fetch(assetRequest);
    const ct = assetRes.headers.get("content-type") || "";
    if (!ct.includes("text/html")) return assetRes;
    const isDropFrame = path === "/drop-frame.html" || path === "/web/drop-frame.html";
    const csp = buildAppCsp(url.origin, { frameAncestors: isDropFrame ? "'self'" : "'none'" });
    const metaCsp = csp.replace(/;\s*frame-ancestors\s+[^;]+/i, "");
    const headers = new Headers(assetRes.headers);
    headers.set("content-security-policy", csp);
    headers.set("x-frame-options", isDropFrame ? "SAMEORIGIN" : "DENY");
    headers.set("x-content-type-options", "nosniff");
    headers.set("referrer-policy", "no-referrer");
    headers.set("cache-control", isDropRoute ? "no-store" : "no-cache");
    if (request.method === "HEAD") {
      return new Response(null, {
        status: assetRes.status,
        headers,
      });
    }
    const rawHtml = await assetRes.text();
    const rewrittenHtml = rawHtml.replace(
      /<meta\s+http-equiv=["']Content-Security-Policy["'][^>]*>/i,
      `<meta http-equiv="Content-Security-Policy" content="${metaCsp}">`,
    );
    headers.delete("content-length");
    return new Response(rewrittenHtml, {
      status: assetRes.status,
      headers,
    });
  }
  return jsonError("not_found", "Relay endpoint not found", 404, cors);
}

export default {
  fetch(request, env) {
    return handle(request, env);
  },
};

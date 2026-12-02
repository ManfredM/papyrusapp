#!/usr/bin/env python3
"""Bounded, rights-aware Springer Nature API client (REQ-SN-001..010)."""

from __future__ import annotations

import datetime as dt
import json
import re
import ssl
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
from email.utils import parsedate_to_datetime
from typing import Any, Callable


ORIGIN = "https://api.springernature.com"
MAX_RESPONSE_BYTES = 8 * 1024 * 1024
TIMEOUT_SECONDS = 20.0
MIN_INTERVAL_SECONDS = 0.6
RETRY_STATUSES = {429, 500, 502, 503, 504}
EXCLUDED_XML = {"fig", "table-wrap", "ref-list", "supplementary-material", "script", "style"}
DOCTYPE_RE = re.compile(rb"<!DOCTYPE\s+response\s*\[(?P<subset>.*?)\]\s*>", re.I | re.S)
PARAMETER_ENTITY_RE = re.compile(
    rb'''<!ENTITY\s+%\s+[A-Za-z_:][\w.:-]*\s+SYSTEM\s+(?:"https?://[^"]+"|'https?://[^']+')\s*>''',
    re.I,
)
NAMED_ENTITY_RE = re.compile(rb"&([A-Za-z_:][\w.:-]*);")
XML_BUILTIN_ENTITIES = {b"amp", b"apos", b"gt", b"lt", b"quot"}


class SpringerNatureError(RuntimeError):
    """An actionable, secret-free API or domain refusal."""


def _system_trust_opener() -> Callable[..., Any]:
    """Build verified HTTPS transport from the operating system trust store."""
    try:
        import truststore
    except ImportError:
        raise SpringerNatureError(
            "Springer Nature system certificate trust is unavailable; install the truststore runtime dependency"
        ) from None
    context = truststore.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    if context.verify_mode != ssl.CERT_REQUIRED or not context.check_hostname:
        raise SpringerNatureError(
            "Springer Nature system certificate trust did not enable certificate and hostname verification"
        )
    return urllib.request.build_opener(urllib.request.HTTPSHandler(context=context)).open


def _tag(element: ET.Element) -> str:
    return element.tag.rsplit("}", 1)[-1].lower()


def _clean(value: Any) -> str | None:
    if value is None:
        return None
    text = re.sub(r"\s+", " ", str(value)).strip()
    return text or None


def normalize_doi(value: str) -> str:
    doi = (value or "").strip()
    doi = re.sub(r"^(?:doi:\s*|https?://(?:dx\.)?doi\.org/)", "", doi, flags=re.I)
    if not doi or any(character.isspace() for character in doi) or not doi.lower().startswith("10.") or "/" not in doi:
        raise SpringerNatureError("DOI must be a bare DOI, doi: value, or doi.org URL")
    if len(doi) > 300:
        raise SpringerNatureError("DOI is too long")
    return doi


def _bounded_query(query: str) -> str:
    value = (query or "").strip()
    if not 1 <= len(value) <= 500:
        raise SpringerNatureError("query must contain 1 to 500 characters")
    return value


def _bounded_int(name: str, value: int, minimum: int, maximum: int) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or not minimum <= value <= maximum:
        raise SpringerNatureError(f"{name} must be an integer from {minimum} to {maximum}")
    return value


def _strings(value: Any) -> list[str]:
    values = value if isinstance(value, list) else ([] if value is None else [value])
    result: list[str] = []
    for item in values:
        if isinstance(item, dict):
            item = item.get("creator") or item.get("name") or item.get("term") or item.get("value")
        cleaned = _clean(item)
        if cleaned:
            result.append(cleaned)
    return result


def _urls(value: Any) -> list[dict[str, str | None]]:
    values = value if isinstance(value, list) else ([] if value is None else [value])
    result = []
    for item in values:
        if isinstance(item, dict):
            address = _clean(item.get("value") or item.get("url"))
            if address:
                result.append({"format": _clean(item.get("format")), "platform": _clean(item.get("platform")), "url": address})
        else:
            address = _clean(item)
            if address:
                result.append({"format": None, "platform": None, "url": address})
    return result


def _boolean(value: Any) -> bool | None:
    if isinstance(value, bool):
        return value
    if value is None:
        return None
    lowered = str(value).strip().lower()
    if lowered in {"true", "yes", "1"}:
        return True
    if lowered in {"false", "no", "0"}:
        return False
    return None


def _record_doi(record: dict[str, Any]) -> str | None:
    direct = _clean(record.get("doi"))
    if direct:
        return re.sub(r"^doi:\s*", "", direct, flags=re.I)
    for identifier in _strings(record.get("identifier")):
        if identifier.lower().startswith("doi:"):
            return identifier[4:].strip()
    return None


def normalize_record(record: dict[str, Any], provenance: dict[str, Any]) -> dict[str, Any]:
    """Project all documented fields without inventing missing upstream data."""
    return {
        "identifier": _clean(record.get("identifier")),
        "doi": _record_doi(record),
        "title": _clean(record.get("title")),
        "content_type": _clean(record.get("contentType")),
        "publication_date": _clean(record.get("publicationDate") or record.get("onlineDate")),
        "publication_title": _clean(record.get("publicationName") or record.get("journalTitle")),
        "publisher": _clean(record.get("publisherName") or record.get("publisher")),
        "language": _clean(record.get("language")),
        "creators": _strings(record.get("creators") or record.get("creator")),
        "abstract": _clean(record.get("abstract")),
        "subjects": _strings(record.get("subjects") or record.get("subject")),
        "keywords": _strings(record.get("keyword") or record.get("keywords")),
        "open_access": _boolean(record.get("openaccess") if "openaccess" in record else record.get("openAccess")),
        "license": _clean(record.get("license")),
        "urls": _urls(record.get("url")),
        "provenance": dict(provenance),
    }


class SpringerNatureClient:
    def __init__(
        self,
        meta_api_key: str,
        open_access_api_key: str,
        *,
        opener: Callable[..., Any] | None = None,
        clock: Callable[[], float] = time.monotonic,
        sleeper: Callable[[float], None] = time.sleep,
        utcnow: Callable[[], dt.datetime] = lambda: dt.datetime.now(dt.timezone.utc),
        min_interval: float = MIN_INTERVAL_SECONDS,
        max_response_bytes: int = MAX_RESPONSE_BYTES,
        timeout: float = TIMEOUT_SECONDS,
    ) -> None:
        self._meta_api_key = (meta_api_key or "").strip()
        self._open_access_api_key = (open_access_api_key or "").strip()
        if not self._meta_api_key:
            raise SpringerNatureError("SPRINGER_NATURE_META_API_KEY is required")
        if not self._open_access_api_key:
            raise SpringerNatureError("SPRINGER_NATURE_OPEN_ACCESS_API_KEY is required")
        self._opener = opener or _system_trust_opener()
        self._clock = clock
        self._sleeper = sleeper
        self._utcnow = utcnow
        self._min_interval = min_interval
        self._max_response_bytes = max_response_bytes
        self._timeout = timeout
        self._lock = threading.Lock()
        self._last_request: float | None = None

    def _pace(self) -> None:
        with self._lock:
            now = self._clock()
            if self._last_request is not None:
                delay = self._min_interval - (now - self._last_request)
                if delay > 0:
                    self._sleeper(delay)
                    now = self._clock()
            self._last_request = now

    def _provenance(self, collection: str, redacted_url: str) -> dict[str, Any]:
        return {
            "provider": "Springer Nature",
            "collection": collection,
            "retrieved_at": self._utcnow().astimezone(dt.timezone.utc).isoformat().replace("+00:00", "Z"),
            "url": redacted_url,
        }

    def _retry_delay(self, headers: Any, attempt: int) -> float:
        raw = headers.get("Retry-After") if headers else None
        if raw:
            try:
                return min(max(float(raw), 0.0), 10.0)
            except ValueError:
                try:
                    parsed = parsedate_to_datetime(raw)
                    return min(max((parsed - self._utcnow()).total_seconds(), 0.0), 10.0)
                except (TypeError, ValueError, OverflowError):
                    pass
        return 0.25 * (2**attempt)

    def _request(self, path: str, query: dict[str, Any], collection: str) -> tuple[bytes, dict[str, Any]]:
        if path not in {"/meta/v2/json", "/openaccess/json", "/openaccess/jats"}:
            raise SpringerNatureError("unsupported Springer Nature API path")
        api_key = self._meta_api_key if path == "/meta/v2/json" else self._open_access_api_key
        public_query = urllib.parse.urlencode(query)
        redacted_url = f"{ORIGIN}{path}?{public_query}"
        dispatch_query = urllib.parse.urlencode({**query, "api_key": api_key})
        request = urllib.request.Request(f"{ORIGIN}{path}?{dispatch_query}", headers={"Accept": "application/json, application/xml;q=0.9", "User-Agent": "Papyrus-Springer-Nature-MCP/1.0"})
        for attempt in range(3):
            self._pace()
            try:
                with self._opener(request, timeout=self._timeout) as response:
                    body = response.read(self._max_response_bytes + 1)
                    if len(body) > self._max_response_bytes:
                        raise SpringerNatureError(f"Springer Nature response exceeded {self._max_response_bytes} bytes ({redacted_url})")
                    return body, self._provenance(collection, redacted_url)
            except urllib.error.HTTPError as error:
                status = error.code
                if status in RETRY_STATUSES and attempt < 2:
                    self._sleeper(self._retry_delay(error.headers, attempt))
                    continue
                category = {401: "authentication failed", 403: "access is not authorized", 404: "content was not found", 429: "quota was exceeded"}.get(status, "upstream request failed")
                raise SpringerNatureError(f"Springer Nature {category} (HTTP {status}; {redacted_url})") from None
            except (urllib.error.URLError, TimeoutError) as error:
                reason = _clean(getattr(error, "reason", None)) or error.__class__.__name__
                raise SpringerNatureError(f"Springer Nature transport failed: {reason} ({redacted_url})") from None
        raise SpringerNatureError(f"Springer Nature retry limit reached ({redacted_url})")

    def _json(self, path: str, query: dict[str, Any], collection: str) -> tuple[dict[str, Any], dict[str, Any]]:
        body, provenance = self._request(path, query, collection)
        try:
            value = json.loads(body)
        except (UnicodeDecodeError, json.JSONDecodeError):
            raise SpringerNatureError(f"Springer Nature returned malformed JSON ({provenance['url']})") from None
        if not isinstance(value, dict):
            raise SpringerNatureError(f"Springer Nature returned a non-object JSON response ({provenance['url']})")
        return value, provenance

    def check_connection(self) -> None:
        """Authenticate both configured collections before advertising the server."""
        query = {"q": "keyword:water", "p": 1, "s": 1}
        self._json("/meta/v2/json", query, "meta/v2")
        self._json("/openaccess/json", query, "openaccess")

    def _search(self, path: str, collection: str, query: str, page: int, page_size: int) -> dict[str, Any]:
        query = _bounded_query(query)
        page = _bounded_int("page", page, 1, 10000)
        page_size = _bounded_int("page_size", page_size, 1, 25)
        start = (page - 1) * page_size + 1
        payload, provenance = self._json(path, {"q": query, "p": page_size, "s": start}, collection)
        summary = payload.get("result")
        summary = summary[0] if isinstance(summary, list) and summary and isinstance(summary[0], dict) else {}
        try:
            pagination = {
                "total": int(summary.get("total", 0) or 0),
                "start": int(summary.get("start", start) or start),
                "page_length": int(summary.get("pageLength", page_size) or page_size),
                "records_displayed": int(summary.get("recordsDisplayed", 0) or 0),
                "page": page,
            }
        except (TypeError, ValueError):
            raise SpringerNatureError(f"Springer Nature returned malformed pagination ({provenance['url']})") from None
        records = payload.get("records") if isinstance(payload.get("records"), list) else []
        return {
            "query": query,
            "collection": collection,
            "pagination": pagination,
            "records": [normalize_record(record, provenance) for record in records if isinstance(record, dict)],
            "provenance": provenance,
        }

    def search_publications(self, query: str, page: int = 1, page_size: int = 10) -> dict[str, Any]:
        return self._search("/meta/v2/json", "meta/v2", query, page, page_size)

    def get_publication(self, doi: str) -> dict[str, Any]:
        wanted = normalize_doi(doi)
        result = self.search_publications(f"doi:{wanted}", page=1, page_size=10)
        exact = [record for record in result["records"] if record["doi"] and record["doi"].lower() == wanted.lower()]
        if not exact:
            raise SpringerNatureError(f"no Springer Nature publication matched DOI {wanted}")
        return exact[0]

    def search_open_access(self, query: str, page: int = 1, page_size: int = 10) -> dict[str, Any]:
        return self._search("/openaccess/json", "openaccess", query, page, page_size)

    def read_open_access(self, doi: str, offset: int = 0, chunk_size: int = 6000) -> dict[str, Any]:
        wanted = normalize_doi(doi)
        offset = _bounded_int("offset", offset, 0, 10_000_000)
        chunk_size = _bounded_int("chunk_size", chunk_size, 500, 12000)
        body, provenance = self._request("/openaccess/jats", {"q": f"doi:{wanted}"}, "openaccess/jats")
        text, license_value = project_jats(body)
        if not text:
            raise SpringerNatureError(f"open-access full text is unavailable for DOI {wanted}")
        if offset >= len(text) and offset != 0:
            raise SpringerNatureError(f"offset {offset} is outside the {len(text)}-character open-access text")
        end = min(offset + chunk_size, len(text))
        return {
            "doi": wanted,
            "offset": offset,
            "next_offset": None if end >= len(text) else end,
            "total_characters": len(text),
            "complete": end >= len(text),
            "text": text[offset:end],
            "license": license_value,
            "rights_notice": "Reuse follows the article license and Springer Nature API terms; no content is cached by this server.",
            "provenance": provenance,
        }


def project_jats(body: bytes) -> tuple[str, str | None]:
    """Return safe human-readable prose and the first explicit license value."""
    lowered = body.lower()
    if b"<!doctype" in lowered:
        declarations = list(DOCTYPE_RE.finditer(body))
        if len(declarations) != 1 or lowered.count(b"<!doctype") != 1:
            raise SpringerNatureError("Springer Nature XML with unsupported DTD or entity declarations is refused")
        declaration = declarations[0]
        subset = declaration.group("subset")
        cursor = 0
        entity_count = 0
        for entity in PARAMETER_ENTITY_RE.finditer(subset):
            if subset[cursor:entity.start()].strip():
                raise SpringerNatureError("Springer Nature XML with unsupported DTD or entity declarations is refused")
            cursor = entity.end()
            entity_count += 1
        if not entity_count or subset[cursor:].strip():
            raise SpringerNatureError("Springer Nature XML with unsupported DTD or entity declarations is refused")
        body = body[:declaration.start()] + body[declaration.end():]
        lowered = body.lower()
    if b"<!doctype" in lowered or b"<!entity" in lowered:
        raise SpringerNatureError("Springer Nature XML with unsupported DTD or entity declarations is refused")
    unknown_entities = {name for name in NAMED_ENTITY_RE.findall(body) if name not in XML_BUILTIN_ENTITIES}
    if unknown_entities:
        raise SpringerNatureError("Springer Nature XML with an unsupported named entity is refused")
    try:
        root = ET.fromstring(body)
    except ET.ParseError:
        raise SpringerNatureError("Springer Nature returned malformed JATS/BITS XML") from None

    def text_of(element: ET.Element) -> str | None:
        return _clean(" ".join(element.itertext()))

    pieces: list[str] = []
    article_title = next((element for element in root.iter() if _tag(element) == "article-title"), None)
    if article_title is not None and text_of(article_title):
        pieces.append(text_of(article_title) or "")
    abstract = next((element for element in root.iter() if _tag(element) == "abstract"), None)
    if abstract is not None and text_of(abstract):
        pieces.extend(["Abstract", text_of(abstract) or ""])

    def walk(element: ET.Element) -> None:
        tag = _tag(element)
        if tag in EXCLUDED_XML:
            return
        if tag in {"title", "p"}:
            value = text_of(element)
            if value:
                pieces.append(value)
            return
        for child in element:
            walk(child)

    body_element = next((element for element in root.iter() if _tag(element) in {"body", "book-body"}), None)
    if body_element is not None:
        walk(body_element)
    license_value = None
    for element in root.iter():
        if _tag(element) in {"license", "license-p"}:
            license_value = element.attrib.get("{http://www.w3.org/1999/xlink}href") or text_of(element)
            if license_value:
                break
    return "\n\n".join(piece for piece in pieces if piece), _clean(license_value)

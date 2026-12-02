# Springer Nature MCP server

A read-only, rights-aware MCP server for knowledge acquisition from Springer Nature's public
developer APIs. It exposes Meta v2 discovery and exact DOI lookup plus Open Access discovery and
bounded JATS/BITS reading. It does not expose the licensed Full Text API: an API key alone does not
prove an institutional agreement or an approved reuse policy.

## Prerequisites

Create Meta and Open Access keys in the [Springer Nature Developer Portal](https://dev.springernature.com/).
Install this folder from Papyrus's Agent Plugins screen, then use the two
credential cards to add `SPRINGER_NATURE_META_API_KEY` and
`SPRINGER_NATURE_OPEN_ACCESS_API_KEY`. Papyrus stores each value under the
installation/server/credential identity in Keychain and injects it under the
visible environment name only when this server launches. The unchanged server
reads ordinary environment variables and needs no Papyrus-specific secure-store
code.

The Meta key is sent only to Meta v2; the Open Access key is sent only to Open Access JSON/JATS.
Both use the fixed HTTPS origin `https://api.springernature.com`, are redacted from tool results and
errors, and are never cached. The client defaults to the documented basic-plan pace of 100
requests/minute, bounds responses and retries, and stores no API content on disk. Springer Nature's
JATS response DTD envelope is removed without resolving or fetching its external declarations; active
or unknown entities remain refused.

## Agent Plugin registration

The standard root `mcp.json` launches the existing adapter with
`uv run --with mcp --with truststore ${PLUGIN_ROOT}/server.py`. The explicit
`truststore` dependency authenticates HTTPS through the operating system trust
store even when the selected Python installation has no bundled CA roots. The optional
`extensions.com.papyrus.app.credentials` metadata in `plugin.json` describes the
two required delivery names but contains no key value or Keychain account. The
server starts only after both values are configured, and no ambient parent
environment is inherited.

The four read-only tools are:

- `search_publications(query, page=1, page_size=10)` — Meta v2 discovery.
- `get_publication(doi)` — exact DOI metadata.
- `search_open_access(query, page=1, page_size=10)` — OA discovery.
- `read_open_access(doi, offset=0, chunk_size=6000)` — deterministic OA prose chunks.

The implementation follows the official [Open Access API](https://dev.springernature.com/docs/api-endpoints/open-access/),
[query parameter](https://dev.springernature.com/docs/supported-query-params/),
[rate-limit](https://dev.springernature.com/docs/rate-limit-details/rate-limits/), and
[API terms](https://dev.springernature.com/terms-conditions/) documentation. Meta v2 and Open Access
are the v1 boundary; the agreement-dependent Full Text API is intentionally absent.

Every result carries provider, collection, redacted request URL, and retrieval time. Open-access text
also carries available license context and a reuse notice. API terms and the work's license remain the
authority for reuse.

## Verification and ownership

Deterministic tests do not use a live key or network:

```sh
python3 -m unittest discover examples/mcp-springer-nature/tests -p 'test_*.py'
```

For a bounded live verification, export both variables and invoke the client against one Meta result,
one Open Access result, and that result's JATS document. Keep this explicit rather than placing live
network calls in the default test suite.

The server's requirements and evidence use the independent `SN` namespace under [`specs/`](specs/).

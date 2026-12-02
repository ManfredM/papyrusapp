#!/usr/bin/env python3
"""Read-only Springer Nature MCP server (issue #432, REQ-SN-008)."""

from __future__ import annotations

import os
from typing import Annotated, Any

from mcp.server import MCPServer
from mcp.types import ToolAnnotations
from pydantic import Field

from springer_nature import SpringerNatureClient


client = SpringerNatureClient(
    os.environ.get("SPRINGER_NATURE_META_API_KEY", ""),
    os.environ.get("SPRINGER_NATURE_OPEN_ACCESS_API_KEY", ""),
)
mcp = MCPServer(
    name="springer-nature",
    version="1.0.1",
    instructions=(
        "Search Springer Nature metadata, then use DOI lookup for a citable record. "
        "Use open-access search and bounded open-access reading only when full prose is needed."
    ),
)


@mcp.tool(annotations=ToolAnnotations(read_only_hint=True))
def search_publications(
    query: Annotated[str, Field(min_length=1, max_length=500)],
    page: Annotated[int, Field(ge=1, le=10000)] = 1,
    page_size: Annotated[int, Field(ge=1, le=25)] = 10,
) -> dict[str, Any]:
    """Search Springer Nature Meta v2 metadata with bounded pagination."""
    return client.search_publications(query, page, page_size)


@mcp.tool(annotations=ToolAnnotations(read_only_hint=True))
def get_publication(doi: Annotated[str, Field(min_length=1, max_length=300)]) -> dict[str, Any]:
    """Get one exact Springer Nature publication record by DOI."""
    return client.get_publication(doi)


@mcp.tool(annotations=ToolAnnotations(read_only_hint=True))
def search_open_access(
    query: Annotated[str, Field(min_length=1, max_length=500)],
    page: Annotated[int, Field(ge=1, le=10000)] = 1,
    page_size: Annotated[int, Field(ge=1, le=25)] = 10,
) -> dict[str, Any]:
    """Search Springer Nature's open-access collection."""
    return client.search_open_access(query, page, page_size)


@mcp.tool(annotations=ToolAnnotations(read_only_hint=True))
def read_open_access(
    doi: Annotated[str, Field(min_length=1, max_length=300)],
    offset: Annotated[int, Field(ge=0, le=10_000_000)] = 0,
    chunk_size: Annotated[int, Field(ge=500, le=12000)] = 6000,
) -> dict[str, Any]:
    """Read one deterministic bounded chunk of open-access JATS/BITS prose by DOI."""
    return client.read_open_access(doi, offset, chunk_size)


if __name__ == "__main__":
    client.check_connection()
    mcp.run()

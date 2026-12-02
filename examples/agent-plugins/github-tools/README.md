# GitHub tools Agent Plugin

This is a genuine Agent Plugins 1.0.0 package that combines one progressively
disclosed Skill with [GitHub's official MCP server](https://github.com/github/github-mcp-server).
It does not bundle a GitHub imitation, repository fixture, executable, installer,
or shell wrapper. Papyrus launches an independently installed
`github-mcp-server` directly over stdio with these enforced arguments:

```text
stdio --read-only --toolsets=repos,issues,pull_requests,actions
```

## 1. Install the official server

Install `github-mcp-server` from GitHub's official release or build it from the
official source, then place the executable in a Papyrus-supported tool location
such as `~/.local/bin`. Papyrus conformance evidence is pinned to official
release [v1.8.0](https://github.com/github/github-mcp-server/releases/tag/v1.8.0).
For Apple Silicon, the verified v1.8.0
`github-mcp-server_Darwin_arm64.tar.gz` SHA-256 is
`1da9cff2490f2908e2fd051e090c5c0792cd44773ee195b85ad0f549d3c435d0`.
Use the checksum published with the release for any other platform asset.

Confirm that Papyrus can resolve the program:

```sh
~/.local/bin/github-mcp-server --version
```

## 2. Create a least-privilege GitHub token

Create a [fine-grained personal access token](https://github.com/settings/personal-access-tokens/new)
for only the repositories the assistant may inspect. For this package's bounded
read-only toolsets, begin with repository permissions **Contents: Read-only**,
**Issues: Read-only**, **Pull requests: Read-only**, and **Actions: Read-only**.
GitHub supplies Metadata read access automatically. Add no write permission.
Organization policy may require an owner to approve the token.

In Papyrus, add the credential whose exact visible delivery name is
`GITHUB_PERSONAL_ACCESS_TOKEN`. Papyrus stores the opaque value in Keychain under
the installation/server/credential identity and injects it only into this MCP
process. The value is never present in package files, the plugin registry,
management APIs, diagnostics, or model context.

## 3. Install and enable the package

Choose this `github-tools` folder from Papyrus's Agent Plugins screen, review it,
and install it disabled. Add the credential, enable the plugin, enable the Skill
and server, and use **Test connection**. The official server then advertises live
read tools for repositories your token can access. The package-level
`--read-only` flag filters mutation tools even if the token is broader than
recommended.

Run static package evidence with:

```sh
node --test examples/agent-plugins/github-tools/tests/github-tools.test.mjs
```

Run the opt-in official-binary protocol evidence without making a GitHub API
tool call:

```sh
GITHUB_MCP_SERVER_BIN="$HOME/.local/bin/github-mcp-server" \
  node --test examples/agent-plugins/github-tools/tests/github-tools.test.mjs
```

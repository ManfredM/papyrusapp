# Security policy

## Supported versions

Security fixes target the most recent Papyrus release. Older releases may need
an update rather than a separate fix.

## Report a problem privately

Do not open a public issue for a vulnerability, a leaked credential, personal
data or an exploit. Report it privately instead, in either of these ways:

- GitHub private vulnerability reporting:
  <https://github.com/ManfredM/papyrusapp/security/advisories/new>
- Email: `security@papyrusapp.net`

Include the affected version, your environment, how to reproduce the problem,
its impact and whether it is already public. Do not include real user data, and
do not access systems that you do not own or are not allowed to test.

The maintainer aims to acknowledge a report within five business days, assess
its severity, agree on a disclosure date once a fix or mitigation exists, and
credit you if you wish. Anonymity is preserved on request.

## What Papyrus protects and what it does not

Papyrus runs on your computer. A cloud AI model that you configure receives the
prompts and the document content sent to it. Documents you import, and documents
a model writes, are treated as untrusted. Plugins and MCP servers that you add
run as separate programs with their own permissions. Model weights are
downloaded from their publishers and are not part of a Papyrus release.

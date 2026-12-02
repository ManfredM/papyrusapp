# Papyrus Licensing

**Status:** adopted 11 July 2026.
**Copyright owner:** Manfred Müller, Riehen, Switzerland.

This file is the authoritative repository license map. If a file contains a more
specific valid license notice, that notice controls for the file.

## License map

| Material | License | Location |
|---|---|---|
| Papyrus core, editor, server, website, documentation, specifications, tests, scripts, and repository material not listed below | GNU Affero General Public License version 3 only (`AGPL-3.0-only`) | Repository generally; full text in `LICENSES/AGPL-3.0-only.txt` |
| Shipped open design packages | MIT | `designs/`; full text in `LICENSES/MIT.txt` |
| Premium design packs | Proprietary | Not included in the public repository |
| Third-party dependencies and assets | Their respective licenses | As identified by their notices and dependency metadata |
| Model weights | Their respective licenses | Not bundled with Papyrus |
| Documents produced by users | Chosen by their authors; no Papyrus license imposed | User content, not project source |

The MIT grant applies only to the copyrightable files shipped in `designs/`. It does not
relicense the Papyrus server, editor, design-management implementation, specifications,
documentation, brand, or separately distributed premium packs.

Third-party notices and their applicable license texts are collected in
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) and `LICENSES/`. In
particular, the downloaded Google Material Symbols used by the application are
Apache-2.0 material and are not relicensed under Papyrus's AGPL or designs-only
MIT grants. The macOS application also redistributes Sparkle 2.9.4 under its
upstream license and bundled external notices in `LICENSES/Sparkle-2.9.4.txt`, and
the server includes the Silero VAD speech-detection model under its MIT license in
`LICENSES/Silero-VAD-MIT.txt`.

## Core: AGPL and commercial licensing

The core is offered under `AGPL-3.0-only`. The same core may also be offered by the
copyright owner under separate commercial terms. A recipient may choose the terms under
which a particular copy is received; a commercial offering does not withdraw rights
already granted under the AGPL for an AGPL-licensed copy.

Commercial terms are intended for uses that require terms different from the AGPL. Contact
and commercial-license mechanics will be published before they are offered.

## Documents belong to their authors

Papyrus claims no copyright or license rights in documents created or edited by users.
Using Papyrus does not make document content subject to the AGPL or MIT License. Authors
remain responsible for any third-party material they place in a document.

## Contributions and copyright assignment

The project has chosen centralized copyright ownership. External copyrightable
contributions will require a contributor copyright assignment before merge. The intended
agreement assigns transferable economic rights, supplies fallbacks for non-assignable
rights, grants a broad license back to contributors, addresses patents and employer/entity
authority, preserves an open-source edition, and permits commercial relicensing.

`CONTRIBUTOR_COPYRIGHT_ASSIGNMENT.md` is effective as version 1.0 from 11 July 2026.
Papyrus initially accepts issues only and does not accept external copyrightable
contributions. If that policy is opened later, external copyrightable contributions will
require a recorded written or electronic acceptance before merge. Opening a pull request
alone does not assign copyright or override the issues-only contribution policy.

## Native inference dependencies and models

The native inference implementation uses `mistral.rs` under its own license. Release
artifacts must carry all required third-party notices. Model weights are separate works:
Papyrus does not bundle them, and every curated or user-selected model must be displayed,
downloaded, used, and redistributed according to its own terms. Papyrus does not infer a
quantization's license from its base model; incomplete license metadata remains a release
curation blocker.

## Trademark

The software licenses do not grant rights to use the Papyrus name, logos, or brand in a
way that implies endorsement or origin. A detailed trademark policy will follow
professional clearance. Descriptive statements such as “compatible with Papyrus” remain
subject to applicable law and must not imply project endorsement.

## Effective policy

The license selection, copyright-assignment agreement, and dual-licensing policy are
effective from 11 July 2026. Trademark clearance remains tracked separately.

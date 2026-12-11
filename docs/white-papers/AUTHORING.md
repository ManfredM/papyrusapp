# Writing a Papyrus white paper

Rules for the sources in this folder (REQ-PAP-403, DET-PAP-405, issue #1614). Tests
UT-PAP-978/979 enforce the mechanical parts; the owner's review (AT-PAP-217) enforces the rest.

## Files

- `docs/white-papers/<slug>.html`: the paper. It is stored in every library unchanged and
  published on the website byte for byte.
- `docs/white-papers/claims/<slug>.json`: its claims register.

Slugs and titles, in reading order:

| Slug | Title |
|---|---|
| `local-first` | Local-first by design |
| `document-format` | The Papyrus document format |
| `provenance` | Versions, provenance and proof |
| `privacy` | Privacy and data protection in the EU, Switzerland and Asia |
| `security` | Security architecture and threat model |
| `post-quantum-cryptography` | Post-quantum cryptography and crypto-agility |
| `post-quantum-explained` | Post-quantum encryption explained in plain language |
| `ai-you-control` | AI you control |
| `model-comparison` | Choosing a model: local and cloud comparison |
| `peer-to-peer` | Peer-to-peer sharing without a cloud |
| `vault` | The Papyrus Vault |
| `design-systems` | Design systems for documents |
| `built-and-verified` | How Papyrus is built and verified |

## Source shape

```html
<article data-papyrus-bundled-guide="white-paper-<slug>-v1">
  <header>
    <p><strong>Papyrus white paper</strong></p>
    <h1>Exact title from the table</h1>
    <p class="papyrus-current-as-of">Current as of <time datetime="2026-11-17">17 November 2026</time>, Papyrus 0.19</p>
    <p>Lead paragraph, at most 80 words, saying who the paper is for and what it answers.</p>
  </header>
  <section>
    <h2>Section heading</h2>
    <p>…</p>
    <figure style="margin:1.5rem 0">
      <svg role="img" aria-labelledby="<slug>-fig1-title" viewBox="0 0 640 240" width="100%">
        <title id="<slug>-fig1-title">What the diagram shows</title>
        …
      </svg>
      <figcaption>…</figcaption>
    </figure>
  </section>
</article>
```

The marker appears exactly once, on the `<article>`. The header is exactly those four
elements in that order.

Forbidden anywhere in a source: `<style`, `<script`, `<link`, `<img`, `src=`, `href`,
`xlink:href`, any `on…=` event attribute, `{{`, `http://`, `https://`. So: no links and no
raster pictures. Inline `style="…"` attributes are allowed (the tutorials use them).

Diagrams are inline SVG with presentation attributes only (no `<style>` inside SVG). They
must read in both light and dark appearance: draw lines and text with `currentColor`, and
use fills with low opacity (`fill="currentColor" fill-opacity="0.08"`) or none. Every
`id` in a paper starts with the slug, so ids never collide. One to three diagrams per paper,
each one explaining a real mechanism (where data goes, what is signed, what talks to what).

## Truthfulness

Every sentence that says what Papyrus does must be true of the release that carries it,
which means it is implemented now: its system requirement (`### REQ-PAP-NNN` in the
system requirements under `specs/`) has a traceability matrix status that is **not**
`Spec only`. Check the design and code (the system and detailed design under `specs/`,
`src/`) before stating a mechanism. When unsure, leave it out or say less.

Planned work may only appear inside a section whose `<h2>` is exactly
`Not yet in Papyrus`, and must read as planned, never as available. The hosted Papyrus
service (issue #1386) has not shipped; do not describe it as available.

## Claims register

```json
{
  "paper": "<slug>",
  "claims": [
    { "quote": "A sentence copied verbatim from the paper.", "requirements": ["REQ-PAP-001"] }
  ]
}
```

- `quote` must occur verbatim in the paper's text after tags are removed and whitespace is
  collapsed to single spaces (so do not quote across an element boundary with inline tags
  inside the sentence unless the text still matches; prefer sentences without inline tags).
- Register every central factual statement about Papyrus's behaviour: at least eight
  claims per paper, more for long papers. Each cites the requirement(s) that back it, each
  implemented (not `Spec only`).
- Never quote a sentence from a **Not yet in Papyrus** section.

## Copy

- Audience: IT, security, data-protection and procurement reviewers, and careful users.
  Technical but readable by a non-specialist. Plain, calm, factual; no marketing adjectives.
- Length: roughly 1,500 to 3,000 words.
- English (British spelling, as in the tutorials).
- May name standards, protocols, algorithms and laws.
- Never contains: environment variables (`PAPYRUS_…`), `papyrus.yaml`, developer commands,
  repository paths, `#` followed by digits, requirement or test ids (`REQ-`, `SREQ-`, …),
  anything about the instructions Papyrus gives a model ("system prompt" or prompt content).
- Never says Papyrus is "compliant", "certified" or "guarantees" anything about a law or
  standard. Describe what Papyrus does and what remains the organisation's duty.
- Say "this computer", not "your Mac", unless a fact exists only on one platform; then name
  the platform plainly (for example "on macOS, keys are kept in the Keychain").
- Never suggest splitting or shortening a document to fit a limit.
- Name application controls exactly as the app shows them, in `<strong>`.

## The privacy paper (`privacy`) in addition

- Covers, by name: the EU General Data Protection Regulation; the EU AI Act; the EU Data
  Act; the ePrivacy rules; Switzerland's Federal Act on Data Protection; China's Personal
  Information Protection Law; Japan's Act on the Protection of Personal Information; South
  Korea's Personal Information Protection Act; Singapore's Personal Data Protection Act;
  India's Digital Personal Data Protection Act; Vietnam's Personal Data Protection Law;
  Indonesia's Personal Data Protection Law; Thailand's Personal Data Protection Act; Hong
  Kong's Personal Data (Privacy) Ordinance; Taiwan's Personal Data Protection Act.
- One `<table>` with a header row of three columns: `Obligation`, `How Papyrus handles it`,
  `What remains with the organisation`; then exactly seven body rows whose first cells are,
  in order: `Lawful basis`, `Data minimisation`, `Transfer abroad`, `Rights of the person`,
  `Retention and deletion`, `Security of processing`, `Breach notification`.
- A section `<h2>What leaves this computer</h2>` listing every feature that sends data off
  this computer (at least: a cloud model, web search, peer-to-peer delivery and its relay,
  the Vault, update checks; find any others in the specs), each as a `<li>` with what is
  sent, to whom, and how a person turns it off.
- These two sentences verbatim, in a section `<h2>Legal notice</h2>`:
  "This paper is not legal advice." and
  "Papyrus is not certified against any of the laws named in this paper." followed by a
  sentence that the organisation using Papyrus remains responsible for its own compliance.

Inline SVG in HTML needs no `xmlns`; leave it out, since `http://` is forbidden.

Write self-closing SVG elements as `<path … />`, with a space before `/>`: that is the form
the document store writes, so the library's copy stays identical to the source apart from
the store's own `data-papyrus-anchor` attributes (UT-PAP-979), and the website's copy is the
source itself.

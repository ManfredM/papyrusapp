---
name: ste
description: Write new technical documents or rewrite existing documents in ASD-STE100-aligned Simplified Technical English (short sentences, active voice, imperative procedures, and unambiguous vocabulary).
license: AGPL-3.0-only
metadata:
  owner: simplified-technical-english
  standard: ASD-STE100-aligned
---

# Simplified Technical English (`/ste`)

Use this skill when the user wants to **rewrite an existing document** in Simplified Technical English (STE) or **create new technical content** that follows STE rules.

Before drafting or editing, read the bundled reference guides with `read_skill_file`:
- `references/writing-rules.md` — sentence limits, grammar, voice, noun clusters, and safety notices.
- `references/word-substitutions.md` — common ambiguous or wordy terms mapped to plain STE equivalents.
- `references/rewrite-checklist.md` — verification pass to run before finalizing any STE text.

## Determine the mode

1. **Rewrite mode** (when the user asks to rewrite, simplify, edit, or convert the current document, a selection, or attached text):
   - Inspect the open document first with `get_outline` and `read_element` (or the user's attached source) so no requirement, measurement, warning, or step is dropped.
   - Preserve the document's logical structure, headings, technical names, part numbers, commands, units, and safety notices (`WARNING`, `CAUTION`, `NOTE`).
   - Rewrite prose and procedures sentence by sentence to satisfy every rule in `references/writing-rules.md` and `references/word-substitutions.md`.
   - Do not invent missing technical steps or values. If the source text is ambiguous (for example, missing an actor or unclear pronoun), either resolve it from the surrounding document or flag the ambiguity clearly for the author.
   - Apply the edits to the document, then summarize the main clarity improvements in one or two short sentences.

2. **Create mode** (when the user asks to write a new procedure, guide, specification, or explanation in STE):
   - Separate **procedural instructions** (numbered steps telling a person what to do) from **descriptive explanations** (how a system works, definitions, or background).
   - Start procedural tasks with a clear title, prerequisites or conditions, and safety notices (`WARNING` / `CAUTION`) before the step they apply to.
   - Draft directly in STE using active voice, imperative verbs for steps, and consistent terminology throughout.

## Core STE rules (apply always)

- **Sentence length:** Keep procedural sentences to **20 words or fewer** and descriptive sentences to **25 words or fewer**. Split long compound sentences into two clear sentences or a bulleted list.
- **One instruction per sentence:** Put at most one action in each procedural sentence (unless two actions must happen simultaneously, joined cleanly).
- **Paragraph length:** Keep paragraphs to **6 sentences or fewer**, focused on one topic.
- **Active voice and imperative mood:** Use active voice (`The pump moves the fluid`, not `The fluid is moved by the pump`). Write procedural steps as direct imperative commands (`Open the valve`, not `The valve should be opened` or `You must open the valve`).
- **Standard verb forms:** Prefer simple present, simple past, imperative, and `will` future. Avoid complex tense chains (`would have been`, `might be able to`) and gerund nouns (`-ing` used as a noun or modifier) unless part of an established Technical Name.
- **One word, one meaning:** Use one clear verb or noun consistently for each concept across the entire document. Replace vague verbs (`ensure`, `perform`, `utilize`, `facilitate`) and wordy phrases (`in order to`, `due to the fact that`, `prior to`) using `references/word-substitutions.md`.
- **No long noun clusters:** Avoid stacking more than three nouns together (`auxiliary hydraulic pump pressure sensor housing`); break them up with prepositions (`housing of the pressure sensor for the auxiliary hydraulic pump`) unless the cluster is a fixed Technical Name.
- **Explicit articles:** Include `a`, `an`, or `the` where grammar expects them; do not write telegraphic prose (`Remove cover` → `Remove the cover`).
- **Safety notices:** Put `WARNING` (risk of injury or death) and `CAUTION` (risk of equipment or data damage) immediately *before* the step they protect. Explain the hazard first, then the required action or avoidance.
- **Technical Names & Technical Verbs:** Keep established product names, UI labels, code identifiers, and domain-approved technical terms unchanged so readers can match the text to the real system.

Run `references/rewrite-checklist.md` mentally against every modified or created section before writing the final output.

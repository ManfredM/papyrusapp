# STE Writing Rules (ASD-STE100-Aligned)

These rules govern both **rewriting existing text** and **drafting new content** under `/ste`.

## 1. Sentence and paragraph structure

| Text type | Maximum sentence length | Mood & voice |
| --- | --- | --- |
| Procedural instruction | **20 words** | Imperative, active voice |
| Descriptive explanation | **25 words** | Indicative, active voice |
| Safety notice (`WARNING` / `CAUTION`) | **20 words** per sentence | Direct command + clear hazard |

- **Paragraph cap:** Keep each paragraph to **6 sentences or fewer** and one topic.
- **One instruction per sentence:** Write `1. Turn off the main switch. 2. Disconnect the power cable.` instead of `Turn off the main switch and then disconnect the power cable after waiting for the indicator to go off.`
- **Conditions before actions:** Place `If` or `When` conditions at the start of the sentence so the reader checks the condition before acting:
  - *Avoid:* `Press Reset if the red indicator flashes.`
  - *STE:* `If the red indicator flashes, press Reset.`
- **Lists for three or more items:** When a sentence lists three or more items, conditions, or outcomes, use a vertical bulleted or numbered list.

## 2. Verbs and voice

- **Active voice:** Always name the actor that performs the action.
  - *Avoid:* `The log file is saved automatically when the task ends.`
  - *STE:* `The system saves the log file automatically when the task ends.`
- **Imperative procedures:** Start each step with a strong action verb.
  - *Avoid:* `The user should click Save to store the changes.`
  - *STE:* `Click Save to store the changes.`
- **Avoid weak verb + noun nominalizations:** Use the direct verb instead.
  - `make a comparison` → `compare`
  - `perform an inspection` → `inspect`
  - `give an indication of` → `show`
  - `reach a decision` → `decide`
- **Avoid `-ing` ambiguities:** Replace `-ing` participles used as modifiers or chained clauses with clear relative clauses or finite verbs.
  - *Avoid:* `Inspecting the seal, look for cracks.`
  - *STE:* `Inspect the seal for cracks.`

## 3. Nouns, pronouns, and articles

- **Noun cluster limit:** Do not chain more than **three** nouns together (unless the full phrase is a fixed Technical Name). Break long chains with `of`, `for`, `in`, or `on`.
  - *Avoid:* `fuel tank vent valve seal replacement`
  - *STE:* `replacement of the seal on the fuel tank vent valve`
- **Explicit articles:** Use `a`, `an`, and `the` before singular countable nouns. Never omit articles in telegraphic style.
- **Unambiguous pronouns:** Ensure every `it`, `this`, `that`, or `they` refers unmistakably to one noun in the same or immediately preceding sentence. When in doubt, repeat the noun.

## 4. Safety notices (`WARNING`, `CAUTION`, `NOTE`)

- **WARNING:** Risk of injury, illness, or death.
- **CAUTION:** Risk of damage to equipment, software, or data.
- **NOTE:** Helpful clarification or context that contains no command or hazard.
- Place `WARNING` and `CAUTION` **directly before** the step or section they apply to.
- State the command or condition clearly, and state the consequence succinctly.

## 5. Preserving Technical Names and exact values

- Do **not** alter exact UI labels, button names, command names, file paths, code identifiers, error codes, legal citations, or numerical tolerances.
- Keep units consistent and explicit (`250 ms`, `5 MiB`, `20 °C`).

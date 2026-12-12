---
name: wispy-layer
description: Turn a still image and a motion request into aligned layers and an assembled Wispy wallpaper package.
---

Read [the backend contract](../../docs/layer-backends.md) and
[prompt templates](prompts.md). Work in a user-selected output directory. Keep
credentials in the environment and image outputs out of source-control changes.

1. Inspect the image and understand the requested motion. Choose **at most six
   parts in one pass**, grouping regions that share a motion type and attachment.
   Separate front/back hair when their occlusion or direction differs; separate
   skirt/loose cloth, moving accessories, water, sky and plants when they need
   independent movement. Keep rigid anatomy, facial identity, fingers, fitted
   clothes and connected rigid objects together. Do not split arbitrary tiles,
   individual strands or painted highlights. Keep immobile detail in the plate
   or body. Never detach watermarks/signatures for removal.
2. For more than six parts, plan a coarse pass followed by selective refinement;
   retain full original canvas registration throughout. Identify what must be
   reconstructed behind moving edges. Do not invent eye variants: blinking
   requires an aligned open/closed pair, each containing both eyes.
3. Write `plan.json` v1 with source path relative to the plan, the original
   request, truthful `source_info`, a clean-plate prompt and ordered part IDs,
   prompts and motion hints. Use the schema in the contract. Do not assume
   ownership from possession of the file; use `unknown` when unestablished.
4. Choose a backend with the user-configured capabilities: if a private backend
   skill is configured, follow that skill; otherwise use `api` with the user's
   configured key, or a manual export. Do not provision a key or make a paid API
   call outside the user's authorization. Regardless of producer, validate:
   `wispy layer --backend manual --plan plan.json --out layers`.
   Direct API generation is `wispy layer --backend api --plan plan.json --out layers`.
5. Run `wispy assemble plan.json layers -o package`. Read
   `package/assemble-report.json` and inspect `preview.webp`. Investigate dropped
   parts, alpha-filled backgrounds, high recomposite error (>6/255), bad overlap
   at attachment seams and shifted subjects. Retry only failed parts into the
   same full-canvas contract; preserve the original order/IDs. Reassemble into a
   fresh directory. Stop after three review rounds and report unresolved defects.
6. Hand the package and original request to `wispy-animate` for behavior tuning
   and animated visual review. Assembly suggestions are starting values.

Before **any redraw**, inspect content safety. Refuse unsafe redraws. Ask the
user to establish rights (`user-owned`, `ai-generated`, or `licensed`) and consent
for recognizable real people; use earlier explicit answers if already supplied.
Never infer consent or remove/cover watermarks or signatures. Unknown rights or
unconfirmed consent means crop only. Record a complete truthful assessment with
`wispy comply package --set checked_by=agent checked_at=<current-RFC3339>
content_safe=true rights=<confirmed-rights>
no_watermark_or_signature_removed=true real_person=none|consented` (one command).
The CLI records your assessment; it cannot perform it. Offer background redraw
only after this flow and the user's choice. A refusal with exit 3 requires
resolving the missing declaration, never bypassing the gate.

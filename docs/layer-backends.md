# Layer backends and screen fits

A layer backend produces aligned raster layers. It can be an agent following
instructions, a script, or a manual export. Wispy implements only `api` and
`manual`. An agent may use a separately configured private backend skill, then
validate its folder using `manual`. No backend-specific automation is needed by
the engine.

## Plan v1

Paths are relative to the plan file. Use a PNG source, at most 8192 pixels on
either axis. IDs are unique lowercase slugs (letters, digits, `_`, `-`), up to
80 characters; reserved Windows names are invalid. Use at most six foreground
parts per generation pass; the data contract permits up to 31 plus background.

```json
{
  "format": 1,
  "source": "input.png",
  "request": "hair and skirt sway, petals falling",
  "source_info": {"kind": "unknown", "note": ""},
  "background": {"id": "bg", "prompt": "Clean plate with foreground removed and occlusions filled."},
  "parts": [
    {"id": "hair_back", "prompt": "Back hair at its original position, true transparent alpha.", "motion_hint": "spring_chain"},
    {"id": "body", "prompt": "Body with occluded areas reconstructed, true transparent alpha.", "motion_hint": "breathe"}
  ]
}
```

`source_info.kind` is `user-owned`, `ai-generated`, `licensed`, or `unknown`.
Assembly copies this object into `manifest.source`; it does not infer rights.
`motion_hint` is optional. Use descriptive IDs such as `grass`, `sky`,
`eyes_open`, and `eyes_closed` to make suggestions precise.

## Output folder

Each plan ID must have exactly one **full-canvas RGBA PNG**, at the source
dimensions: `bg.png`, `hair_back.png`, `body.png`, etc. Keep isolated parts at
their original position and scale, with transparent pixels everywhere else.
An RGB-only PNG is invalid for this contract. Transparent regions store real
alpha, rather than painted grids. No extra PNG IDs are allowed.

`order.json` contains every ID exactly once, back to front, background first:

```json
["bg", "hair_back", "body"]
```

Optional `report.json` can describe backend diagnostics. Assembly does not treat
backend reports as trusted metadata or execute anything in the folder.

```sh
wispy layer --backend manual --plan plan.json --out layers
wispy assemble plan.json layers -o package
```

Manual mode validates the existing `--out` folder; it makes no network call.
Assembly works offline, refuses an existing package destination and writes only
after contract validation. GPU previews require a working Windows DX12 adapter.

## Public HTTP API

Set `WISPY_IMAGE_API_KEY` in the process environment to your own key. Keep keys
out of plans, command arguments and package files. Optionally set
`WISPY_IMAGE_MODEL`, or pass `--model`; default: `gemini-nano-banana-3`.

```sh
wispy layer --backend api --plan plan.json --out layers --model gemini-nano-banana-3
```

The API backend uploads the source image and plan prompts to
`https://generativelanguage.googleapis.com/v1beta/interactions`, using
`x-goog-api-key` and `Api-Revision: 2026-05-20`. It makes one generation request
for the entire ordered layer set. The request asks for PNG and uses
`response_format.background: "auto"` so the background can remain opaque while
parts have transparency. The [official image API reference](https://aistudio.google.com/docs/image-generation#layer-decomposition)
specifies ordered image blocks in `model_output` steps. The backend ignores
other step types, requires the exact image count, converts the API's RGB plate
to RGBA if necessary, and validates dimensions/alpha before publishing the folder.
It includes the reduced source/target aspect ratio and a 1K/2K/4K/8K output size
request. The API command enforces the six-part-per-pass limit.

Transport uses Windows HTTPS with certificate validation and redirects disabled.
Connect timeout is 30 seconds; send/receive timeout is 300 seconds. Transient
transport failures and HTTP 408/429/500/502/503/504 retry three times with 1/2/4
second backoff; other HTTP errors stop immediately. A retry can incur another
provider charge. Request/response bodies are bounded to 256 MiB, and full-canvas
decoded layer storage to 1 GiB. Model output size/quality is not guaranteed:
wrong-sized, missing or non-alpha parts are refused. Use manual export when a
model cannot satisfy exact registration. Errors never print keys or provider
response bodies. No API call runs during ordinary validation, preview or playback.

## Assembly output and quality

Assembly keeps the full background and fills partial-alpha pixels from their
nearest fully opaque colour (Manhattan distance); if none exists, it propagates
the highest-alpha pixel colour. This emits a warning. A completely transparent
plate also needs visual review. Parts crop to nonzero-alpha bounds plus four
pixels, clamped to the canvas. Alpha coverage below 0.0005 drops a part with a
warning. `rect` records the crop's position and dimensions.

`assemble-report.json` reports alpha-mass coverage (`sum(alpha/255)/canvas_area`),
nonzero pixel count, drops, normalized RGB recomposite mean absolute difference
(warning above `6/255`), foreground overlap pixels/max/mean and warnings. Blink
variants are excluded from the ordinary composite and overlap counts. Focus is
the pixel-centre centroid weighted by foreground union alpha
(`1 - product(1-alpha)`), falling back to the image centre. Depth spreads 0..1
in order. The manifest ID is a slug of the source filename; source metadata is
copied, `redrawn` starts false, and `preview.webp` is generated at time zero
with the same renderer as `wispy preview`, at most 640 pixels wide.

Every layer gets gentle parallax. IDs and hints suggest top-anchored spring/sway
for hair/cloth/ribbons/tails, bottom-anchored sway for plants, flow for
water/clouds/fog, small breathing for body/chest, and zero-intensity shimmer for
sky. Blink is suggested only for explicit `eyes_open`/`eyes_closed` IDs (or
equivalent IDs containing `eye` and `open`/`closed`); both share a union crop.
Suggestions need the animation Skill's visual review.

## Fits

```sh
wispy fit package --screen 1920x1080 --mode crop
wispy fit package --all-monitors --mode crop
wispy fit package --screen 2560x1080 --mode redraw --backend manual --in outpaint
wispy fit package --screen 2560x1080 --mode redraw --backend api
```

Fit editing requires an unpacked directory. Each variant is
`fits/<monitor-width>x<monitor-height>/scene.json`: a complete scene override,
using the same layer IDs/order and package-root-relative file paths. Base
`scene.json` remains the fallback. Base rects must be inside the canvas; variant
rects can extend outside, with signed `x`/`y` offsets. Textures stay at their
original dimensions. Runtime and `preview --size WxH` select the closest folder
aspect within 1%, deterministically breaking ties by path, and otherwise cover
crop around the base focus. Import/validate/pack validate every variant's assets.
Regenerate fits after editing base behaviors, as overrides include behavior lists.

Crop bakes focus-clamped cover offsets in source-pixel coordinates, changes no
image files, and requires no compliance record. Canvas rounding can differ by
one source pixel. `--all-monitors` enumerates locally, without launching the
daemon, and writes one variant per distinct aspect (within 1%). Existing fit
files for that aspect may be updated.

Redraw extends **only the first, full-canvas background layer**. It positions
the original plate toward the foreground focus, clamped so the whole original
plate fits. Foreground texture files and dimensions remain identical. For a
monitor at least as large as the source on both axes, the outpaint canvas is the
target size. Otherwise a larger logical canvas at the target aspect contains
the source without shrinking it; runtime scales the result. Canvas axes cannot
exceed 8192. Inspect the reported/recorded canvas and alignment before manual
export (alignment is `round(canvas/2 - source_focus*source_size)`, clamped to
`0..canvas-source_size`).

Manual mode reads `--in/bg.png` at that canvas size and requires an opaque
background. It rejects RGB mean absolute difference **>= `8/255`** in the
aligned original region. API mode requests one opaque PNG with the target
canvas/alignment and natural extension, no new subjects or text, and applies
the same preservation check. Successful redraw writes the variant `bg.png`,
sets `manifest.redrawn=true`, and appends canvas, alignment, backend, metric and
compliance snapshot to `manifest.fits_log`. It never repaints foreground layers.
For several monitor aspects, place each manual export at
`--in/<monitor-width>x<monitor-height>/bg.png`; a size subdirectory takes
precedence over the single `--in/bg.png` file.

## Redraw compliance gate

Redraw refuses with exit code **3**, before backend I/O, unless the manifest has
every declaration below, with exactly these allowed values:

```json
"compliance": {
  "checked_by": "agent",
  "checked_at": "2026-12-12T00:00:00Z",
  "content_safe": true,
  "rights": "user-owned",
  "no_watermark_or_signature_removed": true,
  "real_person": "none"
}
```

`checked_by`: `agent|user`; `checked_at`: valid RFC3339 timestamp; `rights`:
`user-owned|ai-generated|licensed`; `real_person`: `none|consented`. Unknown
rights, any missing field, false flag, wrong type or invalid enum refuses.

```sh
wispy comply package --set checked_by=agent checked_at=2026-12-12T00:00:00Z content_safe=true rights=user-owned no_watermark_or_signature_removed=true real_person=none
```

`--set` may repeat and may record a partial or negative assessment. Changes are
atomic; invalid keys/types/timestamps do not modify the manifest. The CLI only
records declarations. The agent/user must inspect safety, establish rights and
real-person consent, and preserve watermarks/signatures before recording an
affirmative assessment. The CLI never converts a missing answer into approval.

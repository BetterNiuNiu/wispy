---
name: wispy-animate
description: Tune Wispy layer behaviors from a motion request, inspect rendered previews, fit screens and import the finished wallpaper.
---

Read `scene.json` and `assemble-report.json` first. Edit the unpacked base scene;
keep layer files, rects, ordering and IDs intact unless correcting an identified
assembly defect. Behavior objects are `{"type":"sway","params":{...}}`.
See [implemented parameters](../../docs/behaviors.md) for full limits/semantics.

Choose small motion first. Amplitude/strength/distortion are canvas fractions;
particle sizes/speeds use canvas pixels and pixels/second. This table gives
conservative starting ranges **inside** M2's accepted limits:

| User intent / behavior | Parameters and safe starting ranges |
| --- | --- |
| Wind on hair, skirt, ribbons / `spring_chain` | `segments` 6..12 links; `stiffness` 0.5..0.8; `damping` 0.15..0.4; `gravity` -0.2..0.2; `wind_response` 0.2..0.8; `anchor:"top"` |
| Plants or gentle cloth / `sway` | `amplitude` 0.003..0.015; `frequency` 0.15..0.5 Hz; `anchor:"bottom"` for plants, top for cloth; `falloff` 1.2..2.5; optional deterministic `seed` |
| Breathing / `breathe` | `period` 3..6 seconds; `amount` 0.002..0.008; `center:{x,y}` at chest; `radius` 0.1..0.3 of canvas axes |
| Eyes / `blink` | `variant` closed-eye layer ID required; `interval:[2.5,6]` seconds; `duration` 0.08..0.16 seconds; `double_chance` 0..0.2 |
| Cursor depth / `parallax` | `strength` 0.002..0.012; `smoothing` 0.1..0.3 seconds; `idle_drift` 0..0.002; scale by layer depth |
| Clouds, water, fog / `flow` | `direction_deg` -360..360; `speed` 0.003..0.02; `scale` 2..6; `distortion` 0.001..0.004; `mask:"alpha"` |
| Falling petals, snow, rain, dust / `particles` | `kind:"petals"|"snow"|"rain"|"dust"`; `count` 20..100; `size:[3,10]`; `speed:[10,45]`; `wind_response` 0.2..1; `area:"canvas"|"layer"` |
| Sky shimmer or glow / `light` | `mode:"shimmer"|"pulse"|"daynight"`; `color:"#ffffff"`; `intensity` 0..0.08; `period` 5..15 seconds; keep off unless requested |

Sway/spring also support `direction:{x,y}` (nonzero vector), `falloff` and
`pin_layer` to hold opaque attachment pixels fixed. Object-form anchors/centres
use normalized canvas coordinates. Blink needs actual aligned open/closed
variants with identical rects; variants cannot themselves blink. Without a pair,
skip blinking. Variant behaviors are unused. Add petals as a procedural particle
behavior on an existing layer; they need no painted sprite. Shared `scene.wind`
can start at `direction_deg:180,strength:0.3,gustiness:0.3,speed:0.7`.

Run the visual self-check loop (up to three rounds):

```sh
wispy validate package
wispy preview package --frames 0,0.5,1,2,3.5 --out sheet.png
wispy preview package --duration 4 --out anim.gif
```

Open and **look at both outputs**. Check anchor seams/tears, exposed holes,
layers drifting offscreen, excessive speed/amplitude, flicker, odd/double blinks,
particle density and distracting light. Reduce movement, increase pinning or
return failed parts to the layer Skill. Resolve validation warnings rather than
relying on numeric clamping. If three rounds leave defects, report them clearly.

After tuning, run `wispy fit package --all-monitors --mode crop`. Inspect each
aspect using `wispy preview package --size WxH --out fit.png`; ensure the subject
remains visible. Crop is the default and needs no compliance gate. Offer optional
background redraw only through the [layer Skill's compliance flow](../wispy-layer/SKILL.md).
Never fill affirmative declarations without inspecting safety and obtaining
rights/real-person consent answers. Regenerate fits after further base edits.

Refresh the thumbnail with `wispy preview package --time 0 --size 640xH --out
package/preview.webp`, substituting an aspect-correct numeric height. Keep
preview outputs/sheets outside the package except its declared thumbnail.
Finally run `wispy validate package`, `wispy pack package -o wallpaper.wisp`,
then `wispy import wallpaper.wisp --apply` when applying is in the user's scope.
Report the archive path, fit aspects and unresolved visual issues.

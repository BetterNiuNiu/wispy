# Procedural behaviors

Each `scene.json` layer has a `behaviors` array of `{ "type": "sway", "params": {} }` objects. Parameters and the `params` object are optional, except `blink.variant`. Numeric values outside the ranges below are clamped with validation warnings; malformed types and missing layer references are errors. Unknown behavior names are preserved and warned about. There are at most 16 behaviors per layer and one blink per base layer.

Positions in `center` and object-form `anchor` use normalized canvas coordinates. Displacement amplitudes are fractions of canvas width. Particle sizes and speeds use canvas pixels and pixels per second. Displacements add; flow and lighting compose in the fragment shader.

| Type | Defaults | Accepted ranges / values |
| --- | --- | --- |
| `sway` | `amplitude: 0.02`, `frequency: 0.35`, `anchor: "top"`, `falloff: 1.6`, `pin_layer: null`, `seed: 0` | amplitude 0..0.25; frequency 0..10 Hz; falloff 0.1..8; seed integer 0..16777215 |
| `spring_chain` | `segments: 8`, `stiffness: 0.6`, `damping: 0.15`, `gravity: 0`, `wind_response: 1`, `anchor: "top"` | segments integer 2..64; stiffness/damping 0..1; gravity -10..10; wind response 0..10 |
| `breathe` | `period: 4.2`, `amount: 0.006`, `center: {x,y}` at layer center, `radius: 0.25` | period 0.2..3600 seconds; amount 0..0.25; center axes 0..1; radius 0.001..2 of canvas axes |
| `blink` | `variant` required, `interval: [2.5,6]`, `duration: 0.12`, `double_chance: 0.2` | interval endpoints 0.5..3600 seconds; duration 0.02..0.5 seconds; double chance 0..1 |
| `parallax` | `strength: 0.015`, `smoothing: 0.12`, `idle_drift: 0.003` | strength 0..0.25; smoothing 0..5 seconds; idle drift 0..0.1 |
| `flow` | `direction_deg: 0`, `speed: 0.02`, `scale: 3`, `distortion: 0.004`, `mask: "alpha"` | direction -360..360 degrees; speed -1..1; scale 0.1..100; distortion 0..0.1; mask must be `alpha` |
| `particles` | `kind: "petals"`, `count: 60`, `size: [4,12]`, `speed: [20,60]`, `wind_response: 1`, `area: "canvas"` | kind `petals`, `snow`, `rain`, `dust`; integer count 0..2000; size endpoints 0.25..256 pixels; speed endpoints 0..2000 pixels/second; wind response 0..10; area `canvas` or `layer` |
| `light` | `mode: "pulse"`, `color: "#ffffff"`, `intensity: 0.15`, `period: 5` | mode `pulse`, `shimmer`, `daynight`; color `#rrggbb`; intensity 0..4; period 0.1..86400 seconds |

Range endpoints supplied in reverse order are sorted with a warning. Integer parameters are rounded down with a warning. Anchor sides are `top`, `bottom`, `left`, `right`; an `{x,y}` anchor selects the nearest layer edge. Sway and spring also accept `direction: {x,y}` as a finite nonzero axis vector, `falloff` and `pin_layer`. Their default axis points from the attachment edge toward the opposite edge. Weight is smoothstep of projected distance, raised to falloff; opaque pin-layer pixels have zero weight.

The shared scene wind defaults to `{ "direction_deg": 180, "strength": 0.5, "gustiness": 0.4, "speed": 1 }`. Its ranges are -360..360 degrees, 0..5 strength, 0..1 gustiness and 0..10 speed. Positive angles turn toward positive canvas Y. Wind noise, particles, blinks and idle motion have fixed deterministic seeds; sway exposes an additional seed.

Meshes use 16-pixel cells, capped at 128 cells on either axis, retaining one cell around occupied alpha. Breathe uses an elliptical falloff with radius scaled separately by canvas width and height. Spring uses Verlet integration at 120 Hz, eight distance-constraint iterations and interpolation between the previous two fixed states. `segments` counts links, with one additional pinned root node. Node offsets blend linearly along the rest axis; pin weights also apply to spring skinning.

Blink variants share their base layer's rect and cannot themselves blink. They are loaded but omitted from ordinary layer draws. The base draw crossfades the two textures in premultiplied color, using their union alpha mesh and the base's deformation. The variant's own behavior list is unused. Primary intervals follow a bounded triangular jitter distribution within the requested interval; an optional second blink follows after 0.08 seconds. Duration is measured in seconds, independent of monitor refresh.

Parallax uses the layer depth and exponentially smoothed monitor-relative cursor position; only rendering monitors poll the cursor, with no cursor input hooks. Preview input is centered. `daynight` uses scene time and `period`, which keeps previews reproducible. Particles wrap at the spawn-area bounds and use procedural shader sprites. Flow distorts color and opacity within the original alpha footprint. Lighting adds color inside layer alpha, with a periodic cool-to-warm tint for `daynight`.

Preview time is limited to 0..3600 seconds. PNG supports one timestamp or up to 64 contact-sheet frames; GIF supports up to 60 seconds, 1..100 fps and 2000 frames. GIF frames stream to the encoder; centisecond delays distribute rounding error at rates such as 24 fps. PNG/contact-sheet pixel allocations are bounded to 256 MiB. Identical input and GPU backend yield identical pixels; the golden-image comparison permits small driver rounding differences.

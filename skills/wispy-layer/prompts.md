# Layer prompt templates

Substitute concrete visual descriptions and IDs. Keep exact source dimensions,
coordinates, scale, soft alpha edges, colours and identity. Describe reconstruction
behind moving edges. Do not request painted transparency grids or solid fill
behind isolated parts. Preserve watermarks and signatures as visible content.

## Background clean plate

> Return a full-canvas opaque RGBA PNG, exactly {width}x{height}. Remove only
> {planned foreground subjects} and reconstruct the scene naturally behind them.
> Keep perspective, lighting, texture and all other visible detail registered to
> the input. Preserve all watermarks/signatures. No new subjects or text.

## Per-part isolation

> Isolate {part description} as one full-canvas RGBA PNG, exactly
> {width}x{height}, at its original pixel coordinates and scale. Use true
> transparent alpha everywhere else, preserving fine edges and partial alpha.
> Reconstruct {occluded attachment/hidden part} so small motion exposes no holes.
> Preserve identity, colours, lighting and all watermarks/signatures. Do not crop,
> recenter, enlarge or include unrelated parts. Attachment: {anchor description}.

## Single-request multi-layer

> Decompose this image in ONE response into {count} separate, full-canvas
> registered RGBA PNGs, exactly {width}x{height} each. Return them back to front:
> (1) {background_id}: {clean-plate description}, opaque;
> (2) {part_id}: {isolation description}, transparent outside the part;
> ... {remaining ordered IDs and descriptions}.
> Keep each element's exact source coordinates, scale, colours and identity.
> Reconstruct hidden pixels at motion seams. Preserve watermarks/signatures.
> Return one image per ID in order, never a combined sheet. Motion request:
> {user request}. No new subjects or text.

The public API uses PNG output with automatic background handling for mixed
opaque/transparent layers. A per-part request can force transparent output.

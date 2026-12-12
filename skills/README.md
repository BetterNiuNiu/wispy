# Wispy agent Skills

The two English Agent Skills work with an installed Windows `wispy` CLI:

- `wispy-layer`: image/request → plan → aligned layer folder → assembled package.
- `wispy-animate`: behaviors → inspected previews → screen fits → package/import.

Install by adding this repository's `skills/wispy-layer` and
`skills/wispy-animate` directories to your agent's skill discovery paths. For
agents that require copying, copy both directories together and include `docs/`
at the same relative repository position: the Skills link to
`../../docs/layer-backends.md` and `../../docs/behaviors.md`. Point the agent at
the repository root and put `wispy.exe` on its executable search path. No personal
agent configuration belongs in this repository.

Invoke `wispy-layer` with an image and a sentence describing motion, then
`wispy-animate` on its package. Automatic discovery is supported by each
`SKILL.md`'s YAML `name` and `description`. A separately configured private layer
backend skill can supply the contract folder; Wispy itself ships `api` and
`manual` only. For API use, set `WISPY_IMAGE_API_KEY` in the agent process
environment; manual assembly, preview and crop fit work offline.

Try `wispy dev sample demo` for a procedural package with no external images.
Redraw always requires the documented compliance declarations. The Skills must
inspect previews, preserve watermarks/signatures, and obtain rights/consent
answers before recording those declarations.

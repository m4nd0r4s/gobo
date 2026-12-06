# Gobo

A statically typed, hot-reloadable scripting language embedded in Rust. A *gobo* is the stencil placed in front of a stage light to shape it.

Gobo is designed as **the scripting language of [Prism Studio](../prism-studio)**: behaviours, editor extensions, data validation and gameplay for an opinionated Bevy workflow. Its core has **no dependency on Bevy or Prism** and can be embedded in any Rust host; `bevy_gobo` adds the Bevy ECS binding.

> Status: **design** (2026-12-06). No code yet.

- **Proposal:** [docs/language-proposal.md](docs/language-proposal.md)
- **History:** it grew out of the *Ferrule* design ([v0.1](docs/history/ferrule-proposta.md), [review](docs/history/ferrule-review-v1.md), [v2](docs/history/ferrule-proposta-v2.md), in Portuguese).
- **Companion projects:** [Prism](../prism) (materials, compute, VFX and shader graph for Bevy) and [Prism Studio](../prism-studio) (the editor).
- **Roadmap:** in beads (`bd ready`, `bd list --type epic`).

License: MIT OR Apache-2.0.

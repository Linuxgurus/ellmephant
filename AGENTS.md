# Agent rules

## Code comments and docs

- Keep comments rare and brief. Terse; one line maximum.
- `//`, `/* */`, `///` and `//!` are all comments. Rustdoc headers and function docs are not an
  exception: do not add module essays, design rationale, or per-function doc blocks.
- Do not add comments while refactoring to "document an invariant" or explain a change. Put that
  in the commit message, PR body, or `ENGINEERING.md` instead.
- Delete a stale comment rather than updating it. Prefer self-explanatory names and types over
  comments; the signature is the enforcement.

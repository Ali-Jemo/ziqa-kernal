# Design: System Documentation Layout & Data Model

This document defines the schema, directories, and standard formatting conventions for the underlying system documentation.

## 1. Documentation Structure & Directory Mapping

Documentation files are split between high-level development docs (targeted at developers working on workflows or toolchains) and low-level kernel architecture specs:

| File / Directory | Target Audience | Primary Focus |
| ---------------- | --------------- | ------------- |
| `docs/` | Kernel Contributors | Development guidelines, toolchains, build environments |
| `conductor/docs/` | Subsystem Architects | System specifications, CPU target architectures, FFI interfaces, IPC protocols |

## 2. Formatting Standards

To ensure consistency, all system documentation MUST adhere to these rules:

1. **Header Hierarchy**: Start with `# File Title`, followed by `## Section`, and `### Subsection`.
2. **Diagrams**: Use Mermaid syntax blocks (` ```mermaid `) for flowcharts, maps, or sequence diagrams. Standard ASCII graphics may be used for simple registers or memory layouts.
3. **Cross-References**: Always use project-relative Markdown links (e.g., `[FFI Docs](FFI.md)`) instead of absolute filesystem paths.
4. **Code References**: Cite exact source paths (e.g., `src/arch/x86_64/gdt.rs`) next to structural summaries.

## 3. Version Control & Updates

- Documentation MUST be updated alongside any changes to the referenced source code.
- Outdated documents should be updated or removed; never left with mismatched struct descriptions.

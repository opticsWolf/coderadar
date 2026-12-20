# coderadar

Rust CLI, MCP server, and Python bindings for CodeRadar's live semantic code graph.

This crate builds:

- the standalone `coderadar` binary (`coderadar <command>` and `coderadar mcp serve`)
- the PyO3 extension and facade library over `core_indexer`

Most users should install a release binary from the GitHub releases page or the
`coderadar-rs` Python wheel. The crate is published to crates.io as `coderadar`,
with its engine dependency published as `core_indexer`.

## Links

- Repository: <https://github.com/opticsWolf/coderadar>
- Documentation: <https://opticswolf.github.io/coderadar/>
- License: MIT

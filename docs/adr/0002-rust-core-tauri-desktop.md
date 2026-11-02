# ADR 0002 — Rust core, Tauri desktop, SQLCipher on device
Date: 2026-11-02 · Status: accepted

Context: trust product; single-binary distribution; cryptography; cross-platform desktop from one core.
Decision: Rust workspace for core/door/ledger/cli; Tauri for desktop (macOS first); SQLCipher + sqlite-vec on device, Postgres on server behind a Store trait.
Consequences: slower early UI iteration than TypeScript; stronger security story, smaller footprint, one core for all platforms. Revisit only if Rust MCP SDK proves inadequate.

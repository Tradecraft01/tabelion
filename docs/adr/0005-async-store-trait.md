# ADR 0005 — `Store` trait is async
Date: 2026-11-02 · Status: accepted · Touches: NEVER-BREAK §6 (Store interface)

Context: SPEC-01 shipped a synchronous `Store` trait. The Postgres backend (tokio-postgres/sqlx) and sync (network I/O) are inherently async. The door runs on a tokio runtime (the MCP SDK uses one). With a sync trait, every async backend would have to block a runtime thread, or every caller would have to wrap calls itself.

Decision:
- Every `Store` method returns `impl Future<Output = Result<_, StoreError>> + Send`. This uses native return-position `impl Trait` in traits, with no `async-trait` boxing and no per-call allocation.
- `Store: Send + Sync`. Implementations may write `async fn`. The compiler checks that the futures are `Send`.
- `SqliteStore` wraps blocking rusqlite calls. The connection lives in `Arc<Mutex<Connection>>`, and each call runs on `tokio::task::spawn_blocking`. Outside a tokio runtime, the call runs inline on the current thread, so it never panics for lack of a runtime.
- `Vault` methods that touch the store are `async`. A test asserts that `Vault` futures are `Send`.

Consequences:
- `tabelion-core` depends on `tokio` (feature `rt` only).
- The trait is not dyn-compatible. Callers stay generic (`Vault<S: Store>`). If dynamic dispatch is ever needed, add a boxed adapter beside the trait; do not change the trait.
- Input slices are copied into the blocking task, which costs one copy of ciphertext per append.
- Measured cost: 10k-event rebuild is unchanged (126 ms release, 453 ms debug).

Migration path: SPEC-01 is unreleased, so there are no external implementers. The trait shape is frozen from here on. Any further change needs a new ADR.

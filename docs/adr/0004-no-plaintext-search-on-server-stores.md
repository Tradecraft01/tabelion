# ADR 0004 — Server-side stores never receive plaintext search text
Date: 2026-11-02 · Status: accepted · Touches: NEVER-BREAK §2 (plaintext never leaves the device), §6 (Store interface)

Context: SPEC-01's `Store` trait carries plaintext in exactly one place, the search index (`apply_index` upserts and the `search` query text). That is acceptable inside SQLCipher on the device. The same trait is implemented by `PostgresStore` for server deployments, which are untrusted for confidentiality (SECURITY.md T3/T6/T7). Without an explicit rule, a server backend could build a plaintext full-text index and silently break zero-knowledge.

Decision:
- A server-side store never receives plaintext search text.
- `PostgresStore` has a `KeyCustody`. The default, `ZeroKnowledge`, makes `search` and any `apply_index` containing an `Upsert` return `StoreError::Unsupported`. This is a refusal by design, distinct from `Unimplemented`.
- Only a node that holds the space key (`KeyCustody::HoldsSpaceKey`: self-hosted or hosted-EU with customer-held keys, ARCHITECTURE §8) may index and search plaintext. In that case the plaintext never leaves the customer's trust boundary.
- `Remove` index ops and `index_seq` bookkeeping carry no plaintext and stay allowed.

Consequences: in zero-knowledge deployments, search is device-side only. Encrypted or blind-index search is a possible future addition and needs its own ADR. Callers must treat `Unsupported` as final, not retry it. The shared store suite's search cases do not apply to zero-knowledge stores. Tests in `store/postgres.rs` pin the refusal.

Migration path: none needed, because no server store has shipped. Any future relaxation (e.g. blind indexes) must be a new ADR, and it must not send plaintext to a `ZeroKnowledge` node.

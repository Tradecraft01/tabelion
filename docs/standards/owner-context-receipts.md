# Owner-context receipts — profile draft (v0, 2026-11-04)

Scope: extensions to agent permission/action receipts (IETF AUDIT direction; cf. draft-izmaylov-agent-permission-receipts) for the case where the resource is an owner's personal or organisational *context* rather than a tool.

## Receipt types (to be mapped onto the base receipt envelope)
| Type | Issuer | Core fields | Why it is needed |
|---|---|---|---|
| `grant` | owner | agent, space, labels[], ops{read,write,act}, ttl, limits{rate,count,budget}, scope{standing,session} | Label scoping is absent from tool-centric drafts |
| `denial` | keeper (daemon) | agent, requested labels/op, reason code, grant_ref? | Records what was prevented, not only what happened |
| `decision` | owner | request_ref, outcome{approve,deny,narrow,once}, narrowed labels/ttl | The human side of the chain |
| `read` / `write` / `act` | keeper | agent, object_ids, labels touched (ids only), redaction_applied: bool | Existing action receipts, plus redaction marker |
| `erasure` | owner | object_id, method{tombstone,crypto-shred}, reason{owner,relabel,policy} | Proof of destruction with chain intact (GDPR Art. 17) |
| `delegation` | owner/admin | space, member, role, from→to | Family/team authority chain |
| `key_rotation` | keeper | new_pubkey | Already in ADR-0008; made explicit |

## Principles
- Receipts never carry content; ids, labels (as opaque ids), hashes, sizes only.
- Owner-issued receipts are signed by the owner's device key; keeper-issued by the keeper key; both chained in one per-space log.
- Verification is offline with public keys and, when available, the anchored head.

## Open questions for the list
- Label vocabulary: opaque ids vs. a small shared taxonomy for interoperability.
- Denial receipts and existence hiding: a denial must not reveal whether the object exists.
- Budget semantics across keepers.

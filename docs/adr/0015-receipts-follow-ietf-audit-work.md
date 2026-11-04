# ADR 0015 — Ledger export follows the IETF agent-receipt work; Tabelion publishes an owner-context profile
Date: 2026-11-04 · Status: proposed (touches NEVER-BREAK §3; internals unchanged)

## Context
A prior-art sweep (docs/PRIOR-ART.md) found that signed, hash-chained logs of agent actions are becoming a commodity and a standard: the IETF approved the AUDIT BoF (Agent Use of Delegation and Interaction Traceability) on 2026-10-08 for IETF 127; at least six individual drafts specify signed agent receipts; `draft-izmaylov-agent-permission-receipts` describes owner-signed permissions plus chained receipts with a reference implementation; CSA MCP guidance requires an immutable append-only audit log. A proprietary ledger format would read as lock-in and would not verify with the tools auditors, insurers and regulators will adopt.

None of these drafts addresses the owner's *context*: label scopes, denials, owner decisions, redaction, erasure, or delegation inside families and teams.

## Decision
1. **Internals unchanged.** The v1 ledger format (ADR-0008: numbered fields, canonical CBOR, SHA-256 chain, Ed25519) stays frozen.
2. **Export emits standards-shaped receipts.** `tabelion ledger export --format receipts` produces receipts aligned with the izmaylov/AUDIT direction: COSE_Sign1 or JWS signatures, RFC 8785 canonical JSON, chained hashes, signed tree heads. `tabelion-verify` accepts both formats. Tracks the AUDIT WG output as it stabilises.
3. **Tabelion publishes a profile** for owner-held context (`docs/standards/owner-context-receipts.md`): receipt types and fields for label-scoped grants, denials, owner decisions (approve/deny/narrow/once/revoke), redaction markers, crypto-shred/erasure receipts, and space/role delegation. Submitted to audit@ietf.org before IETF 127 (March 2027). Tabelion is the reference implementation.
4. **Anchoring.** v0.2: chain heads anchored with eIDAS qualified timestamps (EU) in addition to any transparency log the WG adopts.

## Consequences
- Interoperability and credibility with European institutions; a path to citation in the WG.
- Small engineering cost (export + verifier), no migration.
- We stay dependent on a standards process we do not control; mitigated by keeping internals ours and the profile ours.

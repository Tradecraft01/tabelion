# Security & Threat Model (v0.1 draft)

## Assets
A1 Memory and document plaintext · A2 Keys (master, space, object, signing) · A3 Grants (who may see what) · A4 Ledger integrity · A5 Metadata (labels, counts, timing)

## Trust boundaries
- Device (trusted when unlocked) · Door process · AI clients/agents (untrusted; bounded by grants) · Sync relay (untrusted for confidentiality; trusted for availability only) · Tabelion the company (untrusted for confidentiality by design)

## Adversaries
T1 Over-reaching agent (reads beyond task, exfiltrates) · T2 Malicious MCP client impersonating a granted agent · T3 Compromised relay / hosting provider · T4 Compromised or stolen device, locked · T5 Compromised device, unlocked (out of scope for confidentiality; ledger still tamper-evident) · T6 Tabelion insider · T7 Legal compulsion against Tabelion · T8 Owner attempting to rewrite history (relevant for audit use)

## Controls
- T1: default deny; label scoping; limits (rate/count/budget); redaction; every read logged.
- T2: agent identity bound to key / OAuth client; grants tied to identity; prompt on first connect.
- T3/T6/T7: zero-knowledge relay — ciphertext only; keys never leave devices; nothing to hand over.
- T4: SQLCipher at rest; master key in keychain / Argon2id; auto-lock.
- T8: hash chain + signatures; optional anchoring of chain head (v1.5) so even the owner cannot backdate.
- A5: metadata minimization; observability without content.

## Out of scope (v0.1)
Unlocked-device malware; side channels; formal verification. Documented, not mitigated.

## Review
External cryptography review required before any paid tier. Findings published.

## Reporting
security@ (to be set up). Coordinated disclosure, 90 days.

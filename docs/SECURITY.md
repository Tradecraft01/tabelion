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

## Known limitations (v0.1)
- **Forget and disk remnants.** `forget` crypto-shreds a memory: its object key is deleted from the key store, the snapshot is rewritten, and SQLite overwrites the freed pages (`secure_delete`, WAL checkpoint).
  - What this does not cover: SSD wear-levelling, filesystem snapshots (APFS/Time Machine, btrfs/ZFS), and backups made before the forget can still hold old database pages.
  - Those pages are SQLCipher-encrypted. But anyone holding such a copy *and* the master key (passphrase or recovery code) could recover the wrapped object key and read the forgotten memory.
  - In v0.1, forget is reliable against anyone who gets the current device state after the forget. It is not reliable against older copies of the disk.
  - Mitigation planned for v0.2: key epochs (see ROADMAP).
- **Retained key files.** Changing the passphrase rewrites the key file. A copy of the *old* key file still opens with the old passphrase, so delete old copies (backups, sync folders).
- **Door unlock.** `tabelion door` reads the passphrase from `TABELION_PASSPHRASE`, which ends up in the MCP client's config file. Until the keychain provider ships (macOS Keychain / Secure Enclave), protect that file like the passphrase itself.
- **Write-after-respond window.** A door response is sent before its ledger entry commits (NEVER-BREAK §3). A crash in between loses that entry; the window is one writer batch. Failed writes close the door.
- **Rate limits restart.** Per-minute rate windows are in memory; call counts persist.
- **Legacy data.** Memories written before schema v2 (SPEC-01 development builds) are not sealed per object and cannot be crypto-shredded.

## Out of scope (v0.1)
Unlocked-device malware; side channels; formal verification. Documented, not mitigated.

## Review
External cryptography review required before any paid tier. Findings published.

## Reporting
security@ (to be set up). Coordinated disclosure, 90 days.

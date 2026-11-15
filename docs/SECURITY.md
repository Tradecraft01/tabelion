# Security & Threat Model (v0.1 draft)

## Assets
A1 Memory and document plaintext · A2 Keys (master, space, object, signing) · A3 Grants (who may see what) · A4 Ledger integrity · A5 Metadata (labels, counts, timing)

## Trust boundaries
- Device (trusted when unlocked) · Door process · AI clients/agents (untrusted; bounded by grants) · Sync relay (untrusted for confidentiality; trusted for availability only) · Tabelion the company (untrusted for confidentiality by design)

## Adversaries
T1 Over-reaching agent (reads beyond task, exfiltrates) · T2 Malicious MCP client impersonating a granted agent · T3 Compromised relay / hosting provider · T4 Compromised or stolen device, locked · T5 Compromised device, unlocked (out of scope for confidentiality; ledger still tamper-evident) · T6 Tabelion insider · T7 Legal compulsion against Tabelion · T8 Owner attempting to rewrite history (relevant for audit use)

## Controls
- T1: default deny; label scoping; limits (rate/count/budget); redaction; every read logged; existence hiding: a not-found object and a not-granted object get the identical response (`not_in_scope`), so an agent cannot probe what exists outside its grant; agent `forget` of anything it did not create under its current grant is only a proposal for owner review.
- T2: agent identity bound to key / OAuth client; grants tied to identity; prompt on first connect.
  - Agent keys are identities, not credentials: stealing one yields only that agent's current grants (nothing else is unlocked), and revocation = remove the agent. Keys stay in each client's config by decision (2026-11-02).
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
- **Door unlock.** On macOS the door takes the master key from the login Keychain (service `tabelion`, account = vault id), so no passphrase sits in client configs. Any process that can run the `tabelion` binary as the user while the Keychain is unlocked can obtain it (T5 territory). On Linux/CI the documented fallback `TABELION_PASSPHRASE` puts the passphrase in the process environment; it prints a warning. Secure Enclave binding is later work.
- **Agent keys in client configs.** Each MCP client's config holds its agent key. It identifies the client only; anyone who reads that file can act as that agent within its grants until the agent is removed.
- **Write-after-respond window.** A door response is sent before its ledger entry commits (NEVER-BREAK §3). A crash in between loses that entry; the window is one writer batch. Failed writes close the door.
- **The owner channel trusts any process running as the user (v0.1).** Doors, the CLI and the app reach the single writer over `~/.tabelion/door.sock` (0600 inside a 0700 home; the daemon tightens an open home its user owns and refuses one with anything owned by another user). Door connections must present an agent key, but the `owner` and `app` roles need nothing beyond access to the socket. Any process running as the user can therefore remember, forget, grant, revoke and approve, just as it could already read the Keychain item or run `tabelion` (T5). Planned for v0.2: a peer-credential check on the socket and a per-app token issued by the tray app (ROADMAP).
- **Daemon crash.** Committed ledger batches are intact (SQLite rolls back a partial transaction; tested with `kill -9`); entries enqueued but not committed are lost (the write-after-respond window). Clients keep their session: in-flight calls are refused with `daemon_restarted` and recorded by the next daemon. A restart ends every "allow once" grant.
- **Rejection fingerprints.** Rejecting a proposed memory keeps `HMAC(space-derived key, normalized text)` so imports can skip it (ADR-0013). Without the space key it reveals nothing; with it (an unlocked device, T5) it confirms whether a guessed sentence was rejected. `tabelion review clear-rejected` deletes all of them.
- **Attribution decisions use an unkeyed hash (decision, 2026-11-10).** When the owner decides whose an imported conversation is, the decision is stored under `SHA-256("tabelion/v1/attribution\0" ‖ origin)`, and the ledger's `AttributionSet` entry carries the same hash plus the tag (`me`, `other`, `roleplay`), never the name given for another person (that is sealed with the space key in the KeyStore record) (ADR-0016 §5, ADR-0018). The hash is not keyed, unlike rejection fingerprints, because:
  - the origins are conversation UUIDs: 122 random bits, unguessable, and not personal content (rejection fingerprints are keyed because they hash *text*, which can be guessed);
  - the only ways to link a hash to its conversation are holding the export (the owner's own file, which holds the conversation itself) or the device's projection, which an attacker on an unlocked device (T5) already reads;
  - a keyed hash would need a new derivation in the frozen key hierarchy (NEVER-BREAK §2), and the ledger, which is meant to be verified without keys, must still be able to show *that* a decision was made.

  What it reveals to someone holding the ledger export: that some import origin was decided, when, and as which tag. It does not reveal which conversation it was, what the conversation said, or whose it is. If an origin format ever stops being random (e.g. a vendor uses sequential ids), the next version adds a keyed variant under a new derivation (ADR-0018).
- **Blocking approval and existence (ADR-0019, ADR-0021) — accepted for v0.1, revisit before Teams.** An unlabelled search that the agent's grants can't answer gets a prompt (and waits) when some memory matches its words, and an immediate answer (a refusal without a grant, an empty result with one) when none does. So a registered agent can tell that *something matched*, never what or which label.
  - Why acceptable in v0.1 (decision 2026-11-10): registered agents are installed by the owner, on the owner's machine, with a key only the owner can issue; every attempt is in the signed record; each prompt is the owner's to deny; one pending request per agent.
  - **Revisit before Teams**, where agents are not all owner-installed. Mitigation then: prompt on **every** ungranted unlabelled search, match or not (no difference to observe), with a per-agent rate limit on prompts so this can't flood the owner.
- **Contact details inside `contact` (ADR-0020).** By default an agent granted `contact` sees the emails and phone numbers in memories labelled only with non-protected labels in `shown_in` (default `contact`). Protected labels keep identifiers redacted unless `pii` is granted; IBANs and flagged strings stay redacted. Settings turns it off per label.
- **Channel markers are self-declared.** Owner ledger entries for lock, unlock and revoke carry `via-app` or `via-cli` (ADR-0018). An owner connection says which it is in its `hello`, so the marker records where the action came from for the owner's own review. It is not proof: any process of the user can claim either (the owner-channel limitation above).
- **`review clear-rejected` is all-or-nothing.** The fingerprints hold no text, so individual rejections can't be listed or un-rejected one by one; clearing lets every rejected text be proposed again on the next import.
- **Fingerprints across key generations.** A fingerprint is keyed by the space-key generation current when the text was rejected. A device that never held that generation (e.g. a member added later without history, ADR-0006) can't match it, so an import there may propose the text again. Resolved with the sync / key-epoch work in v0.2 (ROADMAP).
- **The app holds the master key while unlocked.** It opens the store read-only for its screens and zeroizes the key on lock; writes go to the daemon. Locking (menu, idle, sleep, screen lock, `tabelion lock`) makes the daemon refuse every door call with `locked`, recorded; the lock and unlock themselves are owner ledger entries (ADR-0014). The lock guards against agents acting while the owner is away, not against other processes of the same user: they can send `unlock` over the owner channel (limitation above). Idle time is the OS's keyboard/mouse idle on macOS; elsewhere it is time since the app was last used. With the app closed the daemon applies the same auto-lock (recorded as `Locked` by `System`), but only while it runs, and it can't see a sleep that happened while it wasn't running. On a fresh start it checks before serving anything. `TABELION_NO_AUTO_LOCK` turns this off (tests and headless runners, whose input-idle time is unbounded).
- **Short socket path for deep homes.** When `<home>/door.sock` is too long for a socket, the daemon binds under `$TMPDIR` (or `/tmp`) in a per-home directory that it creates 0700 and refuses to use if another user owns it or it is open to others. The home keeps a symlink to it, and clients follow that symlink.
- **Unlocking the app needs no extra check by default.** With the Keychain item present, the app (and the door) unlock on their own while the user's login Keychain is unlocked. An optional setting, off by default (Settings → Start: "Ask for my Mac password or Touch ID to unlock"), makes the app ask macOS LocalAuthentication (Touch ID, Apple Watch or the account password) before it unlocks from the Keychain or the environment; typing the passphrase needs no extra check. The setting does not change the Keychain item or the door's own unlock: a process running as the user can still run `tabelion` (T5, above).
- **Keychain reads.** Each process opens the Keychain item at most once and keeps the key in memory, zeroized before exit. `doctor` and `keychain status` learn whether the item exists and whether this binary is trusted without reading the secret through a prompt.
- **Prompt click-through.** The approval prompt opens on top of other windows. Its buttons ignore clicks for 700 ms after it appears or regains focus, nothing is pre-selected, and Enter does nothing, so a click or keystroke meant for another window can't approve.
- **Agent text in the app.** Agent names, reasons and memory text are inserted as text nodes only (never HTML); the webview's CSP allows only the app's own scripts and styles.
- **Agent text on the owner's terminal.** Grant-request reasons and memory text come from agents; the CLI replaces control characters (terminal escape sequences) before printing them.
- **Rate limits restart.** Per-minute rate windows are in memory; call counts persist.
- **Legacy data.** Memories written before schema v2 (SPEC-01 development builds) are not sealed per object and cannot be crypto-shredded.

## Out of scope (v0.1)
Unlocked-device malware; side channels; formal verification. Documented, not mitigated.

## Review
External cryptography review required before any paid tier. Findings published.

## Reporting
security@ (to be set up). Coordinated disclosure, 90 days.

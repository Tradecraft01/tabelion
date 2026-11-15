# ADR 0027 — Install and first run never ask for an admin password; no `sfltool`
Date: 2026-11-15 · Status: accepted (owner's decision) · Touches: NEVER-BREAK §13 (new). No event-schema, ledger, envelope or `tabelion.v1` change.

## Context
While looking for a way to tell whether the owner had turned Tabelion off under "Allow in the Background", `sfltool dumpbtm` was run from a terminal on the owner's Mac. It asks for an admin password, and the owner got repeated prompts. Nothing in the product called it, but nothing forbade it either.

## Decision
1. Nothing in the product (app, CLI, daemon, door, installers), in the tests or in the acceptance scripts may trigger an administrator-password prompt, or call `sfltool` in any form.
2. Anything that would need elevation to read or change system state is either done some other way that needs none, or not done: the app tells the owner where to look instead.
3. Tests and acceptance scripts are covered as much as shipped code: they run on the owner's Mac.

## Consequences
- Whether "Allow in the Background" is off for Tabelion is not shown (ACCEPTANCE.md lists it as a known gap).
- Reviews reject any `sfltool`, `sudo`, `osascript … with administrator privileges` or `AuthorizationExecuteWithPrivileges` call.

## Migration path
None: nothing shipped did either.

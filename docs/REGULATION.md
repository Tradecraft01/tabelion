# Regulatory mapping (EU) — draft for legal review

How Tabelion relates to EU instruments. Claims are deliberately narrow; "supports" ≠ "guarantees compliance". Owner review: Iker (lawyer) to correct and sign off each row.

| Instrument | Provision | What Tabelion does | What it does not claim |
|---|---|---|---|
| GDPR | Art. 15 (access), Art. 20 (portability) | Full export of the owner's context in Markdown/JSON; import from labs' exports | Does not act as the labs' controller or exercise rights on the user's behalf |
| GDPR | Art. 17 (erasure) | Crypto-shred of a memory's key on forget; erasure receipt in the record | Disk remnants/backups (see SECURITY known limitations) |
| GDPR | Art. 30 (records of processing), Art. 5(1)(c) minimisation | Per-space record of every agent read/write/denial; default-deny label scopes | Not a controller's Art. 30 register |
| AI Act | Art. 12, 19 (automatic logging, retention) | Append-only signed record of agent interactions, verifiable offline, export in IETF-aligned receipts | Tabelion is not a high-risk system provider; the record supports deployers' obligations |
| AI Act | Art. 50 (transparency) | Record shows which agent acted, when, on what | — |
| Data Act (2023/2854) | Access to user-generated data; switching; anti-lock-in | Cross-vendor context layer; export; model-agnostic door | — |
| eIDAS 2.0 / EUDI Wallet | Qualified timestamps/seals; wallet identity | v0.2: anchor chain heads with qualified timestamps; roadmap: wallet as owner identity for grants | Not a qualified trust service |
| NIS2 | Access control, supply-chain risk, audit trails (essential/important entities) | Teams: scoped agent access, company-wide record, self-hosted/EU-hosted | — |
| EDPB Opinion 28/2024 (AI models) | Minimisation, purpose limitation, legitimate interest | Scoped grants = minimisation by construction; purpose stated in grant reason | — |
| EHDS | Citizen control over health data access; access logs | `health` label handling mirrors EHDS access-log expectations | Not an EHDS participant |

## Early-adopter opportunities (Q1 2027)
- AESIA regulatory sandbox (Spain, AI Act Art. 57): apply with the record + consent layer as a user-side logging tool.
- EUDI Wallet large-scale pilots: "owner identity for AI context grants" use case.
- IETF AUDIT WG: owner-context receipts profile (docs/standards/).

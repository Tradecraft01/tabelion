//! Shared builders for the SPEC-03 acceptance tests.
#![allow(dead_code)]

use tabelion_ledger::*;

pub fn signer() -> Ed25519Signer {
    Ed25519Signer::from_seed([0x42; 32]).expect("signer")
}

pub fn drafts(n: usize) -> Vec<Draft> {
    let ops = [
        Op::ContextSearched,
        Op::MemoryProposed,
        Op::ActionLogged,
        Op::AccessDenied,
        Op::Other(4000),
    ];
    (0..n)
        .map(|i| {
            let b = (i % 251) as u8;
            Draft {
                ts: 1_793_577_600_000 + i as i64,
                actor: ActorId {
                    kind: if i % 3 == 0 {
                        ActorKind::Member
                    } else {
                        ActorKind::Agent
                    },
                    id: [b; 16],
                },
                op: ops[i % ops.len()],
                object_ids: (0..(i % 3))
                    .map(|k| [b.wrapping_add(k as u8); 16])
                    .collect(),
                content_hash: [b; 32],
            }
        })
        .collect()
}

pub fn build(n: usize) -> Chain {
    let s = signer();
    let mut c = Chain::new([0x5a; 16], 1_793_577_600_000, &s).expect("genesis");
    c.record_batch(&s, drafts(n)).expect("batch");
    c
}

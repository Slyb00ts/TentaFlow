// ===== File: speculation/tests.rs - unit + property tests for the speculation framework =====

use super::ngram::NgramProposer;
use super::{
    verify_greedy, DraftTree, Proposer, ProposerKind, SeqContext, SpeculationCoordinator,
    SpeculativeConfig,
};

fn proposal_tokens(proposal: forge_types::Result<DraftTree>) -> Vec<u32> {
    proposal
        .expect("proposer powinien zwrócić szkic")
        .linear_tokens()
        .expect("szkic powinien być liniowy")
}

/// Small deterministic PRNG (splitmix-style) so property tests need no deps.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn verify_greedy_prefix_lengths() {
    assert_eq!(verify_greedy(&[], &[]), 0);
    assert_eq!(verify_greedy(&[1, 2, 3], &[1, 2, 3]), 3);
    assert_eq!(verify_greedy(&[1, 2, 3], &[1, 9, 3]), 1);
    assert_eq!(verify_greedy(&[1, 2, 3], &[9, 2, 3]), 0);
    assert_eq!(verify_greedy(&[1, 2, 3], &[1, 2]), 2);
    assert_eq!(verify_greedy(&[1, 2], &[1, 2, 3, 4]), 2);
}

#[test]
fn coordinator_builds_ngram_and_rejects_unimplemented_proposers() {
    let coordinator = SpeculationCoordinator::new(
        SpeculativeConfig::ngram(8).expect("budżet powinien być poprawny"),
    )
    .expect("n-gram powinien być obsługiwany");
    assert!(coordinator
        .new_state(&[1, 2, 3])
        .expect("stan powinien powstać")
        .is_some());

    for kind in [
        ProposerKind::DraftModel,
        ProposerKind::Eagle,
        ProposerKind::DFlash,
        ProposerKind::DSpark,
    ] {
        let error = SpeculationCoordinator::new(
            SpeculativeConfig::chain(vec![kind, ProposerKind::Ngram], 8)
                .expect("łańcuch powinien być poprawny"),
        )
        .err()
        .expect("niezaimplementowany proposer powinien zwrócić błąd");
        assert!(matches!(error, forge_types::ForgeError::Unsupported(_)));
    }
}

#[test]
fn property_ngram_proposals_always_match_a_recurrence() {
    for seed in 0..5u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e3779b97f4a7c15).wrapping_add(1));
        let mut p = NgramProposer::new();
        for step in 0..2000u32 {
            p.observe(rng.below(8) as u32);
            if step % 16 != 0 {
                continue;
            }
            let budget = 1 + rng.below(8) as usize;
            let history: Vec<u32> = p.observed().to_vec();
            let draft = proposal_tokens(p.propose(&SeqContext::new(&history), budget));
            assert!(draft.len() <= budget);
            if draft.is_empty() {
                continue;
            }
            // Invariant: the draft is copied verbatim from an earlier point
            // in observed history whose preceding token matches the context
            // tail (the matched gram always ends with the last ctx token).
            let last = *history.last().expect("history is non-empty");
            let found = (1..history.len()).any(|pos| {
                history[pos - 1] == last
                    && pos + draft.len() <= history.len()
                    && history[pos..pos + draft.len()] == draft[..]
            });
            assert!(found, "seed {seed} step {step}: draft is not a recurrence");
        }
    }
}

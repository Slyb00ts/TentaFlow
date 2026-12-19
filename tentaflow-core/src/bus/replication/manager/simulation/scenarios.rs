// Directed runs: the order of events a review found, which random seeds come to
// once in many thousands. The seed still draws every delay, so each scenario
// runs over a few dozen of them, and a run that went another way - a link too
// slow, another copy elected - counts for nothing but the invariants.

use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;

use super::{
    chance, leave, open_stores, publish, read_log, reorder, roll, run_seed, scratch, Instant, Node,
    Run, Scenario,
};

const A: usize = 0;
const B: usize = 1;
const C: usize = 2;

impl Run {
    /// Waits for `done`, looking every millisecond: what follows has to come in
    /// the middle of something.
    async fn until(&self, seconds: u64, done: impl Fn() -> bool) -> Option<()> {
        let until = Instant::now() + Duration::from_secs(seconds);
        while !done() {
            if Instant::now() >= until {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
            if !self.look() {
                return None;
            }
        }
        Some(())
    }

    async fn wait(&self, ms: u64) -> Option<()> {
        self.pass(Duration::from_millis(ms), || false)
            .await
            .then_some(())
    }

    fn end(&self, node: usize) -> u64 {
        self.world
            .node(node)
            .map_or(0, |node| node.partition.log_end_offset())
    }

    /// The epoch `node` leads at, by its own account; 0 when it does not.
    fn leads(&self, node: usize) -> u32 {
        self.leading(|leader| leader == node)
    }

    fn leading(&self, which: impl Fn(usize) -> bool) -> u32 {
        self.world
            .leaders()
            .iter()
            .filter(|(leader, _)| which(leader.process.node))
            .map(|(_, epoch)| *epoch)
            .max()
            .unwrap_or(0)
    }

    fn heal(&self, a: usize, b: usize) {
        let names = &self.world.names;
        self.world
            .note(format!("{}-{} is healed", names[a], names[b]));
        self.world.net.heal(a, b);
        self.world.net.heal(b, a);
    }

    async fn write(&self, node: usize, patience_ms: u64) -> Option<bool> {
        let write = publish(
            &self.world,
            self.world.node(node)?,
            Duration::from_millis(patience_ms),
        );
        Some(write.await.unwrap_or(false))
    }

    /// Node a leads, a write is safe, and every copy has it.
    async fn settled(&self) -> Option<()> {
        self.until(30, || self.leads(A) > 0).await?;
        self.written(A).await?;
        self.wait(3_000).await
    }

    async fn written(&self, node: usize) -> Option<()> {
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until {
            self.wait(200).await?;
            if self.write(node, 3_000).await? {
                return Some(());
            }
        }
        None
    }
}

/// X is acknowledged on a and b, and b has not heard that it is. Then b leads
/// with the vote of c, which lacks X, writes in its own term and loses c before
/// c has any of it, and a leads again in the same way. Back with a, b has one
/// record too many, above X, and nothing to say that X is safe. Cut back to
/// what b knows to be committed, X would be on a alone, and b, cut off from a
/// at that moment, would be elected by c without it.
async fn the_second_copy_of_a_write_comes_back(run: &Run, a_dies: bool) -> Option<()> {
    let world = &run.world;
    run.settled().await?;
    let before = run.end(A);
    (run.end(C) == before).then_some(())?;
    run.cut(A, C);
    run.cut(B, C);
    let x = publish(world, world.node(A)?, Duration::from_secs(3));
    run.until(2, || run.end(B) > before).await?;
    world.net.cut(A, B);
    run.until(60, || x.is_finished()).await?;
    x.await.unwrap_or(false).then_some(())?;
    world.net.cut(B, A);
    let with_x = run.end(B);
    (world.node(B)?.partition.committed_offset() < with_x).then_some(())?;

    run.heal(B, C);
    run.until(90, || run.leads(B) > 1).await?;
    let second = run.leads(B);
    // While it takes the first that b feeds it.
    run.crash_after(&*world.node(C)?, roll(2));
    run.until(5, || world.node(C).is_none()).await?;
    run.write(B, 200).await?;
    let with_its_own = run.end(B);
    (with_its_own > with_x).then_some(())?;
    run.isolate(B);
    world.start(C).await;
    run.wait(100).await?;
    (run.end(C) == before).then_some(())?;

    run.heal(A, C);
    run.until(90, || run.leads(A) > second).await?;
    let third = run.leads(A);
    run.cut(A, C);
    (run.end(C) == before).then_some(())?;

    run.heal(A, B);
    run.until(60, || run.end(B) < with_its_own).await?;
    if a_dies {
        world.crash(A, true);
    } else {
        run.cut(A, B);
        run.wait(50).await?;
    }
    run.heal(B, C);
    run.until(120, || run.leading(|leader| leader != A) > third)
        .await?;
    run.wait(2_000).await
}

/// Runs `scenario` over `count` seeds. None may break an invariant, and at
/// least `least` must get to the end of it.
fn play(scenario: Scenario, count: u64, least: u64) {
    let store_dir = tempfile::tempdir_in(scratch()).expect("a directory for the stores");
    let stores = open_stores(store_dir.path());
    let mut played = 0;
    let mut broken = Vec::new();
    for seed in 1..=count {
        let outcome = run_seed(seed, &stores, Some(scenario));
        played += u64::from(outcome.played);
        if let Some(what) = outcome.broken {
            if broken.is_empty() {
                eprintln!("===== seed {seed} =====\n{}", outcome.trace.join("\n"));
            }
            broken.push(format!("seed {seed}: {what}"));
        }
    }
    eprintln!("{played} of {count} seeds played to the end");
    assert!(
        broken.is_empty(),
        "{} of {count} seeds broke an invariant:\n{}",
        broken.len(),
        broken.join("\n")
    );
    assert!(
        played >= least,
        "only {played} of {count} seeds got to the end"
    );
}

#[test]
fn a_copy_back_from_a_term_nobody_heard_of_keeps_an_acknowledged_write() {
    play(
        |run| the_second_copy_of_a_write_comes_back(run, false).boxed_local(),
        60,
        1,
    );
}

#[test]
fn a_leader_that_dies_right_after_it_cut_a_copy_takes_no_write_with_it() {
    play(
        |run| the_second_copy_of_a_write_comes_back(run, true).boxed_local(),
        60,
        1,
    );
}

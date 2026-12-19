// Directed runs: the order of events a review found, which random seeds come to
// once in many thousands. The seed still draws every delay, so each scenario
// runs over a few dozen of them, and a run that went another way - a link too
// slow, another copy elected - counts for nothing but the invariants.

use std::time::Duration;

use futures::FutureExt;

use super::{
    leave, open_stores, publish, reorder, roll, run_seed, scratch, Instant, Run, Scenario,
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

    /// The leader a dies while c is taken out of the set, and c, which agreed
    /// to that like b, publishes the row without itself. Started again, b would
    /// do so only later. Returns the leaving of c, which still waits for a and b
    /// to know the row.
    async fn c_publishes_the_row_without_it(
        &self,
        held: &[usize],
    ) -> Option<tokio::task::JoinHandle<Option<bool>>> {
        let world = &self.world;
        world.ledger.hold(held);
        self.crash_after(&*world.node(A)?, roll(3));
        let left = leave(world, world.node(C)?, Duration::from_secs(60));
        self.until(30, || world.node(A).is_none()).await?;
        world.crash(B, true);
        self.wait(500 + roll(1_500)).await?;
        world.start(B).await;
        let author = || world.ledger.left_out_by(&world.names[C]);
        self.until(30, || author().is_some()).await?;
        (author() == Some(C)).then_some(left)
    }

    /// That, and then c goes, once a and b know the row.
    async fn c_goes_after_it_published_the_row(&self, held: &[usize]) -> Option<()> {
        let left = self.c_publishes_the_row_without_it(held).await?;
        self.world.start(A).await;
        self.until(70, || left.is_finished()).await?;
        (left.await.unwrap_or(None) == Some(true)).then_some(())?;
        self.c_is_gone();
        Some(())
    }

    fn c_is_gone(&self) {
        self.world.crash(C, true);
        self.world.gone.lock().insert(C);
    }

    /// Whether c may go, asked now.
    async fn c_may_go(&self, within: u64) -> Option<bool> {
        let world = &self.world;
        let asked = leave(world, world.node(C)?, Duration::from_secs(within));
        self.until(within + 30, || asked.is_finished()).await?;
        Some(asked.await.unwrap_or(None).is_some())
    }

    async fn stop_the_two_that_stay(&self) -> Option<()> {
        self.world.crash(A, true);
        self.world.crash(B, true);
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

/// The ledger of c is gone with it before it brought the row without c to
/// anyone: a and b have that one from c itself. They stop together, and are the
/// whole set.
async fn the_author_of_a_row_goes_with_its_ledger(run: &Run) -> Option<()> {
    let world = &run.world;
    run.settled().await?;
    run.c_goes_after_it_published_the_row(&[A, B]).await?;
    world.ledger.wipe(world, C);
    world.ledger.hold(&[]);
    run.stop_the_two_that_stay().await
}

/// c is cut off when it has just published the row, and restarts. It holds no
/// copy any more and is asked again whether it may go, while nobody else has the
/// row.
async fn the_author_of_a_row_restarts_before_it_goes(run: &Run) -> Option<()> {
    let world = &run.world;
    run.settled().await?;
    let left = run.c_publishes_the_row_without_it(&[A, B]).await?;
    run.isolate(C);
    world.crash(C, true);
    run.until(90, || left.is_finished()).await?;
    world.start(A).await;
    world.start(C).await;
    run.wait(1_000).await?;
    if !run.c_may_go(5).await? {
        run.reconnect(C);
        run.until(60, || run.leading(|leader| leader != C) > 0)
            .await?;
        run.c_may_go(30).await?.then_some(())?;
    }
    run.c_is_gone();
    world.ledger.wipe(world, C);
    world.ledger.hold(&[]);
    run.stop_the_two_that_stay().await
}

/// The ledger brings the row without c, and a and b refuse it: the last one of
/// a is stamped by a clock far ahead, which c had not seen.
async fn a_row_is_refused_for_its_clock(run: &Run) -> Option<()> {
    let world = &run.world;
    world.ledger.set_skew(A, 30_000);
    run.settled().await?;
    world.ledger.hold(&[C]);
    let order = ["a", "c", "b"].map(str::to_string).to_vec();
    let of_b = || world.ledger.row(B).map(|row| row.replicas);
    reorder(world, world.node(A)?, run.leads(A), order.clone());
    run.until(30, || of_b().as_ref() == Some(&order)).await?;
    run.c_goes_after_it_published_the_row(&[C]).await?;
    run.wait(5_000).await?;
    run.stop_the_two_that_stay().await
}

/// A write of the leader fails on its disk, which is well again at once. Taken
/// back, it is forgotten; `twice`, when that fails too, the log stops, and the
/// others take writes before anyone restarts the node.
async fn the_disk_of_the_leader_errs(run: &Run, twice: bool) -> Option<()> {
    let world = &run.world;
    run.settled().await?;
    let a = world.node(A)?;
    let first = run.leads(A);
    a.disk.fail_after(1, 1 + u64::from(twice));
    (!run.write(A, 1_000).await?).then_some(())?;
    (a.partition.has_stopped() == twice).then_some(())?;
    if !twice {
        return run.written(A).await;
    }
    let others = || run.leading(|leader| leader != A);
    run.until(30, || others() > first).await?;
    run.written(world.newest_leader()?.process.node).await
}

/// One step of cutting a former leader back fails. Its copy is out until a
/// restart, and holds up neither the writes nor, after that, anything else.
async fn the_disk_errs_in_a_cut(run: &Run) -> Option<()> {
    let world = &run.world;
    run.settled().await?;
    let a = world.node(A)?;
    let before = run.end(A);
    run.isolate(A);
    run.write(A, 200).await?;
    (run.end(A) > before).then_some(())?;
    run.until(90, || run.leading(|leader| leader != A) > 1)
        .await?;
    let second = run.leading(|leader| leader != A);
    run.reconnect(A);
    run.until(60, || a.partition.leader_epoch() >= second)
        .await?;
    (run.end(A) > before).then_some(())?;
    a.disk.fail_after(0, 1);
    run.until(10, || a.partition.has_stopped()).await?;
    run.written(world.newest_leader()?.process.node).await
}

const SEEDS: u64 = 60;
/// How many of them must get to the end of a scenario: more than half do, and
/// one that nobody plays any more would pass for ever.
const PLAYED: u64 = 20;

/// Runs `scenario` over `SEEDS` seeds. None may break an invariant.
fn play(scenario: Scenario) {
    let store_dir = tempfile::tempdir_in(scratch()).expect("a directory for the stores");
    let stores = open_stores(store_dir.path());
    let mut played = 0;
    let mut broken = Vec::new();
    for seed in 1..=SEEDS {
        let outcome = run_seed(seed, &stores, Some(scenario));
        played += u64::from(outcome.played);
        if let Some(what) = outcome.broken {
            if broken.is_empty() {
                eprintln!("===== seed {seed} =====\n{}", outcome.trace.join("\n"));
            }
            broken.push(format!("seed {seed}: {what}"));
        }
    }
    eprintln!("{played} of {SEEDS} seeds played to the end");
    assert!(
        broken.is_empty(),
        "{} of {SEEDS} seeds broke an invariant:\n{}",
        broken.len(),
        broken.join("\n")
    );
    assert!(
        played >= PLAYED,
        "only {played} of {SEEDS} seeds got to the end"
    );
}

#[test]
fn a_copy_back_from_a_term_nobody_heard_of_keeps_an_acknowledged_write() {
    play(|run| the_second_copy_of_a_write_comes_back(run, false).boxed_local());
}

#[test]
fn a_leader_that_dies_right_after_it_cut_a_copy_takes_no_write_with_it() {
    play(|run| the_second_copy_of_a_write_comes_back(run, true).boxed_local());
}

#[test]
fn the_copies_that_stay_go_on_without_the_ledger_of_the_one_that_left() {
    play(|run| the_author_of_a_row_goes_with_its_ledger(run).boxed_local());
}

#[test]
fn the_copies_that_stay_go_on_although_the_one_that_left_restarted_first() {
    play(|run| the_author_of_a_row_restarts_before_it_goes(run).boxed_local());
}

#[test]
fn the_copies_that_stay_go_on_by_a_row_their_ledgers_refused() {
    play(|run| a_row_is_refused_for_its_clock(run).boxed_local());
}

#[test]
fn a_leader_whose_log_a_disk_error_stopped_leaves_the_writes_to_the_others() {
    play(|run| the_disk_of_the_leader_errs(run, true).boxed_local());
}

#[test]
fn a_write_the_disk_refused_once_costs_nothing_else() {
    play(|run| the_disk_of_the_leader_errs(run, false).boxed_local());
}

#[test]
fn a_copy_whose_cut_the_disk_refused_is_back_after_a_restart() {
    play(|run| the_disk_errs_in_a_cut(run).boxed_local());
}

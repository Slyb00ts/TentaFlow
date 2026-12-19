// What a restart reads back of the epochs and promises of a partition: every
// record must read as the epoch it was written in, whatever a crash cut short,
// and a small file that is there but cannot be read must never pass for one
// that was never written.

use super::*;
use crate::batch::RecordInput;
use crate::test_support::temp_dir;

fn batch_at(offset: u64) -> Bytes {
    let mut b = crate::batch::BatchBuilder::new(offset, 1);
    b.push(RecordInput::new(Bytes::from(vec![0x11; 16]), 1_000))
        .unwrap();
    b.build().unwrap()
}

/// One batch per segment when `small`, so a cut crosses segments.
fn policy(small: bool) -> RollPolicy {
    RollPolicy {
        max_bytes: if small { 64 } else { 1 << 20 },
        ..RollPolicy::default()
    }
}

fn open(dir: &Path, small: bool) -> Partition {
    Partition::open(dir, policy(small), Durability::FsyncBatch, 8).unwrap()
}

/// Feeds one record per entry of `epochs`, as a follower of the leader of
/// `leader_epoch`.
fn feed(part: &Partition, leader_epoch: u32, epochs: &[u32]) {
    for &epoch in epochs {
        let at = part.log_end_offset();
        part.append_replicated(batch_at(at), at, leader_epoch, epoch)
            .unwrap();
    }
}

/// `dir` as a crash right now would leave it.
fn crashed(dir: &Path) -> PathBuf {
    let copy = temp_dir("epoch-crashed");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap();
        if name != ".lock" {
            std::fs::copy(&path, copy.join(name)).unwrap();
        }
    }
    copy
}

/// Every record of `part` reads as the epoch it was written in, `written` by
/// offset.
fn assert_epochs(part: &Partition, written: &[u32], what: &str) {
    let leo = part.log_end_offset();
    assert!(leo as usize <= written.len(), "{what}: log ends at {leo}");
    for offset in 0..leo {
        assert_eq!(
            part.epoch_at(offset),
            written[offset as usize],
            "{what}: the record at {offset} of {leo} reads as another epoch"
        );
    }
}

/// A group whose fsync failed: its record is off the disk before the table
/// stops naming its epoch. Left there whole, a crash would bring it back as a
/// record of the epoch before.
#[test]
fn the_records_of_a_failed_group_do_not_come_back_in_an_older_epoch() {
    let dir = temp_dir("epoch-failed-group");
    let part = open(&dir, false);
    feed(&part, 3, &[3, 3, 3]);
    part.inner
        .state
        .fail_next_group_fsync
        .store(true, Ordering::Release);
    assert!(part.append_replicated(batch_at(3), 3, 4, 4).is_err());

    let after = open(&crashed(&dir), false);
    assert_epochs(&after, &[3, 3, 3, 4], "after the failed group");
}

/// The same record, when what follows it at its offset is not another record
/// but the claim of the next leader.
#[test]
fn the_records_of_a_failed_group_do_not_come_back_under_a_later_claim() {
    let dir = temp_dir("epoch-failed-group-claim");
    let part = open(&dir, false);
    feed(&part, 3, &[3, 3, 3]);
    part.inner
        .state
        .fail_next_group_fsync
        .store(true, Ordering::Release);
    assert!(part.append_replicated(batch_at(3), 3, 3, 3).is_err());
    part.set_leader_epoch(5).unwrap();
    assert!(part.confirm_epoch(5, 3).unwrap());

    let after = open(&crashed(&dir), false);
    assert_epochs(&after, &[3, 3, 3, 3], "after the claim");
}

/// A group that rolled and then failed its fsync leaves the batches of the
/// segment it sealed on disk for good, so the table must go on naming their
/// epoch there.
#[test]
fn a_group_that_failed_past_a_roll_keeps_the_epochs_of_what_it_sealed() {
    let dir = temp_dir("epoch-straddled");
    let part = open(&dir, true);
    feed(&part, 3, &[3, 3]);
    part.open_leader_writes();

    // The writer waits in the hook of the first batch while two more queue up
    // behind it, which then land as one group.
    let (entered_tx, entered) = std_mpsc::channel::<()>();
    let (release, released) = std_mpsc::channel::<()>();
    let blocked = {
        let part = part.clone();
        std::thread::spawn(move || {
            part.append_batch_hooked(
                batch_at(0),
                Some(3),
                Box::new(move |_| {
                    entered_tx.send(()).unwrap();
                    released.recv().unwrap();
                }),
            )
        })
    };
    entered.recv().unwrap();
    part.inner
        .state
        .fail_next_group_fsync
        .store(true, Ordering::Release);
    let tx = part.inner.tx.as_ref().unwrap();
    let replies: Vec<_> = (0..2)
        .map(|_| {
            let (resp, reply) = oneshot::channel();
            tx.try_send(WriterCommand::Append {
                batch: batch_at(0),
                epoch: Some(4),
                on_assigned: None,
                resp,
            })
            .unwrap_or_else(|_| panic!("the queue has room"));
            reply
        })
        .collect();
    release.send(()).unwrap();
    blocked.join().unwrap().unwrap();
    for reply in replies {
        assert!(matches!(
            reply.blocking_recv().unwrap(),
            Err(BusError::FsyncFailed { .. })
        ));
    }
    assert!(matches!(
        part.append_batch(batch_at(0)),
        Err(BusError::PartitionPoisoned)
    ));
    assert_eq!(part.log_end_offset(), 3);
    drop(part);

    let reopened = open(&dir, true);
    assert_eq!(reopened.log_end_offset(), 4, "the sealed batch is durable");
    assert_epochs(&reopened, &[3, 3, 3, 4], "after the reopen");
}

/// A table that could not be trimmed to the recovered log on open is written
/// before the next record: the entry it still holds would name that record's
/// offset.
#[test]
fn an_entry_left_over_at_open_does_not_name_later_records() {
    let dir = temp_dir("epoch-trim-at-open");
    let part = open(&dir, false);
    feed(&part, 3, &[3, 3, 3, 3]);
    drop(part);
    // A crash took the last two records, after the entry of the next epoch
    // was written.
    let log = segment::log_path(&dir, 0);
    let half = std::fs::metadata(&log).unwrap().len() / 2;
    OpenOptions::new()
        .write(true)
        .open(&log)
        .unwrap()
        .set_len(half)
        .unwrap();
    std::fs::remove_file(crate::meta::meta_path(&dir)).unwrap();
    let left_over = read_epochs(&dir)
        .unwrap()
        .with_record(4, 4)
        .unwrap()
        .unwrap();
    write_epochs(&dir, &left_over).unwrap();

    // The write of the trimmed table fails while its temporary file cannot
    // be created.
    let tmp = dir.join("partition.epochs.tmp");
    std::fs::create_dir(&tmp).unwrap();
    let part = open(&dir, false);
    assert_eq!((part.log_epoch(), part.log_end_offset()), (3, 2));
    assert!(
        part.append_replicated(batch_at(2), 2, 5, 3).is_err(),
        "nothing lands on a table the disk contradicts"
    );
    std::fs::remove_dir(&tmp).unwrap();
    feed(&part, 5, &[3, 3, 3, 3]);

    assert_epochs(&open(&crashed(&dir), false), &[3; 6], "after a crash");
}

/// While a group is being written the log does not end where its records will,
/// so it does not rank by their epochs yet.
#[test]
fn a_log_does_not_rank_by_an_epoch_past_its_end() {
    let dir = temp_dir("epoch-rank");
    let part = open(&dir, false);
    feed(&part, 3, &[3, 3]);
    let ahead = part
        .inner
        .state
        .epochs
        .read()
        .with_record(4, 3)
        .unwrap()
        .unwrap();
    *part.inner.state.epochs.write() = ahead;
    assert_eq!(part.log_end(), (3, 2));
    assert_eq!(part.log_epoch(), 3);
}

/// `name` in a partition that holds acknowledged records: there and unreadable,
/// or there and damaged, it refuses the open; once it can be read again the
/// partition is what it was.
fn a_file_that_cannot_be_read_refuses_the_open(name: &str) {
    let dir = temp_dir("epoch-unreadable");
    let part = open(&dir, false);
    feed(&part, 7, &[3, 5]);
    part.set_committed_offset(2);
    part.set_leader_epoch(9).unwrap();
    drop(part);

    let path = dir.join(name);
    let bytes = std::fs::read(&path).unwrap();
    let refused = |what: &str| {
        let Err(e) = Partition::open(&dir, policy(false), Durability::FsyncBatch, 8) else {
            panic!("{name} {what}: the partition opened");
        };
        assert!(e.to_string().contains(name), "{name} {what}: {e}");
    };
    // A read error other than "not found", for root as well.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    refused("cannot be read");
    std::fs::remove_dir(&path).unwrap();
    for (what, damaged) in [
        ("is empty", Vec::new()),
        ("is cut short", bytes[..bytes.len() / 2].to_vec()),
        ("has a flipped byte", {
            let mut damaged = bytes.clone();
            damaged[12] ^= 1;
            damaged
        }),
    ] {
        std::fs::write(&path, damaged).unwrap();
        refused(what);
    }
    std::fs::write(&path, &bytes).unwrap();
    let part = open(&dir, false);
    assert_eq!(
        (part.log_end(), part.leader_epoch(), part.committed_offset()),
        ((5, 2), 9, 2)
    );
}

#[test]
fn an_unreadable_epoch_table_refuses_the_open() {
    a_file_that_cannot_be_read_refuses_the_open("partition.epochs");
}

#[test]
fn an_unreadable_meta_refuses_the_open() {
    a_file_that_cannot_be_read_refuses_the_open("partition.meta");
}

/// A partition from before either file existed, or never written to.
#[test]
fn a_partition_without_the_files_opens_as_before() {
    let dir = temp_dir("epoch-no-files");
    let part = open(&dir, false);
    for _ in 0..3 {
        part.append_batch(batch_at(0)).unwrap();
    }
    drop(part);
    for name in ["partition.epochs", "partition.meta"] {
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    let part = open(&dir, false);
    assert_eq!(
        (part.log_end(), part.leader_epoch(), part.high_watermark()),
        ((0, 3), 0, 3)
    );
}

/// The counter a leader numbers its shrinks from: a read that fails says so
/// and leaves the stored value alone.
#[cfg(unix)]
#[test]
fn an_unreadable_incarnation_counter_is_an_error_and_stays() {
    let dir = temp_dir("epoch-incarnation");
    let part = open(&dir, false);
    assert_eq!(part.next_incarnation(40).unwrap(), 40);
    let path = dir.join("leader-incarnation");
    let kept = dir.join("kept");
    std::fs::rename(&path, &kept).unwrap();
    // A link to itself: reading it fails, replacing it would not.
    std::os::unix::fs::symlink(&path, &path).unwrap();
    assert!(part.next_incarnation(10).is_err());
    std::fs::rename(&kept, &path).unwrap();
    assert_eq!(part.next_incarnation(10).unwrap(), 41);
}

/// A truncate asked for by a leader this partition has since moved past does
/// not cut, however late the writer gets to it.
#[test]
fn a_truncate_of_a_leader_since_replaced_does_not_cut() {
    let dir = temp_dir("epoch-stale-truncate");
    let part = open(&dir, false);
    feed(&part, 4, &[3, 4, 4]);
    part.set_leader_epoch(5).unwrap();
    assert!(matches!(
        part.truncate_to_offset_for_leader_authority(1, 4),
        Err(BusError::LeaderEpochStale { have: 5, got: 4 })
    ));
    assert_eq!(part.log_end(), (4, 3));
    assert_eq!(
        part.truncate_to_offset_for_leader_authority(1, 5).unwrap(),
        1
    );
    assert_eq!(part.log_end(), (3, 1));
}

#[cfg(feature = "crash-points")]
mod crash {
    use super::*;
    use crate::disk::SimulatedDisk;

    /// Cuts a log of two epochs back to where they meet, the disk stopping
    /// after every possible step, and reads the rest back: a record the crash
    /// left there still reads as the later epoch. Read as the earlier one, a
    /// leader whose last record is of that earlier epoch would take it for
    /// its own (`LogPosition::kept_end_in`).
    fn cut_stopped_after_every_step(small: bool) {
        let written = [3, 3, 3, 4, 4, 4, 4];
        let mut stopped_in_the_cut = 0;
        for steps in 0.. {
            let dir = temp_dir("epoch-cut");
            let part = open(&dir, small);
            feed(&part, 4, &written);
            let disk = SimulatedDisk::install(&dir);
            disk.stop_after(steps);
            let cut = part.truncate_to_offset_for_leader_authority(3, 4);
            let stopped = disk.is_stopped();
            disk.stop();
            drop(part);
            disk.remove();

            let after = open(&dir, small);
            let what = format!("small segments: {small}, stopped after step {steps}");
            assert_epochs(&after, &written, &what);
            let (epoch, leo) = after.log_end();
            assert!(
                epoch == 4 || leo == 3,
                "{what}: a log ending at {leo} ranks as epoch {epoch}"
            );
            if !stopped {
                assert_eq!((cut.unwrap(), leo), (3, 3), "{what}");
                break;
            }
            stopped_in_the_cut += 1;
        }
        assert!(stopped_in_the_cut >= 2, "the cut takes more than one step");
    }

    #[test]
    fn a_crash_inside_a_cut_leaves_every_record_its_epoch() {
        cut_stopped_after_every_step(false);
    }

    #[test]
    fn a_crash_inside_a_cut_over_segments_leaves_every_record_its_epoch() {
        cut_stopped_after_every_step(true);
    }

    /// The same for the first record of a new epoch over a log that ends in a
    /// claim of the epoch between.
    #[test]
    fn a_crash_inside_an_append_leaves_every_record_its_epoch() {
        for steps in 0.. {
            let dir = temp_dir("epoch-append");
            let part = open(&dir, false);
            feed(&part, 3, &[3, 3]);
            part.set_leader_epoch(4).unwrap();
            assert!(part.confirm_epoch(4, 2).unwrap());
            let disk = SimulatedDisk::install(&dir);
            disk.stop_after(steps);
            let landed = part.append_replicated(batch_at(2), 2, 5, 5).is_ok();
            let stopped = disk.is_stopped();
            disk.stop();
            drop(part);
            disk.remove();

            let after = open(&dir, false);
            let what = format!("stopped after step {steps}");
            assert_epochs(&after, &[3, 3, 5], &what);
            assert!(after.log_epoch() >= 4, "{what}: the claim is lost");
            if !stopped {
                assert!(landed && after.log_end() == (5, 3), "{what}");
                break;
            }
        }
    }

    /// The disk refuses one operation, or two in a row, at every place of an
    /// append that starts a new segment, and works again. The next append
    /// lands, unless the partition says that it has stopped: one that refuses
    /// every write and passes for a healthy one keeps its leader leading.
    #[test]
    fn a_passing_error_inside_an_append_never_blocks_the_next_one() {
        let (mut refused, mut stopped) = (0, 0);
        for failing in 1..=2 {
            for before in 0.. {
                let dir = temp_dir("epoch-passing-error");
                let part = open(&dir, true);
                feed(&part, 3, &[3, 3]);
                let disk = SimulatedDisk::install(&dir);
                disk.fail_after(before, failing);
                let first = part.append_replicated(batch_at(2), 2, 3, 3);
                let due = disk.error_is_due();
                disk.keep_running();
                let what = format!("{failing} refused after {before} more");
                let leo = part.log_end_offset();
                assert_eq!(leo, if first.is_ok() { 3 } else { 2 }, "{what}");
                let next = part.append_replicated(batch_at(leo), leo, 3, 3);
                assert_eq!(next.is_err(), part.has_stopped(), "{what}: {next:?}");
                refused += usize::from(first.is_err());
                stopped += usize::from(part.has_stopped());
                drop(part);
                disk.remove();

                let after = open(&dir, true);
                let end = after.log_end_offset();
                if next.is_ok() {
                    assert_eq!(end, leo + 1, "{what}");
                } else {
                    // It stopped because the refused record may still be there.
                    assert!(end == leo || end == leo + 1, "{what}: ends at {end}");
                }
                assert_epochs(&after, &[3; 4], &what);
                if !due {
                    break;
                }
            }
        }
        assert!(
            refused >= 4 && stopped >= 1,
            "{refused} refused, {stopped} stopped"
        );
    }

    /// A log that names a term its own partition does not recognize after a
    /// restart would let the leader of an earlier one write over it.
    #[test]
    fn a_term_the_disk_refused_is_stored_before_the_log_names_it() {
        let dir = temp_dir("epoch-claim-after-error");
        let part = open(&dir, false);
        feed(&part, 3, &[3, 3]);
        let disk = SimulatedDisk::install(&dir);
        disk.fail_after(0, 1);
        assert!(part.set_leader_epoch(4).is_err());
        assert!(part.confirm_epoch(4, 2).unwrap());
        disk.stop();
        drop(part);
        disk.remove();

        let after = open(&dir, false);
        assert_eq!((after.leader_epoch(), after.log_epoch()), (4, 4));
    }
}

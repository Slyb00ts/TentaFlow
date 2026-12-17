//! Quotas with reservations (plan §6.7). A quota counts the logical bytes of
//! every version (noncurrent ones and delete markers included) plus the parts
//! of incomplete multipart uploads, so versioning and abandoned uploads do not
//! get around it; `objects` counts versions. A write reserves its size before
//! the first body byte is read and keeps the reservation until its metadata
//! commit has updated the bucket's usage, so concurrent writes never overshoot.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaLimits {
    pub bytes: Option<u64>,
    pub objects: Option<u64>,
}

impl QuotaLimits {
    pub fn is_unlimited(&self) -> bool {
        self.bytes.is_none() && self.objects.is_none()
    }
}

/// One quota a write falls under: the bucket's own, its project's (the sum
/// of the project's buckets) or the instance's (all buckets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaScope {
    /// Stable id, e.g. `bucket:<name>`, `project:<id>`, `instance`.
    pub id: String,
    pub limits: QuotaLimits,
    /// Buckets whose usage counts toward the scope.
    pub buckets: Vec<String>,
}

/// Committed usage of one bucket, kept current by its database writer after
/// every commit, so a quota check reads it without a query.
#[derive(Debug, Default)]
pub struct Usage {
    pub bytes: AtomicU64,
    pub objects: AtomicU64,
}

impl Usage {
    pub fn get(&self) -> (u64, u64) {
        (
            self.bytes.load(Ordering::Acquire),
            self.objects.load(Ordering::Acquire),
        )
    }

    pub fn set(&self, bytes: u64, objects: u64) {
        self.bytes.store(bytes, Ordering::Release);
        self.objects.store(objects, Ordering::Release);
    }
}

/// Soft thresholds (percent of a limit) reported once when crossed upward.
pub const THRESHOLDS: [u8; 2] = [80, 90];

#[derive(Default)]
pub(crate) struct QuotaBook {
    reserved: HashMap<String, (u64, u64)>,
    /// Highest threshold reported per scope; lowered again when usage falls.
    levels: HashMap<String, u8>,
}

/// A threshold crossing to report to the platform.
#[derive(Debug, Clone)]
pub struct QuotaAlert {
    pub scope: QuotaScope,
    pub percent: u8,
    pub used_bytes: u64,
    pub used_objects: u64,
}

fn level(used: u64, limit: Option<u64>) -> u8 {
    let Some(limit) = limit.filter(|l| *l > 0) else {
        return 0;
    };
    let pct = used.saturating_mul(100) / limit;
    THRESHOLDS
        .iter()
        .copied()
        .filter(|t| pct >= u64::from(*t))
        .max()
        .unwrap_or(0)
}

/// A scope with the usage cells of its buckets.
pub(crate) struct Counted {
    pub scope: QuotaScope,
    pub cells: Vec<Arc<Usage>>,
}

impl QuotaBook {
    /// Checks `bytes` and `objects` more against every scope and reserves
    /// them in all, or in none. A zero amount is never refused (a Complete
    /// adds no bytes; it must not fail on a limit lowered since the parts).
    pub(crate) fn reserve(
        &mut self,
        counted: &[Counted],
        bytes: u64,
        objects: u64,
    ) -> Result<Vec<QuotaAlert>, String> {
        let mut totals = Vec::with_capacity(counted.len());
        for c in counted {
            let (ub, uo) = c.cells.iter().fold((0u64, 0u64), |(b, o), u| {
                let (x, y) = u.get();
                (b.saturating_add(x), o.saturating_add(y))
            });
            let (rb, ro) = self.reserved.get(&c.scope.id).copied().unwrap_or_default();
            let (tb, to) = (
                ub.saturating_add(rb).saturating_add(bytes),
                uo.saturating_add(ro).saturating_add(objects),
            );
            if let Some(l) = c.scope.limits.bytes.filter(|l| bytes > 0 && tb > *l) {
                return Err(format!(
                    "The {} quota of {l} bytes would be exceeded.",
                    c.scope.id
                ));
            }
            if let Some(l) = c.scope.limits.objects.filter(|l| objects > 0 && to > *l) {
                return Err(format!(
                    "The {} quota of {l} object versions would be exceeded.",
                    c.scope.id
                ));
            }
            totals.push((tb, to));
        }
        let mut alerts = Vec::new();
        for (c, (tb, to)) in counted.iter().zip(totals) {
            let r = self.reserved.entry(c.scope.id.clone()).or_default();
            r.0 += bytes;
            r.1 += objects;
            let now = level(tb, c.scope.limits.bytes).max(level(to, c.scope.limits.objects));
            let before = self.levels.entry(c.scope.id.clone()).or_default();
            if now > *before {
                alerts.push(QuotaAlert {
                    scope: c.scope.clone(),
                    percent: now,
                    used_bytes: tb,
                    used_objects: to,
                });
            }
            *before = now;
        }
        Ok(alerts)
    }

    fn release(&mut self, scope: &str, bytes: u64, objects: u64) {
        if let Some(r) = self.reserved.get_mut(scope) {
            r.0 = r.0.saturating_sub(bytes);
            r.1 = r.1.saturating_sub(objects);
            if *r == (0, 0) {
                self.reserved.remove(scope);
            }
        }
    }
}

/// A reservation; released when dropped (after the commit, or on failure).
pub struct QuotaHold {
    book: Option<Arc<Mutex<QuotaBook>>>,
    scopes: Vec<String>,
    bytes: u64,
    objects: u64,
}

impl QuotaHold {
    pub(crate) fn none() -> Self {
        Self {
            book: None,
            scopes: Vec::new(),
            bytes: 0,
            objects: 0,
        }
    }

    pub(crate) fn new(
        book: Arc<Mutex<QuotaBook>>,
        scopes: Vec<String>,
        bytes: u64,
        objects: u64,
    ) -> Self {
        Self {
            book: Some(book),
            scopes,
            bytes,
            objects,
        }
    }
}

impl Drop for QuotaHold {
    fn drop(&mut self) {
        if let Some(book) = &self.book {
            let mut b = book.lock();
            for s in &self.scopes {
                b.release(s, self.bytes, self.objects);
            }
        }
    }
}

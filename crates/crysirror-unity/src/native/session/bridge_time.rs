// SPDX-License-Identifier: MPL-2.0
//! Optional exclusive time inside the guest and Unity calls. A Unity call
//! may synchronously re-enter the VM. Do not charge that time twice.
use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Stats {
    covered: Duration,
    totals: HashMap<String, (Duration, usize, Duration)>,
}
thread_local! {
    static CURRENT: RefCell<Option<Stats>> = const { RefCell::new(None) };
}
fn enabled() -> bool {
    static FLAG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FLAG.get_or_init(|| {
        std::env::var_os("CRYSIRROR_UNITY_CALL_TIMING").as_deref()
            == Some(std::ffi::OsStr::new("1"))
    })
}

pub(crate) struct Report;
impl Report {
    pub(crate) fn begin() -> Option<Self> {
        if !enabled() {
            return None;
        }
        CURRENT.with_borrow_mut(|slot| {
            if slot.is_some() {
                return None;
            }
            *slot = Some(Stats::default());
            Some(Self)
        })
    }
    pub(crate) fn report(&self, frame: impl std::fmt::Debug, phase: &str) {
        CURRENT.with_borrow(|slot| {
            let Some(stats)=slot else{return;};
            let mut rows=stats.totals.iter().collect::<Vec<_>>();
            rows.sort_unstable_by_key(|(_,v)|std::cmp::Reverse(v.0));
            for (name,(total,count,worst)) in rows.into_iter().take(10){
                eprintln!("Unity bridge frame={frame:?} phase={phase} name={name} count={count} exclusive_us={} max_us={}",total.as_micros(),worst.as_micros());
            }
        });
    }
}
impl Drop for Report {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|s| *s = None);
    }
}
#[inline]
pub(crate) fn measure<T>(name: &str, run: impl FnOnce() -> T) -> T {
    if !enabled() {
        return run();
    }
    let Some(before) = CURRENT.with_borrow(|s| s.as_ref().map(|s| s.covered)) else {
        return run();
    };
    let start = Instant::now();
    let out = run();
    let elapsed = start.elapsed();
    CURRENT.with_borrow_mut(|slot| {
        let Some(s) = slot else {
            return;
        };
        let own = elapsed.saturating_sub(s.covered.saturating_sub(before));
        s.covered += own;
        let name = if name == "guest"
            || (name.starts_with("UnityEngine.")
                && name.len() < 192
                && !name.chars().any(char::is_control))
        {
            name
        } else {
            "other"
        };
        let row = match s.totals.get_mut(name) {
            Some(row) => row,
            None => s.totals.entry(name.to_owned()).or_default(),
        };
        row.0 += own;
        row.1 += 1;
        row.2 = row.2.max(own);
    });
    out
}

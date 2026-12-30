// SPDX-License-Identifier: MPL-2.0
//! Collapse hot, directly connected groups at a VM exit. Guest x64 runs in
//! one ISA mode. No guest calls are replaced and no instructions skipped.
use icicle_vm::cpu::{
    BlockKey,
    lifter::{BlockExit, BlockGroup, Target},
};
use icicle_vm::{Vm, VmExit};
use std::collections::{BTreeMap, BTreeSet};

const MAX_ENTRIES: usize = 384;
// Separate from the loop budget. Keep the speculative second tier small.
const MAX_TRACE_ENTRIES: usize = 64;
type Edges = BTreeMap<u64, Vec<u64>>;

const REPORT_CAPACITY: usize = 131_072;
const REPORT_TOP: usize = 32;

/// Counts the dispatch samples delivered by Icicle, not instructions or
/// internal iterations of a joined loop. No change to its sampling interval.
#[derive(Default)]
struct DispatchReport {
    counts: BTreeMap<u64, u64>,
    samples: u64,
    max_error: u64,
}

impl DispatchReport {
    fn add(&mut self, addr: u64, count: u64) {
        self.samples += count;
        if self.counts.len() == REPORT_CAPACITY && !self.counts.contains_key(&addr) {
            // Keep late hot addresses eligible even in an enormous trace.
            // Subtracting the median frees at least half the slots. Counts
            // remain lower bounds and no PC can lose more than max_error.
            let mut values = self.counts.values().copied().collect::<Vec<_>>();
            let cutoff = *values.select_nth_unstable(REPORT_CAPACITY / 2).1;
            self.counts.retain(|_, n| {
                *n = n.saturating_sub(cutoff);
                *n != 0
            });
            self.max_error += cutoff;
        }
        *self.counts.entry(addr).or_default() += count;
    }

    fn tail(&mut self, vm: &mut Vm) {
        // Inspect without draining: this must never trigger a join or change
        // which input would be available to the next normal update.
        for &pc in vm.jit.dispatch_samples().iter() {
            self.add(pc, 1);
        }
    }
}

#[derive(Default)]
pub(super) struct HotLoops {
    joined: BTreeSet<u64>,
    traces: bool,
    trace_entries: usize,
    workers: usize,
    report: Option<Box<DispatchReport>>,
}

/// Whole groups forming a small DAG ending in RET. This is not a prediction
/// of which arm is taken: both exits, all internal blocks and all public
/// entries go through normal Icicle translation, fuel checks and invalidation.
#[derive(Default)]
struct DirectTrace {
    entries: Vec<u64>,
    ids: Vec<usize>,
    ops: usize,
}

impl DirectTrace {
    fn collect(
        &mut self,
        vm: &Vm,
        groups: &BTreeMap<u64, &BlockGroup>,
        pc: u64,
    ) -> bool {
        if self.entries.contains(&pc) {
            return true; // A previously completed arm, e.g. a shared return.
        }
        let Some(group) = groups.get(&pc) else {
            return false;
        };
        if self.ids.contains(&group.blocks.0) || self.ids.len() + group.range().len() > 16 {
            return false; // Active ancestor (including a self loop), or too large.
        }
        let blocks = &vm.code.blocks[group.range()];
        self.ops += blocks.iter().map(|b| b.pcode.instructions.len()).sum::<usize>();
        if self.ops > 512 {
            return false;
        }
        self.ids.extend(group.range());
        let mut follow = |target| match target {
            Target::Internal(id) => group.range().contains(&id),
            Target::External(pcode::Value::Const(next, _)) => self.collect(vm, groups, next),
            _ => false,
        };
        for block in blocks {
            match block.exit {
                BlockExit::Return { .. } => {}
                BlockExit::Call { .. } => return false,
                BlockExit::Jump { target } => {
                    if !follow(target) {
                        return false;
                    }
                }
                BlockExit::Branch { target, fallthrough, .. } => {
                    // A conditional retry may point to a suffix of this same
                    // straight-line instruction stream. Leave that edge as
                    // an external dispatch, never jump into internal p-code.
                    // An arbitrary byte offset is not an instruction boundary.
                    let retry = matches!(target, Target::External(pcode::Value::Const(next, _))
                        if next > pc && !groups.contains_key(&next)
                            && blocks.iter().any(|b| b.pcode.offset_of(next).is_some()));
                    if (!retry && !follow(target)) || !follow(fallthrough) {
                        return false;
                    }
                }
            }
        }
        self.entries.push(pc);
        self.entries.len() <= 5
    }
}

fn reachable(edges: &Edges, start: u64) -> BTreeSet<u64> {
    let mut found = BTreeSet::new();
    let mut todo = vec![start];
    while let Some(addr) = todo.pop() {
        if found.insert(addr)
            && let Some(next) = edges.get(&addr)
        {
            todo.extend(next);
        }
    }
    found
}

impl HotLoops {
    pub(super) fn new(enabled: bool) -> Self {
        let workers = if enabled && cfg!(any(target_os = "macos", target_os = "linux")) {
            // The foreground CPU already occupies one logical processor.
            let available = std::thread::available_parallelism().map_or(1, usize::from);
            std::env::var("CRYSIRROR_GUEST_JIT_WORKERS")
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(available - 1)
                .min(available)
        } else {
            0
        };
        Self {
            workers,
            traces: enabled && std::env::var_os("CRYSIRROR_GUEST_HOT_TRACES").as_deref()
                == Some(std::ffi::OsStr::new("1")),
            report: (std::env::var_os("CRYSIRROR_GUEST_DISPATCH_REPORT").as_deref()
                == Some(std::ffi::OsStr::new("1")))
            .then(Box::default),
            ..Self::default()
        }
    }

    // Poll at a multiple of Icicle's own interrupt interval. A long-running
    // guest loop need not make an OS call to benefit from tier two. Respect
    // any tighter limit set by the caller. This is not a guest thread yield.
    pub(super) fn run(&mut self, vm: &mut Vm) -> VmExit {
        const QUANTUM: u64 = 4 << 20;
        loop {
            let split =
                self.workers != 0 && vm.icount_limit.saturating_sub(vm.cpu.icount()) > QUANTUM;
            let exit = if split { vm.step(QUANTUM) } else { vm.run() };
            if vm.jit.join_stats().1 != 0 {
                if let Err(error) = vm.jit.publish_joins() {
                    eprintln!("guest JIT background join failed: {error}");
                    self.stop_sampling(vm);
                }
            }
            if vm.jit.dispatch_samples().len() >= 512 {
                self.update(vm);
            }
            if !split || !matches!(exit, VmExit::InstructionLimit) {
                return exit;
            }
        }
    }

    pub(super) fn entries(&self) -> usize {
        self.joined.len()
    }

    pub(super) fn direct_entries(&self) -> usize {
        self.trace_entries
    }

    fn stop_sampling(&mut self, vm: &mut Vm) {
        if let Some(report) = &mut self.report {
            report.tail(vm);
        }
        vm.jit.sample_dispatches(false);
    }

    pub(super) fn reporting(&self) -> bool {
        self.report.is_some()
    }

    pub(super) fn finish_report(
        &mut self,
        vm: &mut Vm,
        mut out: impl std::io::Write,
    ) -> std::io::Result<()> {
        let Some(mut report) = self.report.take() else {
            return Ok(());
        };
        let tail = vm.jit.dispatch_samples().len();
        report.tail(vm);
        let mut top: Vec<_> = report.counts.into_iter().collect();
        let order = |&(pc, n): &(u64, u64)| (std::cmp::Reverse(n), pc);
        if top.len() > REPORT_TOP {
            top.select_nth_unstable_by_key(REPORT_TOP, order);
            top.truncate(REPORT_TOP);
        }
        top.sort_unstable_by_key(order);
        writeln!(
            out,
            "guest dispatch report: samples={} tail={tail} jit_hits={} max_error={} top={}",
            report.samples,
            vm.jit.jit_hit,
            report.max_error,
            top.len()
        )?;

        // A submission can still be pending, stale or invalidated. Only
        // count currently published aliases of the same native function.
        let entries = &vm.jit.entry_points;
        let mut sizes = BTreeMap::<usize, usize>::new();
        for &(pc, _) in &top {
            if let Some(&f) = entries.get(&pc) {
                sizes.insert(f as usize, 0);
            }
        }
        for &f in entries.values() {
            if let Some(n) = sizes.get_mut(&(f as usize)) {
                *n += 1;
            }
        }
        let isa_mode = vm.cpu.isa_mode() as u64;
        for (pc, samples) in top {
            let size = entries.get(&pc).map_or(0, |&f| sizes[&(f as usize)]);
            let blocks = vm
                .code
                .map
                .get(&BlockKey {
                    vaddr: pc,
                    isa_mode,
                })
                .and_then(|g| vm.code.blocks.get(g.range()))
                .unwrap_or_default();
            let exit = match blocks.last().map(|b| b.exit) {
                Some(BlockExit::Jump {
                    target: Target::External(pcode::Value::Const(..)),
                }) => "jump",
                Some(BlockExit::Jump {
                    target: Target::External(_),
                }) => "indirect_jump",
                Some(BlockExit::Jump {
                    target: Target::Internal(_),
                }) => "internal",
                Some(BlockExit::Jump {
                    target: Target::Invalid(..),
                }) => "invalid",
                Some(BlockExit::Branch { .. }) => "branch",
                Some(BlockExit::Call {
                    target: pcode::Value::Const(..),
                    ..
                }) => "call",
                Some(BlockExit::Call { .. }) => "indirect_call",
                Some(BlockExit::Return { .. }) => "return",
                None => "unknown",
            };
            let submitted = self.joined.contains(&pc);
            let joined = submitted && size > 1;
            writeln!(
                out,
                "guest dispatch: pc={pc:#x} samples={samples} submitted={submitted} joined={joined} group_entries={size} blocks={} exit={exit}",
                blocks.len()
            )?;
        }
        Ok(())
    }

    pub(super) fn update(&mut self, vm: &mut Vm) {
        let mut counts = BTreeMap::<_, usize>::new();
        for addr in vm.jit.dispatch_samples().drain(..) {
            *counts.entry(addr).or_default() += 1;
        }
        if let Some(report) = &mut self.report {
            for (&pc, &n) in &counts {
                report.add(pc, n as u64);
            }
        }
        let isa_mode = vm.cpu.isa_mode() as u64;
        let mut groups = BTreeMap::new();
        for (&addr, &n) in &counts {
            if n < 4 || self.joined.contains(&addr) || !vm.jit.entry_points.contains_key(&addr) {
                continue;
            }
            let Some(group) = vm.code.map.get(&BlockKey {
                vaddr: addr,
                isa_mode,
            }) else {
                continue;
            };
            let blocks = &vm.code.blocks[group.range()];
            if blocks[0].entry == Some(addr)
                && blocks[1..].iter().all(|b| b.entry.is_none())
                && blocks.iter().all(|b| !b.has_breakpoint())
            {
                groups.insert(addr, group);
            }
        }
        let (mut forward, mut reverse) = (Edges::new(), Edges::new());
        for (&addr, group) in &groups {
            let mut visit = |target| {
                if let Target::External(pcode::Value::Const(next, _)) = target
                    && next != addr
                    && groups.contains_key(&next)
                {
                    forward.entry(addr).or_default().push(next);
                    reverse.entry(next).or_default().push(addr);
                }
            };
            for block in &vm.code.blocks[group.range()] {
                match block.exit {
                    BlockExit::Jump { target } => visit(target),
                    BlockExit::Branch {
                        target,
                        fallthrough,
                        ..
                    } => {
                        visit(target);
                        visit(fallthrough);
                    }
                    BlockExit::Call { .. } | BlockExit::Return { .. } => {}
                }
            }
        }
        let mut seen = BTreeSet::new();
        let mut cycle_work = false;
        for &addr in forward.keys() {
            if seen.contains(&addr) || !reverse.contains_key(&addr) {
                continue;
            }
            // Only join complete strongly connected components, never a
            // one-way path. This also keeps independent loops disjoint.
            let cycle: Vec<_> = reachable(&forward, addr)
                .intersection(&reachable(&reverse, addr))
                .copied()
                .collect();
            seen.extend(cycle.iter().copied());
            if !(2..=32).contains(&cycle.len())
                || self.entries() - self.trace_entries + cycle.len() > MAX_ENTRIES
            {
                continue;
            }
            let ids: Vec<_> = cycle.iter().flat_map(|a| groups[a].range()).collect();
            if ids.len() > 64
                || ids
                    .iter()
                    .map(|&id| vm.code.blocks[id].pcode.instructions.len())
                    .sum::<usize>()
                    > 2048
            {
                continue;
            }
            // The original entries remain installed until finalization succeeds.
            cycle_work = true;
            let submission = if self.workers != 0 {
                vm.jit.queue_join(&vm.code.blocks, &ids, self.workers)
            } else {
                vm.jit.join_entries(&vm.code.blocks, &ids).map(|_| true)
            };
            match submission {
                Ok(true) => self.joined.extend(cycle),
                Ok(false) => break,
                Err(error) => {
                    eprintln!("guest JIT loop join failed: {error}");
                    self.stop_sampling(vm);
                    return;
                }
            }
        }
        if self.entries() - self.trace_entries >= MAX_ENTRIES {
            self.stop_sampling(vm);
        } else if self.traces && !cycle_work && vm.jit.join_stats().1 == 0
            && self.trace_entries + 2 <= MAX_TRACE_ENTRIES
        {
            // At most one group per idle update. Only consider hot roots;
            // do not consume a loop's exit tail or truncate a rejected DAG.
            let mut best = None;
            let mut score = 0;
            for &pc in forward.keys() {
                if reverse.contains_key(&pc) || counts[&pc] < 6 {
                    continue;
                }
                let mut trace = DirectTrace::default();
                if !trace.collect(vm, &groups, pc)
                    || self.trace_entries + trace.entries.len() > MAX_TRACE_ENTRIES
                {
                    continue;
                }
                let benefit = trace.entries.iter().filter(|&&a| a != pc)
                    .map(|a| counts[a].min(counts[&pc])).sum::<usize>();
                if benefit > score {
                    score = benefit;
                    best = Some(trace);
                }
            }
            let Some(trace) = best else { return };
            let submission = if self.workers != 0 {
                vm.jit.queue_join(&vm.code.blocks, &trace.ids, self.workers)
            } else {
                vm.jit.join_entries(&vm.code.blocks, &trace.ids).map(|_| true)
            };
            match submission {
                Ok(true) => {
                    self.trace_entries += trace.entries.len();
                    self.joined.extend(trace.entries);
                }
                Ok(false) => {}
                Err(error) => {
                    eprintln!("guest JIT trace join failed: {error}");
                    self.traces = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Files, Machine, Stat};
    use super::*;

    struct Empty;
    impl Files for Empty {
        fn read(&self, _: &str) -> Option<std::sync::Arc<Vec<u8>>> {
            None
        }
        fn stat(&self, _: &str) -> Option<Stat> {
            None
        }
    }

    // xor eax,eax; test r8d,r8d; je done
    // mov rax,rdx; retry: lea r9,[rax+1]; lock cmpxchg [rcx],r9; jne retry
    // done: ret
    // Distinct fast lookup slots for the function and the host return stub.
    const AT: u64 = 0x1_8000_4000;
    const CELL: u64 = 0x5_3000_0000;
    const TRACE: [u64; 3] = [AT, AT + 7, AT + 21];

    fn gated_increment() -> Machine {
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        m.hot_loops = HotLoops::default();
        m.map(AT, 4096).unwrap();
        m.map(CELL, 4096).unwrap();
        m.write(AT, &[
            0x31, 0xc0, 0x45, 0x85, 0xc0, 0x74, 14,
            0x48, 0x89, 0xd0, 0x4c, 0x8d, 0x48, 1,
            0xf0, 0x4c, 0x0f, 0xb1, 0x09, 0x75, 0xf5, 0xc3,
        ]).unwrap();
        m.executable(AT, 4096).unwrap();
        m.start().unwrap();
        m.w64(CELL, 41).unwrap();
        assert_eq!(m.call(AT, &[CELL, 41, 1]).unwrap(), 41);
        assert_eq!(m.r64(CELL).unwrap(), 42);
        m.vm.jit.dispatch_samples().clear();
        m
    }

    fn sample(m: &mut Machine, pcs: &[u64]) {
        for &pc in pcs {
            m.vm.jit.dispatch_samples().extend([pc; 8]);
        }
        m.hot_loops.update(&mut m.vm);
    }

    #[test]
    fn direct_trace_keeps_gate_retry_alternate_entry_and_invalidation() {
        let mut m = gated_increment();
        sample(&mut m, &TRACE);
        assert_eq!(m.hot_loops.entries(), 0); // opt-in only
        m.hot_loops.traces = true;
        sample(&mut m, &TRACE[..2]);
        assert_eq!(m.hot_loops.entries(), 0); // cold exit, no partial trace
        let before = m.vm.jit.jit_hit;
        assert_eq!(m.call(AT, &[CELL, 42, 1]).unwrap(), 42);
        let separate = m.vm.jit.jit_hit - before;
        sample(&mut m, &TRACE);
        assert_eq!(m.hot_loops.trace_entries, 3);
        let before = m.vm.jit.jit_hit;
        assert_eq!(m.call(AT, &[CELL, 43, 1]).unwrap(), 43);
        assert_eq!(separate, m.vm.jit.jit_hit - before + 2);
        assert_eq!(m.call(AT, &[0, 1, 0]).unwrap(), 0); // gate skips unmapped access
        // Wrong expected value: the failed compare supplies the retry's RAX.
        assert_eq!(m.call(AT + 7, &[CELL, 123, 0]).unwrap(), 44);
        assert_eq!(m.r64(CELL).unwrap(), 45);
        assert_eq!(m.call(AT + 10, &[CELL]).unwrap(), 45);
        assert_eq!(m.r64(CELL).unwrap(), 46);
        let id = m.vm.code.blocks.iter().position(|b| b.entry == Some(AT + 7)).unwrap();
        m.vm.jit.invalidate(id);
        for pc in TRACE {
            assert!(!m.vm.jit.entry_points.contains_key(&pc));
        }
        assert!(m.vm.jit.entry_points.contains_key(&(AT + 10)));
        assert_eq!(m.call(AT, &[CELL, 46, 1]).unwrap(), 46);
    }

    #[test]
    fn direct_trace_preserves_fuel_interrupt_and_fault_pc() {
        use icicle_vm::cpu::ExceptionCode;
        use std::sync::atomic::Ordering;
        let mut m = gated_increment();
        m.hot_loops.traces = true;
        sample(&mut m, &TRACE);
        assert_eq!(m.hot_loops.trace_entries, 3);
        let frame = m.begin_call(AT, &[CELL, 42, 1]).unwrap();
        let start = m.vm.cpu.icount();
        m.vm.interrupt_flag.store(true, Ordering::Relaxed);
        assert_eq!(m.vm.step(4), VmExit::Interrupted);
        m.vm.interrupt_flag.store(false, Ordering::Relaxed);
        assert_eq!(m.vm.cpu.icount() - start, 4);
        assert_eq!(m.vm.cpu.read_pc(), AT + 10);
        assert_eq!(m.reg(0), 42);
        assert_eq!(m.r64(CELL).unwrap(), 42);
        assert_eq!(m.vm.step(3), VmExit::InstructionLimit);
        assert_eq!(m.vm.cpu.icount() - start, 7);
        assert_eq!(m.vm.cpu.read_pc(), AT + 21);
        assert_eq!(m.r64(CELL).unwrap(), 43);
        m.end_call(frame);
        let bad = CELL + 4096;
        let frame = m.begin_call(AT, &[bad, 73, 1]).unwrap();
        assert_eq!(m.vm.run(), VmExit::UnhandledException((ExceptionCode::ReadUnmapped, bad)));
        assert_eq!(m.vm.cpu.read_pc(), AT + 14);
        assert_eq!((m.reg(0), m.reg(9)), (73, 74));
        m.end_call(frame);
    }

    #[test]
    fn direct_trace_defers_to_loop_and_respects_separate_quota() {
        let mut m = gated_increment();
        let a = AT + 4096;
        m.map(a, 4096).unwrap();
        // A: add eax,ecx; jmp B; B: dec ecx; jne A; ret
        m.write(a, &[0x01, 0xc8, 0xeb, 1, 0x90, 0xff, 0xc9, 0x75, 0xf7, 0xc3]).unwrap();
        m.executable(a, 4096).unwrap();
        m.call(a, &[3]).unwrap();
        m.hot_loops.traces = true;
        sample(&mut m, &[a, a + 5, a + 9, AT, AT + 7, AT + 21]);
        assert_eq!(m.hot_loops.joined, BTreeSet::from([a, a + 5]));
        m.hot_loops.joined.extend(0..(MAX_TRACE_ENTRIES - 2) as u64);
        m.hot_loops.trace_entries = MAX_TRACE_ENTRIES - 2;
        sample(&mut m, &TRACE);
        assert_eq!(m.hot_loops.trace_entries, MAX_TRACE_ENTRIES - 2);
        assert!(!m.hot_loops.joined.contains(&AT));
    }

    #[test]
    fn dispatch_report_counts_cold_joined_and_tail_samples() {
        let mut m = Machine::new(Box::new(Empty), true).unwrap();
        // Synchronous joins and injected samples isolate the reporting test
        // from environment variables, worker scheduling and sampler phase.
        m.hot_loops = HotLoops::default();
        let at = 0x1_8000_0000;
        m.map(at, 4096).unwrap();
        // xor eax,eax; jmp A; A: add eax,ecx; jmp B; B: dec ecx; jne A; ret
        m.write(
            at,
            &[
                0x31, 0xc0, 0xeb, 1, 0x90, 0x01, 0xc8, 0xeb, 1, 0x90, 0xff, 0xc9, 0x75, 0xf7, 0xc3,
            ],
        )
        .unwrap();
        m.executable(at, 4096).unwrap();
        m.start().unwrap();
        assert_eq!(m.call(at, &[3]).unwrap(), 6);
        let (a, b, ret) = (at + 5, at + 10, at + 14);
        let (hot, vm) = (&mut m.hot_loops, &mut m.vm);
        let mut out = Vec::new();
        vm.jit.dispatch_samples().clear();
        vm.jit.dispatch_samples().push(ret);
        hot.finish_report(vm, &mut out).unwrap();
        assert!(out.is_empty());
        assert_eq!(vm.jit.dispatch_samples().as_slice(), &[ret]);
        hot.report = Some(Box::default());
        vm.jit.dispatch_samples().extend([a; 256]);
        vm.jit.dispatch_samples().extend([b; 255]);
        hot.update(vm);
        assert_eq!(hot.entries(), 2);
        vm.jit.dispatch_samples().extend([a; 512]);
        hot.update(vm);
        vm.jit.dispatch_samples().extend([b, ret, 0xcafe]);
        hot.finish_report(vm, &mut out).unwrap();
        assert_eq!(vm.jit.dispatch_samples().as_slice(), &[b, ret, 0xcafe]);
        let text = String::from_utf8(out).unwrap();
        let rows: Vec<_> = text.lines().collect();
        assert_eq!(rows.len(), 5);
        assert!(rows[0].contains("samples=1027 tail=3 "));
        assert!(
            rows[1]
                .contains("pc=0x180000005 samples=768 submitted=true joined=true group_entries=2 ")
        );
        assert!(rows[1].ends_with("exit=jump"));
        assert!(
            rows[2]
                .contains("pc=0x18000000a samples=256 submitted=true joined=true group_entries=2 ")
        );
        assert!(rows[2].ends_with("exit=branch"));
        assert!(rows[3].contains("samples=2 submitted=false joined=false group_entries=1 "));
        assert!(rows[3].ends_with("exit=return"));
        assert!(
            rows[4].contains("pc=0xcafe samples=1 submitted=false joined=false group_entries=0 ")
        );
        assert!(rows[4].ends_with("exit=unknown"));
    }

    #[test]
    fn dispatch_report_handles_sampling_stop_and_unpublished_entries() {
        let mut vm = Machine::build_cpu(false).unwrap();
        let mut hot = HotLoops::default();
        hot.report = Some(Box::default());
        hot.joined.insert(123);
        vm.jit.dispatch_samples().extend([123, 123]);
        hot.stop_sampling(&mut vm);
        assert!(vm.jit.dispatch_samples().is_empty());
        let mut out = Vec::new();
        hot.finish_report(&mut vm, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("samples=2 tail=0 "));
        assert!(text.contains("pc=0x7b samples=2 submitted=true joined=false group_entries=0 "));
    }

    #[test]
    fn dispatch_report_orders_and_limits_final_partial_batch() {
        let mut vm = Machine::build_cpu(false).unwrap();
        let mut hot = HotLoops {
            report: Some(Box::default()),
            ..Default::default()
        };
        vm.jit.dispatch_samples().extend((1..=40).rev());
        vm.jit.dispatch_samples().push(40);
        let mut out = Vec::new();
        hot.finish_report(&mut vm, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let rows: Vec<_> = text.lines().collect();
        assert_eq!(rows.len(), 1 + REPORT_TOP);
        assert!(rows[0].contains("samples=41 tail=41 "));
        assert!(rows[1].contains("pc=0x28 samples=2 "));
        assert!(rows[2].contains("pc=0x1 samples=1 "));
        assert!(rows[REPORT_TOP].contains("pc=0x1f samples=1 "));
        assert!(!hot.reporting());
    }

    #[test]
    fn dispatch_report_bounds_memory_and_keeps_late_hot_addresses() {
        let mut report = DispatchReport::default();
        for i in 0..REPORT_CAPACITY {
            report.add(i as u64, 1);
        }
        report.add(0, 99);
        report.add(u64::MAX, 200);
        assert_eq!(report.samples, REPORT_CAPACITY as u64 + 299);
        assert_eq!(report.max_error, 1);
        assert_eq!(report.counts.len(), 2);
        assert_eq!(report.counts[&0], 99);
        assert_eq!(report.counts[&u64::MAX], 200);
    }
}

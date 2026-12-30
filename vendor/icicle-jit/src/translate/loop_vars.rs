//! Keep uniformly accessed integer registers in SSA across joined guest blocks.
//! The dispatch switch can enter any block. Definitions at function entry
//! dominate every path, including an immediate fuel exit on a secondary entry.
use super::*;

#[derive(Default)]
pub(super) struct LoopVars {
    registers: BTreeMap<pcode::VarNode, Variable>,
    // These definitions dominate the dispatch switch. They never spill.
    invariants: BTreeMap<pcode::VarNode, Value>,
    // A tagged i16 keeps an incoming flag byte intact on secondary entry.
    // After a parity write its low byte is the operand, bit 8 indicates a
    // pending even-parity computation. No guest memory contains this tag.
    parity: std::collections::BTreeSet<pcode::VarNode>,
    pub(super) compare: Option<DeferredCompare>,
    pub(super) fuel: Option<Variable>,
    // Guest page base, displacement and number of valid start offsets.
    // A span of zero explicitly invalidates all addresses on entry.
    pub(super) read_page: Option<(Variable, Variable, Variable)>,
}

/// A terminal compare feeding a direct branch. Nothing observes the other
/// flags on the hot edge. Keep the two operands instead of five flag bytes
/// until an exit or a slow memory access needs the exact register image.
#[derive(Clone, Copy)]
pub(super) struct DeferredCompare {
    flags: [pcode::VarNode; 5],
    left: Variable,
    right: Variable,
    pending: Variable,
}

impl DeferredCompare {
    // Nine pure p-code operations, then the branch instruction marker.
    pub(super) const TAIL: usize = 10;

    fn enabled(setting: Option<&std::ffi::OsStr>) -> bool {
        // Only use the measured default on native Apple Silicon macOS.
        // Preserve explicit opt-in elsewhere and fail closed on invalid values.
        match setting {
            None => cfg!(all(target_os = "macos", target_arch = "aarch64")),
            Some(value) => value == "1",
        }
    }

    fn match_block(block: &IcicleBlock) -> Option<[pcode::VarNode; 5]> {
        use pcode::{Op, Value::{Const, Var}};
        let BlockExit::Branch {
            cond: Var(cond), target: Target::External(Const(..)),
            fallthrough: Target::External(Const(..)),
        } = &block.exit else { return None };
        let code = &block.pcode.instructions;
        // Match exactly the span the emitter will replace, even in release.
        let tail = &code[code.len().checked_sub(Self::TAIL)?..];
        let [cf, of, sub, sf, zf, low, count, bit, pf, jump] = tail
        else { return None };
        let inputs = cf.inputs.get();
        let flags = [cf.output, of.output, sf.output, zf.output, pf.output];
        if jump.op != Op::InstructionMarker
            || ![cf.output, zf.output].contains(cond)
            || cf.op != Op::IntLess || inputs.iter().any(|v| v.size() != 8)
            || of.op != Op::IntSignedBorrow || of.inputs.get() != inputs
            || sub.op != Op::IntSub || sub.inputs.get() != inputs || sub.output.size != 8
            || sf.op != Op::IntSignedLess || sf.inputs.get() != [Var(sub.output), Const(0, 8)]
            || zf.op != Op::IntEqual || zf.inputs.get() != sf.inputs.get()
            || low.op != Op::IntAnd || low.inputs.get() != [Var(sub.output), Const(255, 8)]
            || low.output.size != 8
            || parity_byte(&code[..code.len() - 1]) != Some(low.output)
            || [sub, low, count, bit].iter().any(|op| !op.output.is_temp())
            || flags.iter().enumerate().any(|(i, v)| v.size != 1 || flags[..i].contains(v))
        {
            return None;
        }
        // The candidate check excludes aliases and helpers. No flag may
        // feed a later instruction. A load after any preceding flag write
        // could expose that intermediate state via an MMU hook or fault.
        let mut dirty = false;
        for inst in code {
            if inst.inputs.get().iter().any(|x| matches!(x, Var(v) if flags.contains(v))) {
                return None;
            }
            if matches!(inst.op, Op::Load(_)) && (dirty || flags.contains(&inst.output)) {
                return None;
            }
            dirty |= flags.contains(&inst.output);
        }
        Some(flags)
    }

    fn new(b: &mut FunctionBuilder, target: &CompilationTarget, candidates: &[pcode::VarNode]) -> Option<Self> {
        if target.targets.len() != 2
            || !Self::enabled(std::env::var_os("CRYSIRROR_GUEST_DEFER_CMP").as_deref())
        {
            return None;
        }
        let mut blocks = target.iter();
        let flags = Self::match_block(blocks.next()?.1)?;
        if !flags.iter().all(|v| candidates.contains(v)) || Self::match_block(blocks.next()?.1)? != flags {
            return None;
        }
        let left = b.declare_var(types::I64);
        let right = b.declare_var(types::I64);
        let pending = b.declare_var(types::I8);
        let zero = b.ins().iconst(types::I64, 0);
        let none = b.ins().iconst(types::I8, 0);
        b.def_var(left, zero);
        b.def_var(right, zero);
        b.def_var(pending, none);
        Some(Self { flags, left, right, pending })
    }

    pub(super) fn record(&self, b: &mut FunctionBuilder, a: Value, rhs: Value, cond: pcode::VarNode) -> Value {
        b.def_var(self.left, a);
        b.def_var(self.right, rhs);
        let yes = b.ins().iconst(types::I8, 1);
        b.def_var(self.pending, yes);
        let cc = if cond == self.flags[0] { IntCC::UnsignedLessThan } else { IntCC::Equal };
        b.ins().icmp(cc, a, rhs)
    }

    fn spill(&self, b: &mut FunctionBuilder, cpu: Value) {
        // On entry (including an alternate entry) the original bytes are
        // already in Cpu. Don't normalize them before the first compare.
        let pending = b.use_var(self.pending);
        let save = b.create_block();
        let done = b.create_block();
        b.ins().brif(pending, save, &[], done, &[]);
        b.switch_to_block(save);
        b.seal_block(save);
        let a = b.use_var(self.left);
        let rhs = b.use_var(self.right);
        let (diff, of) = b.ins().ssub_overflow(a, rhs);
        let cf = b.ins().icmp(IntCC::UnsignedLessThan, a, rhs);
        let sf = b.ins().icmp_imm(IntCC::SignedLessThan, diff, 0);
        let zf = b.ins().icmp_imm(IntCC::Equal, diff, 0);
        let byte = b.ins().ireduce(types::I8, diff);
        let ones = b.ins().popcnt(byte);
        let odd = b.ins().band_imm(ones, 1);
        let pf = b.ins().icmp_imm(IntCC::Equal, odd, 0);
        for (var, value) in self.flags.into_iter().zip([cf, of, sf, zf, pf]) {
            b.ins().store(VmPtr::var_memflags(var), value, cpu, VmPtr::var_offset(var));
        }
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
        b.seal_block(done);
    }
}

impl LoopVars {
    fn candidates(
        ctx: &TranslatorCtx,
        target: &CompilationTarget,
        read_only: &mut Vec<pcode::VarNode>,
    ) -> Vec<pcode::VarNode> {
        use pcode::{Op, Value::Var, VarNode};
        if ctx.entry_points.len() < 2
            || target.targets.len() > 16
            || ctx.disable_jit_reg
            || ctx.always_flush_vars
            || ctx.reload_after_mem
        {
            return vec![];
        }
        // A register can have multiple aliases. Never promote a subset while
        // another access to the same slot still goes through the register file.
        let mut slots = BTreeMap::new();
        let mut note = |var: VarNode, written: bool| {
            if var.id <= 0 || var.id == ctx.reg_pc.id || ctx.temporaries.contains(&var.id) {
                return;
            }
            let (canonical, modified) = slots.entry(var.id).or_insert((var, false));
            if *canonical != var || var.offset != 0 || !matches!(var.size, 1 | 2 | 4 | 8) {
                *canonical = VarNode::NONE;
            }
            *modified |= written;
        };
        for (_, block) in target.iter() {
            match &block.exit {
                BlockExit::Branch {
                    cond,
                    target,
                    fallthrough,
                } => {
                    if let Var(v) = cond {
                        note(*v, false);
                    }
                    for edge in [target, fallthrough] {
                        if let Target::External(Var(v)) = edge {
                            note(*v, false);
                        }
                    }
                }
                BlockExit::Jump { target } => {
                    if let Target::External(Var(v)) = target {
                        note(*v, false);
                    }
                }
                _ => return vec![],
            }
            for inst in &block.pcode.instructions {
                // Keep hooks, helpers, opcodes which can be interpreted, and
                // indirect register accesses on the conventional path.
                match inst.op {
                    Op::InstructionMarker => continue,
                    Op::Copy
                    | Op::IntAdd
                    | Op::IntSub
                    | Op::IntMul
                    | Op::IntNot
                    | Op::IntNegate
                    | Op::ZeroExtend
                    | Op::SignExtend
                    | Op::IntEqual
                    | Op::IntNotEqual
                    | Op::IntLess
                    | Op::IntLessEqual
                    | Op::IntSignedLess
                    | Op::IntSignedLessEqual
                    | Op::IntCarry
                    | Op::IntSignedCarry
                    | Op::IntSignedBorrow
                    | Op::IntAnd
                    | Op::IntOr
                    | Op::IntXor
                    | Op::IntRight
                    | Op::IntLeft
                    | Op::IntSignedRight
                    | Op::BoolOr
                    | Op::BoolAnd
                    | Op::BoolXor
                    | Op::BoolNot
                    | Op::IntCountOnes
                    | Op::Load(pcode::RAM_SPACE) => {}
                    // A RAM store has no output. Check the stored value
                    // instead, so the JIT never interprets a promoted store.
                    Op::Store(pcode::RAM_SPACE)
                        if inst.output == VarNode::NONE
                            && is_jit_supported_size(inst.inputs.get()[1].size()) => {}
                    _ => return vec![],
                }
                if !matches!(inst.op, Op::Store(_)) {
                    if !is_jit_supported_size(inst.output.size) {
                        return vec![];
                    }
                    note(inst.output, true);
                }
                for input in inst.inputs.get() {
                    if let Var(v) = input {
                        if v != VarNode::NONE && !is_jit_supported_size(v.size) {
                            return vec![];
                        }
                        note(v, false);
                    }
                }
            }
        }
        if ctx.entry_points.len() == 2 {
            read_only.extend(slots.values().filter_map(|&(v, written)| {
                (!written && v != VarNode::NONE && v.size == 8).then_some(v)
            }).take(2));
        }
        slots
            .into_values()
            .filter_map(|(var, written)| (written && var != VarNode::NONE).then_some(var))
            .take(16)
            .collect()
    }

    pub(super) fn initialize(
        &mut self,
        builder: &mut FunctionBuilder,
        cpu: Value,
        ctx: &TranslatorCtx,
        target: &CompilationTarget,
    ) -> u64 {
        let mut read_only = Vec::new();
        let candidates = Self::candidates(ctx, target, &mut read_only);
        if candidates.is_empty() {
            return 0;
        }
        for (_, block) in target.iter() {
            let code = &block.pcode.instructions;
            for i in 2..code.len() {
                if code[i].output.size == 1
                    && candidates.contains(&code[i].output)
                    && parity_byte(&code[..=i]).is_some()
                {
                    self.parity.insert(code[i].output);
                }
            }
        }
        // candidates already excludes hooks, helper calls, partial register
        // aliases, register reloads and unrecognized operations.
        let mut dynamic_read = false;
        let single_read = target.iter().all(|(_, block)| {
            block.pcode.instructions.iter().all(|inst| match inst.op {
                pcode::Op::Store(_) => false,
                pcode::Op::Load(_) => {
                    if dynamic_read || !matches!(inst.inputs.get()[0], pcode::Value::Var(_)) {
                        return false;
                    }
                    dynamic_read = true;
                    true
                }
                _ => true,
            })
        });
        if single_read && dynamic_read && !ctx.disable_jit_mem && ctx.page_size >= 16 {
            self.compare = DeferredCompare::new(builder, target, &candidates);
            let page = builder.declare_var(types::I64);
            let offset = builder.declare_var(types::I64);
            let span = builder.declare_var(types::I64);
            let zero = builder.ins().iconst(types::I64, 0);
            builder.def_var(page, zero);
            builder.def_var(offset, zero);
            builder.def_var(span, zero);
            self.read_page = Some((page, offset, span));
            // Hoist the limit and other stable full-width inputs of a small
            // read-only loop. An alias, hook or helper disqualifies the slot
            // or the entire group in candidates(). No guest RAM is hoisted.
            for var in read_only {
                let value = builder.ins().load(
                    types::I64, VmPtr::var_memflags(var), cpu, VmPtr::var_offset(var),
                );
                self.invariants.insert(var, value);
            }
        }
        for var in candidates {
            let ty = sized_int(var.size);

            let value =
                builder
                    .ins()
                    .load(ty, VmPtr::var_memflags(var), cpu, VmPtr::var_offset(var));
            let (ty, value) = if self.parity.contains(&var) {
                (types::I16, builder.ins().uextend(types::I16, value))
            } else {
                (ty, value)
            };
            let slot = builder.declare_var(ty);
            builder.def_var(slot, value);
            self.registers.insert(var, slot);
        }
        self.registers.len() as u64
    }

    pub(super) fn read(&self, b: &mut FunctionBuilder, var: pcode::VarNode) -> Option<Value> {
        if let Some(&value) = self.invariants.get(&var) {
            return Some(value);
        }
        let slot = *self.registers.get(&var)?;
        let v = b.use_var(slot);
        if !self.parity.contains(&var) {
            return Some(v);
        }
        let byte = b.ins().ireduce(types::I8, v);
        let pending = b.ins().icmp_imm(IntCC::UnsignedGreaterThan, v, 255);
        let ones = b.ins().popcnt(byte);
        let odd = b.ins().band_imm(ones, 1);
        let even = b.ins().icmp_imm(IntCC::Equal, odd, 0);
        Some(b.ins().select(pending, even, byte))
    }

    pub(super) fn store(&self, b: &mut FunctionBuilder, var: pcode::VarNode, v: Value) -> bool {
        let Some(&slot) = self.registers.get(&var) else {
            return false;
        };
        let v = if self.parity.contains(&var) {
            b.ins().uextend(types::I16, v)
        } else {
            v
        };
        b.def_var(slot, v);
        true
    }

    pub(super) fn parity_slot(&self, var: pcode::VarNode) -> Option<Variable> {
        self.parity.contains(&var).then(|| self.registers[&var])
    }

    // At every real exit (including faults and fuel exhaustion) and before a
    // memory callback can observe registers, expose the exact current state.
    pub(super) fn spill(&self, builder: &mut FunctionBuilder, cpu: Value) {
        for &var in self.registers.keys() {
            if self.compare.is_some_and(|cmp| cmp.flags.contains(&var)) {
                continue;
            }
            let value = self.read(builder, var).unwrap();
            builder
                .ins()
                .store(VmPtr::var_memflags(var), value, cpu, VmPtr::var_offset(var));
        }
        if let Some(cmp) = self.compare {
            cmp.spill(builder, cpu);
        }
    }
}

// Match the data flow, not a particular guest register or instruction.
// Intermediate computations are still emitted in case they have other users.
// Dead-code elimination removes them when only the deferred flag used them.
pub(super) fn parity_byte(code: &[pcode::Instruction]) -> Option<pcode::VarNode> {
    use pcode::{
        Op,
        Value::{Const, Var},
    };
    let [prefix @ .., count, bit, eq] = code else {
        return None;
    };
    if eq.op != Op::IntEqual
        || eq.output.size != 1
        || bit.op != Op::IntAnd
        || bit.output.size != 1
        || count.op != Op::IntCountOnes
        || count.output.size != 1
        || bit.inputs.get() != [Var(count.output), Const(1, 1)]
        || eq.inputs.get() != [Var(bit.output), Const(0, 1)]
    {
        return None;
    }
    let Var(src) = count.inputs.first() else {
        return None;
    };
    // The input must still be live when we reach the comparison.
    if src.id == count.output.id || src.id == bit.output.id {
        return None;
    }
    if src.size != 1 {
        let mask = prefix.last()?;
        if mask.op != Op::IntAnd
            || mask.output != src
            || mask.inputs.get()[1] != Const(255, src.size)
        {
            return None;
        }
    }
    Some(src)
}

#[cfg(test)]
mod tests {
    use super::DeferredCompare;
    use std::ffi::OsStr;

    #[test]
    fn deferred_compare_defaults_only_on_apple_silicon_macos_and_honors_overrides() {
        assert_eq!(
            DeferredCompare::enabled(None),
            cfg!(target_os = "macos") && cfg!(target_arch = "aarch64")
        );
        assert!(DeferredCompare::enabled(Some(OsStr::new("1"))));
        for off in ["0", "", "true", "01", "1 "] {
            assert!(!DeferredCompare::enabled(Some(OsStr::new(off))));
        }
    }
}

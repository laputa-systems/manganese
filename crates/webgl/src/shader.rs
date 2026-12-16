mod ast;
mod builtins;
mod compile;
mod link;
mod parse;
mod types;

use super::Texture;
use super::essl::diagnostics::Diagnostics;
use super::essl::preprocess::{Kind, Preprocessor};
use std::collections::{HashMap, HashSet};
use types::{BaseType, Precision, Storage, StructDef};

pub(super) type Value = [f32; 16];
pub(super) type Units = [Option<Texture>; 2];
pub(super) type Eval = Box<dyn Fn(&[Value], &Units) -> Value + Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>;
pub(super) type CheckedEval = Box<dyn Fn(&[Value], &Units) -> Option<Value> + Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>;

#[inline]
pub(super) fn i32_to_lane(v: i32) -> f32 {
    f32::from_bits(v.cast_unsigned())
}

#[inline]
pub(super) fn lane_to_i32(v: f32) -> i32 {
    v.to_bits().cast_signed()
}

#[derive(Clone)]
struct Variable {
    array_len: Option<usize>,
    storage: Storage,
    ty: BaseType,
    precision: Option<Precision>,
    slot: Option<usize>,
    invariant: bool,
    order: usize,
}

struct ActiveAttribute {
    name: String,
    slot: Option<usize>,
    ty: BaseType,
}

#[derive(Clone)]
pub(super) struct DynamicTerm {
    pub idx_slot: usize,
    pub len: usize,
    pub stride: usize,
}

#[derive(Clone, Copy)]
pub(super) enum SetCost {
    Fixed(usize),
    Texture { sampler_slot: usize, proj: bool },
}

impl SetCost {
    pub(super) fn fixed(work: usize) -> Self {
        Self::Fixed(work.max(1))
    }

    fn runtime(self, values: &[Value], texture: &Units) -> usize {
        match self {
            Self::Fixed(work) => work.max(1),
            Self::Texture { sampler_slot, proj } => {
                let unit = values.get(sampler_slot).map_or(-1., |value| value[0]);
                let taps = match unit {
                    u if u == 0. => texture[0].as_ref().map_or(1, Texture::filter_taps),
                    u if u == 1. => texture[1].as_ref().map_or(1, Texture::filter_taps),
                    _ => 1,
                };
                taps.saturating_mul(TEXTURE_TAP_WORK)
                    .saturating_add(if proj { TEXTURE_PROJ_WORK } else { 0 })
                    .max(1)
            }
        }
    }

    pub(super) fn min_work(self) -> usize {
        match self {
            Self::Fixed(work) => work.max(1),
            Self::Texture { proj, .. } => {
                TEXTURE_TAP_WORK.saturating_add(if proj { TEXTURE_PROJ_WORK } else { 0 }).max(1)
            }
        }
    }
}

enum Op {
    Set(usize, Eval, SetCost),
    SetFloat(usize, Eval, SetCost),
    CheckedSet(usize, CheckedEval, SetCost),
    Charge(usize),
    Zero { dst: usize, count: usize },
    Copy { dst: usize, src: usize, count: usize },
    LoadIndexed { dst: usize, base: usize, elem_slots: usize, len: usize, idx_slot: usize },
    LoadSlots { dst: usize, base: usize, terms: Vec<DynamicTerm>, count: usize },
    StoreSlots { base: usize, terms: Vec<DynamicTerm>, src: usize, count: usize },
    Branch(usize, Vec<Op>, Vec<Op>),
    Loop {
        init: Vec<Op>,
        cond_slot: usize,
        cond_ops: Vec<Op>,
        step: Vec<Op>,
        body: Vec<Op>,
        iterations: Option<usize>,
    },
    Call(usize),
    Break,
    Continue,
    Return,
    Discard,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Next,
    Break,
    Continue,
    Return,
    Discard,
    Exhausted,
}

pub(super) const MAX_DRAW_WORK: usize = 6_000_000;
pub(super) const MAX_COMBINED_TEXTURE_IMAGE_UNITS: usize = 64;
const MAX_SHADER_BYTES: usize = 16384;
const TEXTURE_TAP_WORK: usize = 4;
const TEXTURE_PROJ_WORK: usize = 4;
const BRANCH_WORK: usize = 1;
const LOOP_ENTRY_WORK: usize = 1;
const LOOP_COND_WORK: usize = 1;
const CALL_WORK: usize = 8;
const FLOW_WORK: usize = 1;
const RESET_SLOT_WORK: usize = 1;
const VERTEX_SETUP_WORK: usize = 1;
const FRAGMENT_SETUP_WORK: usize = 3;
const CACHED_FRAGMENT_WORK: usize = 6;
const ATTRIBUTE_WORK: usize = 1;
const ATTRIBUTE_SCAN_WORK: usize = 1;
const VARYING_COMPONENT_WORK: usize = 1;
const MAX_EXECUTION_DEPTH: usize = 1024;
const MAX_CALL_DEPTH: usize = 256;

struct Dirty {
    words: Vec<u64>,
    indices: Vec<usize>,
}

impl Dirty {
    fn new(slots: usize) -> Self {
        Self { words: vec![0; slots.div_ceil(64)], indices: Vec::new() }
    }

    fn mark_slot(&mut self, slot: usize) {
        let word = slot >> 6;
        if word >= self.words.len() {
            return;
        }
        if self.words[word] == 0 {
            self.indices.push(word);
        }
        self.words[word] |= 1u64 << (slot & 63);
    }

    fn mark_range(&mut self, start: usize, count: usize, len: usize) {
        if count == 0 || start >= len {
            return;
        }
        let mut slot = start;
        let end = start.saturating_add(count).min(len);
        while slot < end {
            let word = slot >> 6;
            let bit_start = slot & 63;
            let chunk_end = ((word + 1) << 6).min(end);
            let bit_end = chunk_end - (word << 6);
            let mask = (!0u64 << bit_start)
                & if bit_end == 64 { !0u64 } else { (1u64 << bit_end) - 1 };
            if self.words[word] == 0 {
                self.indices.push(word);
            }
            self.words[word] |= mask;
            slot = chunk_end;
        }
    }
}

fn charge_work(budget: &mut usize, cost: usize) -> bool {
    let cost = cost.max(1);
    if *budget < cost {
        *budget = 0;
        return false;
    }
    *budget -= cost;
    true
}

fn dynamic_slot_address(values: &[Value], base: usize, terms: &[DynamicTerm]) -> usize {
    let mut address = base;
    for term in terms {
        let raw = lane_to_i32(values[term.idx_slot][0]);
        let index = raw.clamp(0, (term.len as i32).saturating_sub(1)) as usize;
        address = address.saturating_add(index.saturating_mul(term.stride));
    }
    address
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoopStage {
    Init,
    Cond,
    Body,
    Step,
}

#[derive(Clone, Copy)]
enum ExecFrame<'a> {
    Block { code: &'a [Op], pc: usize, call: bool },
    Branch,
    Call,
    Loop {
        cond_slot: usize,
        cond_ops: &'a [Op],
        step: &'a [Op],
        body: &'a [Op],
        stage: LoopStage,
    },
}

fn execute<'a>(
    code: &'a [Op],
    functions: &'a [Vec<Op>],
    values: &mut [Value],
    dirty: &mut Dirty,
    texture: &Units,
    budget: &mut usize,
    float_seam: bool,
) -> Flow {
    let mut frames: Vec<ExecFrame<'a>> = Vec::new();
    let mut depth = 0usize;
    let mut call_depth = 0usize;
    let mut cur_code = code;
    let mut cur_pc = 0usize;
    let mut cur_call = false;
    let mut flow = Flow::Next;
    let mut have_cur = true;
    loop {
        if have_cur {
            let mut suspended = false;
            while cur_pc < cur_code.len() {
                let op = &cur_code[cur_pc];
                cur_pc += 1;
                match op {
                    Op::Set(slot, eval, cost) => {
                        if !charge_work(budget, cost.runtime(values, texture)) {
                            flow = Flow::Exhausted;
                            break;
                        }
                        if *slot < values.len() {
                            values[*slot] = eval(values, texture);
                            dirty.mark_slot(*slot);
                        }
                    }
                    Op::SetFloat(slot, eval, cost) => {
                        if !charge_work(budget, cost.runtime(values, texture)) {
                            flow = Flow::Exhausted;
                            break;
                        }
                        if *slot < values.len() {
                            let value = eval(values, texture);
                            if float_seam && value.iter().any(|v| v.is_subnormal()) {
                                flow = Flow::Exhausted;
                                break;
                            }
                            values[*slot] = value;
                            dirty.mark_slot(*slot);
                        }
                    }
                    Op::CheckedSet(slot, eval, cost) => {
                        if !charge_work(budget, cost.runtime(values, texture)) {
                            flow = Flow::Exhausted;
                            break;
                        }
                        if *slot < values.len() {
                            let Some(value) = eval(values, texture) else {
                                flow = Flow::Exhausted;
                                break;
                            };
                            values[*slot] = value;
                            dirty.mark_slot(*slot);
                        }
                    }
                    Op::Charge(cost) => {
                        if !charge_work(budget, *cost) {
                            flow = Flow::Exhausted;
                            break;
                        }
                    }
                    Op::Zero { dst, count } => {
                        if !charge_work(budget, *count) {
                            flow = Flow::Exhausted;
                            break;
                        }
                        let end = dst.saturating_add(*count).min(values.len());
                        if *dst < end {
                            dirty.mark_range(*dst, end - *dst, values.len());
                            for v in &mut values[*dst..end] {
                                *v = [0.; 16];
                            }
                        }
                    }
                    Op::Copy { dst, src, count } => {
                        if !charge_work(budget, *count) {
                            flow = Flow::Exhausted;
                            break;
                        }
                        dirty.mark_range(*dst, *count, values.len());
                        for i in 0..*count {
                            if let (Some(d), Some(s)) = (dst.checked_add(i), src.checked_add(i))
                                && d < values.len()
                                && s < values.len()
                            {
                                values[d] = values[s];
                            }
                        }
                    }
                    Op::LoadIndexed { dst, base, elem_slots, len, idx_slot } => {
                        if !charge_work(budget, *elem_slots) {
                            flow = Flow::Exhausted;
                            break;
                        }
                        let raw = lane_to_i32(values[*idx_slot][0]);
                        let idx = raw.clamp(0, (*len as i32).saturating_sub(1)) as usize;
                        let src = base.saturating_add(idx.saturating_mul(*elem_slots));
                        dirty.mark_range(*dst, *elem_slots, values.len());
                        for i in 0..*elem_slots {
                            if let (Some(d), Some(s)) = (dst.checked_add(i), src.checked_add(i))
                                && d < values.len()
                                && s < values.len()
                            {
                                values[d] = values[s];
                            }
                        }
                    }
                    Op::LoadSlots { dst, base, terms, count } => {
                        if !charge_work(budget, *count) {
                            flow = Flow::Exhausted;
                            break;
                        }
                        let src = dynamic_slot_address(values, *base, terms);
                        dirty.mark_range(*dst, *count, values.len());
                        for i in 0..*count {
                            if let (Some(d), Some(s)) = (dst.checked_add(i), src.checked_add(i))
                                && d < values.len()
                                && s < values.len()
                            {
                                values[d] = values[s];
                            }
                        }
                    }
                    Op::StoreSlots { base, terms, src, count } => {
                        if !charge_work(budget, *count) {
                            flow = Flow::Exhausted;
                            break;
                        }
                        let dst = dynamic_slot_address(values, *base, terms);
                        dirty.mark_range(dst, *count, values.len());
                        for i in 0..*count {
                            if let (Some(d), Some(s)) = (dst.checked_add(i), src.checked_add(i))
                                && d < values.len()
                                && s < values.len()
                            {
                                values[d] = values[s];
                            }
                        }
                    }
                    Op::Branch(test, yes, no) => {
                        if !charge_work(budget, BRANCH_WORK) || depth + 1 > MAX_EXECUTION_DEPTH {
                            flow = Flow::Exhausted;
                            break;
                        }
                        let branch = if values[*test][0] != 0. { yes } else { no };
                        frames.push(ExecFrame::Block { code: cur_code, pc: cur_pc, call: cur_call });
                        frames.push(ExecFrame::Branch);
                        depth += 1;
                        cur_code = branch;
                        cur_pc = 0;
                        cur_call = false;
                        suspended = true;
                        break;
                    }
                    Op::Loop { init, cond_slot, cond_ops, step, body, .. } => {
                        if !charge_work(budget, LOOP_ENTRY_WORK) || depth + 1 > MAX_EXECUTION_DEPTH {
                            flow = Flow::Exhausted;
                            break;
                        }
                        frames.push(ExecFrame::Block { code: cur_code, pc: cur_pc, call: cur_call });
                        frames.push(ExecFrame::Loop {
                            cond_slot: *cond_slot,
                            cond_ops,
                            step,
                            body,
                            stage: LoopStage::Init,
                        });
                        depth += 1;
                        cur_code = init;
                        cur_pc = 0;
                        cur_call = false;
                        suspended = true;
                        break;
                    }
                    Op::Call(fid) => {
                        if !charge_work(budget, CALL_WORK)
                            || depth + 1 > MAX_EXECUTION_DEPTH
                            || call_depth + 1 > MAX_CALL_DEPTH
                        {
                            flow = Flow::Exhausted;
                            break;
                        }
                        frames.push(ExecFrame::Block { code: cur_code, pc: cur_pc, call: cur_call });
                        frames.push(ExecFrame::Call);
                        depth += 1;
                        call_depth += 1;
                        cur_code = &functions[*fid];
                        cur_pc = 0;
                        cur_call = true;
                        suspended = true;
                        break;
                    }
                    Op::Break => {
                        flow = if charge_work(budget, FLOW_WORK) { Flow::Break } else { Flow::Exhausted };
                        break;
                    }
                    Op::Continue => {
                        flow = if charge_work(budget, FLOW_WORK) { Flow::Continue } else { Flow::Exhausted };
                        break;
                    }
                    Op::Return => {
                        flow = if charge_work(budget, FLOW_WORK) { Flow::Return } else { Flow::Exhausted };
                        break;
                    }
                    Op::Discard => {
                        flow = if charge_work(budget, FLOW_WORK) { Flow::Discard } else { Flow::Exhausted };
                        break;
                    }
                }
            }
            if suspended {
                continue;
            }
            depth = depth.saturating_sub(1);
            if cur_call {
                call_depth -= 1;
            }
            have_cur = false;
        }
        let mut resumed = false;
        while !resumed {
            let Some(frame) = frames.last().copied() else {
                return flow;
            };
            match frame {
                ExecFrame::Block { code, pc, call } => {
                    frames.pop();
                    if flow != Flow::Next {
                        depth = depth.saturating_sub(1);
                        if call {
                            call_depth -= 1;
                        }
                        continue;
                    }
                    cur_code = code;
                    cur_pc = pc;
                    cur_call = call;
                    have_cur = true;
                    resumed = true;
                }
                ExecFrame::Branch => {
                    frames.pop();
                }
                ExecFrame::Call => {
                    frames.pop();
                    if matches!(flow, Flow::Next | Flow::Return) {
                        flow = Flow::Next;
                    }
                }
                ExecFrame::Loop { cond_slot, cond_ops, step, body, stage } => {
                    if stage == LoopStage::Body && flow == Flow::Break {
                        frames.pop();
                        flow = Flow::Next;
                        continue;
                    }
                    if stage == LoopStage::Body && flow == Flow::Continue {
                        flow = Flow::Next;
                    }
                    if flow != Flow::Next {
                        frames.pop();
                        continue;
                    }
                    if depth + 1 > MAX_EXECUTION_DEPTH {
                        frames.pop();
                        flow = Flow::Exhausted;
                        continue;
                    }
                    match stage {
                        LoopStage::Init => {
                            if let Some(ExecFrame::Loop { stage, .. }) = frames.last_mut() {
                                *stage = LoopStage::Cond;
                            }
                            depth += 1;
                            cur_code = cond_ops;
                        }
                        LoopStage::Cond => {
                            if !charge_work(budget, LOOP_COND_WORK) {
                                frames.pop();
                                flow = Flow::Exhausted;
                                continue;
                            }
                            if values[cond_slot][0] == 0. {
                                frames.pop();
                                continue;
                            }
                            if let Some(ExecFrame::Loop { stage, .. }) = frames.last_mut() {
                                *stage = LoopStage::Body;
                            }
                            depth += 1;
                            cur_code = body;
                        }
                        LoopStage::Body => {
                            if let Some(ExecFrame::Loop { stage, .. }) = frames.last_mut() {
                                *stage = LoopStage::Step;
                            }
                            depth += 1;
                            cur_code = step;
                        }
                        LoopStage::Step => {
                            if let Some(ExecFrame::Loop { stage, .. }) = frames.last_mut() {
                                *stage = LoopStage::Cond;
                            }
                            depth += 1;
                            cur_code = cond_ops;
                        }
                    }
                    cur_pc = 0;
                    cur_call = false;
                    have_cur = true;
                    resumed = true;
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct StaticWork {
    min: usize,
    always_flows: bool,
    may_break: bool,
    may_return: bool,
    may_discard: bool,
}

fn sequence_work(code: &[Op], functions: &[Vec<Op>], memo: &mut [Option<Option<StaticWork>>], depth: usize) -> Option<StaticWork> {
    let mut min = 0usize;
    let mut always_flows = true;
    let mut may_break = false;
    let mut may_return = false;
    let mut may_discard = false;
    for op in code {
        let work = match op {
            Op::Set(_, _, cost) | Op::SetFloat(_, _, cost) | Op::CheckedSet(_, _, cost) => StaticWork {
                min: cost.min_work(),
                always_flows: true,
                may_break: false,
                may_return: false,
                may_discard: false,
            },
            Op::Break | Op::Continue | Op::Return | Op::Discard => StaticWork {
                min: FLOW_WORK,
                always_flows: false,
                may_break: matches!(op, Op::Break),
                may_return: matches!(op, Op::Return),
                may_discard: matches!(op, Op::Discard),
            },
            Op::Charge(cost) => StaticWork {
                min: (*cost).max(1),
                always_flows: true,
                may_break: false,
                may_return: false,
                may_discard: false,
            },
            Op::Zero { count, .. }
            | Op::Copy { count, .. }
            | Op::LoadSlots { count, .. }
            | Op::StoreSlots { count, .. } => StaticWork {
                min: (*count).max(1),
                always_flows: true,
                may_break: false,
                may_return: false,
                may_discard: false,
            },
            Op::LoadIndexed { elem_slots, .. } => StaticWork {
                min: (*elem_slots).max(1),
                always_flows: true,
                may_break: false,
                may_return: false,
                may_discard: false,
            },
            Op::Branch(_, yes, no) => {
                let yes = sequence_work(yes, functions, memo, depth)?;
                let no = sequence_work(no, functions, memo, depth)?;
                StaticWork {
                    min: BRANCH_WORK.saturating_add(yes.min.min(no.min)),
                    always_flows: yes.always_flows && no.always_flows,
                    may_break: yes.may_break || no.may_break,
                    may_return: yes.may_return || no.may_return,
                    may_discard: yes.may_discard || no.may_discard,
                }
            }
            Op::Loop { init, cond_ops, step, body, iterations, .. } => {
                let init = sequence_work(init, functions, memo, depth)?;
                let cond = sequence_work(cond_ops, functions, memo, depth)?;
                let step = sequence_work(step, functions, memo, depth)?;
                let body = sequence_work(body, functions, memo, depth)?;
                if !init.always_flows || !cond.always_flows || !step.always_flows {
                    return None;
                }
                let iterations = (*iterations)?;
                let cond_cost = cond.min.saturating_add(LOOP_COND_WORK);
                let base = LOOP_ENTRY_WORK.saturating_add(init.min).saturating_add(cond_cost);
                if iterations == 0 {
                    StaticWork {
                        min: base,
                        always_flows: true,
                        may_break: false,
                        may_return: false,
                        may_discard: false,
                    }
                } else {
                    let body_exits = body.may_break || body.may_return || body.may_discard;
                    let min = if body_exits {
                        base.saturating_add(body.min)
                    } else {
                        let checks = iterations.saturating_add(1);
                        let mut total = LOOP_ENTRY_WORK.saturating_add(init.min);
                        total = total.saturating_add(checks.saturating_mul(cond_cost));
                        total = total.saturating_add(iterations.saturating_mul(body.min.saturating_add(step.min)));
                        total
                    };
                    StaticWork {
                        min,
                        always_flows: !(body.may_return || body.may_discard),
                        may_break: false,
                        may_return: body.may_return,
                        may_discard: body.may_discard,
                    }
                }
            }
            Op::Call(fid) => {
                let callee = match memo[*fid] {
                    Some(work) => work?,
                    None => {
                        if depth >= MAX_CALL_DEPTH {
                            return None;
                        }
                        memo[*fid] = Some(None);
                        let work = sequence_work(&functions[*fid], functions, memo, depth + 1);
                        memo[*fid] = Some(work);
                        work?
                    }
                };
                StaticWork {
                    min: CALL_WORK.saturating_add(callee.min),
                    always_flows: !callee.may_discard,
                    may_break: false,
                    may_return: false,
                    may_discard: callee.may_discard,
                }
            }
        };
        if always_flows {
            min = min.saturating_add(work.min);
        }
        always_flows = always_flows && work.always_flows;
        may_break |= work.may_break;
        may_return |= work.may_return;
        may_discard |= work.may_discard;
    }
    Some(StaticWork { min, always_flows, may_break, may_return, may_discard })
}

fn static_work_bound(stage: &Stage) -> Option<usize> {
    let mut memo = vec![None; stage.functions.len()];
    sequence_work(&stage.code, &stage.functions, &mut memo, 0).map(|work| work.min)
}

enum RunOutcome {
    Output([f32; 4]),
    Discard,
    Exhausted,
}

struct Stage {
    vars: HashMap<String, Variable>,
    structs: Vec<StructDef>,
    used_globals: HashSet<String>,
    invariant_position: bool,
    invariant_frag_coord: bool,
    float_seam: bool,
    code: Vec<Op>,
    functions: Vec<Vec<Op>>,
    values: Vec<Value>,
    initial_values: Vec<Value>,
    dirty: Dirty,
    output: usize,
    depth_range_slot: Option<usize>,
}

impl Stage {
    fn reset_invocation(&mut self, depth_range: [f32; 2], budget: &mut usize) -> bool {
        let mut dirty_slots = 0usize;
        for &word in &self.dirty.indices {
            dirty_slots += self.dirty.words[word].count_ones() as usize;
        }
        if dirty_slots > 0 && !charge_work(budget, dirty_slots.saturating_mul(RESET_SLOT_WORK)) {
            return false;
        }
        let word_count = self.dirty.indices.len();
        for index in 0..word_count {
            let word = self.dirty.indices[index];
            let mut bits = std::mem::take(&mut self.dirty.words[word]);
            let base = word << 6;
            while bits != 0 {
                let slot = base + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if slot < self.values.len() {
                    self.values[slot] = self.initial_values[slot];
                }
            }
        }
        self.dirty.indices.clear();
        if let Some(slot) = self.depth_range_slot {
            self.values[slot][0] = depth_range[0];
            self.values[slot + 1][0] = depth_range[1];
            self.values[slot + 2][0] = depth_range[1] - depth_range[0];
        }
        true
    }

    fn run(&mut self, texture: &Units, budget: &mut usize) -> RunOutcome {
        match execute(&self.code, &self.functions, &mut self.values, &mut self.dirty, texture, budget, self.float_seam) {
            Flow::Next | Flow::Return => {
                let output = *self.values[self.output].first_chunk().unwrap();
                if self.float_seam && output.iter().any(|value| value.is_subnormal()) {
                    RunOutcome::Exhausted
                } else {
                    RunOutcome::Output(output)
                }
            }
            Flow::Exhausted => RunOutcome::Exhausted,
            Flow::Discard | Flow::Break | Flow::Continue => RunOutcome::Discard,
        }
    }
}

pub(in crate::shader) fn is_float_type(ty: BaseType) -> bool {
    matches!(ty, BaseType::Float | BaseType::Vec(_) | BaseType::Mat(_))
}

pub(super) fn lanes(n: usize, f: impl Fn(usize) -> f32) -> Value {
    let mut data = [0.; 16];
    for (i, value) in data[..n].iter_mut().enumerate() {
        *value = f(i);
    }
    data
}

fn resolve_uniform_path(stage: &Stage, path: &str) -> Option<(usize, BaseType, bool)> {
    if path.len() > MAX_SHADER_BYTES {
        return None;
    }
    let bytes = path.as_bytes();
    let mut pos = 0usize;
    let start = pos;
    while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
        pos += 1;
    }
    if pos == start {
        return None;
    }
    let root = &path[start..pos];
    let var = stage.vars.get(root)?;
    if var.storage != Storage::Uniform {
        return None;
    }
    let active = stage.used_globals.contains(root);
    let mut slot = var.slot?;
    let mut ty = var.ty;
    let mut array_len = var.array_len;

    while pos < bytes.len() {
        match bytes[pos] {
            b'[' => {
                let len = array_len?;
                pos += 1;
                let idx_start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                if pos == idx_start || pos >= bytes.len() || bytes[pos] != b']' {
                    return None;
                }
                let idx: usize = path[idx_start..pos].parse().ok()?;
                pos += 1;
                if idx >= len {
                    return None;
                }
                let elem_slots = types::checked_slot_count(ty, None, &stage.structs)?;
                slot = slot.checked_add(idx.checked_mul(elem_slots)?)?;
                array_len = None;
            }
            b'.' => {
                if array_len.is_some() {
                    return None;
                }
                let BaseType::Struct(sid) = ty else { return None };
                pos += 1;
                let f_start = pos;
                while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                    pos += 1;
                }
                if pos == f_start {
                    return None;
                }
                let fname = &path[f_start..pos];
                let mut offset = 0usize;
                let mut matched = None;
                for f in &stage.structs[sid].fields {
                    if f.name == fname {
                        matched = Some((offset, f.ty, f.array_len));
                        break;
                    }
                    offset = offset.checked_add(types::checked_slot_count(f.ty, f.array_len, &stage.structs)?)?;
                }
                let (foff, fty, flen) = matched?;
                slot = slot.checked_add(foff)?;
                ty = fty;
                array_len = flen;
            }
            _ => return None,
        }
    }

    if matches!(ty, BaseType::Struct(_)) {
        return None;
    }
    if slot >= stage.values.len() {
        return None;
    }
    Some((slot, ty, active))
}

fn compute_active_attributes(stage: &Stage) -> Vec<ActiveAttribute> {
    let mut active: Vec<(&str, &Variable)> = stage.vars.iter()
        .filter(|(name, var)| var.storage == Storage::Attribute && stage.used_globals.contains(name.as_str()))
        .map(|(name, var)| (name.as_str(), var))
        .collect();
    active.sort_by_key(|(_, var)| var.order);
    active.into_iter()
        .map(|(name, var)| ActiveAttribute { name: name.to_owned(), slot: var.slot, ty: var.ty })
        .collect()
}

fn compile_stage(source: &str, vertex: bool, essl3: bool) -> (Option<compile::CompileOutput>, String) {
    let mut diagnostics = Diagnostics::default();
    if source.len() > MAX_SHADER_BYTES || !source.is_ascii() {
        diagnostics.global_error("unsupported or invalid shader in the CPU backend");
        return (None, diagnostics.into_log());
    }
    let mut tokens = Vec::new();
    let mut preprocessor = Preprocessor::new(source);
    let eof = loop {
        let token = preprocessor.next(&mut diagnostics);
        if token.kind == Kind::Eof || diagnostics.capped() {
            break token;
        }
        if tokens.len() == MAX_SHADER_BYTES {
            diagnostics.global_error("unsupported or invalid shader in the CPU backend");
            return (None, diagnostics.into_log());
        }
        tokens.push(token);
    };
    if preprocessor.budget_exceeded() || diagnostics.capped() {
        return (None, diagnostics.into_log());
    }
    let invariant_all = preprocessor.invariant_all();
    let parsed = if essl3 {
        parse::Parser::parse_essl3(&tokens, &eof, &mut diagnostics)
    } else {
        parse::Parser::parse(&tokens, &eof, &mut diagnostics)
    };
    let output = parsed.and_then(|items| {
        if essl3 {
            compile::Compiler::compile_essl3(&items, vertex, invariant_all, &mut diagnostics)
        } else {
            compile::Compiler::compile(&items, vertex, invariant_all, &mut diagnostics)
        }
    });
    if output.is_none() && !diagnostics.failed() {
        diagnostics.global_error("unsupported or invalid shader in the CPU backend");
    }
    (output.filter(|_| !diagnostics.failed()), diagnostics.into_log())
}

/// A linked pair of ESSL 1.00 shaders. Samplers initially use unit zero.
pub struct Program {
    vertex: Stage,
    fragment: Stage,
    active_attributes: Vec<ActiveAttribute>,
    varyings: Vec<(usize, usize, usize, bool)>,
    attrib_locations: [Option<String>; 16],
    vertex_attributes: Option<Vec<(usize, usize, BaseType)>>,
    vertex_point_size_slot: Option<usize>,
    fragment_frag_coord_slot: Option<usize>,
    fragment_front_facing_slot: Option<usize>,
    fragment_point_coord_slot: Option<usize>,
    vertex_work_bound: Option<usize>,
    fragment_work_bound: Option<usize>,
    fragment_input_dependent: bool,
    draw_budget: usize,
    draw_budget_cap: usize,
    draw_exhausted: bool,
    cached_fragment: Option<Option<[f32; 4]>>,
}

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Program")
            .field("vertex_operations", &self.vertex.code.len())
            .field("fragment_operations", &self.fragment.code.len())
            .finish_non_exhaustive()
    }
}

impl Program {
    /// Link vertex and fragment shaders, rejecting invalid syntax or inconsistent interfaces.
    pub fn link(vertex: &str, fragment: &str) -> Option<Self> {
        let vs = compile_stage(vertex, true, false).0?;
        let fs = compile_stage(fragment, false, false).0?;
        link::link_stages(vs.stage, fs.stage).0.ok()
    }

    /// Link translated ESSL 3.00 syntax with ESSL 1.00 qualifiers and integer-only operators.
    pub fn link_essl3(vertex: &str, fragment: &str) -> Option<Self> {
        let vs = compile_stage(vertex, true, true).0?;
        let fs = compile_stage(fragment, false, true).0?;
        link::link_stages(vs.stage, fs.stage).0.ok()
    }

    pub(super) fn begin_draw(&mut self) {
        self.draw_budget = self.draw_budget_cap;
        self.cached_fragment = None;
        self.draw_exhausted = self.vertex_work_bound.is_some_and(|bound| bound > self.draw_budget_cap)
            || self.fragment_work_bound.is_some_and(|bound| bound > self.draw_budget_cap);
    }

    #[cfg(test)]
    pub(super) fn set_draw_budget_cap(&mut self, budget: usize) {
        self.draw_budget_cap = budget;
    }

    pub(super) fn draw_exhausted(&self) -> bool {
        self.draw_exhausted
    }

    pub(super) fn charge_draw_work(&mut self, work: usize) -> bool {
        if self.draw_exhausted {
            return false;
        }
        if charge_work(&mut self.draw_budget, work) {
            true
        } else {
            self.draw_exhausted = true;
            false
        }
    }

    /// Bind an active vertex attribute name to a location for location-based draws.
    pub fn bind_attrib_location(&mut self, location: usize, name: &str) -> Option<()> {
        if location >= self.attrib_locations.len() {
            return None;
        }
        for binding in &mut self.attrib_locations {
            if binding.as_deref() == Some(name) {
                *binding = None;
            }
        }
        self.attrib_locations[location] = Some(name.to_owned());
        self.vertex_attributes = self.compute_vertex_attributes();
        Some(())
    }

    fn compute_vertex_attributes(&self) -> Option<Vec<(usize, usize, BaseType)>> {
        let mut used_locs = [false; 16];
        let mut assigned: Vec<(usize, usize, BaseType)> = Vec::new();
        let mut unbound: Vec<(usize, usize, BaseType)> = Vec::new();
        for attr in &self.active_attributes {
            let slot = attr.slot?;
            let ty = attr.ty;
            let slots_needed = ty.attribute_slots();
            let bound = self.attrib_locations.iter().position(|binding| binding.as_deref() == Some(attr.name.as_str()));
            if let Some(loc) = bound
                && loc.checked_add(slots_needed).is_some_and(|end| end <= 16)
                && (loc..loc + slots_needed).all(|l| !used_locs[l])
            {
                used_locs[loc..loc + slots_needed].fill(true);
                assigned.push((loc, slot, ty));
            } else {
                unbound.push((slots_needed, slot, ty));
            }
        }
        for (slots_needed, slot, ty) in unbound {
            if let Some(loc) = (0..=16usize.saturating_sub(slots_needed))
                .find(|&start| (start..start + slots_needed).all(|l| !used_locs[l]))
            {
                used_locs[loc..loc + slots_needed].fill(true);
                assigned.push((loc, slot, ty));
            }
        }
        Some(assigned)
    }

    pub(super) fn vertex_by_location(&mut self, texture: &Units, depth_range: [f32; 2], locations: &[[f32; 4]])
        -> Option<([f32; 4], Vec<f32>, f32)>
    {
        if self.draw_exhausted {
            return None;
        }
        let vertex_setup = VERTEX_SETUP_WORK.saturating_add(self.active_attributes.len());
        if !charge_work(&mut self.draw_budget, vertex_setup) {
            self.draw_exhausted = true;
            return None;
        }
        let stage = &mut self.vertex;
        if !stage.reset_invocation(depth_range, &mut self.draw_budget) {
            self.draw_exhausted = true;
            return None;
        }
        let assigned = self.vertex_attributes.as_ref()?;
        let attribute_work = assigned.iter()
            .map(|&(_, _, ty)| ty.attribute_slots())
            .sum::<usize>()
            .saturating_mul(ATTRIBUTE_WORK);
        if attribute_work > 0 && !charge_work(&mut self.draw_budget, attribute_work) {
            self.draw_exhausted = true;
            return None;
        }
        for &(loc, slot, ty) in assigned {
            let default = [0., 0., 0., 1.];
            if let BaseType::Mat(n) = ty {
                for column in 0..n {
                    let src = locations.get(loc + column).copied().unwrap_or(default);
                    if stage.float_seam && src[..n].iter().any(|value| value.is_subnormal()) {
                        self.draw_exhausted = true;
                        return None;
                    }
                    stage.values[slot][column * n..(column + 1) * n].copy_from_slice(&src[..n]);
                }
            } else {
                let src = locations.get(loc).copied().unwrap_or(default);
                let n = ty.components().min(4);
                if stage.float_seam && is_float_type(ty) && src[..n].iter().any(|value| value.is_subnormal()) {
                    self.draw_exhausted = true;
                    return None;
                }
                stage.values[slot][..n].copy_from_slice(&src[..n]);
            }
            stage.dirty.mark_slot(slot);
        }
        let position = match stage.run(texture, &mut self.draw_budget) {
            RunOutcome::Output(pos) => pos,
            RunOutcome::Discard => return None,
            RunOutcome::Exhausted => {
                self.draw_exhausted = true;
                return None;
            }
        };
        let varying_work = self.varyings.iter()
            .map(|&(_, _, len, _)| len.saturating_mul(VARYING_COMPONENT_WORK))
            .sum::<usize>();
        if varying_work > 0 && !charge_work(&mut self.draw_budget, varying_work) {
            self.draw_exhausted = true;
            return None;
        }
        let mut data = Vec::new();
        for &(src, _, len, is_float) in &self.varyings {
            let values = &stage.values[src][..len];
            if stage.float_seam && is_float && values.iter().any(|value| value.is_subnormal()) {
                self.draw_exhausted = true;
                return None;
            }
            data.extend_from_slice(values);
        }
        let size = self.vertex_point_size_slot.map_or(1., |slot| stage.values[slot][0]);
        if stage.float_seam && (size.is_subnormal() || position.iter().any(|value| value.is_subnormal())) {
            self.draw_exhausted = true;
            return None;
        }
        Some((position, data, size))
    }

    /// Compile and link status paired with error-log presence for the bounded dialect.
    pub fn status(vertex: &str, fragment: &str) -> [(bool, bool); 3] {
        Self::diagnostics(vertex, fragment).map(|(ok, log)| (ok, !log.is_empty()))
    }

    /// Status and diagnostic text for the vertex shader, fragment shader and link, in order.
    /// Shader and link rejection do not raise a WebGL error for this compile sequence.
    pub fn diagnostics(vertex: &str, fragment: &str) -> [(bool, String); 3] {
        let (vertex, vertex_log) = compile_stage(vertex, true, false);
        let (fragment, fragment_log) = compile_stage(fragment, false, false);
        let compiled = [vertex.is_some(), fragment.is_some()];
        let (link_ok, link_log) = match (vertex, fragment) {
            (None, _) => (false, "Vertex shader is not compiled.\n".to_owned()),
            (_, None) => (false, "Fragment shader is not compiled.\n".to_owned()),
            (Some(vs), Some(fs)) => {
                let (res, info) = link::link_stages(vs.stage, fs.stage);
                match res {
                    Ok(_) => (true, info),
                    Err(err) => (false, format!("{info}{err}")),
                }
            }
        };
        [(compiled[0], vertex_log), (compiled[1], fragment_log), (link_ok, link_log)]
    }

    /// Select unit zero or one for a declared sampler.
    pub fn sampler(&mut self, name: &str, unit: usize) -> Option<()> {
        if unit > 1 || name.len() > MAX_SHADER_BYTES { return None; }
        let mut found = false;
        for stage in [&mut self.vertex, &mut self.fragment] {
            if let Some(var) = stage.vars.get(name) {
                if var.ty != BaseType::Sampler2D { return None; }
                let slot = var.slot?;
                stage.initial_values[slot][0] = unit as f32;
                stage.values[slot][0] = unit as f32;
                found = true;
            }
        }
        if found {
            self.cached_fragment = None;
        }
        found.then_some(())
    }

    /// Whether `name` resolves to an active uniform location in any stage (matching WebGL `getUniformLocation`).
    pub fn has_active_uniform(&self, name: &str) -> bool {
        [&self.vertex, &self.fragment].into_iter().any(|stage| {
            resolve_uniform_path(stage, name).is_some_and(|(_, _, active)| active)
        })
    }

    fn update_uniform(&mut self, name: &str, mut update: impl FnMut(&mut Stage, usize, BaseType) -> Option<()>) -> Option<()> {
        let mut found = false;
        for stage in [&mut self.vertex, &mut self.fragment] {
            if let Some((slot, ty, _)) = resolve_uniform_path(stage, name) {
                update(stage, slot, ty)?;
                found = true;
            }
        }
        if found {
            self.cached_fragment = None;
        }
        found.then_some(())
    }

    /// Upload one float, boolean, vector or column-major matrix to all declaring stages.
    pub fn uniform(&mut self, name: &str, data: &[f32]) -> Option<()> {
        self.update_uniform(name, |stage, slot, ty| {
            if !matches!(ty, BaseType::Float | BaseType::Vec(_) | BaseType::Mat(_) | BaseType::Bool | BaseType::BVec(_))
                || data.len() != ty.components()
            {
                return None;
            }
            if matches!(ty, BaseType::Bool | BaseType::BVec(_)) {
                for (i, &val) in data.iter().enumerate() {
                    let lane = if val != 0. { 1. } else { 0. };
                    stage.initial_values[slot][i] = lane;
                    stage.values[slot][i] = lane;
                }
            } else {
                if stage.float_seam && data.iter().any(|value| value.is_subnormal()) {
                    return None;
                }
                stage.initial_values[slot][..data.len()].copy_from_slice(data);
                stage.values[slot][..data.len()].copy_from_slice(data);
            }
            Some(())
        })
    }

    /// Upload a scalar or vector uniform as WebGL `uniform1f` through `uniform4f` do.
    pub fn uniform_f(&mut self, name: &str, data: &[f32]) -> Option<()> {
        self.update_uniform(name, |stage, slot, ty| {
            if !matches!(ty, BaseType::Float | BaseType::Vec(_) | BaseType::Bool | BaseType::BVec(_))
                || data.len() != ty.components()
            {
                return None;
            }
            if matches!(ty, BaseType::Bool | BaseType::BVec(_)) {
                for (i, &val) in data.iter().enumerate() {
                    let lane = if val != 0. { 1. } else { 0. };
                    stage.initial_values[slot][i] = lane;
                    stage.values[slot][i] = lane;
                }
            } else {
                if stage.float_seam && data.iter().any(|value| value.is_subnormal()) {
                    return None;
                }
                stage.initial_values[slot][..data.len()].copy_from_slice(data);
                stage.values[slot][..data.len()].copy_from_slice(data);
            }
            Some(())
        })
    }

    /// Upload a 2x2 matrix uniform as WebGL `uniformMatrix2fv` does.
    pub fn uniform_matrix2(&mut self, name: &str, data: &[f32]) -> Option<()> {
        self.update_uniform(name, |stage, slot, ty| {
            if ty != BaseType::Mat(2) || data.len() != 4 {
                return None;
            }
            if stage.float_seam && data.iter().any(|value| value.is_subnormal()) {
                return None;
            }
            stage.initial_values[slot][..4].copy_from_slice(data);
            stage.values[slot][..4].copy_from_slice(data);
            Some(())
        })
    }

    /// Upload one integer or boolean scalar/vector uniform with exact 32-bit integer values.
    pub fn uniform_i(&mut self, name: &str, data: &[i32]) -> Option<()> {
        self.update_uniform(name, |stage, slot, ty| {
            if ty.is_sampler() {
                if data.len() != 1 || data[0] < 0 || data[0] as usize >= MAX_COMBINED_TEXTURE_IMAGE_UNITS {
                    return None;
                }
                stage.initial_values[slot][0] = data[0] as f32;
                stage.values[slot][0] = data[0] as f32;
                return Some(());
            }
            if !matches!(ty, BaseType::Int | BaseType::IVec(_) | BaseType::Bool | BaseType::BVec(_))
                || data.len() != ty.components()
            {
                return None;
            }
            for (i, &val) in data.iter().enumerate() {
                let lane = if matches!(ty, BaseType::Bool | BaseType::BVec(_)) {
                    if val != 0 { 1. } else { 0. }
                } else {
                    i32_to_lane(val)
                };
                stage.initial_values[slot][i] = lane;
                stage.values[slot][i] = lane;
            }
            Some(())
        })
    }

    pub(super) fn vertex(&mut self, texture: &Units, depth_range: [f32; 2], attributes: &[(&str, &[f32])])
        -> Option<([f32; 4], Vec<f32>, f32)>
    {
        if self.draw_exhausted {
            return None;
        }
        let vertex_setup = VERTEX_SETUP_WORK.saturating_add(self.active_attributes.len());
        if !charge_work(&mut self.draw_budget, vertex_setup) {
            self.draw_exhausted = true;
            return None;
        }
        let stage = &mut self.vertex;
        if !stage.reset_invocation(depth_range, &mut self.draw_budget) {
            self.draw_exhausted = true;
            return None;
        }
        for attr in &self.active_attributes {
            let mut matched: Option<&[f32]> = None;
            for &(key, values) in attributes {
                let scan_work = ATTRIBUTE_SCAN_WORK.saturating_add(key.len());
                if !charge_work(&mut self.draw_budget, scan_work) {
                    self.draw_exhausted = true;
                    return None;
                }
                if key == attr.name.as_str() {
                    if matched.is_some() { return None; }
                    matched = Some(values);
                }
            }
            let values = matched?;
            if values.len() != attr.ty.components() { return None; }
            let work = attr.ty.attribute_slots().saturating_mul(ATTRIBUTE_WORK);
            if work > 0 && !charge_work(&mut self.draw_budget, work) {
                self.draw_exhausted = true;
                return None;
            }
            let slot = attr.slot?;
            if stage.float_seam && is_float_type(attr.ty) && values.iter().any(|value| value.is_subnormal()) {
                self.draw_exhausted = true;
                return None;
            }
            stage.values[slot][..values.len()].copy_from_slice(values);
            stage.dirty.mark_slot(slot);
        }
        let position = match stage.run(texture, &mut self.draw_budget) {
            RunOutcome::Output(pos) => pos,
            RunOutcome::Discard => return None,
            RunOutcome::Exhausted => {
                self.draw_exhausted = true;
                return None;
            }
        };
        let varying_work = self.varyings.iter()
            .map(|&(_, _, len, _)| len.saturating_mul(VARYING_COMPONENT_WORK))
            .sum::<usize>();
        if varying_work > 0 && !charge_work(&mut self.draw_budget, varying_work) {
            self.draw_exhausted = true;
            return None;
        }
        let mut data = Vec::new();
        for &(src, _, len, is_float) in &self.varyings {
            let values = &stage.values[src][..len];
            if stage.float_seam && is_float && values.iter().any(|value| value.is_subnormal()) {
                self.draw_exhausted = true;
                return None;
            }
            data.extend_from_slice(values);
        }
        let size = self.vertex_point_size_slot.map_or(1., |slot| stage.values[slot][0]);
        if stage.float_seam && (size.is_subnormal() || position.iter().any(|value| value.is_subnormal())) {
            self.draw_exhausted = true;
            return None;
        }
        Some((position, data, size))
    }

    pub(super) fn fragment(
        &mut self,
        texture: &Units,
        depth_range: [f32; 2],
        frag_coord: [f32; 4],
        front_facing: bool,
        point_coord: [f32; 2],
        mut inputs: impl Iterator<Item = f32>,
    ) -> Option<[f32; 4]> {
        if self.draw_exhausted {
            return None;
        }
        if !self.fragment_input_dependent
            && let Some(result) = self.cached_fragment
        {
            if !self.charge_draw_work(CACHED_FRAGMENT_WORK) {
                return None;
            }
            return result;
        }
        if !charge_work(&mut self.draw_budget, FRAGMENT_SETUP_WORK) {
            self.draw_exhausted = true;
            return None;
        }
        if !self.fragment.reset_invocation(depth_range, &mut self.draw_budget) {
            self.draw_exhausted = true;
            return None;
        }
        let frag_coord_slot = self.fragment_frag_coord_slot;
        let front_facing_slot = self.fragment_front_facing_slot;
        let point_coord_slot = self.fragment_point_coord_slot;
        let input_work = frag_coord_slot.is_some() as usize
            + front_facing_slot.is_some() as usize
            + point_coord_slot.is_some() as usize
            + self.varyings.iter()
                .map(|&(_, _, len, _)| len.saturating_mul(VARYING_COMPONENT_WORK))
                .sum::<usize>();
        if input_work > 0 && !charge_work(&mut self.draw_budget, input_work) {
            self.draw_exhausted = true;
            return None;
        }
        let float_seam = self.fragment.float_seam;
        if let Some(slot) = frag_coord_slot {
            if float_seam && frag_coord.iter().any(|value| value.is_subnormal()) {
                self.draw_exhausted = true;
                return None;
            }
            self.fragment.values[slot][..4].copy_from_slice(&frag_coord);
            self.fragment.dirty.mark_slot(slot);
        }
        if let Some(slot) = front_facing_slot {
            self.fragment.values[slot][0] = if front_facing { 1. } else { 0. };
            self.fragment.dirty.mark_slot(slot);
        }
        if let Some(slot) = point_coord_slot {
            if float_seam && point_coord.iter().any(|value| value.is_subnormal()) {
                self.draw_exhausted = true;
                return None;
            }
            self.fragment.values[slot][..2].copy_from_slice(&point_coord);
            self.fragment.dirty.mark_slot(slot);
        }
        let mut varying_subnormal = false;
        for &(_, dst, len, is_float) in &self.varyings {
            for value in &mut self.fragment.values[dst][..len] {
                let input = inputs.next().expect("linked varying component");
                if float_seam && is_float && input.is_subnormal() {
                    varying_subnormal = true;
                }
                *value = input;
            }
            self.fragment.dirty.mark_slot(dst);
        }
        if varying_subnormal {
            self.draw_exhausted = true;
            return None;
        }
        let result = match self.fragment.run(texture, &mut self.draw_budget) {
            RunOutcome::Output(color) => Some(color),
            RunOutcome::Discard => None,
            RunOutcome::Exhausted => {
                self.draw_exhausted = true;
                return None;
            }
        };
        if !self.fragment_input_dependent {
            self.cached_fragment = Some(result);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Context, Elements, Primitive};

    fn draw_test_quad(context: &mut Context) -> Option<()> {
        let quad = [
            ([-1., -1., 0., 1.], [0., 0., 0., 1.]),
            ([1., -1., 0., 1.], [1., 0., 0., 1.]),
            ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
            ([1., 1., 0., 1.], [1., 1., 0., 1.]),
            ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
            ([1., -1., 0., 1.], [1., 0., 0., 1.]),
        ];
        let attributes: Vec<[(usize, &[f32]); 2]> = quad
            .iter()
            .map(|(clip, uv)| [(0, &clip[..]), (1, &uv[..])])
            .collect();
        let vertices: Vec<&[(usize, &[f32])]> = attributes.iter().map(|vertex| &vertex[..]).collect();
        context.draw_primitives_by_location(Primitive::Triangles, &vertices)
    }

    const VERTEX: &str = "
        attribute vec2 corner;
        uniform mat2 scale;
        varying vec2 point;
        void main(void) {
            point = corner;
            gl_Position = vec4(scale * corner, 0., 1.);
        }";

    #[test]
    fn user_attributes_interpolate_and_locals_keep_assignment_order() {
        let mut p = Program::link(VERTEX, "
            precision highp float;
            varying vec2 point;
            void main() {
                vec2 v = abs(point.yx);
                vec2 before = v;
                v = v * 0. + vec2(.5);
                gl_FragColor = vec4(before + v / 2., dot(v,v), 1.);
            }").unwrap();
        assert!(p.uniform("scale", &[1.; 3]).is_none());
        p.uniform("scale", &[2.,0.,0.,2.]).unwrap();
        let mut gl = Context::new(Texture::rgba8(1, 1, &[0;4]).unwrap());
        gl.use_program(p);
        gl.draw_arrays([
            &[("corner", &[-0.5,-0.5])],
            &[("corner", &[0.5,-0.5])],
            &[("corner", &[-0.5,0.5])],
        ]).unwrap();
        assert_eq!(gl.read_pixels([0,4,1,1]).unwrap(), [120,183,128,255]);
        assert_eq!(gl.read_pixels([15,15,1,1]).unwrap(), [0;4]);
    }

    #[test]
    fn invalid_programs_fail_before_drawing() {
        for fragment in [
            "varying vec3 point; void main(){gl_FragColor=vec4(point,1.);}",
            "uniform vec2 scale; void main(){gl_FragColor=vec4(scale,0.,1.);}",
            "void main(){vec4 c; gl_FragColor=c;}",
            "void main(){gl_FragColor=vec4(0.).xgra;}",
            "void main(){gl_FragColor=vec4(0.)+vec3(1.);}",
            "void main(){gl_FragColor=texture2D(0.,vec2(1.));}",
            "void main(){gl_FragColor=vec4(1.); } /*",
        ] {
            assert!(Program::link(VERTEX, fragment).is_none(), "{fragment}");
        }
        let nested = format!("void main(){{gl_FragColor={}vec4(0.);}}", "- ".repeat(500));
        assert!(Program::link(VERTEX, &nested).is_none());
    }

    #[test]
    fn calls_preserve_results_and_short_circuit_discard() {
        let mut p = Program::link(VERTEX, "
            precision highp float;
            bool stop() { discard; return true; }
            float sum(float x) {
                float a[2];
                a[0]=x;
                a[1]=x*2.;
                float s=0.;
                for(int i=1;i>=0;i--) s+=a[i];
                return s;
            }
            void main(){
                if(false && stop()) discard;
                gl_FragColor=vec4(sum(.125),sum(.25),0.,1.);
            }").unwrap();
        assert_eq!(
            p.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()),
            Some([0.375, 0.75, 0., 1.])
        );
    }

    #[test]
    fn reject_nonconstant_bounds_index_writes_and_unbounded_expansion() {
        for header in ["i<n;i++", "i<2;i=i+1"] {
            let source = format!("precision highp float;void main(){{int n=2;
                for(int i=0;{header}){{gl_FragColor=vec4(1.);}}}}");
            assert!(Program::link(VERTEX, &source).is_none());
        }
        let inf = "precision highp float;void main(){for(int i=0;i<2;i--){gl_FragColor=vec4(1.);}}";
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let p = Program::link(vs, inf).unwrap();
        let mut ctx = Context::new(crate::Texture::rgba8(1, 1, &[0, 0, 0, 255]).unwrap());
        ctx.use_program(p);
        let t0 = std::time::Instant::now();
        assert!(draw_test_quad(&mut ctx).is_none(), "non-terminating loop must exhaust per-draw budget");
        assert!(t0.elapsed().as_secs_f64() < 1.0, "non-terminating loop took {:?}", t0.elapsed());
    }

    #[test]
    fn finite_257_and_decrementing_loops_compile_and_match_hydrogen() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let cases = [
            (
                "precision highp float;void main(){int s=0;for(int i=0;i<257;i++){s+=1;}gl_FragColor=vec4(float(s)/1024.,0.,0.,1.);}",
                [257. / 1024., 0., 0., 1.],
            ),
            (
                "precision highp float;void main(){int s=0;for(int i=3;i>0;i--){s+=1;}gl_FragColor=vec4(float(s)/4.,0.,0.,1.);}",
                [0.75, 0., 0., 1.],
            ),
        ];
        for (fragment, expected) in cases {
            let [v, f, l] = Program::diagnostics(vs, fragment);
            assert!(v.0 && f.0 && l.0, "{:?}", (v, f, l));
            assert!(v.1.is_empty() && f.1.is_empty() && l.1.is_empty());
            let mut program = Program::link(vs, fragment).unwrap();
            assert_eq!(
                program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()),
                Some(expected)
            );
        }
        let infinite = "precision highp float;void main(){int s=0;for(int i=0;i<2;i--){s+=1;}gl_FragColor=vec4(float(s),0.,0.,1.);}";
        let [v, f, l] = Program::diagnostics(vs, infinite);
        assert!(v.0 && f.0 && l.0);
        assert!(v.1.is_empty() && f.1.is_empty() && l.1.is_empty());
    }

    #[test]
    fn inequality_loops_compile_and_render_like_hydrogen() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let cases = [
            ("precision highp float;void main(){float s=0.;for(float i=0.;i!=2.;i+=1.){s+=1.;}gl_FragColor=vec4(s/4.,0.,0.,1.);}",
             [0.5, 0., 0., 1.]),
            ("precision highp float;void main(){int s=0;for(int i=0;i!=4097;i++){s+=1;}gl_FragColor=vec4(float(s)/8192.,0.,0.,1.);}",
             [4097. / 8192., 0., 0., 1.]),
        ];
        for (fragment, expected) in cases {
            let [v, f, l] = Program::diagnostics(vs, fragment);
            assert!(v.0 && f.0 && l.0, "{:?}", (v, f, l));
            assert!(v.1.is_empty() && f.1.is_empty() && l.1.is_empty());
            let mut program = Program::link(vs, fragment).unwrap();
            assert_eq!(
                program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()),
                Some(expected)
            );
            program.bind_attrib_location(0, "position").unwrap();
            let mut gl = Context::new(Texture::rgba8(1, 1, &[0; 4]).unwrap());
            gl.use_program(program);
            assert!(draw_test_quad(&mut gl).is_some());
            let pixel = expected.map(|v| (v * 255.).round() as u8);
            assert_eq!(gl.read_pixels([0, 0, 16, 16]).unwrap(), [pixel; 256].concat());
        }
    }

    #[test]
    fn fractional_float_loop_estimate_never_exceeds_charge() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        for (step, expected) in [(".005", 600. / 1024.), (".019", 158. / 1024.), (".1", 31. / 512.)] {
            let fragment = format!(
                "precision highp float;void main(){{float s=0.;for(float i=0.;i<3.;i+={step}){{s+=1.;}}gl_FragColor=vec4(s{},0.,0.,1.);}}",
                if step == ".1" { "/512." } else { "/1024." }
            );
            let mut program = Program::link(vs, &fragment).unwrap();
            let _ = program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty());
            program.begin_draw();
            let before = program.draw_budget;
            let result = program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty());
            let charge = before - program.draw_budget;
            assert!(charge > 0);
            assert_eq!(result, Some([expected, 0., 0., 1.]));
            program.set_draw_budget_cap(charge);
            program.begin_draw();
            assert!(!program.draw_exhausted(), "estimate exceeded actual charge {charge} for step {step}");
            assert_eq!(
                program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()),
                result
            );
        }
    }

    #[test]
    fn dot_rounds_each_product_before_accumulating() {
        let delta = 1. / 8192.;
        assert_eq!(builtins::dot(2, |i| [(-1., 1.), (1.+delta, 1.-delta)][i]), 0.);
    }

    #[test]
    fn diagnostics_match_angle_messages_for_types_loops_limits_and_warnings() {
        let vs = "void main(){gl_Position=vec4(1.);}";
        let fs = "precision mediump float;void main(){gl_FragColor=vec4(1.);}";

        let [v, _, l] = Program::diagnostics("void main(){float x=1;gl_Position=vec4(1.);}", fs);
        assert!(!v.0 && !l.0);
        assert_eq!(v.1, "ERROR: 0:1: '=' : cannot convert from 'const int' to 'highp float'\n");
        assert_eq!(l.1, "Vertex shader is not compiled.\n");

        let [v, _, _] = Program::diagnostics("void main(){int n=2;for(int i=0;i<n;i++){}gl_Position=vec4(1.);}", fs);
        assert!(!v.0);
        assert_eq!(v.1, "ERROR: 0:1: 'i' : Loop index cannot be compared with non-constant expression\n");

        let [v, f, l] = Program::diagnostics("uniform vec4 u[4097];void main(){gl_Position=u[0];}", fs);
        assert!(v.0 && f.0 && !l.0);
        assert_eq!(l.1, "VERTEX shader uniforms count exceeds MAX_VERTEX_UNIFORM_VECTORS(4096)\n");

        let [v, f, l] = Program::diagnostics(
            "attribute mat4 m0,m1,m2,m3,m4;void main(){gl_Position=m0[0]+m1[0]+m2[0]+m3[0]+m4[0];}",
            fs,
        );
        assert!(v.0 && f.0 && !l.0);
        assert_eq!(l.1, "Too many attributes (m4)\n");

        let [v, f, l] = Program::diagnostics("#define A__B 1.\nvoid main(){gl_Position=vec4(A__B);}", fs);
        assert!(v.0 && f.0 && l.0);
        assert_eq!(
            v.1,
            "WARNING: 0:1: 'A__B' : macro name with a double underscore is reserved - unintented behavior is possible\n"
        );
        assert!(f.1.is_empty() && l.1.is_empty());

        let [_, f, l] = Program::diagnostics(vs, "precision mediump float;uniform vec4 u[4097];void main(){gl_FragColor=u[0];}");
        assert!(f.0 && !l.0);
        assert_eq!(l.1, "FRAGMENT shader uniforms count exceeds MAX_FRAGMENT_UNIFORM_VECTORS(4096)\n");

        let a17 = "attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;";
        let sum17 = "a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6";
        let [v, f, l] = Program::diagnostics(&format!("{a17}void main(){{gl_Position=vec4(1.);if(true){{gl_Position={sum17};}}}}"), fs);
        assert!(v.0 && f.0 && !l.0 && l.1 == "Too many attributes (b6)\n");

        let [v, f, l] = Program::diagnostics(&format!("{a17}vec4 f(){{return {sum17};}}void main(){{gl_Position=f();}}"), fs);
        assert!(v.0 && f.0 && !l.0 && l.1 == "Too many attributes (b6)\n");

        let [v, f, l] = Program::diagnostics(&format!("{a17}vec4 f(){{return {sum17};}}void main(){{gl_Position=vec4(1.);}}"), fs);
        assert!(v.0 && f.0 && l.0 && l.1.is_empty());

        let [v, _, _] = Program::diagnostics("void main(){int i=0;while(i<2){}gl_Position=vec4(1.);}", fs);
        assert!(!v.0);
        assert_eq!(
            v.1,
            "ERROR: 0:1: 'while' : This type of loop is not allowed\nERROR: 0:1: 'for' : Missing init declaration\nERROR: 0:1: 'i' : Expected loop index\n"
        );

        let [v, _, _] = Program::diagnostics("void main(){do{}while(false);gl_Position=vec4(1.);}", fs);
        assert!(!v.0 && v.1 == "ERROR: 0:1: 'do' : This type of loop is not allowed\n");

        let [v, f, l] = Program::diagnostics(&format!("{a17}void main(){{gl_Position=vec4(1.);if(false){{gl_Position={sum17};}}}}"), fs);
        assert!(v.0 && f.0 && l.0 && l.1.is_empty());

        let [v, _, _] = Program::diagnostics("void main(){int i=0;while(i<2&&true){}gl_Position=vec4(1.);}", fs);
        assert!(!v.0);
        assert_eq!(
            v.1,
            "ERROR: 0:1: 'while' : This type of loop is not allowed\nERROR: 0:1: 'for' : Missing init declaration\nERROR: 0:1: 'for' : Invalid condition\n"
        );

        for inf in ["while(1==1){}", "while(!false){}", "while((true)){}"] {
            let [v, _, _] = Program::diagnostics(&format!("void main(){{{inf}gl_Position=vec4(1.);}}"), fs);
            assert!(!v.0);
            assert_eq!(
                v.1,
                "ERROR: 0:1: 'while' : This type of loop is not allowed\nERROR: 0:1: 'for' : Missing init declaration\nERROR: 0:1: 'for' : Invalid condition\nERROR: 0:1: '' : Infinite loop detected in the shader\n"
            );
        }

        for neg in ["a[-1]", "a[-(1)]", "a[-2147483648]", "a[1-3]"] {
            let [v, _, _] = Program::diagnostics(&format!("void main(){{float a[2];float x={neg};gl_Position=vec4(1.);}}"), fs);
            assert!(!v.0 && v.1 == "ERROR: 0:1: '[]' : index expression is negative\n");
        }

        let paren60 = format!("#if {}1{}\n{vs}\n#endif\n", "(".repeat(60), ")".repeat(60));
        let [v, f, l] = Program::diagnostics(&paren60, fs);
        assert!(v.0 && f.0 && l.0 && v.1.is_empty());

        let mut exp_if = String::from("#define M0 1\n");
        for i in 1..=16 {
            exp_if.push_str(&format!("#define M{i} M{}+M{}\n", i - 1, i - 1));
        }
        exp_if.push_str(&format!("#if M16\n{vs}\n#endif\n"));
        let [v, f, l] = Program::diagnostics(&exp_if, fs);
        assert!(v.0 && f.0 && l.0 && v.1.is_empty());

        let mut over_cap = String::from("#define M0 1\n");
        for i in 1..=22 {
            over_cap.push_str(&format!("#define M{i} M{}+M{}\n", i - 1, i - 1));
        }
        over_cap.push_str(&format!("#if M22 + 1 2 3\n{vs}\n#else\n{vs}\n#endif\n"));
        let [v, _, _] = Program::diagnostics(&over_cap, fs);
        assert!(!v.0);
        assert_eq!(v.1, "ERROR: 0:24: '' : preprocessor conditional token limit exceeded\n");
    }

    #[test]
    fn review_wrong_result_probes_evaluate_accurately() {
        let cases: &[(&str, &str, [f32; 4])] = &[
            (
                "W-struct-field-read",
                "precision highp float;struct S{float a;};void main(){S s=S(.5);gl_FragColor=vec4(s.a,0.,0.,1.);}",
                [0.5, 0., 0., 1.],
            ),
            (
                "W-struct-field-write",
                "precision highp float;struct S{float a;};void main(){S s=S(.5);s.a=.25;gl_FragColor=vec4(s.a,0.,0.,1.);}",
                [0.25, 0., 0., 1.],
            ),
            (
                "W-struct-eq",
                "precision highp float;struct S{float a;};void main(){S x=S(1.);S y=S(2.);gl_FragColor=vec4(x==y?1.:0.,0.,0.,1.);}",
                [0., 0., 0., 1.],
            ),
            (
                "W-break",
                "precision highp float;void main(){float s=0.;for(int i=0;i<4;i++){if(i==2)break;s+=1.;}gl_FragColor=vec4(s/4.,0.,0.,1.);}",
                [0.5, 0., 0., 1.],
            ),
            (
                "W-continue",
                "precision highp float;void main(){float s=0.;for(int i=0;i<4;i++){if(i<2)continue;s+=1.;}gl_FragColor=vec4(s/4.,0.,0.,1.);}",
                [0.5, 0., 0., 1.],
            ),
            (
                "W-out-param",
                "precision highp float;void f(out float x){x=.5;}void main(){float a=0.;f(a);gl_FragColor=vec4(a,0.,0.,1.);}",
                [0.5, 0., 0., 1.],
            ),
            (
                "W-prototype-call",
                "precision highp float;float f();void main(){gl_FragColor=vec4(f(),0.,0.,1.);}float f(){return .5;}",
                [0.5, 0., 0., 1.],
            ),
            (
                "W-swizzle-compound",
                "precision highp float;void main(){vec4 v=vec4(.5);v.x+=.25;gl_FragColor=v;}",
                [0.75, 0.5, 0.5, 0.5],
            ),
            (
                "W-postinc-stmt",
                "precision highp float;void main(){float a=0.;a++;gl_FragColor=vec4(a*.5,0.,0.,1.);}",
                [0.5, 0., 0., 1.],
            ),
        ];
        for &(name, frag, expected) in cases {
            let mut p = Program::link(VERTEX, frag).unwrap_or_else(|| panic!("{name} failed to link"));
            let got = p.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter())
                .unwrap_or_else(|| panic!("{name} discarded"));
            assert_eq!(got, expected, "{name}");
        }
    }

    #[test]
    fn struct_traversal_memoized_and_checked_overflow() {
        let fs = "precision mediump float;void main(){gl_FragColor=vec4(1.);}";
        let mut wide = String::from("struct S0{float a;};\n");
        for lvl in 1..=3 {
            wide.push_str(&format!("struct S{lvl}{{"));
            for k in 0..100 {
                wide.push_str(&format!("S{} f{k};", lvl - 1));
            }
            wide.push_str("};\n");
        }
        let wide_vs = format!("{wide}uniform S3 u;void main(){{gl_Position=vec4(u.f0.f0.f0.a);}}");
        let wide_fs = format!("precision highp float;{wide}uniform S3 u;void main(){{gl_FragColor=vec4(u.f0.f0.f0.a);}}");

        let mut deep = String::from("struct S0{float x;};\n");
        for lvl in 1..=40 {
            deep.push_str(&format!("struct S{lvl}{{S{} a;S{} b;}};\n", lvl - 1, lvl - 1));
        }
        deep.push_str("void main(){S40 s;gl_Position=vec4(1.);}");

        let overflow_vs = "struct S{mat4 a[1000000];};uniform S u[1000000];void main(){u[999999].a[0];gl_Position=vec4(1.);}";
        let overflow_lval = "struct S{mat4 a[1000000];};void main(){S s[1000000];s[999999].a[0]=mat4(1.);gl_Position=vec4(1.);}";

        let t0 = std::time::Instant::now();
        let _ = Program::diagnostics(&wide_vs, &wide_fs);
        assert!(t0.elapsed().as_secs_f32() < 1.0, "wide struct link took {:?}", t0.elapsed());

        let t1 = std::time::Instant::now();
        let d = Program::diagnostics(&deep, fs);
        assert!(!d[0].0);
        assert!(t1.elapsed().as_secs_f32() < 1.0, "deep struct took {:?}", t1.elapsed());

        let t2 = std::time::Instant::now();
        let d1 = Program::diagnostics(overflow_vs, fs);
        let d2 = Program::diagnostics(overflow_lval, fs);
        assert!(!d1[0].0 && !d2[0].0);
        assert!(t2.elapsed().as_secs_f32() < 1.0, "overflow check took {:?}", t2.elapsed());
    }

    #[test]
    fn preprocessor_work_budget_and_diagnostic_cap() {
        let fs = "precision mediump float;void main(){gl_FragColor=vec4(1.);}";
        let mut empty_bomb = String::from("#define A0\n");
        for i in 1..=10 {
            let prev = format!("A{}", i - 1);
            empty_bomb.push_str(&format!(
                "#define A{i} {p} {p} {p} {p} {p} {p} {p} {p} {p} {p}\n",
                p = prev
            ));
        }
        let body_bomb = format!("{empty_bomb}A10\nvoid main(){{gl_Position=vec4(1.);}}");
        let if_bomb = format!("{empty_bomb}#if A10 1\nvoid main(){{gl_Position=vec4(1.);}}\n#endif");
        let mut diag_bomb = String::from("#define E0 $\n");
        for i in 1..=8 {
            let prev = format!("E{}", i - 1);
            diag_bomb.push_str(&format!("#define E{i} {p} {p} {p} {p} {p}\n", p = prev));
        }
        diag_bomb.push_str("E8\nvoid main(){gl_Position=vec4(1.);}");

        for (label, src) in [("empty_body", &body_bomb), ("empty_if", &if_bomb), ("diag_fanout", &diag_bomb)] {
            let start = std::time::Instant::now();
            let d = Program::diagnostics(src, fs);
            let elapsed = start.elapsed();
            assert!(!d[0].0, "{label} should fail compilation");
            assert!(d[0].1.len() <= 65_536, "{label} log exceeded cap: {} bytes", d[0].1.len());
            assert!(elapsed.as_secs_f32() < 1.0, "{label} took {:?}", elapsed);
        }
    }

    #[test]
    fn adversarial_sizes_and_nesting_never_panic() {
        let fs = "precision mediump float;void main(){gl_FragColor=vec4(1.);}";
        let bin4096 = format!("void main(){{float a=1.;gl_Position=vec4({});}}", vec!["a"; 4096].join("+"));
        let post4096 = format!("void main(){{vec4 v=vec4(1.);gl_Position=v{};}}", ".xyzw".repeat(4096));
        let macro_bin = "#define A a+a+a+a+a+a+a+a\n#define B A+A+A+A+A+A+A+A\n#define C B+B+B+B+B+B+B+B\n#define D C+C+C+C+C+C+C+C\nvoid main(){float a=1.;gl_Position=vec4(D);}".to_owned();
        let macro_post = "#define P .xyzw.xyzw.xyzw.xyzw\n#define Q P P P P\n#define R Q Q Q Q\n#define S R R R R\nvoid main(){vec4 v=vec4(1.);gl_Position=v S;}".to_owned();
        let cases = [
            "struct S{mat4 a[2147483647];mat4 b[2147483647];};uniform S u[2147483647];void main(){u[0].a;gl_Position=vec4(1.);}".to_owned(),
            "struct S{mat4 a[65536];};uniform S u[65536];void main(){u[0].a;gl_Position=vec4(1.);}".to_owned(),
            "struct S{mat4 a[4000000000];};uniform S u[4000000000];void main(){u[0].a;gl_Position=vec4(1.);}".to_owned(),
            "uniform vec4 u[2147483648];void main(){gl_Position=vec4(1.);}".to_owned(),
            "varying vec4 v[70000];void main(){gl_Position=vec4(1.);}".to_owned(),
            format!("void main(){{{}{}gl_Position=vec4(1.);}}", "{".repeat(400), "}".repeat(400)),
            format!("void main(){{gl_Position=vec4({}1.{});}}", "(".repeat(400), ")".repeat(400)),
            format!("void main(){{float x=1.;gl_Position=vec4({}x);}}", "- ".repeat(400)),
            format!("void main(){{float x=1.;gl_Position=vec4({}x);}}", "--".repeat(200)),
            format!("void main(){{{}gl_Position=vec4(1.);}}", "if(true)".repeat(300)),
            bin4096,
            post4096,
            macro_bin,
            macro_post,
        ];
        for vs in &cases {
            let _ = Program::diagnostics(vs, fs);
        }
    }

    #[test]
    fn interpreter_semantics_reset_short_circuit_i32_and_builtins() {
        let mut p = Program::link(
            VERTEX,
            "precision highp float;float g=0.;float bump(){float x;x+=.25;return x;}void main(){g+=.5;gl_FragColor=vec4(g,bump(),0.,1.);}",
        ).unwrap();
        for _ in 0..3 {
            assert_eq!(
                p.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
                Some([0.5, 0.25, 0., 1.])
            );
        }

        let mut p = Program::link(
            VERTEX,
            "precision highp float;float kill(){discard;return 1.;}void main(){float a=.5;float b=true?a:(a=.25);float c=false?kill():b;gl_FragColor=vec4(a,c,0.,1.);}",
        ).unwrap();
        assert_eq!(
            p.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
            Some([0.5, 0.5, 0., 1.])
        );

        let mut p = Program::link(
            VERTEX,
            "precision highp float;uniform float u;float g=u;void main(){gl_FragColor=vec4(g,0.,0.,1.);}",
        ).unwrap();
        p.uniform("u", &[0.75]).unwrap();
        assert_eq!(
            p.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
            Some([0.75, 0., 0., 1.])
        );

        let mut p = Program::link(
            VERTEX,
            "precision highp float;uniform int u;void main(){int a=u+1-u;int b=65536;int c=b*b;gl_FragColor=vec4(float(a)*.5,float(c),0.,1.);}",
        ).unwrap();
        p.uniform_i("u", &[16777216]).unwrap();
        assert_eq!(
            p.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
            Some([0.5, 0., 0., 1.])
        );

        let mut p = Program::link(
            VERTEX,
            "precision highp float;uniform samplerCube c;void main(){gl_FragColor=textureCube(c,vec3(1.,0.,0.));}",
        ).unwrap();
        assert_eq!(
            p.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
            Some([0., 0., 0., 1.])
        );
    }

    #[test]
    fn per_draw_work_budget_bounds_nested_loops_and_bulk_copies() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let nested = "precision highp float;void main(){float s=0.;for(int i=0;i<256;i++)for(int j=0;j<256;j++)for(int k=0;k<256;k++)s+=.0001;gl_FragColor=vec4(s,0.,0.,1.);}";
        let p = Program::link(vs, nested).unwrap();
        let mut ctx = Context::new(crate::Texture::rgba8(1, 1, &[0, 0, 0, 255]).unwrap());
        ctx.use_program(p);
        let t0 = std::time::Instant::now();
        assert!(draw_test_quad(&mut ctx).is_none(), "triple 256 loop must exhaust per-draw budget");
        assert!(t0.elapsed().as_secs_f64() < 1.0, "triple 256 loop took {:?}", t0.elapsed());

        let bulk = "precision highp float;
            struct A{mat4 a,b,c,d;};
            struct B{A a,b,c,d;};
            struct C{B a,b,c,d;};
            struct D{C a,b,c,d;};
            void main(){D x;D y;for(int i=0;i<100;i++){y=x;}gl_FragColor=y.a.a.a.a[0];}";
        let p2 = Program::link(vs, bulk).unwrap();
        ctx.use_program(p2);
        let t1 = std::time::Instant::now();
        assert!(draw_test_quad(&mut ctx).is_some(), "100-iteration bulk struct copy must fit the draw budget");
        assert!(t1.elapsed().as_secs_f64() < 1.0, "bulk copy loop took {:?}", t1.elapsed());
        assert_eq!(ctx.read_pixels([0, 0, 16, 16]).unwrap(), vec![0u8; 16 * 16 * 4]);
    }

    #[test]
    fn bulk_copy_runtime_exhaustion_charges_and_rolls_back_atomically() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let bulk = "precision highp float;
            struct A{mat4 a,b,c,d;};
            struct B{A a,b,c,d;};
            struct C{B a,b,c,d;};
            struct D{C a,b,c,d;};
            void main(){D x;D y;for(int i=0;i<100;i++){y=x;}gl_FragColor=y.a.a.a.a[0]+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let mut program = Program::link(vs, bulk).unwrap();
        program.bind_attrib_location(0, "position").unwrap();
        program.set_draw_budget_cap(1_000_000);
        let mut gl = Context::new(Texture::rgba8(1, 1, &[255; 4]).unwrap());
        gl.use_program(program);
        gl.clear([11, 22, 33, 44]);
        gl.depth_range(0.25, 0.75).unwrap();
        gl.depth_test(true);
        let before_color = gl.read_pixels([0, 0, 16, 16]).unwrap();
        let before_depth = gl.depth;
        let start = std::time::Instant::now();
        assert!(draw_test_quad(&mut gl).is_none());
        let elapsed = start.elapsed();
        let charged = gl.program.draw_budget_cap - gl.program.draw_budget;
        assert!(charged > 0);
        assert!(elapsed.as_secs_f64() < 1.0, "bulk exhaustion took {elapsed:?}");
        assert_eq!(gl.read_pixels([0, 0, 16, 16]).unwrap(), before_color);
        assert_eq!(gl.depth, before_depth);
    }

    #[test]
    fn global_and_local_state_resets_between_invocations() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let fs = "precision highp float;
            float g;
            float init = 3.;
            float arr[4];
            void main() {
                g += 1.;
                arr[2] += g;
                float l = arr[2];
                gl_FragColor = vec4(g*0.25, arr[2]*0.25, (l+init)*0.25, 1.);
            }";
        let mut program = Program::link(vs, fs).unwrap();
        let expected = Some([0.25, 0.25, 1., 1.]);
        for _ in 0..3 {
            program.begin_draw();
            assert_eq!(
                program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()),
                expected
            );
        }
        let vs_global = "attribute vec4 position;
            vec4 g;
            void main(){
                g += vec4(1.,0.,0.,0.);
                gl_Position = position + g*1e-20;
            }";
        let fs_global = "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
        let mut gl = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
        let mut program = Program::link(vs_global, fs_global).unwrap();
        program.bind_attrib_location(0, "position").unwrap();
        gl.use_program(program);
        assert!(draw_test_quad(&mut gl).is_some());
        assert_eq!(gl.read_pixels([0, 0, 16, 16]).unwrap(), [255, 0, 0, 255].repeat(256));
    }

    #[test]
    fn wide_struct_equality_in_loops_exhausts_the_draw_budget() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let fields: String = (0..1000).map(|i| format!("vec4 f{i};")).collect();
        let fs = format!("precision highp float;struct S{{{fields}}};
            void main(){{S a;S b;float s=0.;
            for(int i=0;i<256;i++)for(int j=0;j<256;j++){{if(a==b)s+=1.;}}
            gl_FragColor=vec4(s);}}");
        let mut ctx = Context::new(crate::Texture::rgba8(1, 1, &[0, 0, 0, 255]).unwrap());
        ctx.use_program(Program::link(vs, &fs).unwrap());
        let t0 = std::time::Instant::now();
        assert!(draw_test_quad(&mut ctx).is_none());
        assert!(t0.elapsed().as_secs_f64() < 1.0, "struct equality loop took {:?}", t0.elapsed());
    }

    #[test]
    fn uniform_pairings_match_webgl_setter_families() {
        let vs = "attribute vec2 position;void main(){gl_Position=vec4(position,0.,1.);}";
        let mut program = Program::link(vs, "precision highp float;uniform int i;void main(){gl_FragColor=vec4(float(i)*.25,0.,0.,1.);}").unwrap();
        program.uniform_i("i", &[3]).unwrap();
        assert!(program.uniform("i", &[1.0]).is_none());
        assert!(program.uniform_f("i", &[1.0]).is_none());
        assert_eq!(
            program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()),
            Some([0.75, 0., 0., 1.])
        );
        let mut program = Program::link(vs, "precision highp float;uniform bool b;void main(){gl_FragColor=vec4(b?1.:0.,0.,0.,1.);}").unwrap();
        program.uniform("b", &[f32::NAN]).unwrap();
        assert_eq!(
            program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()),
            Some([1., 0., 0., 1.])
        );
        let mut program = Program::link(vs, "precision highp float;uniform mat2 m;void main(){gl_FragColor=vec4(m[0],m[1]);}").unwrap();
        assert!(program.uniform_f("m", &[0.25, 0.5, 0.75, 1.0]).is_none());
        assert!(program.uniform_i("m", &[1, 2, 3, 4]).is_none());
        assert!(program.uniform_matrix2("m", &[0.25, 0.5, 0.75]).is_none());
        program.uniform_matrix2("m", &[0.25, 0.5, 0.75, 1.0]).unwrap();
        assert_eq!(
            program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()),
            Some([0.25, 0.5, 0.75, 1.])
        );
        let mut program = Program::link(vs, "precision highp float;uniform sampler2D s;void main(){gl_FragColor=texture2D(s,vec2(.5));}").unwrap();
        let texel = [255u8, 128, 64, 255].map(|c| f32::from(c) * (1. / 255.));
        let sample = |program: &mut Program| {
            program.fragment(
                &[Some(crate::Texture::rgba8(1, 1, &[255, 128, 64, 255]).unwrap()), None],
                [0., 1.],
                [0.5, 0.5, 0., 1.],
                true,
                [0., 0.],
                std::iter::empty(),
            )
        };
        assert!(program.uniform_i("s", &[-1]).is_none());
        assert!(program.uniform_i("s", &[64]).is_none());
        assert!(program.uniform_i("s", &[100]).is_none());
        program.begin_draw();
        assert_eq!(sample(&mut program), Some(texel));
        assert!(program.uniform_i("s", &[63]).is_some());
        program.begin_draw();
        assert_eq!(sample(&mut program), Some([0., 0., 0., 1.]));
        program.uniform_i("s", &[5]).unwrap();
        program.begin_draw();
        assert_eq!(sample(&mut program), Some([0., 0., 0., 1.]));
        program.uniform_i("s", &[0]).unwrap();
        assert!(program.uniform_i("s", &[64]).is_none());
        program.begin_draw();
        assert_eq!(sample(&mut program), Some(texel));
    }

    #[test]
    fn essl3_integer_and_float_traps_abort_without_output() {
        let vs = "#version 100\nprecision highp float;\nattribute vec2 a_pos;\nvoid main(){gl_Position=vec4(a_pos,0.0,1.0);}\n";
        let int_fs = "#version 100\nprecision highp float;\nuniform int a;\nuniform int b;\nvoid main(){int v=a/b;gl_FragColor=vec4(float(v),0.0,0.0,1.0);}\n";
        let mut program = Program::link_essl3(vs, int_fs).expect("integer program");
        program.uniform_i("a", &[-2147483648]).unwrap();
        program.uniform_i("b", &[-1]).unwrap();
        program.begin_draw();
        assert_eq!(program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()), None);
        assert!(program.draw_exhausted());
        let float_fs = "#version 100\nprecision highp float;\nuniform float u;\nvoid main(){float x=1.0/u;gl_FragColor=vec4(x,0.0,0.0,1.0);}\n";
        let mut program = Program::link_essl3(vs, float_fs).expect("float program");
        program.uniform_f("u", &[f32::MAX]).unwrap();
        program.begin_draw();
        assert_eq!(program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()), None);
        assert!(program.draw_exhausted());
        let in_seam_fs = "#version 100\nprecision highp float;\nuniform int a;\nuniform int b;\nvoid main(){int v=a/b;gl_FragColor=vec4(float(v),0.0,0.0,1.0);}\n";
        let mut program = Program::link_essl3(vs, in_seam_fs).expect("scalar program");
        program.uniform_i("a", &[7]).unwrap();
        program.uniform_i("b", &[4]).unwrap();
        program.begin_draw();
        assert_eq!(program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], std::iter::empty()), Some([1., 0., 0., 1.]));
    }

    #[test]
    fn matrix_attributes_upload_each_column_from_its_location() {
        let quad = [
            ([-1., -1., 0., 1.], [0., 0., 0., 1.]),
            ([1., -1., 0., 1.], [1., 0., 0., 1.]),
            ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
            ([1., 1., 0., 1.], [1., 1., 0., 1.]),
            ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
            ([1., -1., 0., 1.], [1., 0., 0., 1.]),
        ];
        let render = |vertex: &str| {
            let fragment = "precision highp float;varying highp vec4 v;void main(){gl_FragColor=v;}";
            let mut program = Program::link(vertex, fragment).unwrap();
            program.bind_attrib_location(0, "position").unwrap();
            program.bind_attrib_location(1, "texcoord").unwrap();
            let mut gl = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            gl.use_program(program);
            gl.clear([0; 4]);
            let vertices: Vec<[(usize, &[f32]); 2]> = quad
                .iter()
                .map(|(clip, uv)| [(0, &clip[..]), (1, &uv[..])])
                .collect();
            let inputs: Vec<&[(usize, &[f32])]> = vertices.iter().map(|v| &v[..]).collect();
            gl.draw_primitives_by_location(Primitive::Triangles, &inputs).unwrap();
            gl.read_pixels([0, 0, 16, 16]).unwrap()
        };
        let matrix2 = "attribute mat2 position;varying highp vec4 v;void main(){v=vec4(position[0]*.5+.5,position[1]);gl_Position=vec4(position[0],0.,1.);}";
        let vector2 = "attribute vec4 position;attribute vec4 texcoord;varying highp vec4 v;void main(){v=vec4(position.xy*.5+.5,texcoord.xy);gl_Position=vec4(position.xy,0.,1.);}";
        assert_eq!(render(matrix2), render(vector2));

        let matrix3 = "attribute mat3 position;varying highp vec4 v;void main(){v=vec4(position[0].x*.5+.5,position[1].x,position[2].x*.5+.5,position[1].y);gl_Position=vec4(position[0].xy,0.,1.);}";
        let vector3 = "attribute vec4 position;attribute vec4 texcoord;varying highp vec4 v;void main(){v=vec4(position.x*.5+.5,texcoord.x,.5,texcoord.y);gl_Position=vec4(position.xy,0.,1.);}";
        assert_eq!(render(matrix3), render(vector3));

        let matrix4 = "attribute mat4 position;varying highp vec4 v;void main(){v=vec4(position[0].x*.5+.5,position[1].x,position[2].x*.5+.5,position[3].w);gl_Position=vec4(position[0].xy,0.,1.);}";
        let vector4 = "attribute vec4 position;attribute vec4 texcoord;varying highp vec4 v;void main(){v=vec4(position.x*.5+.5,texcoord.x,.5,1.);gl_Position=vec4(position.xy,0.,1.);}";
        assert_eq!(render(matrix4), render(vector4));
    }

    #[test]
    #[ignore = "release calibration"]
    fn calibration_budget_exhausting_draws_stay_within_200ms() {
        const VS: &str = "attribute vec4 position;void main(){gl_Position=position;}";
        fn time_draw(label: &str, fragment: &str, linear: bool) -> std::time::Duration {
            let mut program = Program::link(VS, fragment).unwrap_or_else(|| panic!("{label} failed to link"));
            program.bind_attrib_location(0, "position").unwrap();
            let data: Vec<u8> = (0..8u32 * 8 * 4).map(|i| (i * 37) as u8).collect();
            let mut texture = crate::Texture::rgba8(8, 8, &data).unwrap();
            if linear {
                texture.sampling(crate::Filter::Linear, [crate::Wrap::Clamp; 2]).unwrap();
            }
            let mut context = Context::new(texture);
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            let start = std::time::Instant::now();
            let result = draw_test_quad(&mut context);
            let elapsed = start.elapsed();
            assert!(result.is_none(), "{label} draw unexpectedly succeeded");
            assert_eq!(context.program.draw_budget, 0, "{label} did not exhaust runtime budget");
            assert!(context.program.draw_exhausted(), "{label} draw not marked exhausted");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }

        let scalar = "precision highp float;void main(){float s=0.;for(int i=0;i<1024;i++){s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;}gl_FragColor=vec4(s*1e-9,0.,0.,1.)+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let vec4 = "precision highp float;uniform vec4 u;void main(){vec4 a=vec4(0.);for(int i=0;i<4096;i++){a=a+u;}gl_FragColor=vec4(a.x*1e-9,0.,0.,1.)+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let mat2 = "precision highp float;uniform mat2 u;void main(){mat2 a=mat2(0.);for(int i=0;i<4096;i++){a=a+u;}gl_FragColor=vec4(a[0],a[1])+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let mat3 = "precision highp float;uniform mat3 u;void main(){mat3 a=mat3(0.);for(int i=0;i<2304;i++){a=a+u;}gl_FragColor=vec4(a[0],0.)+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let mat4 = "precision highp float;uniform mat4 u;void main(){mat4 a=mat4(0.);for(int i=0;i<1536;i++){a=a+u;}gl_FragColor=a[0]+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let mat4_mat4 = "precision highp float;uniform mat4 u;void main(){mat4 a=mat4(1.);for(int i=0;i<512;i++){a=a*u;}gl_FragColor=a[0]+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let mat4_vec4 = "precision highp float;uniform mat4 u;void main(){vec4 a=vec4(1.);for(int i=0;i<1536;i++){a=u*a;}gl_FragColor=a+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let nearest = "precision highp float;uniform sampler2D image;void main(){vec4 c=vec4(0.);for(int i=0;i<4096;i++){c=texture2D(image,vec2(.5,.5));}gl_FragColor=c+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let linear = "precision highp float;uniform sampler2D image;void main(){vec4 c=vec4(0.);for(int i=0;i<2048;i++){c=texture2D(image,vec2(.5,.5));}gl_FragColor=c+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let proj = "precision highp float;uniform sampler2D image;void main(){vec4 c=vec4(0.);for(int i=0;i<1536;i++){c=texture2DProj(image,vec3(.5,.5,1.));}gl_FragColor=c+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let struct_copy = "precision highp float;struct A{mat4 a,b,c,d;};struct B{A a,b,c,d;};struct C{B a,b,c,d;};struct D{C a,b,c,d;};void main(){D x;D y;for(int i=0;i<150;i++){y=x;}gl_FragColor=y.a.a.a.a[0]+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let array_copy = "precision highp float;struct E{mat4 a,b,c,d;};E first[8];E second[8];void main(){for(int r=0;r<400;r++){for(int i=0;i<8;i++){second[i]=first[i];}}gl_FragColor=second[0].a[0]+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let calls = "precision highp float;float f(float x){return x*.5+.25;}void main(){float s=0.;for(int i=0;i<2048;i++){s+=f(s);}gl_FragColor=vec4(s*1e-9,0.,0.,1.)+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";
        let discard = "precision highp float;void main(){float s=0.;for(int i=0;i<4096;i++){s+=1.;s+=1.;s+=1.;s+=1.;}if(gl_FragCoord.x>-1.)discard;gl_FragColor=vec4(s*1e-9,0.,0.,1.);}";
        let nested = "precision highp float;void main(){float s=0.;for(int i=0;i<128;i++){for(int j=0;j<128;j++){if(j>i)break;s+=1.;}}gl_FragColor=vec4(s*1e-6,0.,0.,1.)+vec4(gl_FragCoord.x*1e-9,0.,0.,0.);}";

        let mut max = std::time::Duration::ZERO;
        for (label, fragment, linear) in [
            ("scalar", scalar, false),
            ("vec4 arithmetic", vec4, false),
            ("mat2 arithmetic", mat2, false),
            ("mat3 arithmetic", mat3, false),
            ("mat4 arithmetic", mat4, false),
            ("mat4*mat4", mat4_mat4, false),
            ("mat4*vec4", mat4_vec4, false),
            ("texture2D nearest", nearest, false),
            ("texture2D linear", linear, true),
            ("texture2DProj linear", proj, true),
            ("struct copy", struct_copy, false),
            ("array copy", array_copy, false),
            ("function calls", calls, false),
            ("discard", discard, false),
            ("nested dependent loops", nested, false),
        ] {
            let elapsed = time_draw(label, fragment, linear);
            eprintln!("calibration {label:24} {:8.3} ms", elapsed.as_secs_f64() * 1000.);
            max = max.max(elapsed);
        }
        eprintln!("calibration max {:8.3} ms", max.as_secs_f64() * 1000.);

        fn time_quads(label: &str, vertex: &str, fragment: &str, quads: usize) -> std::time::Duration {
            let mut program = Program::link(vertex, fragment).unwrap_or_else(|| panic!("{label} failed to link"));
            program.bind_attrib_location(0, "position").unwrap();
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            static QUAD: [[f32; 4]; 6] = [
                [-1., -1., 0., 1.],
                [1., -1., 0., 1.],
                [-1., 1., 0., 1.],
                [1., 1., 0., 1.],
                [-1., 1., 0., 1.],
                [1., -1., 0., 1.],
            ];
            let attributes: Vec<[(usize, &[f32]); 1]> = (0..quads * 6)
                .map(|i| [(0, &QUAD[i % 6][..])])
                .collect();
            let inputs: Vec<&[(usize, &[f32])]> = attributes.iter().map(|vertex| &vertex[..]).collect();
            let start = std::time::Instant::now();
            let result = context.draw_primitives_by_location(Primitive::Triangles, &inputs);
            let elapsed = start.elapsed();
            assert!(result.is_none(), "{label} draw unexpectedly succeeded");
            assert_eq!(context.program.draw_budget, 0, "{label} did not exhaust runtime budget");
            assert!(context.program.draw_exhausted(), "{label} draw not marked exhausted");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }

        let globals: String = (0..15).map(|i| format!("float a{i}[4368];")).collect();
        let reset_vs = "attribute vec4 position;varying highp vec4 v;void main(){v=position;gl_Position=position;}";
        let reset_fs = format!(
            "precision highp float;varying highp vec4 v;{globals}
             void main(){{float s=0.;for(int i=0;i<100;i++){{s+=1.;}}gl_FragColor=v+vec4(s*1e-20,0.,0.,0.);}}"
        );
        let minimal_vs = reset_vs;
        let minimal_fs = "precision highp float;varying highp vec4 v;void main(){gl_FragColor=v;}";
        let vertex_heavy_vs = format!(
            "attribute vec4 position;{globals}
             void main(){{float s=0.;for(int i=0;i<256;i++){{s+=1.;}}gl_Position=position+vec4(s*1e-20,0.,0.,0.);}}"
        );
        let vertex_heavy_fs = "precision highp float;void main(){gl_FragColor=vec4(1.);}";
        for (label, vertex, fragment, quads) in [
            ("reset-heavy globals", reset_vs, reset_fs.as_str(), 80),
            ("minimal varying fragment", minimal_vs, minimal_fs, 25_000),
            ("vertex-heavy globals", vertex_heavy_vs.as_str(), vertex_heavy_fs, 2_000),
            (
                "cached constant quads",
                "attribute vec4 position;void main(){gl_Position=position;}",
                "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}",
                25_000,
            ),
        ] {
            let elapsed = time_quads(label, vertex, fragment, quads);
            eprintln!("calibration {label:24} {:8.3} ms", elapsed.as_secs_f64() * 1000.);
            max = max.max(elapsed);
        }
        eprintln!("calibration max {:8.3} ms", max.as_secs_f64() * 1000.);

        fn time_elements(
            label: &str,
            vertex: &str,
            fragment: &str,
            points: &[[u8; 2]],
            indices: &[u8],
        ) -> std::time::Duration {
            let program = Program::link(vertex, fragment).unwrap_or_else(|| panic!("{label} failed to link"));
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            let start = std::time::Instant::now();
            let result = context.draw_elements(Primitive::Triangles, points, [false; 2], Elements::Bytes(indices));
            let elapsed = start.elapsed();
            assert!(result.is_none(), "{label} draw unexpectedly succeeded");
            assert_eq!(context.program.draw_budget, 0, "{label} did not exhaust runtime budget");
            assert!(context.program.draw_exhausted(), "{label} draw not marked exhausted");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }

        let element_vs = "attribute vec2 position;void main(){gl_Position=vec4(position,0.,1.);}";
        let element_fs = "precision highp float;void main(){gl_FragColor=vec4(gl_FragCoord.x*1e-9,0.,0.,1.);}";
        let constant_fs = "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
        let mixed_points = [[8, 8], [8, 8], [8, 8], [7, 7], [9, 7], [7, 9]];
        let mut mixed = Vec::with_capacity(6_000_000);
        mixed.extend(std::iter::repeat_n([0u8, 1, 2], 500_000).flatten());
        mixed.extend(std::iter::repeat_n([3u8, 4, 5], 1_500_000).flatten());
        let tiny_points = [[7, 7], [9, 7], [7, 9]];
        let tiny: Vec<u8> = std::iter::repeat_n([0u8, 1, 2], 2_000_000).flatten().collect();
        let degenerate_points = [[8, 8], [8, 8], [8, 8]];
        let degenerate: Vec<u8> = std::iter::repeat_n([0u8, 1, 2], 500_000).flatten().collect();
        let culled_points = [[16, 16], [16, 15], [15, 16]];
        let culled: Vec<u8> = std::iter::repeat_n([0u8, 1, 2], 500_000).flatten().collect();
        let culled_vs = "attribute vec2 position;void main(){gl_Position=vec4(position*4.,0.,1.);}";
        for (label, vertex, fragment, points, indices) in [
            ("mixed degenerate+tiny", element_vs, element_fs, &mixed_points[..], &mixed[..]),
            ("tiny elements", element_vs, element_fs, &tiny_points[..], &tiny[..]),
            ("degenerate cached", element_vs, constant_fs, &degenerate_points[..], &degenerate[..]),
            ("culled elements", culled_vs, element_fs, &culled_points[..], &culled[..]),
        ] {
            let elapsed = time_elements(label, vertex, fragment, points, indices);
            eprintln!("calibration {label:24} {:8.3} ms", elapsed.as_secs_f64() * 1000.);
            max = max.max(elapsed);
        }

        fn time_attribute_scan(label: &str) -> std::time::Duration {
            let name = "a".repeat(250);
            let unmatched = format!("{}b", "a".repeat(249));
            let vertex = format!("attribute vec4 {name};void main(){{gl_Position={name};}}");
            let fragment = "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
            let program = Program::link(&vertex, fragment).unwrap_or_else(|| panic!("{label} failed to link"));
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            let value = [0., 0., 0., 1.];
            let mut entries: Vec<(&str, &[f32])> = Vec::with_capacity(1_000_001);
            entries.push((name.as_str(), &value[..]));
            entries.extend(std::iter::repeat_n((unmatched.as_str(), &value[..]), 1_000_000));
            let start = std::time::Instant::now();
            let result = context.draw_arrays([&entries[..], &entries[..], &entries[..]]);
            let elapsed = start.elapsed();
            assert!(result.is_none(), "{label} draw unexpectedly succeeded");
            assert_eq!(context.program.draw_budget, 0, "{label} did not exhaust runtime budget");
            assert!(context.program.draw_exhausted(), "{label} draw not marked exhausted");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }
        let elapsed = time_attribute_scan("attribute name scan");
        eprintln!("calibration {:24} {:8.3} ms", "attribute name scan", elapsed.as_secs_f64() * 1000.);
        max = max.max(elapsed);

        fn time_locations(label: &str, attributes: &[&[(usize, &[f32])]]) -> std::time::Duration {
            let vertex = "void main(){}";
            let fragment = "precision highp float;void main(){gl_FragColor=vec4(1.);}";
            let program = Program::link(vertex, fragment).unwrap_or_else(|| panic!("{label} failed to link"));
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            context.clear([9, 8, 7, 6]);
            let before = context.read_pixels([0, 0, 16, 16]).unwrap();
            let start = std::time::Instant::now();
            let result = context.draw_primitives_by_location(Primitive::Triangles, attributes);
            let elapsed = start.elapsed();
            assert!(result.is_none(), "{label} draw unexpectedly succeeded");
            assert_eq!(context.program.draw_budget, 0, "{label} did not exhaust runtime budget");
            assert!(context.program.draw_exhausted(), "{label} draw not marked exhausted");
            assert_eq!(context.read_pixels([0, 0, 16, 16]).unwrap(), before, "{label} changed readback");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }

        let mut padded = [[0f32; 16]; 16];
        for (index, slot) in padded.iter_mut().enumerate() {
            slot[..4].copy_from_slice(&[index as f32, 0., 0., 1.]);
        }
        let mut shuffled = [0usize; 16];
        for (index, location) in shuffled.iter_mut().enumerate() {
            *location = (index * 7 + 3) % 16;
        }
        let entries: Vec<(usize, &[f32])> = shuffled.iter().map(|&location| (location, &padded[location][..4])).collect();
        let location_probe = vec![&entries[..]; 2_000_000];
        let elapsed = time_locations("location entries probe", &location_probe);
        eprintln!("calibration {:24} {:8.3} ms", "location entries probe", elapsed.as_secs_f64() * 1000.);
        max = max.max(elapsed);
        let empty_locations: &[(usize, &[f32])] = &[];
        let empty_location_probe = vec![empty_locations; 2_000_000];
        let elapsed = time_locations("empty location tables", &empty_location_probe);
        eprintln!("calibration {:24} {:8.3} ms", "empty location tables", elapsed.as_secs_f64() * 1000.);
        max = max.max(elapsed);

        fn time_named_storage(label: &str, attributes: &[&[(&str, &[f32])]]) -> std::time::Duration {
            let vertex = "void main(){}";
            let fragment = "precision highp float;void main(){gl_FragColor=vec4(1.);}";
            let mut program = Program::link(vertex, fragment).unwrap_or_else(|| panic!("{label} failed to link"));
            program.bind_attrib_location(0, "position").unwrap();
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            context.clear([9, 8, 7, 6]);
            let before = context.read_pixels([0, 0, 16, 16]).unwrap();
            let start = std::time::Instant::now();
            let result = context.draw_primitives(Primitive::Triangles, attributes);
            let elapsed = start.elapsed();
            assert!(result.is_none(), "{label} draw unexpectedly succeeded");
            assert_eq!(context.program.draw_budget, 0, "{label} did not exhaust runtime budget");
            assert!(context.program.draw_exhausted(), "{label} draw not marked exhausted");
            assert_eq!(context.read_pixels([0, 0, 16, 16]).unwrap(), before, "{label} changed readback");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }

        let empty_named: &[(&str, &[f32])] = &[];
        let named_storage_probe = vec![empty_named; 2_000_000];
        let elapsed = time_named_storage("named vertex storage", &named_storage_probe);
        eprintln!("calibration {:24} {:8.3} ms", "named vertex storage", elapsed.as_secs_f64() * 1000.);
        max = max.max(elapsed);

        fn long_inactive_attributes() -> String {
            let attributes: String = (0..64)
                .map(|index| {
                    let prefix = format!("inactive_{index}_");
                    let name = format!("{prefix}{}", "a".repeat(200 - prefix.len()));
                    format!("attribute vec4 {name};")
                })
                .collect();
            format!("{attributes}void main(){{gl_Position=vec4(0.,0.,0.,1.);}}")
        }

        fn time_inactive_attributes(label: &str, indexed: bool) -> std::time::Duration {
            let vertex = long_inactive_attributes();
            let fragment = "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
            let program = Program::link(&vertex, fragment).unwrap_or_else(|| panic!("{label} failed to link"));
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            context.clear([9, 8, 7, 6]);
            let before = context.read_pixels([0, 0, 16, 16]).unwrap();
            let empty: &[(&str, &[f32])] = &[];
            let named = vec![empty; 2_000_000];
            let points = vec![[8u8, 8]; 65_536];
            let indices: Vec<u16> = (0..2_000_000).map(|i| (i % 65_536) as u16).collect();
            let start = std::time::Instant::now();
            let result = if indexed {
                context.draw_elements(Primitive::Points, &points, [false; 2], Elements::Shorts(&indices))
            } else {
                context.draw_primitives(Primitive::Triangles, &named)
            };
            let elapsed = start.elapsed();
            assert!(result.is_none(), "{label} draw unexpectedly succeeded");
            assert_eq!(context.program.draw_budget, 0, "{label} did not exhaust runtime budget");
            assert!(context.program.draw_exhausted(), "{label} draw not marked exhausted");
            assert_eq!(context.read_pixels([0, 0, 16, 16]).unwrap(), before, "{label} changed readback");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }
        for (label, indexed) in [
            ("inactive attr primitives", false),
            ("inactive attr elements", true),
        ] {
            let elapsed = time_inactive_attributes(label, indexed);
            eprintln!("calibration {label:24} {:8.3} ms", elapsed.as_secs_f64() * 1000.);
            max = max.max(elapsed);
        }

        fn time_unused_globals(label: &str) -> std::time::Duration {
            let declarations = |prefix: &str| -> String {
                (0..18).flat_map(|index| {
                    let stem = format!("{prefix}_{index}_");
                    let name = format!("{stem}{}", "b".repeat(140 - stem.len()));
                    [
                        format!("uniform vec4 {name};"),
                        format!("varying vec4 {name}_v;"),
                        format!("uniform sampler2D {name}_s;"),
                    ]
                }).collect()
            };
            let vertex = format!(
                "attribute vec4 position;{}void main(){{gl_Position=position;}}",
                declarations("v")
            );
            let fragment = format!(
                "precision highp float;{}void main(){{float s=gl_FragCoord.x*1e-9+(gl_FrontFacing?1.:0.)+gl_PointCoord.x*0.;\
                 for(int i=0;i<1024;i++){{s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;s+=1.;}}\
                 gl_FragColor=vec4(s*1e-9,0.,0.,1.);}}",
                declarations("f")
            );
            let mut program = Program::link(&vertex, &fragment).unwrap_or_else(|| panic!("{label} failed to link"));
            program.bind_attrib_location(0, "position").unwrap();
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            context.clear([9, 8, 7, 6]);
            let before = context.read_pixels([0, 0, 16, 16]).unwrap();
            let start = std::time::Instant::now();
            let result = draw_test_quad(&mut context);
            let elapsed = start.elapsed();
            assert!(result.is_none(), "{label} draw unexpectedly succeeded");
            assert_eq!(context.program.draw_budget, 0, "{label} did not exhaust runtime budget");
            assert!(context.program.draw_exhausted(), "{label} draw not marked exhausted");
            assert_eq!(context.read_pixels([0, 0, 16, 16]).unwrap(), before, "{label} changed readback");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }
        let elapsed = time_unused_globals("unused long globals");
        eprintln!("calibration {:24} {:8.3} ms", "unused long globals", elapsed.as_secs_f64() * 1000.);
        max = max.max(elapsed);

        {
            let mut program = Program::link(
                "void main(){}",
                "precision highp float;void main(){gl_FragColor=vec4(1.);}",
            ).unwrap();
            let long_name = "a".repeat(10_000_000);
            let start = std::time::Instant::now();
            assert!(!program.has_active_uniform(&long_name));
            assert!(program.uniform(&long_name, &[0.]).is_none());
            let elapsed = start.elapsed();
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "long uniform name took {elapsed:?}, limit {limit:?}");
            eprintln!("calibration {:24} {:8.3} ms", "long uniform name", elapsed.as_secs_f64() * 1000.);
            max = max.max(elapsed);
        }

        fn time_sparse_elements(label: &str) -> std::time::Duration {
            let program = Program::link(
                "attribute vec2 position;void main(){gl_Position=vec4(position,0.,1.);}",
                "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}",
            ).unwrap_or_else(|| panic!("{label} failed to link"));
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            let cap = program.draw_budget_cap;
            assert!(program.vertex_work_bound.is_none_or(|bound| bound <= cap), "{label} vertex preflight");
            assert!(program.fragment_work_bound.is_none_or(|bound| bound <= cap), "{label} fragment preflight");
            context.use_program(program);
            let points = vec![[8u8, 8]; 65536];
            let indices = [65535u16];
            let start = std::time::Instant::now();
            let result = context.draw_elements(Primitive::Points, &points, [false; 2], Elements::Shorts(&indices));
            let elapsed = start.elapsed();
            assert!(result.is_some(), "{label} draw unexpectedly failed");
            assert!(cap - context.program.draw_budget >= 65536, "{label} did not charge index table");
            let limit = if cfg!(debug_assertions) {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(200)
            };
            assert!(elapsed <= limit, "{label} took {elapsed:?}, limit {limit:?}");
            elapsed
        }
        let elapsed = time_sparse_elements("sparse element table");
        eprintln!("calibration {:24} {:8.3} ms", "sparse element table", elapsed.as_secs_f64() * 1000.);
        max = max.max(elapsed);

        let v15_vs = "attribute vec2 position;attribute vec2 texcoord;varying highp vec2 uv;void main(){uv=texcoord;gl_Position=vec4(position,0.,1.);}";
        let v15_fs = "precision highp float;void main(){float s=0.;for(int i=0;i<64;i++)for(int j=0;j<64;j++)for(int k=0;k<64;k++)s+=1.;gl_FragColor=vec4(s/262144.,0.,0.,1.);}";
        let mut v15 = Program::link(v15_vs, v15_fs).unwrap();
        v15.bind_attrib_location(0, "position").unwrap();
        v15.bind_attrib_location(1, "texcoord").unwrap();
        let mut gl = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
        gl.use_program(v15);
        let cap = gl.program.draw_budget_cap;
        let start = std::time::Instant::now();
        assert!(draw_test_quad(&mut gl).is_some());
        let elapsed = start.elapsed();
        let limit = if cfg!(debug_assertions) {
            std::time::Duration::from_secs(5)
        } else {
            std::time::Duration::from_millis(200)
        };
        assert!(elapsed <= limit, "v15 cached quad took {elapsed:?}, limit {limit:?}");
        eprintln!("calibration {:24} {:8.3} ms", "v15 cached quad", elapsed.as_secs_f64() * 1000.);
        max = max.max(elapsed);
        let spent = cap - gl.program.draw_budget;
        eprintln!(
            "v15 spent={spent} budget={MAX_DRAW_WORK} headroom={:.3}x",
            MAX_DRAW_WORK as f64 / spent as f64
        );
        assert!(MAX_DRAW_WORK >= spent * 4, "V15 headroom below 4x: spent {spent} budget {MAX_DRAW_WORK}");
        eprintln!("calibration max {:8.3} ms", max.as_secs_f64() * 1000.);
    }

    #[test]
    fn attribute_name_scan_is_charged_and_duplicates_stay_invalid() {
        let name = "a".repeat(250);
        let unmatched = format!("{}b", "a".repeat(249));
        let vs = format!("attribute vec4 {name};void main(){{gl_Position={name};}}");
        let fs = "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
        let mut gl = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
        gl.use_program(Program::link(&vs, fs).unwrap());
        let value = [0., 0., 0., 1.];
        let entries = [(name.as_str(), &value[..]), (unmatched.as_str(), &value[..])];
        assert!(gl.draw_arrays([&entries[..], &entries[..], &entries[..]]).is_some());
        gl.clear([7, 8, 9, 10]);
        let duplicate = [(name.as_str(), &value[..]), (name.as_str(), &value[..])];
        assert!(gl.draw_arrays([&duplicate[..], &duplicate[..], &duplicate[..]]).is_none());
        assert_eq!(gl.read_pixels([0, 0, 16, 16]).unwrap(), [7, 8, 9, 10].repeat(256));
        let mut huge: Vec<(&str, &[f32])> = Vec::with_capacity(1_000_001);
        huge.push((name.as_str(), &value[..]));
        huge.extend(std::iter::repeat_n((unmatched.as_str(), &value[..]), 1_000_000));
        let start = std::time::Instant::now();
        assert!(gl.draw_arrays([&huge[..], &huge[..], &huge[..]]).is_none());
        assert!(start.elapsed().as_secs_f64() < 1.0, "attribute scan took {:?}", start.elapsed());
        assert_eq!(gl.program.draw_budget, 0);
        assert!(gl.program.draw_exhausted());
        assert_eq!(gl.read_pixels([0, 0, 16, 16]).unwrap(), [7, 8, 9, 10].repeat(256));
    }

    #[test]
    fn v15_cached_quad_fits_budget_with_headroom() {
        let vs = "attribute vec2 position;attribute vec2 texcoord;varying highp vec2 uv;void main(){uv=texcoord;gl_Position=vec4(position,0.,1.);}";
        let fs = "precision highp float;void main(){float s=0.;for(int i=0;i<64;i++)for(int j=0;j<64;j++)for(int k=0;k<64;k++)s+=1.;gl_FragColor=vec4(s/262144.,0.,0.,1.);}";
        let mut program = Program::link(vs, fs).unwrap();
        program.bind_attrib_location(0, "position").unwrap();
        program.bind_attrib_location(1, "texcoord").unwrap();
        let mut gl = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
        gl.use_program(program);
        gl.clear([0; 4]);
        let cap = gl.program.draw_budget_cap;
        assert!(draw_test_quad(&mut gl).is_some());
        let spent = cap - gl.program.draw_budget;
        assert!(spent > 0);
        assert_eq!(gl.read_pixels([0, 0, 16, 16]).unwrap(), [255, 0, 0, 255].repeat(256));
        assert!(MAX_DRAW_WORK >= spent * 4, "budget {MAX_DRAW_WORK} < 4 * {spent}");
    }

    #[test]
    fn struct_equality_compares_int_fields_by_type() {
        let fs = "precision highp float;
            struct S { int x; };
            struct N { S s; ivec2 v; };
            void main() {
                S a = S(-1);
                S b = S(-1);
                S z = S(0);
                S m = S(-2147483647 - 1);
                N n1 = N(S(-1), ivec2(-1, 0));
                N n2 = N(S(-1), ivec2(-1, -2147483647 - 1));
                gl_FragColor = vec4(
                    a == b ? 1. : 0.,
                    z == m ? 1. : 0.,
                    n1 == n2 ? 1. : 0.,
                    a != b ? 0. : 1.
                );
            }";
        let mut p = Program::link(VERTEX, fs).unwrap();
        assert_eq!(
            p.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
            Some([1., 0., 0., 1.])
        );
    }
    fn evaluate_fragment(shader: &str) -> Option<[f32; 4]> {
        let mut program = Program::link(VERTEX, shader)?;
        program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter())
    }

    #[test]
    fn variable_size_limits_and_constructors_match_angle() {
        let fs = "precision mediump float;void main(){gl_FragColor=vec4(1.);}";
        let [v, _, _] = Program::diagnostics("void main(){float a[16383];gl_Position=vec4(a[0]);}", fs);
        assert!(v.0, "{}", v.1);
        let [v, _, _] = Program::diagnostics("void main(){float a[16384];gl_Position=vec4(a[0]);}", fs);
        assert_eq!(v.1, "ERROR: 0:1: 'a' : Size of declared private variable exceeds implementation-defined limit\n");

        let [v, _, _] = Program::diagnostics("uniform vec4 a[134217727];void main(){gl_Position=vec4(1.);}", fs);
        assert!(v.0, "{}", v.1);
        let [v, _, _] = Program::diagnostics("uniform vec4 a[134217728];void main(){gl_Position=a[0];}", fs);
        assert_eq!(v.1, "ERROR: 0:1: 'a' : Size of declared variable exceeds implementation-defined limit\n");

        let [v, _, _] = Program::diagnostics(
            "void f(float x[100000]){gl_Position=vec4(x[0]);}void main(){gl_Position=vec4(1.);}",
            fs,
        );
        assert_eq!(v.1, "ERROR: 0:1: 'x' : Size of declared private variable exceeds implementation-defined limit\n");

        let declarations = |count: usize| {
            (0..count).map(|i| format!("float a{i}[16383];")).collect::<String>()
        };
        let ok = format!("void main(){{{}gl_Position=vec4(a0[0]);}}", declarations(256));
        let [v, _, _] = Program::diagnostics(&ok, fs);
        assert!(v.0, "{}", v.1);
        let over = format!("void main(){{{}gl_Position=vec4(a0[0]);}}", declarations(257));
        let [v, _, _] = Program::diagnostics(&over, fs);
        assert_eq!(v.1, "ERROR: 0:?: '' : Total size of declared private variables exceeds implementation-defined limit\n");

        let [v, _, _] = Program::diagnostics(
            "void main(){float[100000](0.);gl_Position=vec4(1.);}",
            fs,
        );
        assert!(v.1.contains("ERROR: 0:1: '[]' : array constructor supported in GLSL ES 3.00 and above only\n"), "{}", v.1);
        assert!(v.1.contains("Size of declared private variable exceeds implementation-defined limit"), "{}", v.1);
        assert!(v.1.contains("ERROR: 0:1: 'constructor' : array constructor needs one argument per array element\n"), "{}", v.1);

        let [v, _, _] = Program::diagnostics(
            "struct S{float a[46341];};struct T{S a[46341];};void main(){T t;gl_Position=vec4(t.a[2].a[3]);}",
            fs,
        );
        assert_eq!(v.1, "ERROR: 0:1: 't' : Size of declared variable exceeds implementation-defined limit\n");

        let [v, _, _] = Program::diagnostics(
            "void main(){float[2] a;gl_Position=vec4(1.);}",
            fs,
        );
        assert_eq!(v.1, "ERROR: 0:1: 'first-class array' : not supported\n");

        let [v, _, _] = Program::diagnostics(
            "void main(){float a[2]=float[2](1.,2.);gl_Position=vec4(a[0]);}",
            fs,
        );
        assert_eq!(
            v.1,
            "ERROR: 0:1: '[]' : array constructor supported in GLSL ES 3.00 and above only\n\
             ERROR: 0:1: '[]' : first-class arrays (array initializer) supported in GLSL ES 3.00 and above only\n\
             ERROR: 0:1: '=' : Invalid operation for arrays\n\
             ERROR: 0:1: '=' : cannot convert from 'const array[2] of float' to 'highp array[2] of float'\n"
        );
    }

    #[test]
    fn parser_paren_depth_limit_accepts_2048_and_refuses_2049() {
        let fs = "precision mediump float;void main(){gl_FragColor=vec4(1.);}";
        let source = |n: usize| format!(
            "void main(){{gl_Position=vec4({}1.0{},0.,0.,1.);}}",
            "(".repeat(n), ")".repeat(n)
        );
        let [v, _, _] = Program::diagnostics(&source(2048), fs);
        assert!(v.0, "{}", v.1);
        let [v, _, _] = Program::diagnostics(&source(2049), fs);
        assert_eq!(v.1, "ERROR: Expression too complex.\n");
    }

    #[test]
    fn nested_dynamic_lvalues_compile_and_evaluate() {
        let shader = "precision highp float;struct S{vec2 v;};void f(inout float x){x=.5;}void main(){
            vec2 a[2];a[0]=vec2(0.);a[1]=vec2(.25,.25);
            for(int i=0;i<2;i++)a[i][1]=.5;
            mat3 m=mat3(0.);for(int i=0;i<3;i++)m[i][1]=.25;
            S s[2];for(int i=0;i<2;i++)s[i].v[1]=.75;
            vec3 b[2];for(int i=0;i<2;i++)f(b[i][2]);
            gl_FragColor=vec4(a[1].x+a[1].y,m[1][1],s[1].v[1],b[1][2]);}";
        assert_eq!(evaluate_fragment(shader), Some([0.75, 0.25, 0.75, 0.5]));

        let shader = "precision highp float;void main(){mat3 m=mat3(0.);for(int i=1;i<2;i++){m[i][2]=.5;m[i][0]+=.25;}gl_FragColor=vec4(m[1][0],m[1][2],0.,1.);}";
        assert_eq!(evaluate_fragment(shader), Some([0.25, 0.5, 0., 1.]));
    }

    #[test]
    fn call_depth_limit_and_deep_control_flow_are_bounded() {
        let chain = |count: usize| {
            let mut fs = String::from("precision highp float;float f0(float x){return x;}");
            for i in 1..count {
                fs.push_str(&format!("float f{i}(float x){{return f{}(x);}}", i - 1));
            }
            fs.push_str(&format!("void main(){{gl_FragColor=vec4(f{}(1.),0.,0.,1.);}}", count - 1));
            fs
        };
        let ok = chain(255);
        let [_, f, l] = Program::diagnostics(VERTEX, &ok);
        assert!(f.0 && l.0, "{}", f.1);
        let over = chain(256);
        let [_, f, _] = Program::diagnostics(VERTEX, &over);
        assert_eq!(f.1, "ERROR: Call stack too deep (larger than 256) in function: main\n");

        let source = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut functions = String::from("precision highp float;");
                let depth = 100;
                for i in 0..11 {
                    functions.push_str(&format!("void f{i}(){{"));
                    functions.push_str(&"if(true){".repeat(depth));
                    if i > 0 {
                        functions.push_str(&format!("f{}();", i - 1));
                    }
                    functions.push_str(&"}".repeat(depth));
                    functions.push('}');
                }
                functions.push_str("void main(){f10();gl_FragColor=vec4(1.);}");
                let mut program = Program::link(VERTEX, &functions).unwrap();
                let start = std::time::Instant::now();
                assert!(program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()).is_none());
                assert!(start.elapsed().as_secs_f64() < 1.0);
            })
            .unwrap();
        assert!(source.join().is_ok());
    }

    #[test]
    fn transcendental_precision_matches_swiftshader_and_angle_folding() {
        let draw = |fragment: &str, uniforms: &[(&str, &[f32])]| {
            let mut program = Program::link(
                "attribute vec4 position;void main(){gl_Position=position;}",
                fragment,
            ).unwrap();
            for &(name, values) in uniforms {
                program.uniform(name, values).unwrap();
            }
            let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
            context.use_program(program);
            context.clear([0; 4]);
            assert!(draw_test_quad(&mut context).is_some());
            context.read_pixels([0, 0, 1, 1]).unwrap()
        };
        assert_eq!(draw("precision highp float;void main(){gl_FragColor=vec4(sin(1000.)*.5+.5,0.,0.,1.);}", &[]), [233, 0, 0, 255]);
        assert_eq!(draw("precision highp float;uniform float u;void main(){gl_FragColor=vec4(sin(u)*.5+.5,0.,0.,1.);}", &[("u", &[1000.])]), [233, 0, 0, 255]);
        assert_eq!(draw("precision highp float;uniform float u;void main(){gl_FragColor=vec4(exp2(u)*.25,0.,0.,1.);}", &[("u", &[1.7])]), [207, 0, 0, 255]);
        assert_eq!(draw("precision highp float;uniform float u;void main(){gl_FragColor=vec4(log2(u)*.25,0.,0.,1.);}", &[("u", &[3.5])]), [115, 0, 0, 255]);
        assert_eq!(
            draw("precision mediump float;uniform float u;void main(){float p=inversesqrt(u);gl_FragColor=vec4(fract(p*100000.),fract(p*1000.),0.,1.);}", &[("u", &[3.])]),
            [7, 89, 0, 255],
        );
        assert_eq!(
            draw("precision highp float;uniform float s;void main(){mat2 m=mat2(1.,2.,3.,4.);mat2 r=m/s;gl_FragColor=vec4(r[0],r[1]);}", &[("s", &[7.])]),
            [36, 73, 109, 146],
        );
        let hash = draw(
            "precision highp float;void main(){vec2 p=gl_FragCoord.xy/16.;float h1=fract(sin(dot(p,vec2(12.9898,78.233)))*43758.5453);float h2=fract(sin(p.x*1000.+p.y*123.456)*43758.5453);float h3=fract(sin(dot(p*1000.,vec2(12.9898,78.233)))*43758.5453);gl_FragColor=vec4(h1,h2,h3,1.);}",
            &[],
        );
        assert_eq!(hash, [169, 210, 212, 255]);
        assert_eq!(
            draw("precision highp float;void main(){gl_FragColor=vec4(fract(sin(-1234.5)*100.),fract(cos(5678.25)*100.),fract(exp2(-1234.5*.01)*100.),fract(log2(abs(5678.25))*100.));}", &[]),
            [117, 57, 5, 31],
        );
    }

    #[test]
    fn bool_uniforms_normalize_nonzero_values() {
        let fs = "precision highp float;uniform bool b;uniform bvec2 v;void main(){gl_FragColor=vec4(float(b),v.x?1.:0.,v.y?1.:0.,1.);}";
        let mut program = Program::link(VERTEX, fs).unwrap();
        program.uniform("b", &[-0.25]).unwrap();
        program.uniform("v", &[0.5, -0.0]).unwrap();
        assert_eq!(
            program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
            Some([1., 1., 0., 1.])
        );
        program.uniform_i("b", &[-7]).unwrap();
        program.uniform_i("v", &[0, 3]).unwrap();
        assert_eq!(
            program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
            Some([1., 0., 1., 1.])
        );
        program.uniform_i("b", &[0]).unwrap();
        assert_eq!(
            program.fragment(&[None, None], [0., 1.], [0.5, 0.5, 0., 1.], true, [0., 0.], [0., 0.].into_iter()),
            Some([0., 0., 1., 1.])
        );
    }

    #[test]
    fn bind_attrib_location_and_location_draw_follow_bindings() {
        let vs = "attribute vec2 first;attribute vec2 second;void main(){gl_Position=vec4(second,0.,1.);}";
        let fs = "precision mediump float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
        let mut program = Program::link(vs, fs).unwrap();
        assert!(program.bind_attrib_location(16, "first").is_none());
        program.bind_attrib_location(0, "second").unwrap();
        program.bind_attrib_location(1, "first").unwrap();
        let mut context = Context::new(crate::Texture::rgba8(1, 1, &[0; 4]).unwrap());
        context.use_program(program);
        context.clear([0; 4]);
        let quad = [
            ([-1., -1., 0., 1.], [0., 0., 0., 1.]),
            ([1., -1., 0., 1.], [1., 0., 0., 1.]),
            ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
            ([1., 1., 0., 1.], [1., 1., 0., 1.]),
            ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
            ([1., -1., 0., 1.], [1., 0., 0., 1.]),
        ];
        let attributes: Vec<[(usize, &[f32]); 2]> = quad
            .iter()
            .map(|(clip, uv)| [(0, &clip[..]), (1, &uv[..])])
            .collect();
        let vertices: Vec<&[(usize, &[f32])]> = attributes.iter().map(|vertex| &vertex[..]).collect();
        context.draw_primitives_by_location(Primitive::Triangles, &vertices).unwrap();
        assert_eq!(context.read_pixels([2, 2, 1, 1]).unwrap(), [255, 0, 0, 255]);
        assert_eq!(context.read_pixels([12, 12, 1, 1]).unwrap(), [255, 0, 0, 255]);
    }

}

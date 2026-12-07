//! HIR -> bytecode. A single pass per function with a bump register allocator:
//! locals get fixed registers for their scope, temporaries are stacked above them, and a call's
//! arguments are built in place at the top of the frame so the callee's frame starts there.
use crate::bytecode::*;
use crate::hir::*;
use crate::ty::*;
use gobo_syntax::ast::{BinOp, UnOp};
use gobo_syntax::{Diagnostic, Span};
use std::collections::HashMap;

/// A computed value waiting to be stored: prim registers (and their width) or an rc register.
#[derive(Clone, Copy)]
enum Val {
    P(u8, u16),
    R(u8),
}

/// Where a `match` leaves its value.
#[derive(Clone, Copy)]
enum Target {
    P(u8),
    R(u8),
}

enum Leaf {
    Set(Val),
    Push(Val),
    /// A map or set operation on the container at the end of the path: `op` with the container
    /// register in `a` (insert) or `b` (remove, whose result goes to `dst`).
    Map {
        op: Op,
        x: u8,
        y: u8,
        dst: Option<u8>,
    },
}

#[derive(Clone, Copy)]
struct Meta {
    param_slots: u16,
    ret_slots: u16,
    rc_params: u16,
    ret_rc: bool,
}

/// Knobs for the L0 ablation benchmarks; the default turns every optimization on.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Emit fused compare-and-jump instructions (falls back per function when a jump is too far).
    pub fuse_compare_jumps: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            fuse_compare_jumps: true,
        }
    }
}

pub fn compile(hir: &Hir) -> Result<Program, Vec<Diagnostic>> {
    compile_with(hir, Options::default())
}

pub fn compile_with(hir: &Hir, opts: Options) -> Result<Program, Vec<Diagnostic>> {
    let types = Types {
        structs: &hir.structs,
        tab: &hir.tab,
    };
    let metas: Vec<Meta> = hir
        .fns
        .iter()
        .map(|f| {
            let mut m = Meta {
                param_slots: 0,
                ret_slots: types.width(f.ret),
                rc_params: 0,
                ret_rc: types.is_rc(f.ret),
            };
            for p in &f.params {
                let t = f.locals[p.local as usize].ty;
                if types.is_rc(t) {
                    m.rc_params += 1;
                } else {
                    m.param_slots += types.width(t);
                }
            }
            m
        })
        .collect();
    let mut funcs = Vec::new();
    let mut errors = Vec::new();
    for (i, f) in hir.fns.iter().enumerate() {
        let mut result = None;
        let modes: &[bool] = if opts.fuse_compare_jumps {
            &[true, false]
        } else {
            &[false]
        };
        for &fused in modes {
            let mut c = FnCompiler::new(hir, f, &metas, fused);
            c.run();
            if let Some(e) = c.error {
                errors.push(e);
                break;
            }
            if c.relax {
                continue; // a fused jump did not fit: redo without fusing
            }
            result = Some(c.finish(metas[i]));
            break;
        }
        if let Some(r) = result {
            funcs.push(r);
        }
    }
    if errors.is_empty() {
        Ok(Program {
            funcs,
            // the logging builtins are ops (`LogGate`, `Log`), not host functions: no host binds them
            host: hir
                .host
                .iter()
                .filter(|h| !crate::log::is_builtin(&h.name))
                .cloned()
                .collect(),
            structs: hir.structs.clone(),
            tab: hir.tab.clone(),
            strings: hir.strings.clone(),
            ecs: hir.ecs.clone(),
            asset_deps: hir.asset_deps.clone(),
            prelude_fns: hir.prelude_fns as u32,
        })
    } else {
        Err(errors)
    }
}

struct FnCompiler<'a> {
    hir: &'a Hir,
    f: &'a HirFn,
    metas: &'a [Meta],
    fused: bool,
    relax: bool,
    error: Option<Diagnostic>,
    code: Vec<u32>,
    spans: Vec<u32>,
    consts: Vec<u64>,
    const_ix: HashMap<u64, u16>,
    cur_span: u32,
    reg_of: Vec<u32>,
    next: u32,
    max: u32,
    rc_next: u32,
    rc_max: u32,
    /// Nesting depth of the walk (it moves to a fresh stack segment every few levels).
    depth: u32,
    /// The loops being compiled, innermost last.
    loops: Vec<LoopCtx>,
    /// Debug info under construction: every local with its register and scope (see
    /// [`LocalVar`]); an `end` of `u32::MAX` is closed in `finish`.
    dbg: Vec<(LocalVar, LocalId)>,
}

/// The jumps of `break` and `continue` waiting for their targets.
#[derive(Default)]
struct LoopCtx {
    breaks: Vec<usize>,
    conts: Vec<usize>,
}

fn cmp_negate(op: BinOp) -> BinOp {
    match op {
        BinOp::Lt => BinOp::Ge,
        BinOp::Le => BinOp::Gt,
        BinOp::Gt => BinOp::Le,
        BinOp::Ge => BinOp::Lt,
        BinOp::Eq => BinOp::Ne,
        BinOp::Ne => BinOp::Eq,
        o => o,
    }
}

impl<'a> FnCompiler<'a> {
    fn new(hir: &'a Hir, f: &'a HirFn, metas: &'a [Meta], fused: bool) -> Self {
        FnCompiler {
            hir,
            f,
            metas,
            fused,
            relax: false,
            error: None,
            code: Vec::new(),
            spans: Vec::new(),
            consts: Vec::new(),
            const_ix: HashMap::new(),
            cur_span: f.span.start,
            reg_of: vec![0; f.locals.len()],
            next: 0,
            max: 0,
            rc_next: 0,
            rc_max: 0,
            depth: 0,
            loops: Vec::new(),
            dbg: Vec::new(),
        }
    }

    /// Record that local `id` now lives in its register (`reg_of`), from the next instruction.
    fn note_local(&mut self, id: LocalId, param: bool) {
        let l = &self.f.locals[id as usize];
        let (rc, w) = (self.rc(l.ty), self.width(l.ty));
        let _ = w;
        self.dbg.push((
            LocalVar {
                name: l.name.clone(),
                ty: l.ty,
                reg: self.reg_of[id as usize] as u8,
                rc,
                start: self.code.len() as u32,
                end: u32::MAX,
                param,
            },
            id,
        ));
    }

    /// A `let` whose value is built: the variable is in scope from here.
    fn local_ready(&mut self, id: LocalId) {
        let here = self.code.len() as u32;
        if let Some((v, _)) = self.dbg.iter_mut().rev().find(|(_, i)| *i == id) {
            v.start = here;
        }
    }

    /// The scope of these `let`s ends here.
    fn locals_end(&mut self, ids: &[LocalId]) {
        let here = self.code.len() as u32;
        for (v, i) in self.dbg.iter_mut().rev() {
            if ids.contains(i) && v.end == u32::MAX {
                v.end = here;
            }
        }
    }

    /// Close the scopes still open: until the end of the function, or until another local takes
    /// over (part of) its registers.
    fn debug_locals(&self) -> Vec<LocalVar> {
        let n = self.code.len() as u32;
        let mut out: Vec<LocalVar> = Vec::with_capacity(self.dbg.len());
        for (k, (v, _)) in self.dbg.iter().enumerate() {
            let mut v = v.clone();
            if v.end == u32::MAX {
                let w = if v.rc { 1 } else { self.width(v.ty).max(1) } as u32;
                let (lo, hi) = (v.reg as u32, v.reg as u32 + w);
                v.end = self.dbg[k + 1..]
                    .iter()
                    .filter(|(o, _)| {
                        let ow = if o.rc { 1 } else { self.width(o.ty).max(1) } as u32;
                        o.rc == v.rc
                            && o.start >= v.start
                            && (o.reg as u32) < hi
                            && (o.reg as u32 + ow) > lo
                    })
                    .map(|(o, _)| o.start)
                    .min()
                    .unwrap_or(n)
                    .max(v.start);
            }
            out.push(v);
        }
        out
    }

    fn finish(self, m: Meta) -> Function {
        let locals = self.debug_locals();
        let rc_locals = self.rc_max as u16;
        let (may_yield, self_stride) = (self.f.may_yield, self.self_stride());
        Function {
            name: self.f.name.clone(),
            code: self.code,
            consts: self.consts,
            spans: self.spans,
            param_tys: self
                .f
                .params
                .iter()
                .map(|p| self.f.locals[p.local as usize].ty)
                .collect(),
            ret_ty: self.f.ret,
            ret_rc: m.ret_rc,
            param_slots: m.param_slots,
            ret_slots: m.ret_slots,
            prim_regs: (self.max.max(m.param_slots as u32).max(m.ret_slots as u32)) as u16,
            rc_params: m.rc_params,
            rc_locals,
            // room for the outgoing rc arguments of every call
            rc_regs: rc_locals + 4,
            closure_sig: self.f.closure_sig,
            may_yield,
            self_stride,
            locals,
        }
    }

    /// The width of a leading `var self` that is a behaviour instance (see
    /// [`Function::self_stride`]): the first prim parameter, named `self`.
    fn self_stride(&self) -> u16 {
        let mut off = 0u16;
        for p in &self.f.params {
            let l = &self.f.locals[p.local as usize];
            if self.rc(l.ty) {
                continue;
            }
            let is_behaviour = match l.ty {
                Ty::Struct(sid) => {
                    let name = &self.hir.structs[sid as usize].name;
                    self.hir.ecs.behaviours.iter().any(|b| &b.name == name)
                }
                _ => false,
            };
            return if off == 0 && p.var && l.name == "self" && is_behaviour {
                self.width(l.ty)
            } else {
                0
            };
        }
        let _ = &mut off;
        0
    }

    fn fail(&mut self, code: &'static str, msg: String, span: Span) {
        if self.error.is_none() {
            self.error = Some(Diagnostic::error(code, msg, span));
        }
    }

    /// Evaluating `e` cannot change any local (no assignment, call, block or loop inside).
    fn pure_read(e: &HExpr) -> bool {
        match &e.kind {
            HKind::Int(_)
            | HKind::Float(_)
            | HKind::Bool(_)
            | HKind::Str(_)
            | HKind::None
            | HKind::Local(_)
            | HKind::Unit => true,
            HKind::Field(b, _)
            | HKind::Comp(b, _)
            | HKind::Unary(_, b)
            | HKind::Cast(b)
            | HKind::ListLen(b)
            | HKind::StrLen(b)
            | HKind::IsSome(b)
            | HKind::Some(b)
            | HKind::ToStr(b)
            | HKind::HField { base: b, .. } => Self::pure_read(b),
            HKind::Binary(_, l, r) | HKind::Index(l, r) | HKind::Coalesce(l, r) => {
                Self::pure_read(l) && Self::pure_read(r)
            }
            _ => false,
        }
    }

    /// Registers for the two operands of a binary operation, left to right. A local used as the
    /// left operand is **copied** when the right operand may change it (`x + { x = 5; x }` reads
    /// the old `x`): the evaluation order of the language is left to right.
    fn operands(&mut self, l: &HExpr, r: &HExpr) -> (u8, u8) {
        let lr = if self.static_reg(l).is_some() && !Self::pure_read(r) {
            let t = self.alloc(self.width(l.ty));
            self.expr_to(l, t);
            t
        } else {
            self.expr_reg(l)
        };
        (lr, self.expr_reg(r))
    }

    fn tys(&self) -> Types<'a> {
        Types {
            structs: &self.hir.structs,
            tab: &self.hir.tab,
        }
    }
    fn width(&self, t: Ty) -> u16 {
        self.tys().width(t)
    }
    fn rc(&self, t: Ty) -> bool {
        self.tys().is_rc(t)
    }

    // ---- emission -----------------------------------------------------------------------

    fn emit(&mut self, ins: u32) -> usize {
        self.code.push(ins);
        self.spans.push(self.cur_span);
        self.code.len() - 1
    }
    fn here(&self) -> usize {
        self.code.len()
    }

    fn alloc(&mut self, w: u16) -> u8 {
        let r = self.next;
        self.next += w as u32;
        self.max = self.max.max(self.next);
        if self.next > 256 {
            self.fail(
                "E0200",
                format!(
                    "function `{}` is too complex: it needs more than 256 registers",
                    self.f.name
                ),
                self.f.span,
            );
            self.next = 0;
            return 0;
        }
        r as u8
    }
    fn alloc_rc(&mut self) -> u8 {
        let r = self.rc_next;
        self.rc_next += 1;
        self.rc_max = self.rc_max.max(self.rc_next);
        if self.rc_next > 200 {
            self.fail(
                "E0200",
                "too many live lists in one function".into(),
                self.f.span,
            );
            self.rc_next = 0;
            return 0;
        }
        r as u8
    }

    fn konst(&mut self, bits: u64) -> u16 {
        if let Some(&i) = self.const_ix.get(&bits) {
            return i;
        }
        if self.consts.len() >= u16::MAX as usize {
            self.fail(
                "E0201",
                "too many constants in one function".into(),
                self.f.span,
            );
            return 0;
        }
        let i = self.consts.len() as u16;
        self.consts.push(bits);
        self.const_ix.insert(bits, i);
        i
    }
    fn load_int(&mut self, dst: u8, v: i64) {
        if (i16::MIN as i64..=i16::MAX as i64).contains(&v) {
            self.emit(abx(Op::LoadI, dst, v as i16 as u16));
        } else {
            let k = self.konst(v as u64);
            self.emit(abx(Op::LoadK, dst, k));
        }
    }
    fn load_float(&mut self, dst: u8, v: f64) {
        let k = self.konst(v.to_bits());
        self.emit(abx(Op::LoadK, dst, k));
    }
    fn move_n(&mut self, dst: u8, src: u8, w: u16) {
        if dst == src || w == 0 {
            return;
        }
        match w {
            1 => self.emit(abc(Op::Move, dst, src, 0)),
            2 => self.emit(abc(Op::Move2, dst, src, 0)),
            _ => self.emit(abc(Op::MoveN, dst, src, w as u8)),
        };
    }

    // ---- jumps --------------------------------------------------------------------------

    fn jump(&mut self, op: Op, a: u8, b: u8) -> usize {
        self.emit(abc(op, a, b, 0))
    }
    fn patch(&mut self, jumps: &[usize], target: usize) {
        for &at in jumps {
            let off = target as i64 - (at as i64 + 1);
            let ins = self.code[at];
            match Op::from_u8(op_of(ins)).unwrap() {
                Op::Jmp | Op::JmpT | Op::JmpF | Op::JmpNull | Op::JmpNotNull | Op::LogGate => {
                    if off < i16::MIN as i64 || off > i16::MAX as i64 {
                        self.fail(
                            "E0202",
                            format!(
                                "function `{}` is too large (jump out of range)",
                                self.f.name
                            ),
                            self.f.span,
                        );
                        continue;
                    }
                    self.code[at] = (ins & 0xffff) | ((off as i16 as u16 as u32) << 16);
                }
                _ => {
                    if off < i8::MIN as i64 || off > i8::MAX as i64 {
                        self.relax = true;
                        continue;
                    }
                    self.code[at] = (ins & 0x00ff_ffff) | ((off as i8 as u8 as u32) << 24);
                }
            }
        }
    }
    /// `break` (`true`) or `continue`: a jump patched when the loop is finished. The rc
    /// registers of the blocks left behind are released when they are reused or the frame ends.
    fn loop_jump(&mut self, is_break: bool) {
        let j = self.jump(Op::Jmp, 0, 0);
        if let Some(l) = self.loops.last_mut() {
            if is_break {
                l.breaks.push(j);
            } else {
                l.conts.push(j);
            }
        }
    }
    fn patch_here(&mut self, jumps: &[usize]) {
        let t = self.here();
        self.patch(jumps, t);
    }

    // ---- driver -------------------------------------------------------------------------

    fn run(&mut self) {
        // parameters first: prim params at 0.., rc params at rc 0..
        for p in &self.f.params {
            let t = self.f.locals[p.local as usize].ty;
            if self.rc(t) {
                let r = self.alloc_rc();
                self.reg_of[p.local as usize] = r as u32;
            } else {
                let r = self.alloc(self.width(t));
                self.reg_of[p.local as usize] = r as u32;
            }
            self.note_local(p.local, true);
        }
        let body = &self.f.body;
        self.cur_span = body.span.start;
        let ret = self.f.ret;
        if body.ty == Ty::Never {
            self.effect(body);
            self.emit(abc(Op::Unreachable, 0, 0, 0));
        } else if ret == Ty::Unit {
            self.effect(body);
            self.emit(abc(Op::Ret, 0, 0, 0));
        } else if self.rc(ret) {
            let t = self.alloc_rc();
            self.rc_to(body, t);
            self.emit(abc(Op::RetRc, t, 0, 0));
        } else {
            let w = self.width(ret);
            let r = self.expr_reg(body);
            self.cur_span = body.span.end.saturating_sub(1);
            self.emit(abc(Op::Ret, r, w as u8, 0));
        }
    }

    // ---- expressions --------------------------------------------------------------------

    fn static_reg(&self, e: &HExpr) -> Option<u8> {
        match &e.kind {
            HKind::Local(l) if !self.rc(self.f.locals[*l as usize].ty) => {
                Some(self.reg_of[*l as usize] as u8)
            }
            HKind::Field(b, off) => {
                let r = self.static_reg(b)? as u32 + *off as u32;
                (r < 256).then_some(r as u8)
            }
            _ => None,
        }
    }

    /// Evaluate `e` into some register and return it (a local's own register when possible).
    fn expr_reg(&mut self, e: &HExpr) -> u8 {
        if let Some(r) = self.static_reg(e) {
            return r;
        }
        if let HKind::Call(callee, args) = &e.kind {
            let w = self.width(e.ty);
            let a = self.call(callee, args, e.ty, None);
            self.next = a as u32 + w as u32;
            self.max = self.max.max(self.next);
            return a;
        }
        let w = self.width(e.ty);
        let t = self.alloc(w);
        self.expr_to(e, t);
        t
    }

    fn effect(&mut self, e: &HExpr) {
        let mark = self.next;
        let rmark = self.rc_next;
        let w = self.width(e.ty);
        let t = self.alloc(w);
        if self.rc(e.ty) {
            let r = self.alloc_rc();
            self.rc_to(e, r);
            self.emit(abc(Op::RcClear, r, 0, 0));
        } else {
            self.expr_to(e, t);
        }
        self.next = mark;
        self.rc_next = rmark;
    }

    fn direct_ok(e: &HExpr) -> bool {
        match &e.kind {
            HKind::Int(_)
            | HKind::Float(_)
            | HKind::Bool(_)
            | HKind::Local(_)
            | HKind::Field(..)
            | HKind::Comp(..) => true,
            HKind::Unary(..)
            | HKind::Cast(_)
            | HKind::Call(..)
            | HKind::Index(..)
            | HKind::ListLen(_) => true,
            HKind::Binary(op, ..) => !matches!(op, BinOp::And | BinOp::Or),
            _ => false,
        }
    }

    fn expr_to(&mut self, e: &HExpr, dst: u8) {
        self.depth += 1;
        gobo_syntax::stack::segmented(self.depth, self, |s| s.expr_to_impl(e, dst));
        self.depth -= 1;
    }

    fn expr_to_impl(&mut self, e: &HExpr, dst: u8) {
        self.cur_span = e.span.start;
        let w = self.width(e.ty);
        match &e.kind {
            HKind::Int(v) => self.load_int(dst, *v),
            HKind::Float(v) => self.load_float(dst, *v),
            HKind::Bool(b) => {
                self.emit(abx(Op::LoadI, dst, *b as u16));
            }
            HKind::Unit | HKind::Error => {}
            HKind::Local(_) | HKind::Field(..) if self.static_reg(e).is_some() => {
                let r = self.static_reg(e).unwrap();
                self.move_n(dst, r, w);
            }
            HKind::Local(_) => unreachable!("rc local in prim context"),
            HKind::Field(base, off) => {
                // `list[i].a.b`: read only the words of the field, not the whole element (a
                // query's `row.cell` is exactly this)
                if let Some((list, idx, foff)) = flat_elem_field(base, *off) {
                    let (rmark, mark) = (self.rc_next, self.next);
                    let (lr, temp) = self.rc_operand(list);
                    let ir = self.expr_reg(idx);
                    let ew = self.width(base_elem_ty(base));
                    let wb = self.word_base(ir, ew);
                    for k in 0..w {
                        let wi = self.word_at(wb, foff + k);
                        self.emit(abc(Op::ListGetP, dst + k as u8, lr, wi));
                    }
                    self.release_temp(lr, temp);
                    self.next = mark;
                    self.rc_next = rmark;
                    return;
                }
                let mark = self.next;
                let r = self.expr_reg(base);
                self.move_n(dst, r + *off as u8, w);
                self.next = mark;
            }
            HKind::HField { base, idx, .. } => {
                // a prim field of a heap struct: one word per instruction
                let (rmark, mark) = (self.rc_next, self.next);
                let (ro, temp) = self.rc_operand(base);
                for k in 0..w {
                    self.emit(abc(Op::ObjGetP, dst + k as u8, ro, (*idx + k) as u8));
                }
                self.release_temp(ro, temp);
                self.rc_next = rmark;
                self.next = mark;
            }
            HKind::Comp(base, c) => {
                let mark = self.next;
                let r = self.expr_reg(base);
                self.emit(abc(Op::V3Get, dst, r, *c));
                self.next = mark;
            }
            HKind::Unary(op, x) => {
                let mark = self.next;
                let r = self.expr_reg(x);
                let o = match (op, x.ty) {
                    (UnOp::Not, _) => Op::Not,
                    (UnOp::Neg, Ty::Int) => Op::NegI,
                    (UnOp::Neg, Ty::Float) => Op::NegF,
                    _ => Op::V3Neg,
                };
                self.emit(abc(o, dst, r, 0));
                self.next = mark;
            }
            HKind::Binary(op, l, r) => self.binary(*op, l, r, dst, e.ty),
            HKind::Call(callee, args) => {
                let mark = self.next;
                let a = self.call(callee, args, e.ty, None);
                self.move_n(dst, a, w);
                self.next = mark;
            }
            HKind::If(c, t, els) => {
                let jf = self.cond_jump(c, false);
                self.expr_to(t, dst);
                match els {
                    Some(el) => {
                        let jend = self.jump(Op::Jmp, 0, 0);
                        self.patch_here(&jf);
                        self.expr_to(el, dst);
                        self.patch_here(&[jend]);
                    }
                    None => self.patch_here(&jf),
                }
            }
            HKind::IfLet {
                local,
                scrut,
                then,
                els,
            } => {
                let (n, rn) = (self.next, self.rc_next);
                let jf = self.if_let_head(*local, scrut);
                self.expr_to(then, dst);
                match els {
                    Some(el) => {
                        let jend = self.jump(Op::Jmp, 0, 0);
                        self.patch_here(&jf);
                        self.expr_to(el, dst);
                        self.patch_here(&[jend]);
                    }
                    None => self.patch_here(&jf),
                }
                self.next = n;
                self.rc_next = rn;
            }
            HKind::Concurrent { race, branches } => {
                // each branch is a closure that becomes a child task; the join starts them and
                // suspends this task until the first (race) or every (all) branch is done
                let (rmark, mark) = (self.rc_next, self.next);
                for b in branches {
                    let t = self.alloc_rc();
                    self.rc_to(b, t);
                    self.emit(abc(Op::Spawn, t, 0, 0));
                }
                self.rc_next = rmark;
                let res = self.alloc(1);
                let kind = if *race {
                    susp::JOIN_RACE
                } else {
                    susp::JOIN_ALL
                };
                self.emit(abc(Op::Suspend, res, 0, kind));
                self.next = mark;
            }
            HKind::While(c, body, step) => {
                // loop inversion: one conditional back-edge per iteration
                let to_cond = self.jump(Op::Jmp, 0, 0);
                let top = self.here();
                self.loops.push(LoopCtx::default());
                self.effect(body);
                let ctx = self.loops.pop().unwrap_or_default();
                // `continue` lands on the step (the `for` increment), then the condition
                self.patch_here(&ctx.conts);
                if let Some(st) = step {
                    self.effect(st);
                }
                self.patch_here(&[to_cond]);
                let back = self.cond_jump(c, true);
                self.patch(&back, top);
                self.patch_here(&ctx.breaks);
            }
            HKind::Break | HKind::Continue => self.loop_jump(matches!(e.kind, HKind::Break)),
            HKind::Block(stmts, tail) => {
                let (n, rn) = (self.next, self.rc_next);
                let held = self.stmts(stmts);
                if let Some(t) = tail {
                    self.expr_to(t, dst);
                }
                self.release_held(&held, e);
                self.next = n;
                self.rc_next = rn;
            }
            HKind::Return(v) => match v {
                None => {
                    self.emit(abc(Op::Ret, 0, 0, 0));
                }
                Some(x) if self.rc(x.ty) => {
                    let rmark = self.rc_next;
                    let t = self.alloc_rc();
                    self.rc_to(x, t);
                    self.emit(abc(Op::RetRc, t, 0, 0));
                    self.rc_next = rmark;
                }
                Some(x) => {
                    let mark = self.next;
                    let rw = self.width(x.ty);
                    let r = self.expr_reg(x);
                    self.emit(abc(Op::Ret, r, rw as u8, 0));
                    self.next = mark;
                }
            },
            HKind::Assign(place, rhs) => self.assign(place, rhs),
            HKind::Cast(x) => {
                let mark = self.next;
                let r = self.expr_reg(x);
                match (x.ty, e.ty) {
                    (Ty::Int, Ty::Float) => self.emit(abc(Op::I2F, dst, r, 0)),
                    (Ty::Float, Ty::Int) => self.emit(abc(Op::F2I, dst, r, 0)),
                    _ => {
                        self.move_n(dst, r, 1);
                        0
                    }
                };
                self.next = mark;
            }
            HKind::StructLit(sid, fields) => {
                for (fi, v) in fields {
                    let off = self.hir.structs[*sid as usize].fields[*fi as usize].offset;
                    let mark = self.next;
                    self.expr_to(v, dst + off as u8);
                    self.next = mark;
                }
            }
            HKind::Index(list, idx) => {
                let (rmark, mark) = (self.rc_next, self.next);
                let (lr, temp) = self.rc_operand(list);
                let ir = self.expr_reg(idx);
                let base = self.word_base(ir, w);
                for k in 0..w {
                    let wi = self.word_at(base, k);
                    self.emit(abc(Op::ListGetP, dst + k as u8, lr, wi));
                }
                self.release_temp(lr, temp);
                self.next = mark;
                self.rc_next = rmark;
            }
            HKind::ListLen(list) => {
                let rmark = self.rc_next;
                let (lr, temp) = self.rc_operand(list);
                self.emit(abc(Op::ListLen, dst, lr, 0));
                self.release_temp(lr, temp);
                self.rc_next = rmark;
            }
            HKind::StrLen(s) => {
                let rmark = self.rc_next;
                let (sr, temp) = self.rc_operand(s);
                self.emit(abc(Op::StrLen, dst, sr, 0));
                self.release_temp(sr, temp);
                self.rc_next = rmark;
            }
            HKind::StrOp(which, args) => self.str_op(*which, args, dst),
            HKind::ListPush(place, v) => self.list_push(place, v),
            HKind::ListTrunc(place, n) => self.list_trunc(place, n),
            HKind::None => {
                self.emit(abx(Op::LoadI, dst, 0));
            }
            HKind::Some(x) => {
                self.emit(abx(Op::LoadI, dst, 1));
                let mark = self.next;
                self.expr_to(x, dst + 1);
                self.next = mark;
            }
            HKind::IsSome(o) => {
                let (rmark, mark) = (self.rc_next, self.next);
                if self.rc(o.ty) {
                    let (r, temp) = self.rc_operand(o);
                    let t = self.alloc(1);
                    self.emit(abc(Op::IsNull, t, r, 0));
                    self.emit(abc(Op::Not, dst, t, 0));
                    self.release_temp(r, temp);
                } else {
                    let r = self.expr_reg(o);
                    self.move_n(dst, r, 1);
                }
                self.next = mark;
                self.rc_next = rmark;
            }
            HKind::Unwrap(o) => {
                let mark = self.next;
                let r = self.expr_reg(o);
                self.emit(abc(Op::AssertSome, r, 0, 0));
                self.move_n(dst, r + 1, w);
                self.next = mark;
            }
            HKind::Coalesce(a, b) => {
                let mark = self.next;
                let r = self.expr_reg(a);
                let jf = self.jump(Op::JmpF, r, 0);
                self.move_n(dst, r + 1, w);
                let jend = self.jump(Op::Jmp, 0, 0);
                self.patch_here(&[jf]);
                self.expr_to(b, dst);
                self.patch_here(&[jend]);
                self.next = mark;
            }
            HKind::Match { scrut, arms } => self.match_to(scrut, arms, Target::P(dst)),
            HKind::Fail(f) => {
                self.emit(abc(Op::Unreachable, *f as u8, 0, 0));
            }
            HKind::Panic(msg) => {
                let rmark = self.rc_next;
                let t = self.alloc_rc();
                self.rc_to(msg, t);
                self.emit(abc(Op::Panic, t, 0, 0));
                self.rc_next = rmark;
            }
            HKind::CallClosure(callee, args) => {
                let mark = self.next;
                let a = self.call_closure(callee, args, e.ty, None);
                self.move_n(dst, a, w);
                self.next = mark;
            }
            HKind::MapGet(m, key) => self.map_get_prim(m, key, dst, w),
            HKind::MapHas(m, key) => {
                let (rmark, mark) = (self.rc_next, self.next);
                let (mr, mt) = self.rc_operand(m);
                let (kr, ks, kt) = self.map_key_read(key);
                self.emit(abc(if ks { Op::MapHasR } else { Op::MapHasP }, dst, mr, kr));
                self.release_temp(kr, kt && ks);
                self.release_temp(mr, mt);
                self.rc_next = rmark;
                self.next = mark;
            }
            HKind::MapLen(m) => {
                let rmark = self.rc_next;
                let (mr, mt) = self.rc_operand(m);
                self.emit(abc(Op::MapLen, dst, mr, 0));
                self.release_temp(mr, mt);
                self.rc_next = rmark;
            }
            HKind::MapInsert(place, key, val) => self.map_insert(place, key, val.as_deref()),
            HKind::MapRemove(place, key) => self.map_remove(place, key, dst),
            HKind::Str(_)
            | HKind::ToStr(_)
            | HKind::List(_)
            | HKind::EnumNew { .. }
            | HKind::MapLit(_)
            | HKind::SetNew
            | HKind::MapKeys(_)
            | HKind::MapValues(_)
            | HKind::Closure { .. } => {
                unreachable!("rc expression in prim context")
            }
        }
    }

    /// Compile the statements of a block; returns the rc registers its `let`s hold, which the
    /// block releases when it ends (so a heap value does not outlive its scope).
    fn stmts(&mut self, stmts: &[HStmt]) -> Vec<u8> {
        let mut held = Vec::new();
        for s in stmts {
            match s {
                HStmt::Let(id, init) => {
                    let ty = self.f.locals[*id as usize].ty;
                    self.cur_span = init.span.start;
                    if self.rc(ty) {
                        let r = self.alloc_rc();
                        self.reg_of[*id as usize] = r as u32;
                        self.note_local(*id, false);
                        self.rc_to(init, r);
                        held.push(r);
                    } else {
                        let w = self.width(ty);
                        let r = self.alloc(w);
                        self.reg_of[*id as usize] = r as u32;
                        self.note_local(*id, false);
                        let mark = self.next;
                        match &init.kind {
                            // a fresh local: build the call frame right on top of it
                            HKind::Call(callee @ (Callee::Fn(_) | Callee::Host(_)), args)
                                if w > 0 =>
                            {
                                self.next = r as u32;
                                let a = self.call(callee, args, init.ty, Some(r));
                                debug_assert_eq!(a, r);
                                self.next = r as u32 + w as u32;
                            }
                            _ => {
                                self.expr_to(init, r);
                                self.next = mark;
                            }
                        }
                    }
                }
                HStmt::Expr(e) => self.effect(e),
            }
            if let HStmt::Let(id, _) = s {
                self.local_ready(*id);
            }
        }
        held
    }

    /// Release the heap values a finished block's `let`s held (unless the block diverged).
    fn release_held(&mut self, held: &[u8], block: &HExpr) {
        // the scopes of the block's `let`s end after its tail expression
        if let HKind::Block(stmts, _) = &block.kind {
            let lets: Vec<LocalId> = stmts
                .iter()
                .filter_map(|s| {
                    if let HStmt::Let(id, _) = s {
                        Some(*id)
                    } else {
                        None
                    }
                })
                .collect();
            self.locals_end(&lets);
        }
        if block.ty == Ty::Never {
            return;
        }
        for &r in held {
            self.emit(abc(Op::RcClear, r, 0, 0));
        }
    }

    /// An rc operand: a local's own register, or a temporary the caller must release with
    /// [`FnCompiler::release_temp`].
    fn rc_operand(&mut self, e: &HExpr) -> (u8, bool) {
        if let HKind::Local(l) = &e.kind {
            return (self.reg_of[*l as usize] as u8, false);
        }
        let t = self.alloc_rc();
        self.rc_to(e, t);
        (t, true)
    }
    fn release_temp(&mut self, r: u8, temp: bool) {
        if temp {
            self.emit(abc(Op::RcClear, r, 0, 0));
        }
    }

    /// The head of `if let Some(local) = scrut`: evaluates the scrutinee, binds the local when
    /// it is `Some` and returns the jumps taken when it is `none`.
    fn if_let_head(&mut self, local: LocalId, scrut: &HExpr) -> Vec<usize> {
        self.cur_span = scrut.span.start;
        let lty = self.f.locals[local as usize].ty;
        if self.rc(scrut.ty) {
            // an option of an rc value: the pointer itself, null is `none`
            let t = self.alloc_rc();
            self.rc_to(scrut, t);
            let j = self.emit(abx(Op::JmpNull, t, 0));
            let lr = self.alloc_rc();
            self.reg_of[local as usize] = lr as u32;
            self.emit(abc(Op::RcMove, lr, t, 0));
            self.note_local(local, false);
            vec![j]
        } else {
            let w = self.width(lty);
            let tmp = self.alloc(w + 1);
            self.expr_to(scrut, tmp);
            let j = self.jump(Op::JmpF, tmp, 0);
            let lr = self.alloc(w);
            self.reg_of[local as usize] = lr as u32;
            self.move_n(lr, tmp + 1, w);
            self.note_local(local, false);
            vec![j]
        }
    }

    /// Evaluate an rc-shaped expression into the rc register `rdst` (releasing its old value).
    fn rc_to(&mut self, e: &HExpr, rdst: u8) {
        self.depth += 1;
        gobo_syntax::stack::segmented(self.depth, self, |s| s.rc_to_impl(e, rdst));
        self.depth -= 1;
    }

    fn rc_to_impl(&mut self, e: &HExpr, rdst: u8) {
        self.cur_span = e.span.start;
        match &e.kind {
            HKind::Local(l) => {
                let src = self.reg_of[*l as usize] as u8;
                self.emit(abc(Op::RcCopy, rdst, src, 0));
            }
            HKind::List(items) => {
                let elem = self.tys().list_elem(e.ty).unwrap_or(Ty::Error);
                let r = self.rc(elem);
                let ew = self.width(elem);
                if r {
                    self.emit(abc(Op::ListNewR, rdst, items.len().min(255) as u8, 0));
                } else {
                    self.emit(abc(
                        Op::ListNewP,
                        rdst,
                        items.len().min(255) as u8,
                        ew.min(255) as u8,
                    ));
                }
                for it in items {
                    let (mark, rmark) = (self.next, self.rc_next);
                    if r {
                        let t = self.alloc_rc();
                        self.rc_to(it, t);
                        self.emit(abc(Op::ListPushR, rdst, t, 0));
                    } else {
                        let rg = self.expr_reg(it);
                        for k in 0..ew {
                            self.emit(abc(Op::ListPushP, rdst, rg + k as u8, 0));
                        }
                    }
                    self.next = mark;
                    self.rc_next = rmark;
                }
            }
            HKind::Str(i) => {
                self.emit(abx(Op::StrK, rdst, *i as u16));
            }
            HKind::StrOp(which, args) => self.str_op(*which, args, rdst),
            HKind::ToStr(x) => {
                let mark = self.next;
                let rg = self.expr_reg(x);
                let op = match x.ty {
                    Ty::Int => Op::StrFromI,
                    Ty::Float => Op::StrFromF,
                    _ => Op::StrFromB,
                };
                self.emit(abc(op, rdst, rg, 0));
                self.next = mark;
            }
            HKind::Binary(BinOp::Add, l, r) => {
                let rmark = self.rc_next;
                let (lr, lt) = self.rc_operand(l);
                let (rr, rt) = self.rc_operand(r);
                self.cur_span = e.span.start;
                self.emit(abc(Op::StrCat, rdst, lr, rr));
                self.release_temp(rr, rt);
                self.release_temp(lr, lt);
                self.rc_next = rmark;
            }
            HKind::StructLit(sid, fields) => {
                let info = &self.hir.structs[*sid as usize];
                let (nrc, nprim) = (info.nrc, info.nprim);
                self.emit(abc(Op::ObjNew, rdst, nrc as u8, nprim as u8));
                for (fi, v) in fields {
                    let f = &self.hir.structs[*sid as usize].fields[*fi as usize];
                    let (off, fty) = (f.offset, f.ty);
                    let (mark, rmark) = (self.next, self.rc_next);
                    if self.rc(fty) {
                        let t = self.alloc_rc();
                        self.rc_to(v, t);
                        self.emit(abc(Op::ObjInitR, rdst, off as u8, t));
                    } else {
                        let w = self.width(fty);
                        let rg = self.expr_reg(v);
                        for k in 0..w {
                            self.emit(abc(Op::ObjInitP, rdst, (off + k) as u8, rg + k as u8));
                        }
                    }
                    self.next = mark;
                    self.rc_next = rmark;
                }
            }
            HKind::HField { base, idx, .. } => {
                let rmark = self.rc_next;
                let (ro, temp) = self.rc_operand(base);
                self.emit(abc(Op::ObjGetR, rdst, ro, *idx as u8));
                self.release_temp(ro, temp);
                self.rc_next = rmark;
            }
            HKind::Index(list, idx) => {
                let (rmark, mark) = (self.rc_next, self.next);
                let (lr, temp) = self.rc_operand(list);
                let ir = self.expr_reg(idx);
                self.emit(abc(Op::ListGetR, rdst, lr, ir));
                self.release_temp(lr, temp);
                self.next = mark;
                self.rc_next = rmark;
            }
            HKind::None => {
                self.emit(abc(Op::RcClear, rdst, 0, 0));
            }
            HKind::Some(x) => self.rc_to(x, rdst),
            HKind::Unwrap(o) => {
                let rmark = self.rc_next;
                let (ro, temp) = self.rc_operand(o);
                self.emit(abc(Op::UnwrapR, rdst, ro, 0));
                self.release_temp(ro, temp);
                self.rc_next = rmark;
            }
            HKind::Coalesce(a, b) => {
                self.rc_to(a, rdst);
                let j = self.emit(abx(Op::JmpNotNull, rdst, 0));
                self.rc_to(b, rdst);
                self.patch_here(&[j]);
            }
            HKind::IfLet {
                local,
                scrut,
                then,
                els,
            } => {
                let (n, rn) = (self.next, self.rc_next);
                let jf = self.if_let_head(*local, scrut);
                self.rc_to(then, rdst);
                match els {
                    Some(el) => {
                        let jend = self.jump(Op::Jmp, 0, 0);
                        self.patch_here(&jf);
                        self.rc_to(el, rdst);
                        self.patch_here(&[jend]);
                    }
                    None => self.patch_here(&jf),
                }
                self.next = n;
                self.rc_next = rn;
            }
            HKind::Call(callee, args) => {
                let mark = self.next;
                self.call(callee, args, e.ty, None);
                self.emit(abc(Op::RcRet, rdst, 0, 0));
                self.next = mark;
            }
            HKind::Block(stmts, tail) => {
                let (n, rn) = (self.next, self.rc_next);
                let held = self.stmts(stmts);
                if let Some(t) = tail {
                    self.rc_to(t, rdst);
                }
                self.release_held(&held, e);
                self.next = n;
                self.rc_next = rn;
            }
            HKind::If(c, t, Some(el)) => {
                let jf = self.cond_jump(c, false);
                self.rc_to(t, rdst);
                let jend = self.jump(Op::Jmp, 0, 0);
                self.patch_here(&jf);
                self.rc_to(el, rdst);
                self.patch_here(&[jend]);
            }
            HKind::Return(_) => {
                let mark = self.next;
                let t = self.alloc(0);
                self.expr_to(e, t);
                self.next = mark;
            }
            HKind::Break | HKind::Continue => self.loop_jump(matches!(e.kind, HKind::Break)),
            HKind::Match { scrut, arms } => self.match_to(scrut, arms, Target::R(rdst)),
            HKind::Fail(f) => {
                self.emit(abc(Op::Unreachable, *f as u8, 0, 0));
            }
            HKind::Panic(msg) => {
                let rmark = self.rc_next;
                let t = self.alloc_rc();
                self.rc_to(msg, t);
                self.emit(abc(Op::Panic, t, 0, 0));
                self.rc_next = rmark;
            }
            HKind::CallClosure(callee, args) => {
                let mark = self.next;
                self.call_closure(callee, args, e.ty, None);
                self.emit(abc(Op::RcRet, rdst, 0, 0));
                self.next = mark;
            }
            HKind::MapLit(entries) => {
                let (ks, vr, _) = self.map_flags(e.ty);
                let flags = (ks as u8) | (vr as u8) << 1;
                self.emit(abc(Op::MapNew, rdst, flags, 0));
                for (key, val) in entries {
                    let (mark, rmark) = (self.next, self.rc_next);
                    let (kr, _) = self.map_key_own(key);
                    let (vreg, vrc) = self.map_val(val);
                    self.emit(abc(Self::set_op(ks, vrc), rdst, kr, vreg));
                    self.next = mark;
                    self.rc_next = rmark;
                }
            }
            HKind::SetNew => {
                let (ks, _, _) = self.map_flags(e.ty);
                self.emit(abc(Op::MapNew, rdst, (ks as u8) | 4, 0));
            }
            HKind::MapGet(m, key) => {
                let (rmark, mark) = (self.rc_next, self.next);
                let (mr, mt) = self.rc_operand(m);
                let (kr, ks, kt) = self.map_key_read(key);
                self.emit(abc(
                    if ks { Op::MapGetRR } else { Op::MapGetPR },
                    rdst,
                    mr,
                    kr,
                ));
                self.release_temp(kr, kt && ks);
                self.release_temp(mr, mt);
                self.rc_next = rmark;
                self.next = mark;
            }
            HKind::MapKeys(m) | HKind::MapValues(m) => {
                let rmark = self.rc_next;
                let (mr, mt) = self.rc_operand(m);
                let op = if matches!(e.kind, HKind::MapKeys(_)) {
                    Op::MapKeys
                } else {
                    Op::MapValues
                };
                self.emit(abc(op, rdst, mr, 0));
                self.release_temp(mr, mt);
                self.rc_next = rmark;
            }
            HKind::Closure {
                fid,
                nrc,
                nprim,
                caps,
            } => {
                self.emit(abc(Op::ObjNew, rdst, *nrc as u8, *nprim as u8));
                let (mark, rmark) = (self.next, self.rc_next);
                let t = self.alloc(1);
                self.load_int(t, *fid as i64);
                self.emit(abc(Op::ObjInitP, rdst, 0, t));
                self.next = mark;
                for (is_rc, idx, val) in caps {
                    let (mark, rmark) = (self.next, self.rc_next);
                    if *is_rc {
                        let t = self.alloc_rc();
                        self.rc_to(val, t);
                        self.emit(abc(Op::ObjInitR, rdst, *idx as u8, t));
                    } else {
                        let w = self.width(val.ty);
                        let rg = self.expr_reg(val);
                        for k in 0..w {
                            self.emit(abc(Op::ObjInitP, rdst, (*idx + k) as u8, rg + k as u8));
                        }
                    }
                    self.next = mark;
                    self.rc_next = rmark;
                }
                self.rc_next = rmark;
            }
            HKind::EnumNew {
                en,
                variant,
                fields,
            } => {
                let v = &self.hir.tab.enums[*en as usize].variants[*variant as usize];
                let (nrc, nprim) = (v.nrc, v.nprim);
                self.emit(abc(Op::ObjNew, rdst, nrc as u8, nprim as u8));
                let (mark, rmark) = (self.next, self.rc_next);
                let t = self.alloc(1);
                self.load_int(t, *variant as i64);
                self.emit(abc(Op::ObjInitP, rdst, 0, t));
                self.next = mark;
                for (fi, val) in fields {
                    let f = &self.hir.tab.enums[*en as usize].variants[*variant as usize].fields
                        [*fi as usize];
                    let (off, fty) = (f.offset, f.ty);
                    let (mark, rmark) = (self.next, self.rc_next);
                    if self.rc(fty) {
                        let t = self.alloc_rc();
                        self.rc_to(val, t);
                        self.emit(abc(Op::ObjInitR, rdst, off as u8, t));
                    } else {
                        let w = self.width(fty);
                        let rg = self.expr_reg(val);
                        for k in 0..w {
                            self.emit(abc(Op::ObjInitP, rdst, (off + k) as u8, rg + k as u8));
                        }
                    }
                    self.next = mark;
                    self.rc_next = rmark;
                }
                self.rc_next = rmark;
            }
            _ => {}
        }
    }

    // ---- match ----------------------------------------------------------------------------

    /// Arms are tried in order: each tests its pattern (jumping to the next arm on failure),
    /// binds its variables, checks its guard and evaluates its body into `target`. The checker
    /// proved the arms exhaustive; the code after the last arm traps anyway.
    fn match_to(&mut self, scrut: &HExpr, arms: &[HArm], target: Target) {
        let (n0, rn0) = (self.next, self.rc_next);
        let sv = if self.rc(scrut.ty) {
            let t = self.alloc_rc();
            self.rc_to(scrut, t);
            Val::R(t)
        } else {
            let w = self.width(scrut.ty);
            let r = self.alloc(w);
            let m = self.next;
            self.expr_to(scrut, r);
            self.next = m;
            Val::P(r, w)
        };
        let mut ends = Vec::new();
        for arm in arms {
            let (n1, rn1) = (self.next, self.rc_next);
            let mut fails = Vec::new();
            self.pat_test(&arm.pat, sv, &mut fails);
            if let Some(g) = &arm.guard {
                fails.extend(self.cond_jump(g, false));
            }
            match target {
                Target::P(d) => self.expr_to(&arm.body, d),
                Target::R(d) => self.rc_to(&arm.body, d),
            }
            self.next = n1;
            self.rc_next = rn1;
            ends.push(self.jump(Op::Jmp, 0, 0));
            self.patch_here(&fails);
        }
        self.emit(abc(Op::Unreachable, Fail::Unreachable as u8, 0, 0));
        self.patch_here(&ends);
        self.next = n0;
        self.rc_next = rn0;
    }

    /// Jump to the failure list unless the prim register `r` equals `k`.
    fn test_eq_imm(&mut self, r: u8, k: i64, fails: &mut Vec<usize>) {
        if self.fused && (-128..=127).contains(&k) {
            fails.push(self.emit(abc(Op::JneImm, r, k as i8 as u8, 0)));
        } else {
            let mark = self.next;
            let t = self.alloc(1);
            self.load_int(t, k);
            let d = self.alloc(1);
            self.emit(abc(Op::NeI, d, r, t));
            fails.push(self.jump(Op::JmpT, d, 0));
            self.next = mark;
        }
    }

    /// Load field `idx` of the heap object in rc register `obj` into a fresh register run.
    fn project(&mut self, obj: u8, off: u16, ty: Ty) -> Val {
        if self.rc(ty) {
            let rr = self.alloc_rc();
            self.emit(abc(Op::ObjGetR, rr, obj, off as u8));
            Val::R(rr)
        } else {
            let w = self.width(ty);
            let pr = self.alloc(w);
            for k in 0..w {
                self.emit(abc(Op::ObjGetP, pr + k as u8, obj, (off + k) as u8));
            }
            Val::P(pr, w)
        }
    }

    fn pat_test(&mut self, p: &HPat, v: Val, fails: &mut Vec<usize>) {
        self.cur_span = p.span.start;
        match &p.kind {
            HPatKind::Wild => {}
            HPatKind::Bind(l) => match v {
                Val::P(r, w) => {
                    let lr = self.alloc(w);
                    self.move_n(lr, r, w);
                    self.reg_of[*l as usize] = lr as u32;
                    self.note_local(*l, false);
                }
                Val::R(t) => {
                    let lr = self.alloc_rc();
                    self.emit(abc(Op::RcCopy, lr, t, 0));
                    self.reg_of[*l as usize] = lr as u32;
                    self.note_local(*l, false);
                }
            },
            HPatKind::Int(k) => {
                if let Val::P(r, _) = v {
                    self.test_eq_imm(r, *k, fails);
                }
            }
            HPatKind::Bool(b) => {
                if let Val::P(r, _) = v {
                    self.test_eq_imm(r, *b as i64, fails);
                }
            }
            HPatKind::Str(i) => {
                if let Val::R(s) = v {
                    let t = self.alloc_rc();
                    self.emit(abx(Op::StrK, t, *i as u16));
                    let d = self.alloc(1);
                    self.emit(abc(Op::StrEq, d, s, t));
                    self.emit(abc(Op::RcClear, t, 0, 0));
                    fails.push(self.jump(Op::JmpF, d, 0));
                }
            }
            HPatKind::Range(lo, hi) => {
                if let Val::P(r, _) = v {
                    let l = self.alloc(1);
                    let d = self.alloc(1);
                    self.load_int(l, *lo);
                    self.emit(abc(Op::LtI, d, r, l));
                    fails.push(self.jump(Op::JmpT, d, 0));
                    self.load_int(l, *hi);
                    self.emit(abc(Op::LtI, d, l, r));
                    fails.push(self.jump(Op::JmpT, d, 0));
                }
            }
            HPatKind::Variant { en, variant, subs } => {
                let info = &self.hir.tab.enums[*en as usize];
                let payload = info.payload;
                let fields: Vec<(u16, Ty)> = info.variants[*variant as usize]
                    .fields
                    .iter()
                    .map(|f| (f.offset, f.ty))
                    .collect();
                match v {
                    Val::P(r, _) if !payload => self.test_eq_imm(r, *variant as i64, fails),
                    Val::R(t) => {
                        let d = self.alloc(1);
                        self.emit(abc(Op::ObjGetP, d, t, 0));
                        self.test_eq_imm(d, *variant as i64, fails);
                        for (sub, (off, fty)) in subs.iter().zip(&fields) {
                            if matches!(sub.kind, HPatKind::Wild) {
                                continue;
                            }
                            let sv = self.project(t, *off, *fty);
                            self.pat_test(sub, sv, fails);
                        }
                    }
                    _ => {}
                }
            }
            HPatKind::Some(sub) => match v {
                Val::R(t) => {
                    fails.push(self.emit(abx(Op::JmpNull, t, 0)));
                    self.pat_test(sub, Val::R(t), fails);
                }
                Val::P(r, w) => {
                    fails.push(self.jump(Op::JmpF, r, 0));
                    self.pat_test(sub, Val::P(r + 1, w.saturating_sub(1)), fails);
                }
            },
            HPatKind::None => match v {
                Val::R(t) => fails.push(self.emit(abx(Op::JmpNotNull, t, 0))),
                Val::P(r, _) => fails.push(self.jump(Op::JmpT, r, 0)),
            },
            HPatKind::Fields { sid, subs } => {
                let fields: Vec<(u16, Ty)> = self.hir.structs[*sid as usize]
                    .fields
                    .iter()
                    .map(|f| (f.offset, f.ty))
                    .collect();
                for (sub, (off, fty)) in subs.iter().zip(&fields) {
                    if matches!(sub.kind, HPatKind::Wild) {
                        continue;
                    }
                    match v {
                        Val::R(t) => {
                            let sv = self.project(t, *off, *fty);
                            self.pat_test(sub, sv, fails);
                        }
                        Val::P(r, _) => {
                            let w = self.width(*fty);
                            self.pat_test(sub, Val::P(r + *off as u8, w), fails);
                        }
                    }
                }
            }
            HPatKind::Or(alts) => {
                let mut succ = Vec::new();
                for (i, a) in alts.iter().enumerate() {
                    let mut f = Vec::new();
                    self.pat_test(a, v, &mut f);
                    if i + 1 < alts.len() {
                        succ.push(self.jump(Op::Jmp, 0, 0));
                        self.patch_here(&f);
                    } else {
                        fails.extend(f);
                    }
                }
                self.patch_here(&succ);
            }
        }
    }

    // ---- operators ----------------------------------------------------------------------

    fn binary(&mut self, op: BinOp, l: &HExpr, r: &HExpr, dst: u8, ty: Ty) {
        let mark = self.next;
        if l.ty == Ty::Str {
            // `==` and `!=` on strings (`+` is built by `rc_to`)
            let rmark = self.rc_next;
            let (lr, lt) = self.rc_operand(l);
            let (rr, rt) = self.rc_operand(r);
            self.cur_span = l.span.start;
            self.emit(abc(Op::StrEq, dst, lr, rr));
            if op == BinOp::Ne {
                self.emit(abc(Op::Not, dst, dst, 0));
            }
            self.release_temp(rr, rt);
            self.release_temp(lr, lt);
            self.rc_next = rmark;
            self.next = mark;
            return;
        }
        match op {
            BinOp::And | BinOp::Or => {
                self.expr_to(l, dst);
                let j = self.jump(if op == BinOp::And { Op::JmpF } else { Op::JmpT }, dst, 0);
                self.expr_to(r, dst);
                self.patch_here(&[j]);
                self.next = mark;
                return;
            }
            // `x + 3`, `x - 3` with a small literal
            BinOp::Add | BinOp::Sub if l.ty == Ty::Int => {
                if let HKind::Int(k) = r.kind {
                    let k = if op == BinOp::Sub {
                        -(k as i128)
                    } else {
                        k as i128
                    };
                    if (-128..=127).contains(&k) {
                        let lr = self.expr_reg(l);
                        self.cur_span = r.span.start;
                        self.emit(abc(Op::AddImm, dst, lr, k as i8 as u8));
                        self.next = mark;
                        return;
                    }
                }
            }
            _ => {}
        }
        let (lr, rr) = self.operands(l, r);
        self.cur_span = l.span.start;
        let (o, swap) = match (op, l.ty, r.ty) {
            (BinOp::Add, Ty::Int, _) => (Op::AddI, false),
            (BinOp::Sub, Ty::Int, _) => (Op::SubI, false),
            (BinOp::Mul, Ty::Int, _) => (Op::MulI, false),
            (BinOp::Div, Ty::Int, _) => (Op::DivI, false),
            (BinOp::Rem, Ty::Int, _) => (Op::RemI, false),
            (BinOp::Add, Ty::Float, _) => (Op::AddF, false),
            (BinOp::Sub, Ty::Float, _) => (Op::SubF, false),
            (BinOp::Mul, Ty::Float, Ty::Float) => (Op::MulF, false),
            (BinOp::Div, Ty::Float, _) => (Op::DivF, false),
            (BinOp::Add, Ty::Vec3, _) => (Op::V3Add, false),
            (BinOp::Sub, Ty::Vec3, _) => (Op::V3Sub, false),
            (BinOp::Mul, Ty::Vec3, _) => (Op::V3MulS, false),
            (BinOp::Mul, Ty::Float, Ty::Vec3) => (Op::V3MulS, true),
            (BinOp::Div, Ty::Vec3, _) => (Op::V3DivS, false),
            (BinOp::Eq, Ty::Float, _) => (Op::EqF, false),
            (BinOp::Ne, Ty::Float, _) => (Op::NeF, false),
            (BinOp::Lt, Ty::Float, _) => (Op::LtF, false),
            (BinOp::Le, Ty::Float, _) => (Op::LeF, false),
            (BinOp::Gt, Ty::Float, _) => (Op::LtF, true),
            (BinOp::Ge, Ty::Float, _) => (Op::LeF, true),
            (BinOp::Eq, ..) => (Op::EqI, false),
            (BinOp::Ne, ..) => (Op::NeI, false),
            (BinOp::Lt, ..) => (Op::LtI, false),
            (BinOp::Le, ..) => (Op::LeI, false),
            (BinOp::Gt, ..) => (Op::LtI, true),
            (BinOp::Ge, ..) => (Op::LeI, true),
            _ => unreachable!("checker rejects {op:?} on {:?}", l.ty),
        };
        let _ = ty;
        let (b, c) = if swap { (rr, lr) } else { (lr, rr) };
        self.emit(abc(o, dst, b, c));
        self.next = mark;
    }

    /// Emit code that jumps when `cond == when` and falls through otherwise; returns the jumps
    /// to patch to the target.
    fn cond_jump(&mut self, cond: &HExpr, when: bool) -> Vec<usize> {
        self.cur_span = cond.span.start;
        match &cond.kind {
            HKind::Bool(b) => {
                if *b == when {
                    vec![self.jump(Op::Jmp, 0, 0)]
                } else {
                    vec![]
                }
            }
            HKind::Unary(UnOp::Not, x) => self.cond_jump(x, !when),
            HKind::Binary(BinOp::And, l, r) => {
                if !when {
                    let mut j = self.cond_jump(l, false);
                    j.extend(self.cond_jump(r, false));
                    j
                } else {
                    let skip = self.cond_jump(l, false);
                    let j = self.cond_jump(r, true);
                    self.patch_here(&skip);
                    j
                }
            }
            HKind::Binary(BinOp::Or, l, r) => {
                if when {
                    let mut j = self.cond_jump(l, true);
                    j.extend(self.cond_jump(r, true));
                    j
                } else {
                    let skip = self.cond_jump(l, true);
                    let j = self.cond_jump(r, false);
                    self.patch_here(&skip);
                    j
                }
            }
            HKind::Binary(op, l, r)
                if self.fused
                    && matches!(
                        op,
                        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
                    )
                    && matches!(l.ty, Ty::Int | Ty::Float) =>
            {
                let mark = self.next;
                let j = self.fused_jump(*op, l, r, when);
                self.next = mark;
                vec![j]
            }
            _ => {
                let mark = self.next;
                let r = self.expr_reg(cond);
                let j = self.jump(if when { Op::JmpT } else { Op::JmpF }, r, 0);
                self.next = mark;
                vec![j]
            }
        }
    }

    fn fused_jump(&mut self, op: BinOp, l: &HExpr, r: &HExpr, when: bool) -> usize {
        if l.ty == Ty::Int
            && let HKind::Int(k) = r.kind
            && (-128..=127).contains(&k)
        {
            let a = self.expr_reg(l);
            let eff = if when { op } else { cmp_negate(op) };
            let o = match eff {
                BinOp::Lt => Op::JltImm,
                BinOp::Le => Op::JleImm,
                BinOp::Gt => Op::JgtImm,
                BinOp::Ge => Op::JgeImm,
                BinOp::Eq => Op::JeqImm,
                _ => Op::JneImm,
            };
            return self.emit(abc(o, a, k as i8 as u8, 0));
        }
        let (a, b) = self.operands(l, r);
        self.cur_span = l.span.start;
        if l.ty == Ty::Int {
            let (o, x, y) = match (op, when) {
                (BinOp::Lt, true) => (Op::JltI, a, b),
                (BinOp::Le, true) => (Op::JleI, a, b),
                (BinOp::Gt, true) => (Op::JltI, b, a),
                (BinOp::Ge, true) => (Op::JleI, b, a),
                (BinOp::Eq, true) | (BinOp::Ne, false) => (Op::JeqI, a, b),
                (BinOp::Ne, true) | (BinOp::Eq, false) => (Op::JneI, a, b),
                // !(a < b) == b <= a, !(a <= b) == b < a, ...
                (BinOp::Lt, false) => (Op::JleI, b, a),
                (BinOp::Le, false) => (Op::JltI, b, a),
                (BinOp::Gt, false) => (Op::JleI, a, b),
                (BinOp::Ge, false) => (Op::JltI, a, b),
                _ => unreachable!(),
            };
            self.emit(abc(o, x, y, 0))
        } else {
            let (o, x, y) = match (op, when) {
                (BinOp::Lt, true) => (Op::JltF, a, b),
                (BinOp::Le, true) => (Op::JleF, a, b),
                (BinOp::Gt, true) => (Op::JltF, b, a),
                (BinOp::Ge, true) => (Op::JleF, b, a),
                (BinOp::Eq, true) | (BinOp::Ne, false) => (Op::JeqF, a, b),
                (BinOp::Ne, true) | (BinOp::Eq, false) => (Op::JneF, a, b),
                // NaN-correct: "jump if not less" is not "jump if greater or equal"
                (BinOp::Lt, false) => (Op::JnltF, a, b),
                (BinOp::Le, false) => (Op::JnleF, a, b),
                (BinOp::Gt, false) => (Op::JnltF, b, a),
                (BinOp::Ge, false) => (Op::JnleF, b, a),
                _ => unreachable!(),
            };
            self.emit(abc(o, x, y, 0))
        }
    }

    // ---- places and calls ---------------------------------------------------------------

    /// Store `src` (a prim register run) into a place of a flat aggregate held in registers.
    /// A register holding `index * w` (the word index of element `index` of a list whose
    /// elements are `w` words wide).
    fn word_base(&mut self, ir: u8, w: u16) -> u8 {
        if w == 1 {
            return ir;
        }
        let wr = self.alloc(1);
        self.load_int(wr, w as i64);
        let b = self.alloc(1);
        self.emit(abc(Op::MulI, b, ir, wr));
        b
    }

    /// A register holding `base + k`.
    fn word_at(&mut self, base: u8, k: u16) -> u8 {
        if k == 0 {
            return base;
        }
        if k > 127 {
            self.fail(
                "E0203",
                "a list element is too wide (more than 128 slots)".into(),
                self.f.span,
            );
            return base;
        }
        let t = self.alloc(1);
        self.emit(abc(Op::AddImm, t, base, k as u8));
        t
    }

    fn store_flat(&mut self, place: &Place, src: u8) {
        let mut off = 0u16;
        let mut comp = None;
        for s in &place.steps {
            match s {
                Step::Off(o, _) => off += *o,
                Step::Comp(c) => comp = Some(*c),
                _ => unreachable!("heap step in a flat place"),
            }
        }
        let base = self.reg_of[place.root as usize] as u8 + off as u8;
        match comp {
            Some(c) => {
                self.emit(abc(Op::V3Set, base, src, c));
            }
            None => {
                let w = self.width(place.ty);
                self.move_n(base, src, w);
            }
        }
    }

    fn store_place(&mut self, place: &Place, src: u8, w: u16) {
        if self.rc(self.f.locals[place.root as usize].ty) {
            let (mark, rmark) = (self.next, self.rc_next);
            self.path_apply(place, Leaf::Set(Val::P(src, w)));
            self.next = mark;
            self.rc_next = rmark;
        } else {
            self.store_flat(place, src);
        }
    }

    fn eval_val(&mut self, e: &HExpr) -> Val {
        if self.rc(e.ty) {
            let t = self.alloc_rc();
            self.rc_to(e, t);
            Val::R(t)
        } else {
            let w = self.width(e.ty);
            let r = self.expr_reg(e);
            Val::P(r, w)
        }
    }

    /// Apply `leaf` at the end of an rc path with copy-on-write at every level: each container
    /// on the way is made unique, its child is **taken** out of it, and after the leaf operation
    /// every child is put back (so reference counts never exceed one along the path).
    fn path_apply(&mut self, place: &Place, leaf: Leaf) {
        let steps = &place.steps;
        let n = steps.len();
        // index expressions are evaluated first, left to right
        let mut idx_regs: Vec<u8> = Vec::new();
        for s in steps {
            if let Step::Index(i, _) = s {
                idx_regs.push(self.expr_reg(i));
            }
        }
        let leaf_start = match leaf {
            Leaf::Push(_) | Leaf::Map { .. } => n,
            Leaf::Set(_) => {
                let mut k = n.saturating_sub(1);
                while k > 0 && matches!(steps[k], Step::Off(..) | Step::Comp(_)) {
                    k -= 1;
                }
                k
            }
        };
        let mut cur = self.reg_of[place.root as usize] as u8;
        let mut puts: Vec<(bool, u8, u8, u8)> = Vec::new();
        let mut ix = 0usize;
        for s in &steps[..leaf_start] {
            match s {
                Step::Field { idx, rc: true, .. } => {
                    self.emit(abc(Op::RcUnique, cur, 0, 0));
                    let t = self.alloc_rc();
                    self.emit(abc(Op::ObjTake, t, cur, *idx as u8));
                    puts.push((true, cur, *idx as u8, t));
                    cur = t;
                }
                Step::Index(_, ty) => {
                    let ir = idx_regs[ix];
                    ix += 1;
                    if !self.rc(*ty) {
                        self.fail(
                            "E0203",
                            "cannot assign through a list of multi-slot values yet".into(),
                            self.f.span,
                        );
                        return;
                    }
                    self.emit(abc(Op::RcUnique, cur, 0, 0));
                    let t = self.alloc_rc();
                    self.emit(abc(Op::ListTake, t, cur, ir));
                    puts.push((false, cur, ir, t));
                    cur = t;
                }
                _ => {
                    self.fail(
                        "E0203",
                        "this assignment path is not supported yet".into(),
                        self.f.span,
                    );
                    return;
                }
            }
        }
        match leaf {
            Leaf::Map { op, x, y, dst } => {
                match dst {
                    Some(d) => self.emit(abc(op, d, cur, x)),
                    None => self.emit(abc(op, cur, x, y)),
                };
            }
            Leaf::Push(Val::P(r, w)) => {
                for k in 0..w {
                    self.emit(abc(Op::ListPushP, cur, r + k as u8, 0));
                }
            }
            Leaf::Push(Val::R(t)) => {
                self.emit(abc(Op::ListPushR, cur, t, 0));
            }
            Leaf::Set(v) => match &steps[leaf_start] {
                Step::Field { idx, rc: true, .. } => {
                    if let Val::R(t) = v {
                        self.emit(abc(Op::ObjSetR, cur, *idx as u8, t));
                    }
                }
                Step::Field { idx, rc: false, .. } => {
                    let Val::P(r, _) = v else { return };
                    let mut wi = *idx;
                    let mut comp = None;
                    for s in &steps[leaf_start + 1..] {
                        match s {
                            Step::Off(o, _) => wi += *o,
                            Step::Comp(c) => comp = Some(*c),
                            _ => {}
                        }
                    }
                    match comp {
                        None => {
                            let w = self.width(place.ty);
                            for k in 0..w {
                                self.emit(abc(Op::ObjSetP, cur, (wi + k) as u8, r + k as u8));
                            }
                        }
                        Some(c) => {
                            let t = self.alloc(2);
                            self.emit(abc(Op::ObjGetP, t, cur, wi as u8));
                            self.emit(abc(Op::ObjGetP, t + 1, cur, (wi + 1) as u8));
                            self.emit(abc(Op::V3Set, t, r, c));
                            self.emit(abc(Op::ObjSetP, cur, wi as u8, t));
                            self.emit(abc(Op::ObjSetP, cur, (wi + 1) as u8, t + 1));
                        }
                    }
                }
                Step::Index(_, ty) => {
                    let ir = idx_regs[ix];
                    match v {
                        Val::R(t) => {
                            self.emit(abc(Op::ListSetR, cur, ir, t));
                        }
                        Val::P(r, w) => {
                            // the element is `ew` words; trailing field steps select a part of it
                            let ew = self.width(*ty);
                            let mut off = 0u16;
                            let mut comp = None;
                            for s in &steps[leaf_start + 1..] {
                                match s {
                                    Step::Off(o, _) => off += *o,
                                    Step::Comp(c) => comp = Some(*c),
                                    _ => {}
                                }
                            }
                            let base = self.word_base(ir, ew);
                            match comp {
                                None => {
                                    for k in 0..w {
                                        let wi = self.word_at(base, off + k);
                                        self.emit(abc(Op::ListSetP, cur, wi, r + k as u8));
                                    }
                                }
                                Some(c) => {
                                    let t = self.alloc(2);
                                    let (w0, w1) =
                                        (self.word_at(base, off), self.word_at(base, off + 1));
                                    self.emit(abc(Op::ListGetP, t, cur, w0));
                                    self.emit(abc(Op::ListGetP, t + 1, cur, w1));
                                    self.emit(abc(Op::V3Set, t, r, c));
                                    self.emit(abc(Op::ListSetP, cur, w0, t));
                                    self.emit(abc(Op::ListSetP, cur, w1, t + 1));
                                }
                            }
                        }
                    }
                }
                _ => self.fail(
                    "E0203",
                    "this assignment path is not supported yet".into(),
                    self.f.span,
                ),
            },
        }
        for (is_obj, parent, key, child) in puts.into_iter().rev() {
            if is_obj {
                self.emit(abc(Op::ObjPut, parent, key, child));
            } else {
                self.emit(abc(Op::ListPutR, parent, key, child));
            }
        }
    }

    fn list_push(&mut self, place: &Place, v: &HExpr) {
        let (mark, rmark) = (self.next, self.rc_next);
        let val = self.eval_val(v);
        if place.steps.is_empty() {
            let lr = self.reg_of[place.root as usize] as u8;
            match val {
                Val::P(r, w) => {
                    for k in 0..w {
                        self.emit(abc(Op::ListPushP, lr, r + k as u8, 0));
                    }
                }
                Val::R(t) => {
                    self.emit(abc(Op::ListPushR, lr, t, 0));
                }
            }
        } else {
            self.path_apply(place, Leaf::Push(val));
        }
        self.next = mark;
        self.rc_next = rmark;
    }

    /// A string operation: `dst` is an rc register when the operation gives a string, a prim register otherwise.
    fn str_op(&mut self, which: StrFn, args: &[HExpr], dst: u8) {
        let (mark, rmark) = (self.next, self.rc_next);
        self.cur_span = args.first().map_or(self.cur_span, |a| a.span.start);
        match which {
            StrFn::Find => {
                let (a, at) = self.rc_operand(&args[0]);
                let (b, bt) = self.rc_operand(&args[1]);
                self.emit(abc(Op::StrFind, dst, a, b));
                self.release_temp(b, bt);
                self.release_temp(a, at);
            }
            StrFn::Slice => {
                let (s, st) = self.rc_operand(&args[0]);
                let r = self.alloc(2);
                self.expr_to(&args[1], r);
                self.expr_to(&args[2], r + 1);
                self.emit(abc(Op::StrSlice, dst, s, r));
                self.release_temp(s, st);
            }
            StrFn::Byte => {
                let (s, st) = self.rc_operand(&args[0]);
                let i = self.expr_reg(&args[1]);
                self.emit(abc(Op::StrByte, dst, s, i));
                self.release_temp(s, st);
            }
            StrFn::Trim
            | StrFn::TrimStart
            | StrFn::TrimEnd
            | StrFn::Upper
            | StrFn::Lower
            | StrFn::ParseOkInt
            | StrFn::ParseInt
            | StrFn::ParseOkFloat
            | StrFn::ParseFloat => {
                let (s, st) = self.rc_operand(&args[0]);
                let (op, c) = match which {
                    StrFn::Trim => (Op::StrMap, 0),
                    StrFn::TrimStart => (Op::StrMap, 1),
                    StrFn::TrimEnd => (Op::StrMap, 2),
                    StrFn::Upper => (Op::StrMap, 3),
                    StrFn::Lower => (Op::StrMap, 4),
                    StrFn::ParseOkInt => (Op::StrParse, 0),
                    StrFn::ParseInt => (Op::StrParse, 1),
                    StrFn::ParseOkFloat => (Op::StrParse, 2),
                    _ => (Op::StrParse, 3),
                };
                self.emit(abc(op, dst, s, c));
                self.release_temp(s, st);
            }
            StrFn::Fixed => {
                let x = self.expr_reg(&args[0]);
                let d = self.expr_reg(&args[1]);
                self.emit(abc(Op::StrFixed, dst, x, d));
            }
            StrFn::Pad => {
                let (s, st) = self.rc_operand(&args[0]);
                let spec = self.expr_reg(&args[1]);
                self.emit(abc(Op::StrPad, dst, s, spec));
                self.release_temp(s, st);
            }
            StrFn::Radix(kind) => {
                let x = self.expr_reg(&args[0]);
                self.emit(abc(Op::StrRadix, dst, x, kind));
            }
        }
        self.next = mark;
        self.rc_next = rmark;
    }

    fn list_trunc(&mut self, place: &Place, n: &HExpr) {
        let (mark, rmark) = (self.next, self.rc_next);
        let nr = self.expr_reg(n);
        if place.steps.is_empty() {
            let lr = self.reg_of[place.root as usize] as u8;
            self.emit(abc(Op::ListTrunc, lr, nr, 0));
        } else {
            self.path_apply(
                place,
                Leaf::Map {
                    op: Op::ListTrunc,
                    x: nr,
                    y: 0,
                    dst: None,
                },
            );
        }
        self.next = mark;
        self.rc_next = rmark;
    }

    fn assign(&mut self, place: &Place, rhs: &HExpr) {
        let (mark, rmark) = (self.next, self.rc_next);
        let root_rc = self.rc(self.f.locals[place.root as usize].ty);
        if !root_rc {
            // a flat aggregate in registers
            let has_comp = place.steps.iter().any(|s| matches!(s, Step::Comp(_)));
            if !has_comp && Self::direct_ok(rhs) && self.width(place.ty) > 0 {
                let off: u16 = place
                    .steps
                    .iter()
                    .map(|s| if let Step::Off(o, _) = s { *o } else { 0 })
                    .sum();
                let dst = self.reg_of[place.root as usize] as u8 + off as u8;
                self.expr_to(rhs, dst);
            } else {
                let r = self.expr_reg(rhs);
                self.store_flat(place, r);
            }
        } else if place.steps.is_empty() {
            // `xs = expr`: evaluate into a temporary first (the expression may read `xs`)
            let t = self.alloc_rc();
            self.rc_to(rhs, t);
            let dst = self.reg_of[place.root as usize] as u8;
            self.emit(abc(Op::RcMove, dst, t, 0));
        } else {
            let v = self.eval_val(rhs);
            self.path_apply(place, Leaf::Set(v));
        }
        self.next = mark;
        self.rc_next = rmark;
    }

    /// The index of host function `h` in `Program.host` (the logging builtins are not in it).
    fn host_ix(&self, h: u32) -> usize {
        self.hir.host[..h as usize]
            .iter()
            .filter(|s| !crate::log::is_builtin(&s.name))
            .count()
    }

    /// `print(m)` and `log::level(m)`: `LogGate` (not for `print`) jumps over the evaluation of the
    /// message when the level is filtered out, `Log` hands the string to the VM's sink.
    fn log_call(&mut self, kind: u8, msg: &HExpr, at: Option<u8>) -> u8 {
        let dst = at.unwrap_or_else(|| self.alloc(0));
        let span = self.cur_span;
        let (mark, rmark) = (self.next, self.rc_next);
        let gate = (kind != crate::log::KIND_PRINT).then(|| self.emit(abx(Op::LogGate, kind, 0)));
        let (r, temp) = self.rc_operand(msg);
        self.cur_span = span;
        self.emit(abc(Op::Log, r, kind, 0));
        self.release_temp(r, temp);
        if let Some(g) = gate {
            self.patch_here(&[g]);
        }
        self.next = mark;
        self.rc_next = rmark;
        dst
    }

    fn call(&mut self, callee: &Callee, args: &[HArg], ret: Ty, at: Option<u8>) -> u8 {
        if let Callee::Host(h) = callee
            && let Some(kind) = crate::log::builtin_kind(&self.hir.host[*h as usize].name)
            && args.len() == 1
        {
            return self.log_call(kind, &args[0].expr, at);
        }
        if let Callee::Host(h) = callee
            && let Some(which) = crate::stdlib::builtin(&self.hir.host[*h as usize].name)
        {
            return self.std_call(which, args, at);
        }
        if let Callee::Intrinsic(i) = callee {
            let dst = at.unwrap_or_else(|| {
                let w = self.width(ret);
                self.alloc(w)
            });
            self.intrinsic(*i, args, dst, self.width(ret));
            return dst;
        }
        let (argw, retw, rc_params, ret_rc, _host) = match callee {
            Callee::Fn(f) => {
                let m = self.metas[*f as usize];
                (m.param_slots, m.ret_slots, m.rc_params, m.ret_rc, false)
            }
            Callee::Host(h) => {
                let s = &self.hir.host[*h as usize];
                let tys = self.tys();
                (
                    s.params.iter().map(|t| tys.width(*t)).sum(),
                    tys.width(s.ret),
                    0,
                    false,
                    true,
                )
            }
            Callee::Intrinsic(_) => unreachable!(),
        };
        let _ = (rc_params, ret_rc);
        let a = match at {
            Some(a) => {
                self.next = a as u32 + argw.max(retw) as u32;
                self.max = self.max.max(self.next);
                a
            }
            None => self.alloc(argw.max(retw)),
        };
        let rmark = self.rc_next;
        let mut off = 0u8;
        let mut offs = Vec::new();
        let mut rc_args: Vec<(u8, u8)> = Vec::new();
        for arg in args {
            self.cur_span = arg.expr.span.start;
            if self.rc(arg.expr.ty) {
                let src = self.rc_operand(&arg.expr).0;
                rc_args.push((rc_args.len() as u8, src));
                offs.push(None);
            } else {
                let w = self.width(arg.expr.ty);
                let mark = self.next;
                self.expr_to(&arg.expr, a + off);
                self.next = mark;
                offs.push(Some(off));
                off += w as u8;
            }
        }
        for (j, src) in &rc_args {
            self.emit(abc(Op::RcArg, *j, *src, 0));
        }
        match callee {
            Callee::Fn(f) => self.emit(abx(Op::Call, a, *f as u16)),
            Callee::Host(h) => self.emit(abx(Op::CallHost, a, self.host_ix(*h) as u16)),
            Callee::Intrinsic(_) => unreachable!(),
        };
        // `var` arguments: copy the callee's final parameter values back
        for (arg, o) in args.iter().zip(&offs) {
            if let (Some(place), Some(o)) = (&arg.writeback, o) {
                let w = self.width(place.ty);
                self.store_place(place, a + *o, w);
            }
        }
        // release temporaries that held rc arguments
        for (_, src) in &rc_args {
            if *src as u32 >= rmark {
                self.emit(abc(Op::RcClear, *src, 0, 0));
            }
        }
        self.rc_next = rmark;
        a
    }

    // ---- maps and sets --------------------------------------------------------------------

    /// `(keys are strings, values are object pointers, is a set)` of a map or set type. A value
    /// wider than one slot is **boxed** in a heap object, so it is an object pointer too.
    fn map_flags(&self, t: Ty) -> (bool, bool, bool) {
        match t {
            Ty::Map(i) => {
                let (k, v) = self.hir.tab.map_kv(i);
                (k == Ty::Str, self.rc(v) || self.width(v) > 1, false)
            }
            Ty::Set(i) => (self.hir.tab.set_elem(i) == Ty::Str, false, true),
            _ => (false, false, false),
        }
    }

    fn set_op(key_str: bool, val_rc: bool) -> Op {
        match (key_str, val_rc) {
            (false, false) => Op::MapSetPP,
            (false, true) => Op::MapSetPR,
            (true, false) => Op::MapSetRP,
            (true, true) => Op::MapSetRR,
        }
    }

    /// A key that is only read: `(register, is a string, register is a temporary)`.
    fn map_key_read(&mut self, key: &HExpr) -> (u8, bool, bool) {
        if key.ty == Ty::Str {
            let (r, t) = self.rc_operand(key);
            (r, true, t)
        } else {
            (self.expr_reg(key), false, false)
        }
    }

    /// A key that the operation takes ownership of (a string is copied into a temporary).
    fn map_key_own(&mut self, key: &HExpr) -> (u8, bool) {
        if key.ty == Ty::Str {
            let t = self.alloc_rc();
            self.rc_to(key, t);
            (t, true)
        } else {
            (self.expr_reg(key), false)
        }
    }

    /// A value to store: `(register, in an rc register)`. Wide prim values are boxed.
    fn map_val(&mut self, v: &HExpr) -> (u8, bool) {
        let w = self.width(v.ty);
        if self.rc(v.ty) {
            let t = self.alloc_rc();
            self.rc_to(v, t);
            (t, true)
        } else if w > 1 {
            let t = self.alloc_rc();
            let rg = self.expr_reg(v);
            self.emit(abc(Op::ObjNew, t, 0, w as u8));
            for k in 0..w {
                self.emit(abc(Op::ObjInitP, t, k as u8, rg + k as u8));
            }
            (t, true)
        } else {
            (self.expr_reg(v), false)
        }
    }

    /// `m.get(k)` into prim registers: a tag and the value (unboxed when it was boxed).
    fn map_get_prim(&mut self, m: &HExpr, key: &HExpr, dst: u8, w: u16) {
        let (rmark, mark) = (self.rc_next, self.next);
        let (mr, mt) = self.rc_operand(m);
        let (kr, ks, kt) = self.map_key_read(key);
        if w == 2 {
            self.emit(abc(
                if ks { Op::MapGetRP } else { Op::MapGetPP },
                dst,
                mr,
                kr,
            ));
        } else {
            let t = self.alloc_rc();
            self.emit(abc(if ks { Op::MapGetRR } else { Op::MapGetPR }, t, mr, kr));
            self.emit(abx(Op::LoadI, dst, 0));
            let j = self.emit(abx(Op::JmpNull, t, 0));
            self.emit(abx(Op::LoadI, dst, 1));
            for k in 0..w.saturating_sub(1) {
                self.emit(abc(Op::ObjGetP, dst + 1 + k as u8, t, k as u8));
            }
            self.patch_here(&[j]);
            self.emit(abc(Op::RcClear, t, 0, 0));
        }
        self.release_temp(kr, kt && ks);
        self.release_temp(mr, mt);
        self.rc_next = rmark;
        self.next = mark;
    }

    fn map_insert(&mut self, place: &Place, key: &HExpr, val: Option<&HExpr>) {
        let (mark, rmark) = (self.next, self.rc_next);
        let (ks, _, _) = self.map_flags(place.ty);
        let (kr, _) = self.map_key_own(key);
        let (op, y) = match val {
            None => (if ks { Op::SetAddR } else { Op::SetAddP }, 0),
            Some(v) => {
                let (vreg, vrc) = self.map_val(v);
                (Self::set_op(ks, vrc), vreg)
            }
        };
        if place.steps.is_empty() {
            let lr = self.reg_of[place.root as usize] as u8;
            self.emit(abc(op, lr, kr, y));
        } else {
            self.path_apply(
                place,
                Leaf::Map {
                    op,
                    x: kr,
                    y,
                    dst: None,
                },
            );
        }
        self.next = mark;
        self.rc_next = rmark;
    }

    fn map_remove(&mut self, place: &Place, key: &HExpr, dst: u8) {
        let (mark, rmark) = (self.next, self.rc_next);
        let (kr, ks, kt) = self.map_key_read(key);
        let op = if ks { Op::MapRemoveR } else { Op::MapRemoveP };
        if place.steps.is_empty() {
            let lr = self.reg_of[place.root as usize] as u8;
            self.emit(abc(op, dst, lr, kr));
        } else {
            self.path_apply(
                place,
                Leaf::Map {
                    op,
                    x: kr,
                    y: 0,
                    dst: Some(dst),
                },
            );
        }
        self.release_temp(kr, kt && ks);
        self.next = mark;
        self.rc_next = rmark;
    }

    /// Call a closure value: the closure object travels as rc argument 0, then the arguments as
    /// for any call; `CallClosure` names the closure type so the VM can check the callee.
    fn call_closure(&mut self, callee: &HExpr, args: &[HExpr], ret: Ty, at: Option<u8>) -> u8 {
        let Ty::Fn(sig) = callee.ty else {
            unreachable!("the checker only calls closure values")
        };
        if sig > 255 {
            self.fail(
                "E0205",
                "too many distinct closure types in one program (the limit is 256)".into(),
                self.f.span,
            );
        }
        let argw: u16 = args.iter().map(|a| self.width(a.ty)).sum();
        let retw = self.width(ret);
        let a = match at {
            Some(a) => a,
            None => self.alloc(argw.max(retw)),
        };
        let rmark = self.rc_next;
        let (cr, ctemp) = self.rc_operand(callee);
        let mut off = 0u8;
        let mut rc_args: Vec<(u8, u8)> = vec![(0, cr)];
        for arg in args {
            self.cur_span = arg.span.start;
            if self.rc(arg.ty) {
                let src = self.rc_operand(arg).0;
                rc_args.push((rc_args.len() as u8, src));
            } else {
                let w = self.width(arg.ty);
                let mark = self.next;
                self.expr_to(arg, a + off);
                self.next = mark;
                off += w as u8;
            }
        }
        if rc_args.len() > 4 {
            self.fail(
                "E0204",
                "a closure call can pass at most 3 heap values (strings, lists, objects)".into(),
                callee.span,
            );
        }
        for (j, src) in &rc_args {
            self.emit(abc(Op::RcArg, *j, *src, 0));
        }
        self.emit(abc(Op::CallClosure, a, cr, sig as u8));
        for (_, src) in rc_args.iter().skip(1) {
            if *src as u32 >= rmark {
                self.emit(abc(Op::RcClear, *src, 0, 0));
            }
        }
        if ctemp {
            self.emit(abc(Op::RcClear, cr, 0, 0));
        }
        self.rc_next = rmark;
        a
    }

    /// `math::*` and `rand::*` (see `stdlib`): float ops and the VM's generator, no host call.
    fn std_call(&mut self, which: crate::stdlib::Std, args: &[HArg], at: Option<u8>) -> u8 {
        use crate::stdlib::Std;
        let dst = at.unwrap_or_else(|| self.alloc(1));
        let mark = self.next;
        let regs: Vec<u8> = args.iter().map(|a| self.expr_reg(&a.expr)).collect();
        if let Some(a) = args.first() {
            self.cur_span = a.expr.span.start;
        }
        match which {
            Std::Unary(f) => self.emit(abc(Op::MathF, dst, regs[0], f)),
            Std::Pow => self.emit(abc(Op::PowF, dst, regs[0], regs[1])),
            Std::Atan2 => self.emit(abc(Op::Atan2F, dst, regs[0], regs[1])),
            Std::Sqrt => self.emit(abc(Op::SqrtF, dst, regs[0], 0)),
            Std::Abs => self.emit(abc(Op::AbsF, dst, regs[0], 0)),
            Std::Min => self.emit(abc(Op::MinF, dst, regs[0], regs[1])),
            Std::Max => self.emit(abc(Op::MaxF, dst, regs[0], regs[1])),
            Std::Clamp => {
                let t = self.alloc(1);
                self.emit(abc(Op::MaxF, t, regs[0], regs[1]));
                self.emit(abc(Op::MinF, dst, t, regs[2]))
            }
            Std::Lerp => {
                let t = self.alloc(1);
                self.emit(abc(Op::SubF, t, regs[1], regs[0]));
                self.emit(abc(Op::MulF, t, t, regs[2]));
                self.emit(abc(Op::AddF, dst, regs[0], t))
            }
            Std::RandFloat => self.emit(abc(Op::RandF, dst, 0, 0)),
            Std::RandRange => {
                let t = self.alloc(1);
                self.emit(abc(Op::RandF, t, 0, 0));
                let w = self.alloc(1);
                self.emit(abc(Op::SubF, w, regs[1], regs[0]));
                self.emit(abc(Op::MulF, w, w, t));
                self.emit(abc(Op::AddF, dst, regs[0], w))
            }
            Std::RandInt => self.emit(abc(Op::RandI, dst, regs[0], regs[1])),
            Std::RandSeed => self.emit(abc(Op::RandSeed, regs[0], 0, 0)),
            Std::Prelude => unreachable!("the checker calls the prelude function"),
        };
        self.next = mark;
        dst
    }

    fn intrinsic(&mut self, i: Intrinsic, args: &[HArg], dst: u8, ret_w: u16) {
        let mark = self.next;
        match i {
            Intrinsic::Wait | Intrinsic::WaitFrames | Intrinsic::YieldFrame => {
                // `a` receives the frame's `dt` when the task resumes: a register of its own
                let res = if i == Intrinsic::YieldFrame && ret_w == 1 {
                    dst
                } else {
                    self.alloc(1)
                };
                let (arg, kind) = match i {
                    Intrinsic::Wait => (self.expr_reg(&args[0].expr), susp::TIME),
                    Intrinsic::WaitFrames => (self.expr_reg(&args[0].expr), susp::FRAMES),
                    _ => (0, susp::YIELD),
                };
                self.cur_span = args.first().map_or(self.cur_span, |a| a.expr.span.start);
                self.emit(abc(Op::Suspend, res, arg, kind));
            }
            Intrinsic::Vec3New => {
                let t = self.alloc(3);
                for (k, a) in args.iter().enumerate() {
                    let m2 = self.next;
                    self.expr_to(&a.expr, t + k as u8);
                    self.next = m2;
                }
                self.emit(abc(Op::V3New, dst, t, 0));
            }
            _ => {
                let regs: Vec<u8> = args.iter().map(|a| self.expr_reg(&a.expr)).collect();
                self.cur_span = args[0].expr.span.start;
                match i {
                    Intrinsic::Sqrt => self.emit(abc(Op::SqrtF, dst, regs[0], 0)),
                    Intrinsic::Abs => self.emit(abc(Op::AbsF, dst, regs[0], 0)),
                    Intrinsic::Min => self.emit(abc(Op::MinF, dst, regs[0], regs[1])),
                    Intrinsic::Max => self.emit(abc(Op::MaxF, dst, regs[0], regs[1])),
                    Intrinsic::Dot => self.emit(abc(Op::V3Dot, dst, regs[0], regs[1])),
                    Intrinsic::Length => self.emit(abc(Op::V3Len, dst, regs[0], 0)),
                    Intrinsic::Vec3New
                    | Intrinsic::Wait
                    | Intrinsic::WaitFrames
                    | Intrinsic::YieldFrame => unreachable!(),
                };
            }
        }
        self.next = mark;
    }
}

/// `base` is `list[i]` possibly under more flat field selections: the list, the index and the
/// word offset of the selected field inside the element (`off` added to the selections of
/// `base`).
fn flat_elem_field(base: &HExpr, off: u16) -> Option<(&HExpr, &HExpr, u16)> {
    match &base.kind {
        HKind::Index(list, idx) => Some((list, idx, off)),
        HKind::Field(inner, o) => flat_elem_field(inner, o + off),
        _ => None,
    }
}

/// The element type of the list a [`flat_elem_field`] chain starts from.
fn base_elem_ty(base: &HExpr) -> Ty {
    match &base.kind {
        HKind::Index(_, _) => base.ty,
        HKind::Field(inner, _) => base_elem_ty(inner),
        _ => base.ty,
    }
}

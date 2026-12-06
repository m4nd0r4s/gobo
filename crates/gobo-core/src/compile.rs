//! HIR -> bytecode. A single pass per function with a bump register allocator:
//! locals get fixed registers for their scope, temporaries are stacked above them, and a call's
//! arguments are built in place at the top of the frame so the callee's frame starts there.
use crate::bytecode::*;
use crate::hir::*;
use crate::ty::*;
use gobo_syntax::ast::{BinOp, UnOp};
use gobo_syntax::{Diagnostic, Span};
use std::collections::HashMap;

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
    };
    let metas: Vec<Meta> = hir
        .fns
        .iter()
        .map(|f| {
            let mut m = Meta {
                param_slots: 0,
                ret_slots: types.width(f.ret),
                rc_params: 0,
                ret_rc: f.ret.is_rc(),
            };
            for p in &f.params {
                let t = f.locals[p.local as usize].ty;
                if t.is_rc() {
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
            host: hir.host.clone(),
            structs: hir.structs.clone(),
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
        }
    }

    fn finish(self, m: Meta) -> Function {
        let rc_locals = self.rc_max as u16;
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
            param_slots: m.param_slots,
            ret_slots: m.ret_slots,
            prim_regs: (self.max.max(m.param_slots as u32).max(m.ret_slots as u32)) as u16,
            rc_params: m.rc_params,
            rc_locals,
            // room for the outgoing rc arguments of every call
            rc_regs: rc_locals + 4,
        }
    }

    fn fail(&mut self, code: &'static str, msg: String, span: Span) {
        if self.error.is_none() {
            self.error = Some(Diagnostic::error(code, msg, span));
        }
    }

    fn width(&self, t: Ty) -> u16 {
        Types {
            structs: &self.hir.structs,
        }
        .width(t)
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
                Op::Jmp | Op::JmpT | Op::JmpF => {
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
    fn patch_here(&mut self, jumps: &[usize]) {
        let t = self.here();
        self.patch(jumps, t);
    }

    // ---- driver -------------------------------------------------------------------------

    fn run(&mut self) {
        // parameters first: prim params at 0.., rc params at rc 0..
        for p in &self.f.params {
            let t = self.f.locals[p.local as usize].ty;
            if t.is_rc() {
                let r = self.alloc_rc();
                self.reg_of[p.local as usize] = r as u32;
            } else {
                let r = self.alloc(self.width(t));
                self.reg_of[p.local as usize] = r as u32;
            }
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
        } else if ret.is_rc() {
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
            HKind::Local(l) if !self.f.locals[*l as usize].ty.is_rc() => {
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
        if e.ty.is_rc() {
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
                let mark = self.next;
                let r = self.expr_reg(base);
                self.move_n(dst, r + *off as u8, w);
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
            HKind::While(c, body) => {
                // loop inversion: one conditional back-edge per iteration
                let to_cond = self.jump(Op::Jmp, 0, 0);
                let top = self.here();
                self.effect(body);
                self.patch_here(&[to_cond]);
                let back = self.cond_jump(c, true);
                self.patch(&back, top);
            }
            HKind::Block(stmts, tail) => {
                let (n, rn) = (self.next, self.rc_next);
                self.stmts(stmts);
                if let Some(t) = tail {
                    self.expr_to(t, dst);
                }
                self.next = n;
                self.rc_next = rn;
            }
            HKind::Return(v) => match v {
                None => {
                    self.emit(abc(Op::Ret, 0, 0, 0));
                }
                Some(x) if x.ty.is_rc() => {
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
            HKind::StructLit(fields) => {
                for (off, v) in fields {
                    let mark = self.next;
                    self.expr_to(v, dst + *off as u8);
                    self.next = mark;
                }
            }
            HKind::Index(list, idx) => {
                let rmark = self.rc_next;
                let mark = self.next;
                let lr = self.rc_reg_of(list);
                let ir = self.expr_reg(idx);
                self.emit(abc(Op::ListGet, dst, lr, ir));
                self.next = mark;
                self.rc_next = rmark;
            }
            HKind::ListLen(list) => {
                let rmark = self.rc_next;
                let lr = self.rc_reg_of(list);
                self.emit(abc(Op::ListLen, dst, lr, 0));
                self.rc_next = rmark;
            }
            HKind::ListPush(local, v) => {
                let mark = self.next;
                let r = self.expr_reg(v);
                let lr = self.reg_of[*local as usize] as u8;
                self.emit(abc(Op::ListPush, lr, r, 0));
                self.next = mark;
            }
            HKind::List(_) => unreachable!("list literal in prim context"),
        }
    }

    fn stmts(&mut self, stmts: &[HStmt]) {
        for s in stmts {
            match s {
                HStmt::Let(id, init) => {
                    let ty = self.f.locals[*id as usize].ty;
                    self.cur_span = init.span.start;
                    if ty.is_rc() {
                        let r = self.alloc_rc();
                        self.reg_of[*id as usize] = r as u32;
                        self.rc_to(init, r);
                    } else {
                        let w = self.width(ty);
                        let r = self.alloc(w);
                        self.reg_of[*id as usize] = r as u32;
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
        }
    }

    /// Evaluate an rc-typed expression into the rc register `rdst` (releasing its old value).
    fn rc_to(&mut self, e: &HExpr, rdst: u8) {
        self.cur_span = e.span.start;
        match &e.kind {
            HKind::Local(l) => {
                let src = self.reg_of[*l as usize] as u8;
                self.emit(abc(Op::RcCopy, rdst, src, 0));
            }
            HKind::List(items) => {
                self.emit(abc(Op::ListNew, rdst, items.len().min(255) as u8, 0));
                for it in items {
                    let mark = self.next;
                    let r = self.expr_reg(it);
                    self.emit(abc(Op::ListPush, rdst, r, 0));
                    self.next = mark;
                }
            }
            HKind::Call(callee, args) => {
                let mark = self.next;
                self.call(callee, args, e.ty, None);
                self.emit(abc(Op::RcRet, rdst, 0, 0));
                self.next = mark;
            }
            HKind::Block(stmts, tail) => {
                let (n, rn) = (self.next, self.rc_next);
                self.stmts(stmts);
                if let Some(t) = tail {
                    self.rc_to(t, rdst);
                }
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
                let w = self.width(Ty::Unit);
                let t = self.alloc(w);
                self.expr_to(e, t);
                self.next = mark;
            }
            _ => {}
        }
    }

    /// The rc register holding `e`: a local's own register, or a temporary.
    fn rc_reg_of(&mut self, e: &HExpr) -> u8 {
        if let HKind::Local(l) = &e.kind {
            return self.reg_of[*l as usize] as u8;
        }
        let t = self.alloc_rc();
        self.rc_to(e, t);
        t
    }

    // ---- operators ----------------------------------------------------------------------

    fn binary(&mut self, op: BinOp, l: &HExpr, r: &HExpr, dst: u8, ty: Ty) {
        let mark = self.next;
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
        let lr = self.expr_reg(l);
        let rr = self.expr_reg(r);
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
        let a = self.expr_reg(l);
        let b = self.expr_reg(r);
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

    fn store_place(&mut self, place: &Place, src: u8) {
        if let Some(idx) = &place.index {
            let rmark = self.rc_next;
            let mark = self.next;
            let lr = self.reg_of[place.root as usize] as u8;
            let ir = self.expr_reg(idx);
            self.emit(abc(Op::ListSet, lr, ir, src));
            self.next = mark;
            self.rc_next = rmark;
        } else if let Some(c) = place.comp {
            let base = self.reg_of[place.root as usize] as u8 + place.off as u8;
            self.emit(abc(Op::V3Set, base, src, c));
        } else {
            let dst = self.reg_of[place.root as usize] as u8 + place.off as u8;
            let w = self.width(place.ty);
            self.move_n(dst, src, w);
        }
    }

    fn assign(&mut self, place: &Place, rhs: &HExpr) {
        let mark = self.next;
        if place.ty.is_rc() && place.index.is_none() {
            // `xs = expr`: evaluate into a temporary first (the expression may read `xs`)
            let rmark = self.rc_next;
            let t = self.alloc_rc();
            self.rc_to(rhs, t);
            let dst = self.reg_of[place.root as usize] as u8;
            self.emit(abc(Op::RcCopy, dst, t, 0));
            self.emit(abc(Op::RcClear, t, 0, 0));
            self.rc_next = rmark;
            return;
        }
        let direct = place.index.is_none()
            && place.comp.is_none()
            && Self::direct_ok(rhs)
            && self.width(place.ty) > 0;
        if direct {
            let dst = self.reg_of[place.root as usize] as u8 + place.off as u8;
            self.expr_to(rhs, dst);
        } else {
            let r = self.expr_reg(rhs);
            self.store_place(place, r);
        }
        self.next = mark;
    }

    /// Emit a call; returns the register where the result lands. `at`: build the frame there.
    fn call(&mut self, callee: &Callee, args: &[HArg], ret: Ty, at: Option<u8>) -> u8 {
        if let Callee::Intrinsic(i) = callee {
            let dst = at.unwrap_or_else(|| {
                let w = self.width(ret);
                self.alloc(w)
            });
            self.intrinsic(*i, args, dst);
            return dst;
        }
        let (argw, retw, rc_params, ret_rc, _host) = match callee {
            Callee::Fn(f) => {
                let m = self.metas[*f as usize];
                (m.param_slots, m.ret_slots, m.rc_params, m.ret_rc, false)
            }
            Callee::Host(h) => {
                let s = &self.hir.host[*h as usize];
                let tys = Types {
                    structs: &self.hir.structs,
                };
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
            if arg.expr.ty.is_rc() {
                let src = self.rc_reg_of(&arg.expr);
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
            Callee::Host(h) => self.emit(abx(Op::CallHost, a, *h as u16)),
            Callee::Intrinsic(_) => unreachable!(),
        };
        // `var` arguments: copy the callee's final parameter values back
        for (arg, o) in args.iter().zip(&offs) {
            if let (Some(place), Some(o)) = (&arg.writeback, o) {
                self.store_place(place, a + *o);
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

    fn intrinsic(&mut self, i: Intrinsic, args: &[HArg], dst: u8) {
        let mark = self.next;
        match i {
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
                    Intrinsic::Vec3New => unreachable!(),
                };
            }
        }
        self.next = mark;
    }
}

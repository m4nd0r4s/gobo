//! The bytecode verifier: a structural check run at load, so the interpreter can index frames
//! without bounds checks. It proves, per instruction: the opcode exists, every register operand
//! (prim or rc, never mixed) lies inside the frame, constants and callees exist, jump targets
//! are inside the function, call frames fit, and the last instruction cannot fall through.
use crate::bytecode::*;
use crate::ty::Types;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyError {
    pub func: String,
    pub pc: usize,
    pub msg: String,
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "bytecode verification failed in `{}` at {}: {}",
            self.func, self.pc, self.msg
        )
    }
}
impl std::error::Error for VerifyError {}

/// Number of outgoing rc argument slots every frame reserves.
pub const RC_OUT: u16 = 4;

pub fn verify(p: &Program) -> Result<(), VerifyError> {
    let types = Types {
        structs: &p.structs,
        tab: &p.tab,
    };
    for f in &p.funcs {
        let fail = |pc: usize, msg: String| VerifyError {
            func: f.name.clone(),
            pc,
            msg,
        };
        if f.code.is_empty() || f.code.len() != f.spans.len() {
            return Err(fail(0, "empty code or span table mismatch".into()));
        }
        if f.code.len() > u32::MAX as usize / 2 {
            return Err(fail(0, "function too large".into()));
        }
        if f.prim_regs > 256 || f.rc_regs > 255 || f.rc_regs < f.rc_locals + RC_OUT {
            return Err(fail(0, "frame size out of range".into()));
        }
        if f.param_slots > f.prim_regs || f.ret_slots > f.prim_regs || f.rc_params > f.rc_locals {
            return Err(fail(0, "parameters or result do not fit the frame".into()));
        }
        let len = f.code.len() as i64;
        let (pr, rl) = (f.prim_regs as usize, f.rc_locals as usize);
        for (pc, &ins) in f.code.iter().enumerate() {
            let Some(op) = Op::from_u8(op_of(ins)) else {
                return Err(fail(pc, format!("unknown opcode {}", op_of(ins))));
            };
            let (a, b, c) = (a_of(ins), b_of(ins), c_of(ins));
            let prim = |r: usize, w: usize| -> Result<(), VerifyError> {
                if r + w <= pr {
                    Ok(())
                } else {
                    Err(fail(
                        pc,
                        format!(
                            "{}: prim register {r}+{w} outside the frame ({pr})",
                            op.name()
                        ),
                    ))
                }
            };
            let rc = |r: usize| -> Result<(), VerifyError> {
                if r < rl {
                    Ok(())
                } else {
                    Err(fail(
                        pc,
                        format!("{}: rc register {r} outside the frame ({rl})", op.name()),
                    ))
                }
            };
            let target = |off: i32| -> Result<(), VerifyError> {
                let t = pc as i64 + 1 + off as i64;
                if (0..len).contains(&t) {
                    Ok(())
                } else {
                    Err(fail(
                        pc,
                        format!("{}: jump target {t} outside the function", op.name()),
                    ))
                }
            };
            match op {
                Op::Nop | Op::Unreachable => {}
                Op::Suspend => {
                    if !f.may_yield {
                        return Err(fail(pc, "Suspend in a function that cannot yield".into()));
                    }
                    prim(a, 1)?;
                    match c as u8 {
                        susp::TIME | susp::FRAMES => prim(b, 1)?,
                        susp::YIELD | susp::JOIN_RACE | susp::JOIN_ALL => {}
                        _ => return Err(fail(pc, "Suspend: unknown kind".into())),
                    }
                }
                Op::Spawn => {
                    if !f.may_yield {
                        return Err(fail(pc, "Spawn in a function that cannot yield".into()));
                    }
                    rc(a)?;
                }
                Op::Panic => rc(a)?,
                Op::LogGate => {
                    if a > 4 {
                        return Err(fail(pc, "LogGate: unknown level".into()));
                    }
                    target(sbx_of(ins))?;
                }
                Op::Log => {
                    rc(a)?;
                    if b > crate::log::KIND_PRINT as usize {
                        return Err(fail(pc, "Log: unknown kind".into()));
                    }
                }
                Op::LoadI => prim(a, 1)?,
                Op::LoadK => {
                    prim(a, 1)?;
                    if bx_of(ins) >= f.consts.len() {
                        return Err(fail(pc, "LoadK: constant index out of range".into()));
                    }
                }
                Op::Move => {
                    prim(a, 1)?;
                    prim(b, 1)?;
                }
                Op::Move2 => {
                    prim(a, 2)?;
                    prim(b, 2)?;
                }
                Op::MoveN => {
                    if c == 0 {
                        return Err(fail(pc, "MoveN: zero width".into()));
                    }
                    prim(a, c)?;
                    prim(b, c)?;
                }
                Op::AddI
                | Op::SubI
                | Op::MulI
                | Op::DivI
                | Op::RemI
                | Op::AddF
                | Op::SubF
                | Op::MulF
                | Op::DivF
                | Op::MinF
                | Op::MaxF
                | Op::PowF
                | Op::Atan2F
                | Op::EqI
                | Op::NeI
                | Op::LtI
                | Op::LeI
                | Op::EqF
                | Op::NeF
                | Op::LtF
                | Op::LeF => {
                    prim(a, 1)?;
                    prim(b, 1)?;
                    prim(c, 1)?;
                }
                Op::MathF => {
                    prim(a, 1)?;
                    prim(b, 1)?;
                    if c >= crate::stdlib::UNARY.len() {
                        return Err(fail(pc, "MathF: unknown function".into()));
                    }
                }
                Op::RandF | Op::RandSeed => prim(a, 1)?,
                Op::RandI => {
                    prim(a, 1)?;
                    prim(b, 1)?;
                    prim(c, 1)?;
                }
                Op::NegI
                | Op::NegF
                | Op::SqrtF
                | Op::AbsF
                | Op::I2F
                | Op::F2I
                | Op::Not
                | Op::AddImm => {
                    prim(a, 1)?;
                    prim(b, 1)?;
                }
                Op::Jmp => target(sbx_of(ins))?,
                Op::JmpT | Op::JmpF => {
                    prim(a, 1)?;
                    target(sbx_of(ins))?;
                }
                Op::JltI
                | Op::JleI
                | Op::JeqI
                | Op::JneI
                | Op::JltF
                | Op::JleF
                | Op::JnltF
                | Op::JnleF
                | Op::JeqF
                | Op::JneF => {
                    prim(a, 1)?;
                    prim(b, 1)?;
                    target(sc_of(ins))?;
                }
                Op::JltImm | Op::JleImm | Op::JgtImm | Op::JgeImm | Op::JeqImm | Op::JneImm => {
                    prim(a, 1)?;
                    target(sc_of(ins))?;
                }
                Op::Call => {
                    let Some(callee) = p.funcs.get(bx_of(ins)) else {
                        return Err(fail(pc, "Call: callee index out of range".into()));
                    };
                    prim(a, callee.param_slots.max(callee.ret_slots) as usize)?;
                    if callee.may_yield && !f.may_yield {
                        return Err(fail(
                            pc,
                            format!("Call: `{}` may yield, `{}` may not", callee.name, f.name),
                        ));
                    }
                    if callee.rc_params > RC_OUT {
                        return Err(fail(pc, "Call: too many rc parameters".into()));
                    }
                }
                // maps and sets: a = destination or map, b, c as documented per op
                Op::MapNew => rc(a)?,
                Op::MapSetPP => {
                    rc(a)?;
                    prim(b, 1)?;
                    prim(c, 1)?;
                }
                Op::MapSetPR => {
                    rc(a)?;
                    prim(b, 1)?;
                    rc(c)?;
                }
                Op::MapSetRP => {
                    rc(a)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::MapSetRR => {
                    rc(a)?;
                    rc(b)?;
                    rc(c)?;
                }
                Op::SetAddP => {
                    rc(a)?;
                    prim(b, 1)?;
                }
                Op::SetAddR => {
                    rc(a)?;
                    rc(b)?;
                }
                Op::MapGetPP => {
                    prim(a, 2)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::MapGetPR => {
                    rc(a)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::MapGetRP => {
                    prim(a, 2)?;
                    rc(b)?;
                    rc(c)?;
                }
                Op::MapGetRR => {
                    rc(a)?;
                    rc(b)?;
                    rc(c)?;
                }
                Op::MapHasP => {
                    prim(a, 1)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::MapHasR => {
                    prim(a, 1)?;
                    rc(b)?;
                    rc(c)?;
                }
                // the map is `b`, the key `c`, and `a` says whether the key was there
                Op::MapRemoveP => {
                    prim(a, 1)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::MapRemoveR => {
                    prim(a, 1)?;
                    rc(b)?;
                    rc(c)?;
                }
                Op::MapLen => {
                    prim(a, 1)?;
                    rc(b)?;
                }
                Op::MapKeys | Op::MapValues => {
                    rc(a)?;
                    rc(b)?;
                }
                Op::CallClosure => {
                    // the callee is only known at run time: the argument area must fit the
                    // frame, `b` is the closure's rc register and `c` its type
                    prim(a, 0)?;
                    rc(b)?;
                    if c >= p.tab.n_fns() {
                        return Err(fail(pc, "CallClosure: unknown closure type".into()));
                    }
                }
                Op::CallHost => {
                    let Some(h) = p.host.get(bx_of(ins)) else {
                        return Err(fail(
                            pc,
                            "CallHost: host function index out of range".into(),
                        ));
                    };
                    let pw: u16 = h.params.iter().map(|t| types.width(*t)).sum();
                    prim(a, pw.max(types.width(h.ret)) as usize)?;
                    let rc_args = h.params.iter().filter(|t| types.is_rc(**t)).count();
                    if rc_args > RC_OUT as usize {
                        return Err(fail(pc, "CallHost: too many rc arguments".into()));
                    }
                }
                Op::Ret => {
                    prim(a, b)?;
                    if b != f.ret_slots as usize || f.ret_rc {
                        return Err(fail(
                            pc,
                            "Ret: width does not match the function's result".into(),
                        ));
                    }
                }
                Op::RetRc => {
                    rc(a)?;
                    if !f.ret_rc {
                        return Err(fail(
                            pc,
                            "RetRc in a function that does not return a list".into(),
                        ));
                    }
                }
                Op::V3New => {
                    prim(a, 2)?;
                    prim(b, 3)?;
                }
                Op::V3Add | Op::V3Sub => {
                    prim(a, 2)?;
                    prim(b, 2)?;
                    prim(c, 2)?;
                }
                Op::V3MulS | Op::V3DivS => {
                    prim(a, 2)?;
                    prim(b, 2)?;
                    prim(c, 1)?;
                }
                Op::V3Neg => {
                    prim(a, 2)?;
                    prim(b, 2)?;
                }
                Op::V3Dot => {
                    prim(a, 1)?;
                    prim(b, 2)?;
                    prim(c, 2)?;
                }
                Op::V3Len => {
                    prim(a, 1)?;
                    prim(b, 2)?;
                }
                Op::V3Get => {
                    prim(a, 1)?;
                    prim(b, 2)?;
                    if c > 2 {
                        return Err(fail(pc, "V3Get: component out of range".into()));
                    }
                }
                Op::V3Set => {
                    prim(a, 2)?;
                    prim(b, 1)?;
                    if c > 2 {
                        return Err(fail(pc, "V3Set: component out of range".into()));
                    }
                }
                Op::ListNewP | Op::ListNewR | Op::RcClear | Op::RcUnique | Op::ObjNew => rc(a)?,
                Op::ListPushP => {
                    rc(a)?;
                    prim(b, 1)?;
                }
                Op::ListPushR => {
                    rc(a)?;
                    rc(b)?;
                }
                Op::ListGetP => {
                    prim(a, 1)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::ListGetR | Op::ListTake => {
                    rc(a)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::ListSetP => {
                    rc(a)?;
                    prim(b, 1)?;
                    prim(c, 1)?;
                }
                Op::ListSetR | Op::ListPutR => {
                    rc(a)?;
                    prim(b, 1)?;
                    rc(c)?;
                }
                Op::ListTrunc => {
                    rc(a)?;
                    prim(b, 1)?;
                }
                Op::ListLen | Op::StrLen | Op::IsNull => {
                    prim(a, 1)?;
                    rc(b)?;
                }
                Op::RcCopy | Op::RcMove | Op::UnwrapR => {
                    rc(a)?;
                    rc(b)?;
                }
                Op::RcArg => {
                    if a >= RC_OUT as usize {
                        return Err(fail(pc, "RcArg: outgoing slot out of range".into()));
                    }
                    rc(b)?;
                }
                Op::RcRet => rc(a)?,
                Op::ObjInitR | Op::ObjSetR | Op::ObjPut => {
                    rc(a)?;
                    rc(c)?;
                }
                Op::ObjInitP | Op::ObjSetP => {
                    rc(a)?;
                    prim(c, 1)?;
                }
                Op::ObjGetR => {
                    rc(a)?;
                    rc(b)?;
                }
                Op::ObjGetP => {
                    prim(a, 1)?;
                    rc(b)?;
                }
                Op::ObjTake => {
                    rc(a)?;
                    rc(b)?;
                }
                Op::StrK => {
                    rc(a)?;
                    if bx_of(ins) >= p.strings.len() {
                        return Err(fail(pc, "StrK: string index out of range".into()));
                    }
                }
                Op::StrCat => {
                    rc(a)?;
                    rc(b)?;
                    rc(c)?;
                }
                Op::StrEq => {
                    prim(a, 1)?;
                    rc(b)?;
                    rc(c)?;
                }
                Op::StrFind => {
                    prim(a, 1)?;
                    rc(b)?;
                    rc(c)?;
                }
                Op::StrSlice => {
                    rc(a)?;
                    rc(b)?;
                    prim(c, 2)?;
                }
                Op::StrByte => {
                    prim(a, 1)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::StrMap | Op::StrParse | Op::StrRadix => {
                    let (limit, dst_rc, src_rc) = match op {
                        Op::StrMap => (5, true, true),
                        Op::StrParse => (4, false, true),
                        _ => (4, true, false),
                    };
                    if dst_rc {
                        rc(a)?
                    } else {
                        prim(a, 1)?
                    }
                    if src_rc {
                        rc(b)?
                    } else {
                        prim(b, 1)?
                    }
                    if c >= limit {
                        return Err(fail(pc, "string op: unknown function".into()));
                    }
                }
                Op::StrFixed => {
                    rc(a)?;
                    prim(b, 1)?;
                    prim(c, 1)?;
                }
                Op::StrPad => {
                    rc(a)?;
                    rc(b)?;
                    prim(c, 1)?;
                }
                Op::StrFromI | Op::StrFromF | Op::StrFromB => {
                    rc(a)?;
                    prim(b, 1)?;
                }
                Op::AssertSome => prim(a, 1)?,
                Op::JmpNull | Op::JmpNotNull => {
                    rc(a)?;
                    target(sbx_of(ins))?;
                }
            }
        }
        let last = *f.code.last().unwrap();
        let ok_end = matches!(
            Op::from_u8(op_of(last)),
            Some(Op::Ret | Op::RetRc | Op::Unreachable | Op::Panic | Op::Jmp)
        );
        if !ok_end {
            return Err(fail(
                f.code.len() - 1,
                "the last instruction can fall off the end".into(),
            ));
        }
    }
    Ok(())
}

//! A small disassembler, for tests and debugging.
use crate::bytecode::*;
use std::fmt::Write;

pub fn disassemble(f: &Function) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "fn {} (params {} slots, ret {} slots, prim {}, rc {}+{})",
        f.name,
        f.param_slots,
        f.ret_slots,
        f.prim_regs,
        f.rc_locals,
        f.rc_regs - f.rc_locals
    );
    for (pc, &i) in f.code.iter().enumerate() {
        let name = Op::from_u8(op_of(i)).map_or("???", Op::name);
        let _ = writeln!(
            s,
            "  {pc:4}: {name:<10} a={:<3} b={:<3} c={:<3} (bx={} sbx={})",
            a_of(i),
            b_of(i),
            c_of(i),
            bx_of(i),
            sbx_of(i)
        );
    }
    s
}

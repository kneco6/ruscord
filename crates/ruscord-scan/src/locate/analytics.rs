//! The one function that queues Discord's usage events (`analytics.enqueue`).
//!
//! To drop an event, Ruscord calls it with `this` pointing at zeros. So the
//! rule follows the code from the start to the end with the "enabled" byte 0,
//! and that path must do exactly what Discord does when analytics are off.

use iced_x86::{FlowControl, Mnemonic, OpKind, Register};

use super::code::{last_write, store, Code, Value};
use super::signature::{any_reads, takes, Base, Flow, Memory};
use super::{only, Ctx, Picks};
use crate::report::Status;

/// Properties it adds to every event.
const SEQUENCE: &str = "event_sequence_number";
const TIMESTAMP: &str = "client_track_timestamp";

pub(super) const STRINGS: &[&str] = &[SEQUENCE, TIMESTAMP];

/// Parameters: out, this, kind, name, its length, properties, two flags, and
/// five more pointers and lengths.
const PARAMS: usize = 13;
const OUT: Base = Base::Param(0);
const THIS: Base = Base::Param(1);
const NAME_LEN: Memory = (Base::Stack, 0x28, 8);
/// Owned by the function: whatever it does, it must free them.
const PROPS: Memory = (Base::Stack, 0x30, 8);
/// The first word of the returned `Option<String>` when it is `None`.
const NONE: u64 = u64::MAX;
/// Ruscord's zeros are 0x1000 bytes; the byte must be well inside.
const GATE_END: i64 = 0xFF8;

pub(super) fn find(cx: &Ctx, out: &mut Picks) {
    let mut users = cx.functions_using(SEQUENCE);
    let also: Vec<u32> = cx.functions_using(TIMESTAMP).iter().map(|c| c.begin).collect();
    users.retain(|c| also.contains(&c.begin));
    let found = only(users).and_then(|code| {
        let gate = zero_path(&code).and_then(|path| gate(cx, &path)).ok_or(Status::Missing)?;
        let hookable = code.has_movable_prologue() && takes(cx, &code, PARAMS);
        if hookable { Ok((code.begin, gate)) } else { Err(Status::Missing) }
    });
    if let Ok((_, gate)) = found {
        out.constants.insert("analytics.enabled".into(), gate);
    }
    out.functions.insert("analytics.enqueue", found.map(|(begin, _)| begin));
}

/// What runs when the first check, a comparison of a byte with 0, holds: one
/// straight piece of code up to the return. `None` if it branches again.
fn zero_path(code: &Code) -> Option<Code> {
    let mut path = Code { begin: code.begin, ins: Vec::new() };
    let mut left = false;
    let mut at = 0;
    // Every instruction at most once, or it is a loop.
    for _ in 0..code.ins.len() {
        let ins = *code.ins.get(at)?;
        let target = || code.index_of(u32::try_from(ins.near_branch64()).ok()?);
        match ins.flow_control() {
            FlowControl::Next | FlowControl::Call => {
                path.ins.push(ins);
                at += 1;
            }
            FlowControl::ConditionalBranch if !left => {
                let check = path.ins.last()?;
                let is_zero = check.mnemonic() == Mnemonic::Cmp
                    && check.op0_kind() == OpKind::Memory
                    && check.memory_size().size() == 1
                    && check.try_immediate(1).ok() == Some(0);
                if !is_zero || ins.mnemonic() != Mnemonic::Je {
                    return None;
                }
                left = true;
                at = target()?;
            }
            FlowControl::UnconditionalBranch => at = target()?,
            FlowControl::Return if left => {
                path.ins.push(ins);
                return Some(path);
            }
            _ => return None,
        }
    }
    None
}

/// The offset of the byte in `this` that `path` checks, if that is all it reads
/// there, and it returns `None` through `out` and frees the properties.
fn gate(cx: &Ctx, path: &Code) -> Option<u32> {
    let flow = Flow::of(path)?;
    // The only instruction for a place in memory.
    let access = |place: Memory| {
        let mut all = path.ins.iter().enumerate().filter(|(_, i)| flow.places.get(&i.ip()) == Some(&place));
        all.next().filter(|_| all.next().is_none())
    };

    let mut through_this = flow.reads.iter().filter(|r| r.0 == THIS);
    let (&(_, gate, 1), None) = (through_this.next()?, through_this.next()) else { return None };
    // One instruction uses the pointer at all, so it is not copied either.
    let uses = path.ins.iter().filter(|i| any_reads(std::slice::from_ref(i), Register::RDX)).count();
    let this_ok = uses == 1 && (0..GATE_END).contains(&gate);

    let (_, none) = access((OUT, 0, 8))?;
    let out_ok = flow.writes.iter().eq([&Some((OUT, 0, 8))])
        && store(none).is_some_and(|s| s.value == Value::Imm(NONE))
        && flow.returns.iter().eq([&Some((OUT, 0))]);

    let [free] = path.calls()[..] else { return None };
    let (load, _) = access(PROPS)?;
    let loaded = last_write(path.args(free.index), Register::RCX)?;
    let props_ok = loaded.mnemonic() == Mnemonic::Mov
        && loaded.ip() == path.ins[load].ip()
        && cx.code(free.target).is_some_and(|c| takes(cx, &c, 1));

    // The hook reads the name, so its length must be where it looks for it:
    // the function keeps both side by side.
    let (_, len) = access(NAME_LEN)?;
    let kept = |reg: Register| path.ins.iter().filter_map(store).filter(move |s| s.on_stack() && s.size == 8 && s.value == Value::Reg(reg));
    let name_ok = len.op0_kind() == OpKind::Register
        && kept(Register::R9).any(|name| kept(len.op0_register()).any(|l| (l.base, l.offset) == (name.base, name.offset + 8)));

    (this_ok && out_ok && props_ok && name_ok).then_some(gate as u32)
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{b, size, with32, Image, Op, Reg, Run};
    use super::{SEQUENCE, TIMESTAMP};
    use crate::report::Status::{Ambiguous, Found, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const ROLE: &str = "analytics.enqueue";

    /// The function in parts, so a test can change one. rbp is entry-30h, so
    /// the stack parameters are at [rbp+58h] to [rbp+98h].
    struct Parts {
        frame: Vec<Op>,
        gate: Vec<Op>,
        /// `je`, or what stands for it.
        leave: u8,
        body: Vec<Op>,
        none: Vec<Op>,
        exit: Vec<Op>,
    }

    /// mov [rbp-50h],r9; mov [rbp-48h],rdi: the name and its length
    const NAME: &[u8] = &[0x4C, 0x89, 0x4D, 0xB0, 0x48, 0x89, 0x7D, 0xB8];
    const NONE: &[u8] = &[0x49, 0xC7, 0x07, 0xFF, 0xFF, 0xFF, 0xFF]; // mov qword [r15],-1
    const PROPS: &[u8] = &[0x48, 0x8B, 0x4D, 0x60]; // mov rcx,[rbp+60h]
    const RESULT: &[u8] = &[0x4C, 0x89, 0xF8]; // mov rax,r15
    const LAST_PARAM: &[u8] = &[0x48, 0x8B, 0x85, 0x98, 0, 0, 0]; // mov rax,[rbp+98h]

    fn gate(offset: u32) -> Op {
        with32(&[0x80, 0xBA], offset, &[0]) // cmp byte [rdx+offset],0
    }

    fn image() -> (Image, Parts) {
        let mut i = Image::default();
        let (sequence, timestamp) = (i.string(SEQUENCE), i.string(TIMESTAMP));
        i.func("other", vec![b(RET)]);
        i.func("drop", vec![b(&[0x48, 0x8B, 0x01, 0xC3])]); // mov rax,[rcx]
        i.func("timestamp_too", vec![Lea(Reg::Rdx, timestamp), b(RET)]);
        let parts = Parts {
            frame: vec![
                // push rbp; push r15; sub rsp,0A0h; lea rbp,[rsp+80h]
                b(&[0x55, 0x41, 0x57, 0x48, 0x81, 0xEC, 0xA0, 0, 0, 0, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0]),
                b(&[0x49, 0x89, 0xCF, 0x48, 0x8B, 0x7D, 0x58]), // mov r15,rcx; mov rdi,[rbp+58h]
                b(NAME),
            ],
            gate: vec![gate(0x6E5)],
            leave: 0x74,
            body: vec![
                b(&[0x44, 0x88, 0x45, 0xC0, 0x49, 0x89, 0xD6]), // mov [rbp-40h],r8b; mov r14,rdx
                Lea(Reg::Rdx, timestamp),
                Call("other"),
                Lea(Reg::Rdx, sequence),
                Call("other"),
                b(&[0x48, 0x8B, 0x45, 0x68, 0x48, 0x8B, 0x45, 0x70, 0x48, 0x8B, 0x45, 0x78]), // parameters 7 to 9
                b(&[0x48, 0x8B, 0x85, 0x80, 0, 0, 0, 0x48, 0x8B, 0x85, 0x88, 0, 0, 0]),       // 10 and 11
                b(&[0x48, 0x8B, 0x85, 0x90, 0, 0, 0]),
                b(LAST_PARAM),
            ],
            none: vec![b(NONE)],
            exit: vec![b(PROPS), Call("drop"), b(RESULT), b(&[0x48, 0x81, 0xC4, 0xA0, 0, 0, 0, 0x41, 0x5F, 0x5D, 0xC3])],
        };
        (i, parts)
    }

    impl Parts {
        fn code(&self) -> Vec<Op> {
            [
                &self.frame[..],
                &self.gate,
                &[b(&[self.leave, size(&self.body) as u8 + 2])], // to `none`
                &self.body,
                &[b(&[0xEB, size(&self.none) as u8 + 2])], // jmp to `exit`
                &self.none,
                &[b(&[0xEB, 0])], // the same
                &self.exit,
            ]
            .concat()
        }
    }

    fn run(change: impl Fn(&mut Image, &mut Parts)) -> Run {
        let (mut i, mut parts) = image();
        change(&mut i, &mut parts);
        i.func("enqueue", parts.code());
        i.locate()
    }

    fn assert_missing(what: &str, change: impl Fn(&mut Image, &mut Parts)) {
        let r = run(change);
        assert_eq!(r.status(ROLE), Missing, "{what}");
        assert!(r.located.constants.is_empty(), "{what}");
    }

    #[test]
    fn finds_the_function_and_its_gate() {
        let r = run(|_, _| {});
        r.assert_at(ROLE, "enqueue");
        assert_eq!(r.located.constants.get("analytics.enabled"), Some(&0x6E5));
    }

    #[test]
    fn needs_both_strings_in_one_function() {
        assert_missing("no timestamp", |_, p| p.body[1] = p.body[3].clone());
        let r = run(|i, p| i.func("enqueue2", p.code()));
        assert_eq!(r.status(ROLE), Ambiguous);
    }

    #[test]
    fn gate_must_be_inside_the_empty_buffer() {
        assert_eq!(run(|_, p| p.gate = vec![gate(0xFF7)]).status(ROLE), Found);
        assert_missing("behind it", |_, p| p.gate = vec![gate(0xFF8)]);
        assert_missing("before it", |_, p| p.gate = vec![gate(-8i32 as u32)]);
    }

    #[test]
    fn a_zero_gate_must_leave() {
        assert_missing("jne", |_, p| p.leave = 0x75);
        assert_missing("compared with 1", |_, p| p.gate = vec![with32(&[0x80, 0xBA], 0x6E5, &[1])]);
        assert_missing("another register", |_, p| p.gate = vec![with32(&[0x80, 0xB9], 0x6E5, &[0])]);
        assert_missing("another check first", |_, p| p.gate.insert(0, b(&[0x84, 0xC0, 0x74, 0]))); // test al,al; je +0
        assert_missing("another check later", |_, p| p.none.insert(0, b(&[0x84, 0xC0, 0x74, 0])));
        assert_missing("another zero check", |_, p| p.none.insert(0, b(&[0x80, 0x7D, 0xC0, 0, 0x74, 0]))); // cmp byte [rbp-40h],0
    }

    #[test]
    fn nothing_else_is_read_through_this() {
        for (what, bytes) in [
            ("a field", &[0x48, 0x8B, 0x42, 8][..]),          // mov rax,[rdx+8]
            ("the gate again", &[0x8A, 0x82, 0xE5, 6, 0, 0]), // mov al,[rdx+6E5h]
            ("a copy", &[0x49, 0x89, 0xD6]),                  // mov r14,rdx
            ("a saved copy", &[0x48, 0x89, 0x55, 0xC8]),      // mov [rbp-38h],rdx
        ] {
            assert_missing(what, |_, p| p.gate.insert(0, b(bytes)));
            assert_missing(what, |_, p| p.none.insert(0, b(bytes)));
        }
        assert_missing("by the cleanup", |i, _| i.func("drop", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x02, 0xC3])]));
    }

    #[test]
    fn leaving_writes_none_and_returns_it() {
        assert_missing("not written", |_, p| p.none.clear());
        assert_missing("zero", |_, p| p.none = vec![b(&[0x49, 0xC7, 0x07, 0, 0, 0, 0])]);
        assert_missing("second word", |_, p| p.none = vec![b(&[0x49, 0xC7, 0x47, 8, 0xFF, 0xFF, 0xFF, 0xFF])]);
        assert_missing("four bytes", |_, p| p.none = vec![b(&[0x41, 0xC7, 0x07, 0xFF, 0xFF, 0xFF, 0xFF])]);
        assert_missing("elsewhere", |_, p| p.none.insert(0, b(&[0x49, 0x89, 0xFF]))); // mov r15,rdi
        assert_missing("more", |_, p| p.none.push(b(&[0x49, 0x89, 0x47, 8]))); // mov [r15+8],rax
        assert_missing("returns the length", |_, p| p.exit[2] = b(&[0x48, 0x89, 0xF8])); // mov rax,rdi
    }

    #[test]
    fn leaving_frees_the_properties() {
        assert_missing("not freed", |_, p| drop(p.exit.remove(1)));
        assert_missing("another parameter", |_, p| p.exit[0] = b(&[0x48, 0x8B, 0x4D, 0x58])); // [rbp+58h]
        assert_missing("a local", |_, p| p.exit[0] = b(&[0x48, 0x8B, 0x45, 0x60, 0x48, 0x8B, 0x4D, 0xC0])); // rax=[rbp+60h]; rcx=[rbp-40h]
        assert_missing("a sum", |_, p| p.exit[0] = b(&[0x48, 0x03, 0x4D, 0x60])); // add rcx,[rbp+60h]
        assert_missing("a part of it", |_, p| p.exit[0] = b(&[0x48, 0x8B, 0x4D, 0x60, 0x48, 0x83, 0xC1, 8])); // add rcx,8
        assert_missing("two calls", |_, p| p.exit.insert(2, Call("other")));
    }

    #[test]
    fn needs_its_thirteen_parameters() {
        assert_missing("twelve", |_, p| drop(p.body.pop()));
        assert_missing("fourteen", |_, p| p.body.push(b(&[0x48, 0x8B, 0x85, 0xA0, 0, 0, 0])));
        assert_missing("no kind", |_, p| p.body[0] = b(&[0x49, 0x89, 0xD6]));
        // The length is saved apart from the name: [rbp-40h]
        assert_missing("name without length", |_, p| p.frame[2] = b(&[0x4C, 0x89, 0x4D, 0xB0, 0x48, 0x89, 0x7D, 0xC0]));
    }

    #[test]
    fn the_hooked_bytes_can_be_moved() {
        assert_missing("a relative load", |i, p| {
            let at = i.string("text");
            p.frame.insert(1, Lea(Reg::Rax, at));
        });
        assert_missing("a jump into them", |_, p| {
            // je back to the instruction at 0x12, from the end of the body
            let next = size(&p.frame) + size(&p.gate) + 2 + size(&p.body) + 6;
            p.body.push(with32(&[0x0F, 0x84], 0x12u32.wrapping_sub(next), &[]));
        });
    }
}

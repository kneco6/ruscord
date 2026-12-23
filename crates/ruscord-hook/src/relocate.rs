//! Moving a function's first instructions somewhere else.

use crate::HookError;
use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, Instruction, InstructionBlock, MemoryOperand,
    Mnemonic, OpKind, Register,
};

fn no<T>(why: impl Into<String>) -> Result<T, HookError> {
    Err(HookError::Unrelocatable(why.into()))
}

fn branch_target(i: &Instruction) -> Option<u64> {
    matches!(i.op0_kind(), OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64)
        .then(|| i.near_branch_target())
}

/// Execution never continues with the instruction after this one.
fn ends_flow(i: &Instruction) -> bool {
    use Mnemonic::*;
    matches!(i.mnemonic(), Ret | Retf | Iretd | Iretq | Jmp | Ud0 | Ud1 | Ud2 | Int | Int1 | Int3)
}

/// Moves the first instructions of `code` (which runs at `from`) to `to`:
/// whole instructions, at least `min_len` bytes of them. Returns the
/// trampoline body, which ends by jumping to the first instruction left
/// behind, and the number of bytes stolen.
///
/// Refuses, rather than guesses, when
/// - `code` ends, or cannot be decoded, before `min_len` bytes,
/// - the function ends before `min_len` bytes and more than padding follows,
/// - a stolen instruction branches to or addresses the stolen bytes,
/// - a later instruction in `code` branches into them (a `call` to `from`
///   itself is fine: that is recursion, and meets the hook like any call),
/// - a RIP-relative operand is out of reach from `to`.
///
/// Only what `code` holds is seen, so pass the whole function when its end is
/// known. Branches from beyond `code`, and through registers or jump tables,
/// are not. `code` may stop in the middle of an instruction after the stolen
/// ones, and may run on into the next function: at worst that refuses a hook
/// that would have worked.
pub(crate) fn relocate(code: &[u8], from: u64, to: u64, min_len: usize) -> Result<(Vec<u8>, usize), HookError> {
    let mut decoder = Decoder::with_ip(64, code, from, DecoderOptions::NONE);
    let mut moved: Vec<Instruction> = Vec::new();
    let mut ended = false;
    while decoder.position() < min_len {
        let at = decoder.position();
        let i = decoder.decode();
        if i.is_invalid() {
            return no(format!("no whole instruction at +{at:#x}"));
        }
        if ended && !matches!(i.mnemonic(), Mnemonic::Int3 | Mnemonic::Nop) {
            return no(format!("the function ends before +{at:#x}, and other code follows"));
        }
        ended |= ends_flow(&i);
        moved.push(i);
    }
    let stolen = decoder.position();
    let region = from..from + stolen as u64;

    for i in &moved {
        let at = i.ip() - from;
        if branch_target(i).is_some_and(|t| region.contains(&t)) {
            return no(format!("the branch at +{at:#x} stays inside the first {stolen} bytes"));
        }
        if i.is_ip_rel_memory_operand() && region.contains(&i.ip_rel_memory_address()) {
            return no(format!("the instruction at +{at:#x} addresses the first {stolen} bytes"));
        }
    }
    while decoder.can_decode() {
        let i = decoder.decode();
        let recursion = i.mnemonic() == Mnemonic::Call && branch_target(&i) == Some(from);
        if !recursion && branch_target(&i).is_some_and(|t| region.contains(&t)) {
            return no(format!("the branch at +{:#x} goes into the first {stolen} bytes", i.ip() - from));
        }
    }

    // `jmp [rip+0]` and the address it loads, encoded with the rest: the
    // encoder puts its own data (pointers for far branches) after them. Their
    // made-up addresses only link the two, and are out of reach of any real
    // operand, which would otherwise be redirected to them.
    let (jump_ip, address_ip) = (from ^ (1 << 63), (from ^ (1 << 63)) + 8);
    let encode_error = |e: iced_x86::IcedError| HookError::Unrelocatable(e.to_string());
    let mut jump =
        Instruction::with1(Code::Jmp_rm64, MemoryOperand::with_base_displ(Register::RIP, address_ip as i64))
            .map_err(encode_error)?;
    jump.set_ip(jump_ip);
    let mut address = Instruction::with_declare_qword_1(region.end);
    address.set_ip(address_ip);
    moved.extend([jump, address]);

    let block = InstructionBlock::new(&moved, to);
    let body = BlockEncoder::encode(64, block, BlockEncoderOptions::NONE).map_err(encode_error)?.code_buffer;
    Ok((body, stolen))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic};

    const FROM: u64 = 0x7FF6_1234_5000;
    const TO: u64 = 0x7FF6_0000_0000;
    /// Too far from `FROM` for a rel32 or a RIP-relative operand.
    const FAR: u64 = 0x7FF0_0000_0000;

    /// `sub rsp,0x28; mov [rsp+8],rcx; mov [rsp+0x10],rdx`: 4 + 5 + 5 bytes.
    const PROLOGUE: [u8; 14] =
        [0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0x4C, 0x24, 0x08, 0x48, 0x89, 0x54, 0x24, 0x10];

    fn code(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    /// `jmp [rip+0]` followed by the address it loads.
    fn jump_to(target: u64) -> Vec<u8> {
        code(&[&[0xFF, 0x25, 0, 0, 0, 0], &target.to_le_bytes()])
    }

    fn decode(bytes: &[u8], ip: u64) -> Vec<Instruction> {
        Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE).into_iter().collect()
    }

    #[track_caller]
    fn refused(code: &[u8], because: &str) {
        match relocate(code, FROM, TO, 14) {
            Err(HookError::Unrelocatable(why)) => assert!(why.contains(because), "{why}"),
            other => panic!("expected Unrelocatable, got {other:x?}"),
        }
    }

    #[test]
    fn relocate_plain_prologue() {
        let (body, stolen) = relocate(&code(&[&PROLOGUE, &[0x90, 0xC3]]), FROM, TO, 14).unwrap();
        assert_eq!(stolen, 14);
        assert_eq!(body, code(&[&PROLOGUE, &jump_to(FROM + 14)]));
    }

    #[test]
    fn relocate_takes_the_whole_straddling_instruction() {
        // 4 + 5 bytes, then a 7-byte `sub rsp,0x100` over the 14-byte line.
        let c = code(&[&PROLOGUE[..9], &[0x48, 0x81, 0xEC, 0, 1, 0, 0], &[0xC3]]);
        let (body, stolen) = relocate(&c, FROM, TO, 14).unwrap();
        assert_eq!(stolen, 16);
        assert_eq!(body, code(&[&c[..16], &jump_to(FROM + 16)]));
    }

    #[test]
    fn relocate_refuses_code_that_ends_too_early() {
        refused(&[], "no whole instruction");
        refused(&PROLOGUE[..9], "no whole instruction");
        // The straddling instruction is cut off at byte 15.
        refused(&code(&[&PROLOGUE[..9], &[0x48, 0x81, 0xEC, 0, 1, 0]]), "no whole instruction");
    }

    #[test]
    fn relocate_rip_relative_lea() {
        // sub rsp,0x28; lea rcx,[rip+0x1000]; mov [rsp+8],rcx
        let c = code(&[&PROLOGUE[..4], &[0x48, 0x8D, 0x0D, 0, 0x10, 0, 0], &PROLOGUE[4..9]]);
        let (body, stolen) = relocate(&c, FROM, TO, 14).unwrap();
        assert_eq!(stolen, 16);
        let lea = decode(&body, TO)[1];
        assert_eq!(lea.mnemonic(), Mnemonic::Lea);
        assert_eq!(lea.ip_rel_memory_address(), FROM + 11 + 0x1000);
        assert_eq!(body[16..], jump_to(FROM + 16));
    }

    #[test]
    fn relocate_refuses_rip_relative_data_out_of_reach() {
        let c = code(&[&PROLOGUE[..4], &[0x48, 0x8D, 0x0D, 0, 0x10, 0, 0], &PROLOGUE[4..9]]);
        assert!(matches!(relocate(&c, FROM, FAR, 14), Err(HookError::Unrelocatable(_))));
    }

    #[test]
    fn relocate_refuses_rip_relative_data_in_stolen_region() {
        // sub rsp,0x28; lea rcx,[from]; mov [rsp+8],rcx
        let back = (-11i32).to_le_bytes();
        refused(&code(&[&PROLOGUE[..4], &[0x48, 0x8D, 0x0D], &back, &PROLOGUE[4..9]]), "addresses the first 16");
    }

    #[test]
    fn relocate_rip_relative_data_just_after_stolen_region_stays_absolute() {
        // The operand is the address right after the stolen bytes, where the
        // jump back sits in the trampoline. It must not be redirected there.
        let c = code(&[&PROLOGUE[..4], &[0x48, 0x8D, 0x0D, 5, 0, 0, 0], &PROLOGUE[4..9]]);
        let (body, stolen) = relocate(&c, FROM, TO, 14).unwrap();
        assert_eq!(stolen, 16);
        assert_eq!(decode(&body, TO)[1].ip_rel_memory_address(), FROM + 16);
    }

    #[test]
    fn relocate_refuses_branch_into_stolen_region() {
        // `jne` right after the stolen bytes, back to offsets 0, 4 and 13.
        for to in [0i8, 4, 13] {
            refused(&code(&[&PROLOGUE, &[0x75, (to - 16) as u8, 0xC3]]), "goes into the first 14");
        }
        // The same `jne` inside the stolen bytes: backwards, then forwards.
        refused(&code(&[&PROLOGUE[..9], &[0x75, (4i8 - 11) as u8], &[0x90; 8]]), "stays inside the first 14");
        refused(&code(&[&PROLOGUE[..9], &[0x75, 1], &[0x90; 8]]), "stays inside the first 14");
        // Further along, and as a near `jmp` and a `call` into the middle.
        let far_on = [0x90u8; 100];
        for op in [0xE9u8, 0xE8] {
            let back = (4i32 - (114 + 5)).to_le_bytes();
            refused(&code(&[&PROLOGUE, &far_on, &[op], &back]), "goes into the first 14");
        }
    }

    #[test]
    fn relocate_allows_branches_that_miss_the_stolen_region() {
        // `jne` to the first byte after it, and a recursive `call` to the start.
        relocate(&code(&[&PROLOGUE, &[0x75, 0xFE, 0xC3]]), FROM, TO, 14).unwrap();
        let start = (-19i32).to_le_bytes();
        relocate(&code(&[&PROLOGUE, &[0xE8], &start, &[0xC3]]), FROM, TO, 14).unwrap();
        // The tail of `code` may stop in the middle of an instruction.
        relocate(&code(&[&PROLOGUE, &[0x48, 0x81]]), FROM, TO, 14).unwrap();
    }

    #[test]
    fn relocate_keeps_branch_targets() {
        // sub rsp,0x28; mov [rsp+8],rcx; je +0x20 (to 0x2B); call +0x100
        let c = code(&[&PROLOGUE[..9], &[0x74, 0x20], &[0xE8, 0, 1, 0, 0]]);
        let (body, stolen) = relocate(&c, FROM, TO, 14).unwrap();
        assert_eq!(stolen, 16);
        let got = decode(&body, TO);
        assert_eq!((got[2].mnemonic(), got[2].near_branch_target()), (Mnemonic::Je, FROM + 0x2B));
        assert_eq!((got[3].mnemonic(), got[3].near_branch_target()), (Mnemonic::Call, FROM + 0x110));
        assert!(body.ends_with(&jump_to(FROM + 16)));
    }

    #[test]
    fn relocate_calls_through_a_pointer_when_out_of_reach() {
        let c = code(&[&PROLOGUE[..9], &[0xE8, 0, 1, 0, 0]]);
        let (body, stolen) = relocate(&c, FROM, FAR, 14).unwrap();
        assert_eq!(stolen, 14);
        let pointer_at = |i: &Instruction| {
            let at = (i.ip_rel_memory_address() - FAR) as usize;
            u64::from_le_bytes(body[at..at + 8].try_into().unwrap())
        };
        let got = decode(&body, FAR);
        // Straight after the call comes the jump back, not the pointer.
        assert_eq!((got[2].mnemonic(), pointer_at(&got[2])), (Mnemonic::Call, FROM + 14 + 0x100));
        assert_eq!((got[3].mnemonic(), pointer_at(&got[3])), (Mnemonic::Jmp, FROM + 14));
    }

    #[test]
    fn relocate_takes_padding_but_not_the_next_function() {
        // mov eax,1; ret
        let short = [0xB8, 1, 0, 0, 0, 0xC3];
        let (body, stolen) = relocate(&code(&[&short, &[0xCC; 10]]), FROM, TO, 14).unwrap();
        assert_eq!(stolen, 14);
        assert!(body.starts_with(&short));
        refused(&code(&[&short, &[0xCC; 2], &PROLOGUE]), "other code follows");
    }
}

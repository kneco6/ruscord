//! For VolumeBooster: the volume slider and its two conversions, what reads and
//! sets a volume in Discord's settings, what runs a command for the voice
//! engine, and the calls it makes to the engine.

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, Code};
use super::super::signature::{takes, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

/// The menu row with the slider, for a person and for a stream.
const SLIDER_IDS: [&str; 2] = ["user-volume", "stream-volume"];
/// Sends the options of Spatial Audio to the engine.
const OPTIONS: &str = "set_spatial_audio_options";
/// Their first two fields, by the names under which they are written out.
const OPTION_FIELDS: [&str; 2] = ["isSpatial", "limiterEnabled"];

pub(super) const AREA: Area = Area {
    roles: &[
        "voice.volume_row",
        "voice.slider_range",
        "voice.to_percent",
        "voice.to_volume",
        "voice.user_volume",
        "voice.stream_volume",
        "voice.set_user_volume",
        "voice.set_stream_volume",
        "voice.spatial_options",
        "voice.send_volume",
        "voice.send_gain",
        "voice.run_command",
    ],
    strings: &[SLIDER_IDS[0], SLIDER_IDS[1], OPTIONS, OPTION_FIELDS[0], OPTION_FIELDS[1]],
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("voice.volume_row", 0x477B060),
        ("voice.slider_range", 0xAA0C520),
        ("voice.to_percent", 0xA2D92A4),
        ("voice.to_volume", 0xA2D9315),
        ("voice.user_volume", 0xFD60520),
        ("voice.stream_volume", 0xFD605C0),
        ("voice.set_user_volume", 0xC5F6080),
        ("voice.set_stream_volume", 0xC5F7AC0),
        ("voice.spatial_options", 0xBC6EB50),
        ("voice.send_volume", 0xBC749E0),
        ("voice.send_gain", 0xBC75900),
        ("voice.run_command", 0x10549533),
    ],
    leaves: &[],
    constants: &[("voice.is_spatial", 0xD0), ("voice.volumes", 0x67F8), ("voice.volumes_known", 0x20)],
    hooked: &[
        "voice.volume_row",
        "voice.slider_range",
        "voice.to_percent",
        "voice.to_volume",
        "voice.user_volume",
        "voice.stream_volume",
        "voice.set_user_volume",
        "voice.set_stream_volume",
        "voice.spatial_options",
        "voice.run_command",
    ],
};

/// The slider's maximum, in percent.
const MAX: f32 = 200.0;
/// What the conversions calculate with: x^2.8 up to 100 %, 6 dB per 100 % above.
const TO_VOLUME: [f64; 5] = [100.0, 2.8, 6.0, 20.0, 10.0];
const TO_PERCENT: [f64; 5] = [100.0, 1.0 / 2.8, 6.0, 20.0, MAX as f64];

/// A connection's functions: `{drop, size, align, ..}`.
const CONNECTION: [u64; 2] = [0x18, 8];
/// Where that table has the volume and the source gain, which message each
/// sends, and the number of the command that calls it.
const VOLUME: Entry = Entry { slot: 0xC0, message: 0x15, command: 0x12 };
const GAIN: Entry = Entry { slot: 0xE8, message: 0x1A, command: 0x13 };
/// Rust marks the variants of these enums with the highest bit.
const VARIANT: u64 = 1 << 63;

struct Entry {
    slot: u32,
    message: u64,
    command: u32,
}

/// Stored volume when nobody changed it, in percent: a person's and a stream's.
const USUAL: [f32; 2] = [100.0, 18.0];
/// What Discord calls the two kinds when a volume is set.
const KINDS: [&str; 2] = ["default", "stream"];

struct Boost(Pick<Slider>);

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Boost(slider(cx)))
}

impl Finish for Boost {
    fn callers_of(&self) -> Vec<u32> {
        self.0.iter().map(|s| s.log).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let slider = self.0;
        let options = options(cx);
        let sends = options.and_then(|(options, _)| engine_calls(cx, options));
        let read = slider.and_then(|s| reads(cx, &s).ok_or(Status::Missing));
        let set = |n: usize| slider.and_then(|s| setter(cx, &cx.real_sites(sites, s.log), n));
        if let Ok((_, spatial)) = options {
            out.constants.insert("voice.is_spatial".into(), spatial);
        }
        if let Ok(read) = &read {
            out.constants.insert("voice.volumes".into(), read.volumes);
            out.constants.insert("voice.volumes_known".into(), read.known);
        }
        let mut put = |name: &'static str, pick: Pick| _ = out.functions.insert(name, pick);
        put("voice.volume_row", slider.map(|s| s.row));
        put("voice.slider_range", slider.map(|s| s.range));
        put("voice.to_percent", slider.map(|s| s.to_percent));
        put("voice.to_volume", slider.map(|s| s.to_volume));
        put("voice.user_volume", read.map(|r| r.user));
        put("voice.stream_volume", read.map(|r| r.stream));
        put("voice.set_user_volume", set(0));
        put("voice.set_stream_volume", set(1));
        put("voice.spatial_options", options.map(|o| o.0));
        put("voice.send_volume", sends.map(|s| s.0));
        put("voice.send_gain", sends.map(|s| s.1));
        put("voice.run_command", run_command(cx));
    }
}

/// What reads the volumes, and where: how far into Discord's state they are,
/// and where they say whether the settings are there yet.
#[derive(Clone, Copy)]
struct Reads {
    user: u32,
    stream: u32,
    volumes: u32,
    known: u32,
}

/// Just before the row converts the volume it reads it, a stream's or a
/// person's.
fn reads(cx: &Ctx, s: &Slider) -> Option<Reads> {
    let calls = cx.code(s.row)?.calls();
    let at = calls.windows(2).position(|w| (w[0].target, w[1].target) == (s.to_percent, s.slider))?;
    let of = |call: usize, usual: f32| {
        // Through a function that only goes from the state to the volumes.
        let steps = cx.code(calls.get(call)?.target)?.calls();
        let found = steps.iter().filter_map(|c| {
            let step = cx.code(c.target).filter(|s| s.ins.len() == 2)?;
            let volumes = step.ins[0].try_immediate(1).ok().filter(|_| step.ins[0].mnemonic() == Mnemonic::Add && step.ins[0].op0_register() == Register::RCX)?;
            let read = cx.code(step.tail_jump(1)?)?;
            Some((read.begin, u32::try_from(volumes).ok()?, reads_volume(cx, &read, usual)?))
        });
        only(found).ok()
    };
    let (stream, user) = (of(at.checked_sub(2)?, USUAL[1])?, of(at.checked_sub(1)?, USUAL[0])?);
    ((stream.1, stream.2) == (user.1, user.2)).then_some(Reads { user: user.0, stream: stream.0, volumes: user.1, known: user.2 })
}

/// Takes the volumes and an id. Without settings, or without that id, it gives
/// `usual`. Where it looks for the settings.
fn reads_volume(cx: &Ctx, code: &Code, usual: f32) -> Option<u32> {
    let known = code.ins.iter().find(|i| i.mnemonic() == Mnemonic::Cmp && i.op0_kind() == OpKind::Memory && i.memory_base() == Register::RCX && i.memory_size().size() == 4)?;
    let given = floats(cx, code) == [usual] && known.try_immediate(1).ok() == Some(1);
    let params = Flow::of(code)?.params(cx)?;
    let fits = params.registers == [true, true, false, false] && !params.floats && params.stack.is_empty();
    // A load from a fixed address may be among the hook's bytes; it can move.
    (given && fits && !code.jumps_into(&code.prologue())).then_some(known.memory_displacement64() as u32)
}

/// The floats that `code` loads from fixed addresses.
fn floats(cx: &Ctx, code: &Code) -> Vec<f32> {
    code.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Movss).filter_map(|i| float_at(cx, i)).collect()
}

/// Of those who calculate with the slider's logarithm, the one that sets the
/// volume of the `n`th kind: takes the client, a flag, the id and the volume,
/// and cuts it at 200.
fn setter(cx: &Ctx, sites: &[u32], n: usize) -> Pick {
    let users: BTreeSet<u32> = sites.iter().filter_map(|&at| Some(cx.pdata.containing(at)?.begin)).collect();
    let fits = |code: &Code| {
        let first = code.ins.iter().take_while(|i| !i.is_call_near()).collect::<Vec<_>>();
        let keeps = |reg: Register| first.iter().any(|i| matches!(i.mnemonic(), Mnemonic::Mov | Mnemonic::Movaps) && i.op1_kind() == OpKind::Register && i.op1_register() == reg);
        let taken = [Register::RCX, Register::EDX, Register::R8, Register::XMM3].into_iter().all(keeps);
        // Goes to 200 at most, and to the usual volume if it is close.
        let cuts = floats(cx, code) == [MAX, USUAL[n]] && code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Minss);
        let named = code.calls().iter().any(|c| cx.passes_str(code.args(c.index), Register::R8, Register::R9D, KINDS[n]));
        taken && cuts && named && code.has_movable_prologue()
    };
    only(users.into_iter().filter_map(|at| cx.code(at)).filter(fits)).map(|c| c.begin)
}

#[derive(Clone, Copy)]
struct Slider {
    row: u32,
    slider: u32,
    range: u32,
    to_percent: u32,
    to_volume: u32,
    /// The logarithm that the first one calculates with.
    log: u32,
}

/// The menu row converts the volume, then makes the slider from 0 to 200.
fn slider(cx: &Ctx) -> Pick<Slider> {
    let streams: BTreeSet<u32> = cx.functions_using(SLIDER_IDS[1]).iter().map(|c| c.begin).collect();
    let users = cx.functions_using(SLIDER_IDS[0]).into_iter().filter(|c| streams.contains(&c.begin));
    let rows = users.flat_map(|row| {
        let calls = row.calls();
        let pairs = calls.windows(2).filter_map(|w| made(cx, &row, w[0].target, w[1].target));
        pairs.collect::<Vec<_>>()
    });
    only(rows)
}

fn made(cx: &Ctx, row: &Code, to_percent: u32, slider: u32) -> Option<Slider> {
    let from = cx.code(to_percent).filter(|c| doubles(cx, c, &TO_PERCENT))?;
    let make = cx.code(slider).filter(|c| takes(cx, c, 3))?;
    let ranged = make.calls().into_iter().filter(|c| {
        let args = make.args(c.index);
        let zero = |i: &Instruction| i.mnemonic() == Mnemonic::Xorps && i.op0_register() == i.op1_register();
        let max = last_write(args, Register::XMM2).is_some_and(|i| i.mnemonic() == Mnemonic::Movss && float_at(cx, i) == Some(MAX));
        max && last_write(args, Register::XMM1).is_some_and(zero)
    });
    let range = only(ranged.map(|c| c.target)).ok()?;
    // Both conversions stand next to each other and use the same function.
    let end = cx.pdata.containing(to_percent)?.end;
    let to = cx.code((end..end + 16).find_map(|at| cx.pdata.containing(at))?.begin)?;
    let also: Vec<u32> = to.calls().iter().map(|c| c.target).collect();
    let shared = from.calls().iter().any(|c| also.contains(&c.target));
    let log = only(from.calls().iter().map(|c| c.target).filter(|t| !also.contains(t))).ok()?;
    let differ = !doubles(cx, &to, &TO_PERCENT) && doubles(cx, &to, &TO_VOLUME);
    let hooks = cx.code(range)?.has_movable_prologue() && row.has_movable_prologue() && takes(cx, row, ROW_PARAMS);
    (shared && differ && hooks).then_some(Slider { row: row.begin, slider, range, to_percent, to_volume: to.begin, log })
}

/// Whether `code` calculates with all of these.
fn doubles(cx: &Ctx, code: &Code, all: &[f64]) -> bool {
    let used: Vec<f64> = code
        .ins
        .iter()
        .filter(|i| i.is_ip_rel_memory_operand() && i.memory_size().size() == 8)
        .filter_map(|i| Some(f64::from_le_bytes(cx.bytes(i.ip_rel_memory_address().try_into().ok()?, 8)?.try_into().ok()?)))
        .collect();
    all.iter().all(|v| used.contains(v))
}

fn float_at(cx: &Ctx, i: &Instruction) -> Option<f32> {
    let at = i.is_ip_rel_memory_operand().then(|| i.ip_rel_memory_address())?;
    Some(f32::from_le_bytes(cx.bytes(at.try_into().ok()?, 4)?.try_into().ok()?))
}

/// The place, the id, whether it is a stream, another flag, and the view.
const ROW_PARAMS: usize = 7;

/// What sends the options, and where they say whether Spatial Audio is on.
fn options(cx: &Ctx) -> Pick<(u32, u32)> {
    let send = only(cx.functions_using(OPTIONS))?;
    let limits: BTreeSet<u32> = cx.functions_using(OPTION_FIELDS[1]).iter().map(|c| c.begin).collect();
    let write = only(cx.functions_using(OPTION_FIELDS[0]).into_iter().filter(|c| limits.contains(&c.begin)))?;
    let names = OPTION_FIELDS.map(|f| cx.refs.strings(f));
    let named = |n: usize| write.ins.iter().position(|i| lea_target(i).is_some_and(|t| names[n].contains(&t)));
    let byte = |from: usize, to: usize| {
        let load = write.ins.get(from..to)?.iter().find(|i| loads_byte(i))?;
        Some((load.memory_base(), load.memory_displacement64() as u32))
    };
    let field = || {
        let (first, second) = (named(0)?, named(1)?);
        let (base, spatial) = byte(first, second)?;
        let limiter = byte(second, write.ins.len())?;
        // The options come second in both functions.
        let kept = write.ins.iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op0_register() == base)?;
        let given = kept.op1_kind() == OpKind::Register && kept.op1_register() == Register::RDX;
        let read = send.ins.iter().take_while(|i| !i.is_call_near()).any(|i| {
            loads_byte(i) && i.memory_base() == Register::RDX && i.memory_displacement64() as u32 == spatial
        });
        (given && read && limiter == (base, spatial + 1)).then_some(spatial)
    };
    let fits = takes(cx, &send, 2) && send.has_movable_prologue();
    field().filter(|_| fits).map(|f| (send.begin, f)).ok_or(Status::Missing)
}

fn loads_byte(i: &Instruction) -> bool {
    i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.memory_size().size() == 1 && i.memory_index() == Register::None && !i.is_ip_rel_memory_operand()
}

/// The two functions of a connection that send a person's volume and gain, the
/// same way as the options are sent.
fn engine_calls(cx: &Ctx, options: u32) -> Pick<(u32, u32)> {
    let rdata = cx.pe.section(".rdata").ok_or(Status::Missing)?;
    let bytes = cx.pe.section_bytes(rdata);
    let head = CONNECTION.map(u64::to_le_bytes).concat();
    let tables = memchr::memmem::find_iter(bytes, &head).filter_map(|at| (rdata.rva + at as u32).checked_sub(8)).filter(|t| t % 8 == 0);
    let sends = tables.filter_map(|table| {
        let volume = message(cx, cx.ptr_at(table + VOLUME.slot)?, &VOLUME)?;
        let gain = message(cx, cx.ptr_at(table + GAIN.slot)?, &GAIN)?;
        let same = volume.1 == gain.1 && queues(cx, options).contains(&gain.1);
        same.then_some((volume.0, gain.0))
    });
    only(sends.collect::<BTreeSet<_>>())
}

/// `at`, if it sends the message of `entry` with the float it was given as its
/// fourth parameter; and the function that takes the message.
fn message(cx: &Ctx, at: u32, entry: &Entry) -> Option<(u32, u32)> {
    let func = cx.pdata.containing(at).filter(|f| f.begin == at && f.end - f.begin < 0x200)?;
    let tag = (VARIANT | entry.message).to_le_bytes();
    memchr::memmem::find(cx.bytes(at, (func.end - func.begin) as usize)?, &tag)?;
    let code = cx.code(at)?;
    let tagged = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.try_immediate(1).ok() == Some(VARIANT | entry.message));
    let before = code.ins.iter().take_while(|i| !i.is_call_near());
    let kept = only(before.filter(|i| i.mnemonic() == Mnemonic::Movaps && i.op1_kind() == OpKind::Register && i.op1_register() == Register::XMM3)).ok()?;
    let sent = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Movss && i.op0_kind() == OpKind::Memory && i.op1_register() == kept.op0_register());
    // Of the connection it uses the client and the number, nothing else.
    let own = only(code.ins.iter().filter(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register && i.op1_register() == Register::RCX)).ok()?.op0_register();
    let of_connection = code.ins.iter().filter(|i| i.memory_base() == own).map(|i| (i.memory_displacement64(), i.memory_size().size()));
    let known = of_connection.collect::<BTreeSet<_>>() == BTreeSet::from([(0, 8), (0x10, 4)]);
    // The last call only reports that there is no memory left.
    let calls = code.calls();
    let queue = calls.get(calls.len().checked_sub(2)?)?.target;
    (tagged && sent && known).then_some((at, queue))
}

/// What the closure calls that the options are sent with.
fn queues(cx: &Ctx, options: u32) -> BTreeSet<u32> {
    let Some(send) = cx.code(options) else { return BTreeSet::new() };
    let tables = send.ins.iter().filter_map(lea_target);
    let run = tables.filter_map(|t| cx.code(cx.ptr_at(t.checked_add(0x28)?)?));
    run.flat_map(|c| c.calls()).map(|c| c.target).collect()
}

/// The one function that calls both by their places in the table, each for its
/// own command.
fn run_command(cx: &Ctx) -> Pick {
    let text = cx.pe.section(".text").ok_or(Status::Missing)?;
    let bytes = cx.pe.section_bytes(text);
    let with = |slot: u32| -> BTreeSet<u32> {
        let slot = slot.to_le_bytes();
        let hits = memchr::memmem::find_iter(bytes, &slot).filter(|&at| {
            // mov r64,[r64+slot] after a movss xmm3,[r64+20h]
            let load = at >= 24 && bytes[at - 3] & 0xF8 == 0x48 && bytes[at - 2] == 0x8B && bytes[at - 1] >> 6 == 2;
            load && bytes[at - 24..at].windows(4).any(|w| w[..2] == [0x0F, 0x10] && w[2] >> 6 == 1 && w[2] >> 3 & 7 == 3 && w[3] == VALUE as u8)
        });
        hits.filter_map(|at| Some(cx.pdata.containing(text.rva + at as u32)?.begin)).collect()
    };
    let both: Vec<u32> = with(VOLUME.slot).intersection(&with(GAIN.slot)).copied().collect();
    let runs = both.into_iter().filter_map(|at| cx.code(at)).filter(|c| runs_both(cx, c));
    only(runs.map(|c| c.begin))
}

/// Where a volume command has the person's id, its length, and the value.
const ID: u64 = 0x10;
const ID_LEN: u64 = 0x18;
const VALUE: u64 = 0x20;

fn runs_both(cx: &Ctx, code: &Code) -> bool {
    let copy_of = |reg: Register| {
        let entry = code.ins.iter().take_while(|i| !i.is_jmp_near_indirect());
        let copy = entry.filter(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register && i.op1_register() == reg);
        only(copy.map(|i| i.op0_register())).ok()
    };
    let arm = |entry: &Entry| -> Option<()> {
        let start = cx.pdata.containing(code.begin).and_then(|_| case(cx, code, entry.command))?;
        let at = code.index_of(start)?;
        let arm: Vec<&Instruction> = code.ins[at..].iter().take_while(|i| !i.is_call_near_indirect()).take(12).collect();
        let command = copy_of(Register::R8)?;
        let loads = |to: Register, base: Register, offset: u64| {
            arm.iter().any(|i| i.op0_kind() == OpKind::Register && i.op0_register() == to && i.memory_base() == base && i.memory_displacement64() == offset)
        };
        let given = loads(Register::RDX, command, ID) && loads(Register::R8, command, ID_LEN) && loads(Register::XMM3, command, VALUE);
        let called = loads(Register::RAX, copy_of(Register::RDX)?, entry.slot as u64);
        let engine = arm.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op0_register() == Register::RCX && Some(i.op1_register()) == copy_of(Register::RCX));
        (given && called && engine).then_some(())
    };
    // The highest bit is taken off before the number picks its case.
    let marked = code.ins.iter().any(|i| i.mnemonic() == Mnemonic::Btc && i.try_immediate(1).ok() == Some(63));
    marked && code.has_movable_prologue() && arm(&VOLUME).is_some() && arm(&GAIN).is_some()
}

/// Where the function's first jump table goes for `number`.
fn case(cx: &Ctx, code: &Code, number: u32) -> Option<u32> {
    let jump = code.ins.iter().position(|i| i.is_jmp_near_indirect())?;
    let table = code.ins[..jump].iter().rev().find_map(lea_target)?;
    let entry = i32::from_le_bytes(cx.bytes(table.checked_add(number * 4)?, 4)?.try_into().ok()?);
    table.checked_add_signed(entry)
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, size, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Lea, Rip};

    const RET: &[u8] = &[0xC3];
    const ENTER: &[u8] = &[0x48, 0x83, 0xEC, 0x28]; // sub rsp,28h
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0xC3];
    const DOUBLE: &[u8] = &[0xF2, 0x0F, 0x10, 0x05]; // movsd xmm0,[rip+..]
    const MAXIMUM: &[u8] = &[0xF3, 0x0F, 0x10, 0x15]; // movss xmm2,[rip+..]
    const USUAL_LOAD: &[u8] = &[0xF3, 0x0F, 0x10, 0x05]; // movss xmm0,[rip+..]
    const MINIMUM_LOAD: &[u8] = &[0xF3, 0x0F, 0x10, 0x35]; // movss xmm6,[rip+..]
    /// add rax,rcx; add rax,rdx; add rax,r8; add rax,r9; mov r10,[rsp+50h]; mov
    /// r10,[rsp+58h]; mov r10,[rsp+60h]; and enough for a hook
    const ROW_READS: &[u8] = &[
        0x48, 0x89, 0xC8, 0x48, 0x01, 0xD0, 0x4C, 0x01, 0xC0, 0x4C, 0x01, 0xC8, 0x4C, 0x8B, 0x54, 0x24, 0x50, 0x4C, 0x8B, 0x54, 0x24, 0x58, 0x4C, 0x8B, 0x54, 0x24,
        0x60, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
    ];
    const TO_VOLUMES: &[u8] = &[0x48, 0x81, 0xC1, 0xF8, 0x67, 0, 0]; // add rcx,67F8h
    const KNOWN: &[u8] = &[0x83, 0x79, 0x20, 1]; // cmp dword [rcx+20h],1
    /// movaps xmm6,xmm3; mov rsi,r8; mov r15d,edx; mov rdi,rcx; and enough for a hook
    const SET_KEEPS: &[u8] = &[0x0F, 0x28, 0xF3, 0x4C, 0x89, 0xC6, 0x41, 0x89, 0xD7, 0x48, 0x89, 0xCF, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90];
    const MINIMUM: &[u8] = &[0x0F, 0x57, 0xC9]; // xorps xmm1,xmm1
    const IS_ON: &[u8] = &[0x8A, 0x82, 0xD0, 0, 0, 0]; // mov al,[rdx+0D0h]
    const WRITE_ON: &[u8] = &[0x8A, 0x87, 0xD0, 0, 0, 0]; // mov al,[rdi+0D0h]
    const WRITE_LIMITER: &[u8] = &[0x8A, 0x87, 0xD1, 0, 0, 0];
    const KEEP: &[u8] = &[0x0F, 0x28, 0xF3]; // movaps xmm6,xmm3
    /// mov rdi,rcx; mov rcx,[rdi]; mov eax,[rdi+10h]
    const OF_CONNECTION: &[u8] = &[0x48, 0x89, 0xCF, 0x48, 0x8B, 0x0F, 0x8B, 0x47, 0x10];
    const LOAD_ID: &[u8] = &[0x49, 0x8B, 0x52, 0x10, 0x4D, 0x8B, 0x42, 0x18]; // mov rdx,[r10+10h]; mov r8,[r10+18h]
    const LOAD_VALUE: &[u8] = &[0xF3, 0x41, 0x0F, 0x10, 0x5A, 0x20]; // movss xmm3,[r10+20h]
    const FROM_TABLE: [&[u8]; 2] = [&[0x48, 0x8B, 0x87, 0xC0, 0, 0, 0], &[0x48, 0x8B, 0x87, 0xE8, 0, 0, 0]]; // mov rax,[rdi+..]
    const UNMARK: &[u8] = &[0x48, 0x0F, 0xBA, 0xFA, 0x3F]; // btc rdx,3Fh

    fn nops(count: usize) -> Op {
        b(&vec![0x90; count])
    }

    /// Sends a message with the float it was given.
    fn sends(message: u8) -> Vec<Op> {
        let mut tag = vec![0x49, 0xB8, message, 0, 0, 0, 0, 0, 0, 0x80]; // mov r8,..
        tag.extend([0xF3, 0x0F, 0x11, 0x72, 0x28]); // movss [rdx+28h],xmm6
        vec![b(KEEP), b(OF_CONNECTION), Call("other"), b(&tag), Call("queue"), Call("other"), b(RET)]
    }

    fn image() -> Image {
        let mut i = Image::default();
        let mut value = |v: f64| i.words(&[v.to_bits()]);
        let (percent, volume) = (TO_PERCENT.map(&mut value), TO_VOLUME.map(&mut value));
        let max = i.words(&[MAX.to_bits() as u64]);
        let ids = SLIDER_IDS.map(|t| i.string(t));
        let mut single = |v: f32| i.words(&[v.to_bits() as u64]);
        let usual = USUAL.map(&mut single);
        let kinds = KINDS.map(|t| i.string(t));
        let [is_on, limiter] = OPTION_FIELDS.map(|t| i.string(t));
        let name = i.string(OPTIONS);
        i.func("other", vec![b(RET)]);
        i.func("pow", vec![b(RET)]);
        i.func("log", vec![b(RET)]);
        i.func("queue", vec![b(RET)]);

        i.func(
            "row",
            vec![
                b(ENTER),
                b(ROW_READS),
                Lea(Reg::Rax, ids[0]),
                Lea(Reg::Rax, ids[1]),
                Call("other"),
                Call("stream"),
                Call("user"),
                Call("to_a"),
                Call("slider"),
                b(LEAVE),
            ],
        );
        for (n, [read, step, get]) in [["user", "user_step", "user_get"], ["stream", "stream_step", "stream_get"]].into_iter().enumerate() {
            i.func(read, vec![Call("other"), Call(step), b(RET)]);
            i.func(step, vec![b(TO_VOLUMES), Op::Jmp(get)]);
            // mov rax,rdx; movss xmm0,[usual]
            i.func(get, vec![b(&[0x48, 0x89, 0xD0]), Rip(USUAL_LOAD, usual[n]), b(KNOWN), b(&[0x90; 20]), b(RET)]);
        }
        for (n, name) in ["set_user", "set_stream"].into_iter().enumerate() {
            i.func(
                name,
                vec![
                    b(ENTER),
                    b(SET_KEEPS),
                    nops(10),
                    Call("other"),
                    Rip(MINIMUM_LOAD, max),
                    b(&[0xF3, 0x0F, 0x5D, 0xF0]), // minss xmm6,xmm0
                    Call("log"),
                    Rip(MINIMUM_LOAD, usual[n]),
                    Lea(Reg::R8, kinds[n]),
                    b(&[0x41, 0xB9, KINDS[n].len() as u8, 0, 0, 0]),
                    Call("other"),
                    b(LEAVE),
                ],
            );
        }
        // The fixture sorts by name, so these two are neighbours.
        let convert = |with: [u32; 5]| with.map(|v| Rip(DOUBLE, v)).into_iter().chain([Call("pow"), b(RET)]).collect::<Vec<_>>();
        i.func("to_a", [vec![Call("log")], convert(percent)].concat());
        i.func("to_b", convert(volume));
        let mut slider = vec![b(ENTER), b(&[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x02, 0xF3, 0x41, 0x0F, 0x10, 0x18]), nops(20)]; // reads rcx, rdx, r8
        slider.extend([Rip(MAXIMUM, max), b(MINIMUM), Call("range"), b(LEAVE)]);
        i.func("slider", slider);
        i.func("range", vec![nops(32), b(RET)]);

        let closure = i.vtable(&[(0x28, "closure")]);
        i.func("closure", vec![Call("queue"), b(RET)]);
        let mut options = vec![b(ENTER), b(IS_ON), b(&[0x48, 0x8B, 0x01]), nops(20)]; // mov rax,[rcx]
        options.extend([Lea(Reg::Rax, closure), Lea(Reg::Rdx, name), Call("other"), b(LEAVE)]);
        i.func("options", options);
        let mut write = vec![b(&[0x57, 0x48, 0x89, 0xD7])]; // push rdi; mov rdi,rdx
        write.extend([Lea(Reg::Rdx, is_on), b(WRITE_ON), Lea(Reg::Rdx, limiter), b(WRITE_LIMITER), b(&[0x5F, 0xC3])]);
        i.func("write", write);

        connection(&mut i, "volume", "gain");
        i.func("volume", sends(0x15));
        i.func("gain", sends(0x1A));
        run_function(&mut i, "run", [0x12, 0x13]);
        i
    }

    fn connection(i: &mut Image, volume: &'static str, gain: &'static str) {
        let mut words = [0; 0x20];
        words[1..3].copy_from_slice(&CONNECTION);
        let table = i.words(&words);
        i.point(table + 0xC0, volume);
        i.point(table + 0xE8, gain);
    }

    fn run_function(i: &mut Image, name: &'static str, commands: [usize; 2]) {
        let head = |table: u32| {
            vec![
                b(&[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28]),             // push rsi; push rdi; sub rsp,28h
                b(&[0x4D, 0x89, 0xC2, 0x48, 0x89, 0xD7]),             // mov r10,r8; mov rdi,rdx
                b(&[0x49, 0x8B, 0x00, 0x48, 0x89, 0xC2]),             // mov rax,[r8]; mov rdx,rax
                b(UNMARK),
                b(&[0x48, 0x89, 0xCE]),                               // mov rsi,rcx
                nops(8),
                Lea(Reg::Rcx, table),
                b(&[0x48, 0x63, 0x04, 0x81, 0x48, 0x01, 0xC8, 0xFF, 0xE0]), // movsxd rax,[rcx+rax*4]; add rax,rcx; jmp rax
            ]
        };
        let arm = |n: usize| vec![b(LOAD_ID), b(LOAD_VALUE), b(FROM_TABLE[n]), b(&[0x48, 0x89, 0xF1, 0xFF, 0xD0])]; // mov rcx,rsi; call rax
        let start = size(&head(0));
        let end = start + 2 * size(&arm(0));
        let mut targets = [(name, end); 0x20];
        targets[commands[0]].1 = start;
        targets[commands[1]].1 = start + size(&arm(0));
        let table = i.jump_table(&targets);
        i.func(name, [head(table), arm(0), arm(1), vec![b(&[0x48, 0x83, 0xC4, 0x28, 0x5F, 0x5E, 0xC3])]].concat());
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    const VOLUMES: [&str; 4] = ["voice.user_volume", "voice.stream_volume", "voice.set_user_volume", "voice.set_stream_volume"];
    const SLIDER: [&str; 4] = ["voice.volume_row", "voice.slider_range", "voice.to_percent", "voice.to_volume"];
    const SENDS: [&str; 2] = ["voice.send_volume", "voice.send_gain"];

    #[track_caller]
    fn assert_missing(roles: &[&str], what: &str, change: impl Fn(&mut Image)) {
        let r = run(change);
        for role in roles {
            assert_eq!(r.status(role), Missing, "{role}: {what}");
        }
    }

    #[test]
    fn finds_everything() {
        let r = run(|_| {});
        let at = ["row", "range", "to_a", "to_b"];
        SLIDER.iter().zip(at).for_each(|(role, name)| r.assert_at(role, name));
        let at = ["user_get", "stream_get", "set_user", "set_stream"];
        VOLUMES.iter().zip(at).for_each(|(role, name)| r.assert_at(role, name));
        r.assert_at("voice.spatial_options", "options");
        r.assert_at("voice.send_volume", "volume");
        r.assert_at("voice.send_gain", "gain");
        r.assert_at("voice.run_command", "run");
        let constants = ["is_spatial", "volumes", "volumes_known"].map(|c| r.located.constants.get(&format!("voice.{c}")).copied());
        assert_eq!(constants, [Some(0xD0), Some(0x67F8), Some(0x20)]);
    }

    #[test]
    fn the_slider_must_end_at_200_and_calculate_as_known() {
        assert_missing(&SLIDER, "another maximum", |i| {
            let other = i.words(&[100f32.to_bits() as u64]);
            let at = i.ops("slider").iter().position(|o| matches!(o, Rip(..))).unwrap();
            i.ops("slider")[at] = Rip(MAXIMUM, other);
        });
        assert_missing(&SLIDER, "another minimum", |i| i.replace("slider", b(MINIMUM), b(&[0x0F, 0x57, 0xC8])));
        for f in ["to_a", "to_b"] {
            assert_missing(&SLIDER, f, |i| {
                let other = i.words(&[3f64.to_bits()]);
                i.ops(f)[1] = Rip(DOUBLE, other);
            });
        }
        assert_missing(&SLIDER, "not its inverse", |i| i.replace("to_b", Call("pow"), Call("other")));
        assert_missing(&SLIDER, "one kind of volume only", |i| drop(i.ops("row").remove(1)));
    }

    #[test]
    fn volumes_must_be_read_and_set_as_known() {
        let (read, set) = VOLUMES.split_at(2);
        assert_missing(read, "the other way round", |i| {
            i.replace("row", Call("stream"), Call("other"));
            i.replace("row", Call("user"), Call("stream"));
        });
        assert_missing(read, "not in the same place", |i| i.replace("user_step", b(TO_VOLUMES), b(&[0x48, 0x81, 0xC1, 0xF0, 0x67, 0, 0])));
        assert_missing(read, "another sign of settings", |i| i.replace("user_get", b(KNOWN), b(&[0x83, 0x79, 0x20, 2])));
        assert_missing(&set[..1], "not the volume", |i| i.replace("set_user", b(SET_KEEPS), b(&[0x90; 21])));
        assert_missing(&set[..1], "not cut at 200", |i| i.replace("set_user", b(&[0xF3, 0x0F, 0x5D, 0xF0]), b(&[0x90; 4])));
        assert_missing(&set[1..], "another kind", |i| i.replace("set_stream", b(&[0x41, 0xB9, 6, 0, 0, 0]), b(&[0x41, 0xB9, 5, 0, 0, 0])));
        let two = run(|i| {
            let same = i.ops("set_user").clone();
            i.func("set_user2", same);
        });
        assert_eq!(two.status(set[0]), Ambiguous);
    }

    #[test]
    fn both_functions_must_agree_where_the_options_say_on() {
        let roles = [&SENDS[..], &["voice.spatial_options"]].concat();
        assert_missing(&roles, "sent from elsewhere", |i| i.replace("options", b(IS_ON), b(&[0x8A, 0x82, 0xD2, 0, 0, 0])));
        assert_missing(&roles, "written from elsewhere", |i| i.replace("write", b(WRITE_ON), b(&[0x8A, 0x87, 0xC0, 0, 0, 0])));
        assert_missing(&roles, "the limiter elsewhere", |i| i.replace("write", b(WRITE_LIMITER), b(&[0x8A, 0x87, 0xD4, 0, 0, 0])));
        assert!(!run(|i| i.replace("options", b(IS_ON), nops(6))).located.constants.contains_key("voice.is_spatial"));
    }

    #[test]
    fn volume_and_gain_must_be_the_known_messages() {
        assert_missing(&SENDS, "the other way round", |i| {
            i.func("volume", sends(0x1A));
            i.func("gain", sends(0x15));
        });
        assert_missing(&SENDS, "another value", |i| i.replace("gain", b(KEEP), b(&[0x0F, 0x28, 0xF2])));
        assert_missing(&SENDS, "another connection", |i| i.replace("gain", b(OF_CONNECTION), b(&[0x48, 0x89, 0xCF, 0x48, 0x8B, 0x0F, 0x8B, 0x47, 0x14])));
        assert_missing(&SENDS, "not sent like the options", |i| i.replace("closure", Call("queue"), Call("other")));
        let two = run(|i| {
            i.func("gain2", sends(0x1A));
            connection(i, "volume", "gain2");
        });
        SENDS.iter().for_each(|role| assert_eq!(two.status(role), Ambiguous));
    }

    #[test]
    fn the_commands_must_have_their_numbers() {
        const RUN: &[&str] = &["voice.run_command"];
        assert_missing(RUN, "swapped", |i| run_function(i, "run", [0x13, 0x12]));
        assert_missing(RUN, "moved", |i| run_function(i, "run", [0x13, 0x14]));
        assert_missing(RUN, "not marked", |i| i.replace("run", b(UNMARK), nops(5)));
        assert_missing(RUN, "another place in the table", |i| i.replace("run", b(FROM_TABLE[1]), b(&[0x48, 0x8B, 0x87, 0xF0, 0, 0, 0])));
        assert_eq!(run(|i| run_function(i, "run2", [0x12, 0x13])).status(RUN[0]), Ambiguous);
    }
}

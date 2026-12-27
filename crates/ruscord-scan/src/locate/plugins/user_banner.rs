//! A person's banner in a profile: what draws the top of one, where that makes
//! the address of the banner and puts it on the page, and what makes a part of
//! the page clickable the way Discord does it for the profile picture there.
//! And what the pointer is on, as a click also reaches what lies below.

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, OpKind, Register};

use super::super::code::{copies, last_write, lea_target, store, Code, Value};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{only_using, takes_a_jump, Area, Find};
use crate::report::Status;

/// The names of the two parts.
const BANNER: &str = "profile-banner-host";
const PICTURE: &str = "profile-avatar-host";
/// A piece of the address, after its length.
const BANNERS: &str = "\u{8}banners/";
/// Drawn by something that asks what the pointer would be on elsewhere.
const SELECTABLE: &str = "gpui_base::text_selection::SelectableTextState";

const ROLES: &[&str; 4] = &["user-banner.draw", "user-banner.address", "user-banner.host", "user-banner.clickable"];
const HITS: &str = "user-banner.hits";
const BOXES: &str = "user-banner.boxes";
/// In what is drawn: whose it is, whether the profile is there yet, and the
/// pointer to its banner's hash.
const PERSON: &str = "user-banner.person";
const PROFILE: &str = "user-banner.profile";
const HASH: &str = "user-banner.hash";
/// The number of "no profile", and how far behind it the hash's pointer is.
const NO_PROFILE: u64 = 2;
const HASH_FROM_PROFILE: i64 = 0x50;

/// The name of a part: a number for "text", then a text that is not copied:
/// its own number, the pointer, the length. Offsets from the pointer.
const KEY_KIND: (i64, u64) = (-0x10, 2);
const TEXT_KIND: (i64, u64) = (-8, 0x18);
const TEXT_LEN: i64 = 8;
/// How far around the pointer the rest is written.
const NEAR: usize = 12;

/// A list of ids with room for eight in itself.
const INLINE: i64 = 0x40;

pub(super) const AREA: Area = Area { roles: ROLES, strings: &[BANNER, PICTURE, BANNERS, SELECTABLE], icons: &[], find: Find::Now(find) };

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("user-banner.draw", 0x114ECA5),
        ("user-banner.address", 0xF3D3DFC),
        ("user-banner.host", 0x8E7F05F),
        ("user-banner.clickable", 0xAE3BC80),
    ],
    leaves: &[],
    constants: &[(HITS, 0x42E8), (BOXES, 0xB58), (PERSON, 0x2660), (PROFILE, 0x8D0), (HASH, 0x920)],
    hooked: &["user-banner.draw", "user-banner.address", "user-banner.host"],
};

fn find(cx: &Ctx, out: &mut Picks) {
    let known = |role: &str| out.functions.get(role).copied().and_then(Result::ok);
    let draw = only_using(cx, &[BANNER, PICTURE]).and_then(|c| if takes_a_jump(&c) && five(&c) { Ok(c) } else { Err(Status::Missing) });
    let of_draw = |rule: &dyn Fn(&Code) -> Pick| draw.as_ref().map_err(|s| *s).and_then(rule);
    let picks = [
        of_draw(&|c| Ok(c.begin)),
        of_draw(&|c| address(cx, c)),
        of_draw(&|c| host(cx, c)),
        of_draw(&|c| clickable(cx, c, known("kit.cursor_pointer").zip(known("kit.on_click")).ok_or(Status::Missing)?)),
    ];
    let hits = known("lens.hovered").and_then(|f| hits(&cx.code(f)?));
    for (role, pick) in ROLES.iter().zip(picks) {
        out.functions.insert(role, pick);
    }
    out.constants.extend(hits.map(|at| (HITS.to_string(), at)));
    let of_view = |rule: &dyn Fn(&Code, Register) -> Option<i64>| {
        let draw = draw.as_ref().ok()?;
        rule(draw, view(draw)?).and_then(|at| u32::try_from(at).ok())
    };
    let made = picks[1].ok();
    out.constants.extend(of_view(&|c, view| person(c, view, made?)).map(|at| (PERSON.to_string(), at)));
    if let Some(at) = of_view(&profile) {
        out.constants.extend([(PROFILE.to_string(), at), (HASH.to_string(), at + HASH_FROM_PROFILE as u32)]);
    }
    out.constants.extend(boxes(cx).ok().map(|at| (BOXES.to_string(), at)));
}

/// Whether the function, too large to follow, reads its fifth parameter and
/// none after that.
fn five(code: &Code) -> bool {
    let entry = || {
        let calls = code.calls();
        // Its frame is so large that it asks for it.
        let ask = calls.first()?;
        let size = i64::try_from(last_write(&code.ins[..ask.index], Register::RAX)?.try_immediate(1).ok()?).ok()?;
        let pushed = code.ins[..ask.index].iter().filter(|i| i.mnemonic() == Mnemonic::Push).count() as i64 * 8;
        let [sub, lea] = code.ins.get(ask.index + 1..ask.index + 3)? else { return None };
        let frame = sub.mnemonic() == Mnemonic::Sub && sub.op0_register() == Register::RSP && sub.op1_register() == Register::RAX;
        let rbp = lea.mnemonic() == Mnemonic::Lea && lea.op0_register() == Register::RBP && lea.memory_base() == Register::RSP;
        (frame && rbp).then(|| pushed + size - lea.memory_displacement64() as i64)
    };
    let Some(entry) = entry() else { return false };
    let own = code.ins.iter().filter(|i| i.memory_base() == Register::RBP && i.memory_index() == Register::None);
    let beyond: BTreeSet<i64> = own.map(|i| i.memory_displacement64() as i64 - entry).filter(|&at| at >= 0x28).collect();
    beyond == [0x28].into()
}

/// The only maker of a banner's address that it asks.
fn address(cx: &Ctx, draw: &Code) -> Pick {
    let makers: BTreeSet<u32> = cx.functions_using(BANNERS).iter().map(|c| c.begin).collect();
    let asked: BTreeSet<u32> = draw.calls().iter().map(|c| c.target).filter(|t| makers.contains(t)).collect();
    let make = only(asked).and_then(|f| cx.code(f).ok_or(Status::Missing))?;
    if takes(cx, &make, 6) && takes_a_jump(&make) { Ok(make.begin) } else { Err(Status::Missing) }
}

/// The register it keeps its second parameter in.
fn view(draw: &Code) -> Option<Register> {
    let kept = draw.ins.iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_register() == Register::RDX);
    kept.map(|i| i.op0_register())
}

/// Reads through that register, of so many bytes.
fn reads(draw: &Code, view: Register, mnemonic: Mnemonic, size: usize) -> impl Iterator<Item = &iced_x86::Instruction> {
    draw.ins.iter().filter(move |i| {
        i.mnemonic() == mnemonic && i.memory_base() == view && i.memory_index() == Register::None && i.memory_size().size() == size
    })
}

/// Whose banner's address is asked for.
fn person(draw: &Code, view: Register, address: u32) -> Option<i64> {
    let call = draw.calls().into_iter().find(|c| c.target == address)?;
    let id = last_write(draw.args(call.index), Register::R8).filter(|i| i.op1_kind() == OpKind::Register)?.op1_register();
    let load = last_write(&draw.ins[..call.index], id)?;
    (load.mnemonic() == Mnemonic::Mov && load.memory_base() == view).then(|| load.memory_displacement64() as i64)
}

/// Compared with "none", and at the known distance the pointer and the length.
fn profile(draw: &Code, view: Register) -> Option<i64> {
    let loads: BTreeSet<i64> = reads(draw, view, Mnemonic::Mov, 8).filter(|i| i.op0_kind() == OpKind::Register).map(|i| i.memory_displacement64() as i64).collect();
    let none = reads(draw, view, Mnemonic::Cmp, 4).filter(|i| i.try_immediate(1).ok() == Some(NO_PROFILE)).map(|i| i.memory_displacement64() as i64);
    let has_hash = |at: &i64| [0, 8].iter().all(|more| loads.contains(&(at + HASH_FROM_PROFILE + more)));
    only(none.filter(has_hash).collect::<BTreeSet<_>>()).ok()
}

/// Where `draw` writes the name `text`, and the next call with that name: its
/// place among the calls.
fn names(cx: &Ctx, draw: &Code, text: &str) -> Pick<usize> {
    let texts = cx.refs.strings(text);
    let at = only((0..draw.ins.len()).filter(|&n| lea_target(&draw.ins[n]).is_some_and(|t| texts.contains(&t))))?;
    let near = &draw.ins[at.saturating_sub(NEAR)..(at + NEAR).min(draw.ins.len())];
    let stores = || near.iter().filter_map(store);
    let named = |ip: u64| {
        let ptr = stores().find(|s| s.ip > ip && s.value == Value::Reg(draw.ins[at].op0_register()))?;
        let has = |(from, value): (i64, u64), size| stores().any(|s| (s.base, s.offset, s.size, s.value) == (ptr.base, ptr.offset + from, size, Value::Imm(value)));
        (has(KEY_KIND, 1) && has(TEXT_KIND, 1) && has((TEXT_LEN, text.len() as u64), 8)).then_some(())
    };
    named(draw.ins[at].ip()).ok_or(Status::Missing)?;
    draw.calls().iter().position(|c| c.index > at).ok_or(Status::Missing)
}

/// Gets the part that a call before gave back, and a listener or none.
fn host(cx: &Ctx, draw: &Code) -> Pick {
    let calls = draw.calls();
    let host = calls[names(cx, draw, PICTURE)?].target;
    let banner = calls[names(cx, draw, BANNER)?..].iter().find(|c| c.target == host).ok_or(Status::Missing)?;
    let args = draw.args(banner.index);
    let none = last_write(args, Register::R9).is_some_and(|i| {
        i.mnemonic() == Mnemonic::Xor && i.op1_kind() == OpKind::Register && i.op0_register() == i.op1_register()
    });
    let code = cx.code(host).ok_or(Status::Missing)?;
    if none && copies(args, Register::R8, Register::RAX) && takes(cx, &code, 5) && takes_a_jump(&code) { Ok(host) } else { Err(Status::Missing) }
}

/// What makes the picture's part gives it the pointer of a hand, then this. It
/// writes the same two fields as what makes other parts clickable.
fn clickable(cx: &Ctx, draw: &Code, (cursor, on_click): (u32, u32)) -> Pick {
    let calls = draw.calls();
    let shown = names(cx, draw, PICTURE)?;
    let made = shown.checked_sub(1).and_then(|n| cx.code(calls[n].target)).ok_or(Status::Missing)?;
    let steps = made.calls();
    let after = steps.windows(2).filter(|w| w[0].target == cursor && copies(made.args(w[1].index), Register::RCX, Register::RAX)).map(|w| w[1].target);
    let click = only(after).and_then(|f| cx.code(f).ok_or(Status::Missing))?;
    let fields = |code: &Code| -> Vec<(i64, usize)> {
        code.object_stores().iter().filter(|s| s.offset > INLINE && matches!(s.value, Value::Reg(_))).map(|s| (s.offset, s.size)).collect()
    };
    let known = cx.code(on_click).map(|c| fields(&c)).unwrap_or_default();
    if known.len() == 2 && fields(&click) == known && takes(cx, &click, 1) { Ok(click.begin) } else { Err(Status::Missing) }
}

/// Where the window has the ids of what the pointer is on, the topmost first:
/// up to eight in the list itself, then its room and how many there are.
fn hits(hovered: &Code) -> Option<u32> {
    let of_window = |i: &&iced_x86::Instruction| i.memory_base() == Register::RDX && i.memory_index() == Register::None;
    let inline = hovered.ins.iter().filter(of_window).filter(|i| i.mnemonic() == Mnemonic::Lea);
    let at = only(inline.map(|i| i.memory_displacement64() as i64)).ok()?;
    let reads = |from: i64| hovered.ins.iter().filter(of_window).any(|i| i.mnemonic() == Mnemonic::Mov && i.memory_displacement64() as i64 == at + from);
    [0, 8, INLINE, INLINE + 8].into_iter().all(reads).then(|| u32::try_from(at).ok())?
}

/// Where the window has the boxes of what it shows: 0x30 bytes each, first the
/// id, then x, y, width and height.
fn boxes(cx: &Ctx) -> Pick<u32> {
    let steps: BTreeSet<u32> = cx.functions_using(SELECTABLE).iter().flat_map(|c| c.calls()).map(|c| c.target).collect();
    let small = |f: &u32| cx.pdata.containing(*f).is_some_and(|p| p.begin == *f && p.end - p.begin < 0x200);
    only(steps.into_iter().filter(small).filter_map(|f| asks_boxes(cx, &cx.code(f)?)).collect::<BTreeSet<_>>())
}

/// `code` gets the window last, and finds what is at a point in its frame.
fn asks_boxes(cx: &Ctx, code: &Code) -> Option<u32> {
    let find = *code.calls().first()?;
    let frame = last_write(code.args(find.index), Register::RDX).filter(|i| i.mnemonic() == Mnemonic::Lea && i.memory_base() == Register::R9)?;
    let find = cx.code(find.target)?;
    let start = &find.ins[..find.calls().first()?.index];
    let kept = start.iter().find(|i| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_register() == Register::RDX)?.op0_register();
    // mov list,[frame+at]; lea n,[i+i*2]; shl n,4
    let at = start.windows(3).filter(|w| {
        let thrice = w[1].mnemonic() == Mnemonic::Lea && w[1].memory_base() == w[1].memory_index() && w[1].memory_index_scale() == 2;
        let times = w[2].mnemonic() == Mnemonic::Shl && w[2].op0_register() == w[1].op0_register() && w[2].try_immediate(1).ok() == Some(4);
        w[0].mnemonic() == Mnemonic::Mov && w[0].op0_kind() == OpKind::Register && w[0].memory_base() == kept && thrice && times
    });
    let at = only(at.map(|w| w[0].memory_displacement64())).ok()?;
    let counts = start.iter().any(|i| i.op0_kind() == OpKind::Register && i.memory_base() == kept && i.memory_displacement64() == at + 8);
    let bounds = sets_box(start);
    (counts && bounds).then(|| u32::try_from(frame.memory_displacement64() + at).ok())?
}

/// The box is behind the id: `add rdx,8` right before the call.
fn sets_box(start: &[iced_x86::Instruction]) -> bool {
    last_write(start, Register::RDX).is_some_and(|i| i.mnemonic() == Mnemonic::Add && i.try_immediate(1).ok() == Some(8))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use super::super::super::fixture::{b, with32, Image, Op, Reg};
    use super::*;
    use crate::report::Status::{Ambiguous, Missing};
    use crate::xref::StringRefs;
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const ENTER: &[u8] = &[0x48, 0x83, 0xEC, 0x28]; // sub rsp,28h
    const EXIT: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0xC3];
    const NEXT: &[u8] = &[0x48, 0x89, 0xC1]; // mov rcx,rax
    const PART: &[u8] = &[0x49, 0x89, 0xC0]; // mov r8,rax
    const NO_LISTENER: &[u8] = &[0x45, 0x31, 0xC9]; // xor r9d,r9d
    const LISTENER: &[u8] = &[0x49, 0x89, 0xF1]; // mov r9,rsi
    /// mov rax,[rcx]; mov rax,[rdx]; mov rax,[r8]; mov rax,[r9]
    const FOUR: &[u8] = &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x02, 0x49, 0x8B, 0x00, 0x49, 0x8B, 0x01];
    const FIFTH: &[u8] = &[0x48, 0x8B, 0x44, 0x24, 0x50]; // mov rax,[rsp+50h], after sub rsp,28h
    const SIXTH: &[u8] = &[0x48, 0x8B, 0x44, 0x24, 0x58];
    /// push rbp; push r15; push r14; push r13; push r12; push rsi; push rdi; push rbx; mov eax,10A8h
    const START: &[u8] = &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0xB8, 0xA8, 0x10, 0, 0];
    /// sub rsp,rax; lea rbp,[rsp+80h]
    const FRAME: &[u8] = &[0x48, 0x29, 0xC4, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0, 0, 0];

    fn within(ops: Vec<Op>) -> Vec<Op> {
        [vec![b(ENTER)], ops, vec![b(EXIT)]].concat()
    }
    /// mov rsi,[rbp+at]
    fn parameter(at: u32) -> Op {
        with32(&[0x48, 0x8B, 0xB5], at, &[])
    }
    /// The name of a part, written at rbp+at.
    fn key(at: u8, text: u32, len: usize) -> Vec<Op> {
        vec![
            b(&[0xC6, 0x45, at + 8, 0x18]),
            Lea(Reg::Rax, text),
            b(&[0x48, 0x89, 0x45, at + 0x10]),
            b(&[0x48, 0xC7, 0x45, at + 0x18, len as u8, 0, 0, 0]),
            b(&[0xC6, 0x45, at, 2]),
        ]
    }
    const VIEW: &[u8] = &[0x49, 0x89, 0xD4]; // mov r12,rdx
    const ITS: &[u8] = &[0x49, 0x89, 0xF8]; // mov r8,rdi
    /// mov reg,[r12+at]
    fn of_view(rex: u8, reg: u8, at: u32) -> Op {
        with32(&[rex, 0x8B, reg, 0x24], at, &[])
    }
    fn field(at: u32, from: u8) -> Op {
        with32(&[0x48, 0x89, from], at, &[]) // mov [rcx+at],rax or rdx
    }

    fn image() -> Image {
        let mut i = Image::default();
        for name in ["chkstk", "make_banner", "cursor", "bounds"] {
            i.func(name, vec![b(RET)]);
        }
        let (banner, picture, banners, selectable) = (i.string(BANNER), i.string(PICTURE), i.string(BANNERS), i.string(SELECTABLE));
        i.func("address", within(vec![b(FOUR), b(FIFTH), b(SIXTH), Lea(Reg::Rdx, banners), Call("bounds")]));
        i.func("servers", vec![Lea(Reg::Rdx, banners), b(RET)]);
        i.func("host", within(vec![b(FOUR), b(FIFTH), Call("bounds")]));
        for name in ["on_click", "click"] {
            let fields = vec![field(0x90, 0x81), field(0x98, 0x81)];
            i.func(name, within([vec![b(&[0x48, 0x8B, 0x01])], fields].concat()));
        }
        i.func("make_picture", within(vec![Call("cursor"), b(NEXT), Call("click"), b(NEXT), Call("bounds")]));
        let name = |at, text, len, made, listener| [key(at, text, len), vec![Call(made), b(PART), b(listener), Call("host")]].concat();
        let mut draw = vec![b(START), Call("chkstk"), b(FRAME), parameter(0x1090)];
        draw.extend([b(VIEW), with32(&[0x41, 0x83, 0xBC, 0x24], 0x8D0, &[2])]); // cmp dword [r12+8D0h],2
        draw.extend([of_view(0x4D, 0xAC, 0x920), of_view(0x49, 0x9C, 0x928), of_view(0x49, 0xBC, 0x2660), b(ITS), Call("address"), Call("bounds")]);
        draw.extend(name(0x10, banner, BANNER.len(), "make_banner", NO_LISTENER));
        // The other name is written right before the call.
        draw.push(Call("make_picture"));
        draw.extend(key(0x40, picture, PICTURE.len()));
        draw.extend([b(PART), b(LISTENER), Call("host"), b(RET)]);
        i.func("draw", draw);

        let of_window = |op: &[u8], at: u32| with32(op, at, &[]);
        i.func(
            "hovered",
            vec![
                of_window(&[0x4C, 0x8B, 0x82], 0x4328), // mov r8,[rdx+4328h]
                of_window(&[0x48, 0x8B, 0x82], 0x4330),
                of_window(&[0x4C, 0x8B, 0x8A], 0x42E8),
                of_window(&[0x4C, 0x8B, 0x82], 0x42F0),
                of_window(&[0x4C, 0x8D, 0x8A], 0x42E8), // lea r9,[rdx+42E8h]
                b(RET),
            ],
        );
        i.func("find", vec![
            b(&[0x48, 0x89, 0xD7]),                   // mov rdi,rdx
            of_window(&[0x48, 0x8B, 0xB2], 0xB20),    // mov rsi,[rdx+0B20h]
            of_window(&[0x48, 0x8B, 0x97], 0xB20),    // mov rdx,[rdi+0B20h]
            of_window(&[0x48, 0x8B, 0x87], 0xB18),    // mov rax,[rdi+0B18h]
            b(&[0x4B, 0x8D, 0x34, 0x7F]),             // lea rsi,[r15+r15*2]
            b(&[0x48, 0xC1, 0xE6, 4]),                // shl rsi,4
            b(&[0x48, 0x8D, 0x14, 0x30, 0x48, 0x83, 0xC2, 8]), // lea rdx,[rax+rsi]; add rdx,8
            Call("bounds"),
            b(RET),
        ]);
        i.func("is_at", within(vec![b(&[0x49, 0x8D, 0x51, 0x40]), Call("find")])); // lea rdx,[r9+40h]
        i.func("text", vec![Lea(Reg::Rdx, selectable), Call("is_at"), Call("bounds"), b(RET)]);
        i
    }

    type Found = (BTreeMap<&'static str, Pick>, BTreeMap<String, u32>);

    fn run(change: impl Fn(&mut Image)) -> (Found, HashMap<&'static str, u32>) {
        let mut i = image();
        change(&mut i);
        i.ask(|cx, rvas| {
            let refs = StringRefs::collect(cx.pe, &AREA.strings.iter().copied().collect());
            let mut out = Picks::default();
            for (role, name) in [("kit.cursor_pointer", "cursor"), ("kit.on_click", "on_click"), ("lens.hovered", "hovered")] {
                out.functions.insert(role, Ok(rvas[name]));
            }
            find(&Ctx { refs: &refs, ..*cx }, &mut out);
            let found = ROLES.iter().map(|&r| (r, out.functions[r])).collect();
            ((found, out.constants.clone()), rvas.clone())
        })
    }

    fn refused(what: &str, roles: &[&str], with: Status, change: impl Fn(&mut Image)) {
        let ((found, _), _) = run(change);
        for role in ROLES {
            let want = if roles.contains(role) { Err(with) } else { found[role].and(Ok(0)) };
            assert_eq!(found[role].map(|_| 0), want, "{what}: {role}");
            assert_eq!(found[role].is_err(), roles.contains(role), "{what}: {role}");
        }
    }

    #[test]
    fn finds_all() {
        let ((found, constants), rvas) = run(|_| {});
        for (role, name) in ROLES.iter().zip(["draw", "address", "host", "click"]) {
            assert_eq!(found[role], Ok(rvas[name]), "{role}");
        }
        assert_eq!(constants, EXPECTED.constants.iter().map(|&(name, at)| (name.to_string(), at)).collect());
    }

    #[test]
    fn the_profile_is_drawn_with_five_parameters() {
        refused("six", ROLES, Missing, |i| i.ops("draw").insert(4, parameter(0x1098)));
        refused("four", ROLES, Missing, |i| i.replace("draw", parameter(0x1090), b(&[0x90])));
        refused("two draw it", ROLES, Ambiguous, |i| {
            let same = i.ops("draw").clone();
            i.func("draw2", same);
        });
    }

    #[test]
    fn an_address_is_made_from_six_parameters() {
        let role = &[ROLES[1]];
        refused("five", role, Missing, |i| i.replace("address", b(SIXTH), b(&[0x90])));
        refused("not asked", role, Missing, |i| i.retarget("draw", 1, "bounds"));
        refused("two are asked", role, Ambiguous, |i| i.retarget("draw", 2, "servers"));
    }

    #[test]
    fn a_banner_is_put_on_the_page_like_the_picture_but_without_a_listener() {
        let role = &[ROLES[2]];
        refused("a listener", role, Missing, |i| i.replace("draw", b(NO_LISTENER), b(LISTENER)));
        refused("another function", role, Missing, |i| i.retarget("draw", 4, "bounds"));
        refused("no fifth parameter", role, Missing, |i| i.replace("host", b(FIFTH), b(&[0x90])));
        refused("another kind of name", role, Missing, |i| i.replace("draw", b(&[0xC6, 0x45, 0x10, 2]), b(&[0xC6, 0x45, 0x10, 3])));
        refused("another length", role, Missing, |i| i.replace("draw", b(&[0x48, 0xC7, 0x45, 0x28, 0x13, 0, 0, 0]), b(&[0x48, 0xC7, 0x45, 0x28, 0x12, 0, 0, 0])));
    }

    #[test]
    fn a_click_is_set_like_the_kits() {
        let role = &[ROLES[3]];
        refused("other fields", role, Missing, |i| i.replace("click", field(0x98, 0x81), field(0xA8, 0x81)));
        refused("without a hand", role, Missing, |i| i.retarget("make_picture", 0, "bounds"));
    }

    #[test]
    fn boxes_and_hits_are_where_they_are_read() {
        let constants = |change: fn(&mut Image)| run(change).0 .1.into_keys().filter(|k| [HITS, BOXES].contains(&&k[..])).collect::<Vec<_>>();
        assert_eq!(constants(|i| i.replace("hovered", with32(&[0x48, 0x8B, 0x82], 0x4330, &[]), b(&[0x90]))), [BOXES]);
        assert_eq!(constants(|i| i.replace("find", b(&[0x48, 0xC1, 0xE6, 4]), b(&[0x48, 0xC1, 0xE6, 3]))), [HITS]);
        assert_eq!(constants(|i| i.replace("find", with32(&[0x48, 0x8B, 0x97], 0xB20, &[]), b(&[0x90]))), [HITS], "how many there are");
        assert_eq!(constants(|i| i.replace("is_at", b(&[0x49, 0x8D, 0x51, 0x40]), b(&[0x49, 0x8D, 0x50, 0x40]))), [HITS]);
    }

    #[test]
    fn the_person_and_the_profile_are_where_the_banner_is_read() {
        let missing = |change: fn(&mut Image)| {
            let found = run(change).0 .1;
            EXPECTED.constants.iter().map(|c| c.0).filter(|c| !found.contains_key(*c)).collect::<Vec<_>>()
        };
        assert_eq!(missing(|i| i.replace("draw", b(ITS), b(&[0x49, 0x89, 0xF0]))), [PERSON]);
        assert_eq!(missing(|i| i.replace("draw", of_view(0x49, 0x9C, 0x928), b(&[0x90]))), [PROFILE, HASH]);
        assert_eq!(missing(|i| i.replace("draw", with32(&[0x41, 0x83, 0xBC, 0x24], 0x8D0, &[2]), with32(&[0x41, 0x83, 0xBC, 0x24], 0x8D0, &[3]))), [PROFILE, HASH]);
    }
}

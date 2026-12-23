//! The title bar above a settings page (`settings.header`).
//!
//! While a Ruscord page is open, the hook hands Discord a copy of the "crumbs"
//! with three fields changed. So the rule checks what the title bar and the
//! function that draws the crumbs do with exactly those three values.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Mnemonic, OpKind};

use super::code::{last_write, Code};
use super::signature::{Base, Flow};
use super::{only, Ctx, Pick, Picks};
use crate::report::Status;

const HEADER_ID: &str = "us-content-header";
const TITLE_ID: &str = "settings-page-title";
const CRUMBS_ID: &str = "crumbs-left";

pub(super) const STRINGS: &[&str] = &[HEADER_ID, TITLE_ID, CRUMBS_ID];

/// Both functions take the crumbs and the theme.
const PARAMS: usize = 2;
const CRUMBS: Base = Base::Param(0);
/// How many bytes of the crumbs the hook copies.
const CRUMBS_SIZE: i64 = 0x78;

/// A field the hook changes: offset, size, and how many bytes from its start
/// have a value Discord compares with.
struct Field {
    offset: i64,
    size: i64,
    tag_size: i64,
    tag: u64,
}

const NO_PARENT: Field = Field { offset: 0x00, size: 8, tag_size: 8, tag: u64::MAX };
/// A string: the tag of a `&'static str`, which nobody has to free.
const TITLE: Field = Field { offset: 0x40, size: 0x18, tag_size: 1, tag: 0x18 };
/// What Discord compares a string's tag with: only an `Arc<str>` is cloned.
const TAG_ARC: u64 = 0x19;
const NO_GROUP: Field = Field { offset: 0x60, size: 1, tag_size: 1, tag: 0xFF };
const CHANGED: [Field; 3] = [NO_PARENT, TITLE, NO_GROUP];

pub(super) fn find(cx: &Ctx, out: &mut Picks) {
    out.functions.insert("settings.header", header(cx));
}

fn header(cx: &Ctx) -> Pick {
    let mut headers = cx.functions_using(HEADER_ID);
    let titles: Vec<u32> = cx.functions_using(TITLE_ID).iter().map(|c| c.begin).collect();
    headers.retain(|c| titles.contains(&c.begin));
    let header = only(headers)?;
    let crumbs = only(cx.functions_using(CRUMBS_ID))?;

    let fits = || {
        let (outer, inner) = (Use::of(cx, &header)?, Use::of(cx, &crumbs)?);
        let compares = |u: &Use, f: &Field, value: u64| u.compared.contains(&(f.offset, f.tag_size, value));
        let ok = header.has_movable_prologue()
            && compares(&outer, &NO_GROUP, NO_GROUP.tag)
            && compares(&outer, &TITLE, TAG_ARC)
            && compares(&inner, &NO_PARENT, NO_PARENT.tag)
            && compares(&inner, &NO_GROUP, NO_GROUP.tag)
            && compares(&inner, &TITLE, TAG_ARC)
            // Only the title bar passes the crumbs on, and only to that function.
            && outer.hands_out.iter().eq([&(Some(crumbs.begin), 0, 0)])
            && inner.hands_out.is_empty();
        ok.then_some(header.begin)
    };
    fits().ok_or(Status::Missing)
}

/// What a function does with the crumbs, its first parameter.
struct Use {
    /// Every comparison of a field with a constant: offset, size, value.
    compared: BTreeSet<(i64, i64, u64)>,
    /// Who gets a pointer into the crumbs that have Ruscord's values.
    hands_out: BTreeSet<(Option<u32>, usize, i64)>,
}

impl Use {
    /// `None` if the function does more than read them.
    fn of(cx: &Ctx, code: &Code) -> Option<Use> {
        let inside = |flow: &Flow, fields: &[(i64, i64)]| {
            let mut reads = flow.reads.iter().filter(|r| r.0 == CRUMBS);
            reads.all(|&(_, at, size)| fields.iter().any(|&(start, len)| start <= at && at + size <= start + len))
        };
        let any = Flow::of(code)?;
        if !any.takes(cx, PARAMS) || !inside(&any, &[(0, CRUMBS_SIZE)]) {
            return None;
        }

        let comparisons: Vec<_> = (0..code.ins.len()).filter_map(|at| Comparison::read(code, &any, at)).collect();
        let taken: BTreeMap<usize, bool> = comparisons.iter().filter_map(|c| c.decides(code)).collect();
        let ours = Flow::of_known(code, &taken)?;
        // With these values it looks at nothing but the changed fields, so
        // there is nothing of Discord's in the copy that it could free.
        let borrows = ours.writes.is_empty()
            && ours.kept.iter().all(|p| p.0 != CRUMBS)
            && inside(&ours, &CHANGED.map(|f| (f.offset, f.size)));
        borrows.then(|| Use {
            compared: comparisons.iter().map(|c| c.what).collect(),
            hands_out: ours.hands_out(cx, CRUMBS),
        })
    }
}

/// A `cmp` of a field of the crumbs with a constant.
struct Comparison {
    /// Index of the instruction that reads the field, and of the `cmp`.
    from: usize,
    at: usize,
    what: (i64, i64, u64),
}

impl Comparison {
    fn read(code: &Code, flow: &Flow, at: usize) -> Option<Comparison> {
        let cmp = code.ins.get(at).filter(|i| i.mnemonic() == Mnemonic::Cmp)?;
        let from = if cmp.op0_kind() == OpKind::Register {
            // The register must hold the field alone, loaded some time before.
            let load = last_write(&code.ins[..at], cmp.op0_register())?;
            let whole = load.mnemonic() == Mnemonic::Mov && load.op0_register() == cmp.op0_register();
            code.index_of(load.ip() as u32).filter(|_| whole)?
        } else {
            at
        };
        let &(_, offset, size) = flow.places.get(&code.ins[from].ip()).filter(|p| p.0 == CRUMBS)?;
        let mask = u64::MAX.checked_shr(64 - 8 * u32::try_from(size).ok()?)?;
        Some(Comparison { from, at, what: (offset, size, cmp.try_immediate(1).ok()? & mask) })
    }

    /// The branch right behind it and whether that is taken with the hook's
    /// values, if nothing else leads there.
    fn decides(&self, code: &Code) -> Option<(usize, bool)> {
        let (offset, size, value) = self.what;
        let field = CHANGED.iter().find(|f| (f.offset, f.tag_size) == (offset, size))?;
        let branch = code.ins.get(self.at + 1)?;
        let equal = field.tag == value;
        let taken = match branch.mnemonic() {
            Mnemonic::Je => equal,
            Mnemonic::Jne => !equal,
            _ => return None,
        };
        let between = code.ins[self.from].next_ip()..branch.next_ip();
        (!code.jumps_into(&between)).then_some((self.at + 1, taken))
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{b, size, Image, Op, Reg, Run};
    use super::{CRUMBS_ID, HEADER_ID, TITLE_ID};
    use crate::report::Status::{self, Ambiguous, Found, Missing};
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const ROLE: &str = "settings.header";

    /// `code`, with a jump over nothing where the title is an `Arc<str>`:
    /// `compare`, `je clone`, the copy, `rest`, and the clone behind the end.
    fn with_title(compare: &[u8], rest: Vec<Op>) -> Vec<Op> {
        let copy = b(&[0x48, 0x8B, 0x42, 0x10, 0x0F, 0x10, 0x02]); // mov rax,[rdx+10h]; movups xmm0,[rdx]
        let clone = [b(&[0x48, 0x8D, 0x4C, 0x24, 0x20]), Call("clone")]; // lea rcx,[rsp+20h]
        let skip = copy.size() + size(&rest);
        let back = size(&rest) + size(&clone) + 2;
        [vec![b(compare), b(&[0x74, skip as u8]), copy], rest, clone.to_vec(), vec![b(&[0xEB, 0u8.wrapping_sub(back as u8)])]].concat()
    }

    /// push rbx, rsi, rdi; sub rsp,50h; mov rsi,rdx; mov rdi,rcx
    const ENTER: &[u8] = &[0x53, 0x56, 0x57, 0x48, 0x83, 0xEC, 0x50, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCF];
    const LOAD_GROUP: &[u8] = &[0x8A, 0x59, 0x60]; // mov bl,[rcx+60h]
    const HAS_GROUP: &[u8] = &[0x80, 0xFB, 0xFF, 0x0F, 0x94, 0xC0]; // cmp bl,0FFh; sete al
    const LEAVE: &[u8] = &[0x48, 0x83, 0xC4, 0x50, 0x5F, 0x5E, 0x5B, 0xC3];
    /// lea rdx,[r+40h]; cmp byte [r+40h],19h, for rdi and rbx
    const TITLE: &[u8] = &[0x48, 0x8D, 0x57, 0x40, 0x80, 0x7F, 0x40, 0x19];
    const VISIBLE_TITLE: &[u8] = &[0x48, 0x8D, 0x53, 0x40, 0x80, 0x7B, 0x40, 0x19];
    const TO_CRUMBS: &[u8] = &[0x48, 0x89, 0xF9, 0x48, 0x89, 0xF2]; // mov rcx,rdi; mov rdx,rsi

    /// push rbx, rsi, rdi; sub rsp,50h; mov rsi,rdx; mov rbx,rcx
    const ENTER_CRUMBS: &[u8] = &[0x53, 0x56, 0x57, 0x48, 0x83, 0xEC, 0x50, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCB];
    const NO_PARENT: &[u8] = &[0x48, 0x83, 0x3B, 0xFF, 0x74, 11]; // cmp qword [rbx],-1; je over the call
    const TO_PARENT: &[u8] = &[0x48, 0x89, 0xD9, 0x48, 0x89, 0xF2]; // mov rcx,rbx; mov rdx,rsi
    const NO_GROUP: &[u8] = &[0x8A, 0x43, 0x60, 0x3C, 0xFF, 0x74, 11]; // mov al,[rbx+60h]; cmp al,0FFh; je over it
    const GROUP: &[u8] = &[0x8A, 0x4B, 0x58, 0x48, 0x8B, 0x43, 0x70, 0x48, 0x8B, 0x53, 0x68]; // reads +58h, +70h, +68h

    fn image() -> Image {
        let mut i = Image::default();
        let (header, title, crumbs) = (i.string(HEADER_ID), i.string(TITLE_ID), i.string(CRUMBS_ID));
        i.func("other", vec![b(RET)]);
        i.func("clone", vec![b(&[0x48, 0x8B, 0x02, 0xC3])]); // mov rax,[rdx]
        i.func("parent", vec![b(&[0x48, 0x8B, 0x01, 0xC3])]); // mov rax,[rcx]
        i.func("title_too", vec![Lea(Reg::Rdx, title), b(RET)]);
        let start = vec![
            b(ENTER),
            b(LOAD_GROUP),
            b(&[0x48, 0xC7, 0x44, 0x24, 0x48, 0xFE, 0xFF, 0xFF, 0xFF, 0x0F, 0x1F, 0x80, 0, 0, 0, 0]), // [rsp+48h]=-2; nop
            Call("other"),
            Lea(Reg::Rdx, title),
            Lea(Reg::Rdx, header),
            Call("other"),
        ];
        let rest = vec![b(HAS_GROUP), b(TO_CRUMBS), Call("crumbs"), b(LEAVE)];
        i.func("header", [start, with_title(TITLE, rest)].concat());

        let start = vec![b(ENTER_CRUMBS), Call("other"), Lea(Reg::Rdx, crumbs), Call("other")];
        let theme = b(&[0x8B, 0x06]); // mov eax,[rsi]
        let rest = vec![b(NO_PARENT), b(TO_PARENT), Call("parent"), b(NO_GROUP), b(GROUP), theme, b(LEAVE)];
        i.func("crumbs", [start, with_title(VISIBLE_TITLE, rest)].concat());
        i
    }

    fn after(change: impl Fn(&mut Image)) -> Status {
        let mut i = image();
        change(&mut i);
        let r: Run = i.locate();
        r.status(ROLE)
    }

    /// Puts `bytes` in place of `old`, padded with `nop`s to the same length.
    fn swap(i: &mut Image, name: &str, old: &[u8], bytes: &[u8]) {
        let mut new = bytes.to_vec();
        new.resize(old.len(), 0x90);
        i.replace(name, b(old), b(&new));
    }

    #[test]
    fn finds_the_header() {
        image().locate().assert_at(ROLE, "header");
    }

    #[test]
    fn needs_its_strings_and_the_crumbs() {
        assert_eq!(after(|i| i.remove_call("header", "crumbs")), Missing);
        let title = image().ops("header")[4].clone();
        assert_eq!(after(|i| i.replace("header", title.clone(), b(&[0x90; 7]))), Missing);
        for name in ["header", "crumbs"] {
            let copy = |i: &mut Image| {
                let ops = i.ops(name).clone();
                i.func("copy", ops);
            };
            assert_eq!(after(copy), Ambiguous, "{name}");
        }
    }

    #[test]
    fn both_need_exactly_two_parameters() {
        // mov r8 into the frame, in place of the `nop` or of `mov eax,[rsi]`
        assert_eq!(after(|i| i.ops("header").insert(3, b(&[0x4C, 0x89, 0xC3]))), Missing); // mov rbx,r8
        assert_eq!(after(|i| i.ops("crumbs").insert(1, b(&[0x4C, 0x89, 0xC7]))), Missing); // mov rdi,r8
        assert_eq!(after(|i| i.ops("header").insert(3, b(&[0x48, 0x8B, 0x84, 0x24, 0x90, 0, 0, 0]))), Missing); // 5th
    }

    #[test]
    fn crumbs_are_only_borrowed() {
        for (what, name, bytes) in [
            ("written", "header", &[0xC6, 0x41, 0x40, 0][..]),                         // mov byte [rcx+40h],0
            ("written", "crumbs", &[0xC6, 0x41, 0x40, 0]),
            ("counted down", "crumbs", &[0x48, 0x8B, 0x41, 0x48, 0x48, 0xFF, 0x08]),   // mov rax,[rcx+48h]; dec qword [rax]
            ("read behind", "header", &[0x8A, 0x41, 0x78]),                            // mov al,[rcx+78h]
            ("read across the end", "crumbs", &[0x48, 0x8B, 0x41, 0x74]),              // mov rax,[rcx+74h]
            ("read elsewhere", "crumbs", &[0x48, 0x8B, 0x41, 0x68]),                   // mov rax,[rcx+68h]
            ("kept", "header", &[0x48, 0x89, 0x4C, 0x24, 0x40]),                       // mov [rsp+40h],rcx
            ("kept in a sum", "crumbs", &[0x48, 0x8D, 0x04, 0x11]),                    // lea rax,[rcx+rdx]
        ] {
            assert_eq!(after(|i| i.ops(name).insert(1, b(bytes))), Missing, "{what} in {name}");
        }
        for name in ["header", "crumbs"] {
            for to in ["parent", "relay"] {
                // rcx is still the crumbs at the first call.
                let first = |i: &mut Image| {
                    i.func("relay", vec![Call("parent"), b(RET)]);
                    i.retarget(name, 0, to);
                };
                assert_eq!(after(first), Missing, "given to {to} in {name}");
            }
        }
    }

    #[test]
    fn the_changed_fields_mean_none() {
        for (what, name, old, new) in [
            ("another group tag", "header", HAS_GROUP, &[0x80, 0xFB, 0xFE, 0x0F, 0x94, 0xC0][..]),
            ("group not checked", "header", HAS_GROUP, &[]),
            ("group elsewhere", "header", LOAD_GROUP, &[0x8A, 0x59, 0x61]),
            ("title elsewhere", "header", TITLE, &[0x48, 0x8D, 0x57, 0x48, 0x80, 0x7F, 0x48, 0x19]),
            ("another heap tag", "header", TITLE, &[0x48, 0x8D, 0x57, 0x40, 0x80, 0x7F, 0x40, 0x18]),
            ("title elsewhere", "crumbs", VISIBLE_TITLE, &[0x48, 0x8D, 0x53, 0x48, 0x80, 0x7B, 0x48, 0x19]),
            ("another parent value", "crumbs", NO_PARENT, &[0x48, 0x83, 0x3B, 0xFE, 0x74, 11]),
            ("parent the other way", "crumbs", NO_PARENT, &[0x48, 0x83, 0x3B, 0xFF, 0x75, 11]),
            ("parent not checked", "crumbs", NO_PARENT, &[]),
            ("another group tag", "crumbs", NO_GROUP, &[0x8A, 0x43, 0x60, 0x3C, 0xFE, 0x74, 11]),
            ("group not checked", "crumbs", NO_GROUP, &[]),
            ("group changed first", "crumbs", NO_GROUP, &[0x02, 0x43, 0x60, 0x3C, 0xFF, 0x74, 11]), // add al,[rbx+60h]
            ("title ignored", "header", TITLE, &[]),
            ("title ignored", "crumbs", VISIBLE_TITLE, &[]),
            // Not reached with Ruscord's values, but the struct is not the known one.
            ("larger", "crumbs", GROUP, &[0x48, 0x8B, 0x43, 0x78]), // mov rax,[rbx+78h]
        ] {
            assert_eq!(after(|i| swap(i, name, old, new)), Missing, "{what} in {name}");
        }
        assert_eq!(after(|i| i.replace("header", b(TO_CRUMBS), b(&[0x48, 0x8D, 0x4F, 8, 0x90, 0x90]))), Missing); // lea rcx,[rdi+8]
    }

    #[test]
    fn a_field_nobody_looks_at_is_not_the_known_one() {
        assert_eq!(
            after(|i| {
                swap(i, "crumbs", NO_PARENT, &[]);
                swap(i, "crumbs", TO_PARENT, &[]);
                i.replace("crumbs", Call("parent"), b(&[0x90; 5]));
            }),
            Missing
        );
        assert_eq!(
            after(|i| {
                swap(i, "crumbs", NO_GROUP, &[]);
                swap(i, "crumbs", GROUP, &[]);
            }),
            Missing
        );
    }

    #[test]
    fn a_jump_past_a_check_makes_it_worthless() {
        // From the start of the crumbs into the middle of the parent check, to
        // its `je`: jmp over everything up to there.
        let mut i = image();
        let at = i.ops("crumbs").iter().position(|o| *o == b(NO_PARENT)).unwrap();
        let skipped = size(&i.ops("crumbs")[1..at]) + 4;
        i.ops("crumbs").insert(1, b(&[0x74, skipped as u8])); // je
        assert_eq!(i.locate().status(ROLE), Missing);
    }

    #[test]
    fn the_hooked_bytes_can_be_moved() {
        let text = image().string("text");
        assert_eq!(after(|i| i.ops("header").insert(1, Lea(Reg::Rax, text))), Missing);
        assert_eq!(after(|_| {}), Found);
    }
}

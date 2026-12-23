//! Finds the Discord functions Ruscord calls or hooks, by what they do and how
//! they relate to each other, never by address. A function that is not proven
//! to be the right one is reported as missing or ambiguous.
//!
//! Each rule file finds one family. To add one: a module with `STRINGS`,
//! `find` and `finish` like `sidebar` (or only `find`, like `analytics`), its
//! roles in `COMMON`, and its lines in `strings` and `locate_with`. What only
//! plugins need goes into an area of `plugins` instead.

mod analytics;
mod code;
mod controls;
#[cfg(test)]
mod fixture;
mod header;
mod icons;
mod kit;
mod pages;
mod plugins;
mod sidebar;
mod signature;

#[cfg(any(test, feature = "test-support"))]
pub use plugins::{Expected, EXPECTED};

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Instruction, Mnemonic, Register};
use serde::{Deserialize, Serialize};

use crate::disasm::call_sites;
use crate::pdata::Pdata;
use crate::pe::PeImage;
use crate::report::Status;
use crate::xref::StringRefs;
use code::{last_write, lea_target, sets, stacks, store, Code};

/// Every function Ruscord looks for, in report order.
pub const ROLES: &[&str] = &plugins::roles_after::<{ COMMON.len() + plugins::ROLE_COUNT }>(COMMON);

/// Those of the settings and of NoTrack. Everything else is
/// with its area in `plugins`.
const COMMON: &[&str] = &[
    "settings.categories",
    "list.grow",
    "settings.placeholder",
    "kit.new",
    "kit.id",
    "kit.flex",
    "kit.flex_col",
    "kit.px",
    "kit.gap",
    "kit.role",
    "kit.attr",
    "kit.text_style",
    "kit.text_color",
    "kit.text",
    "kit.child",
    "kit.items_start",
    "kit.justify_center",
    "kit.justify_between",
    "kit.min_w_0",
    "kit.flex_none",
    "kit.flex_1",
    "kit.padding",
    "kit.rounded",
    "kit.border_width",
    "kit.min_height",
    "kit.line_clamp",
    "kit.ellipsis",
    "settings.page_view",
    "settings.set_page",
    "app.notify",
    "kit.page_frame",
    "settings.row_click",
    "kit.switch_row",
    "settings.message",
    "kit.on_click",
    "kit.cursor_pointer",
    "kit.opacity",
    "analytics.enqueue",
    "settings.header",
];

/// Bytes recorded from the start of each function, for the check before hooking.
const PROLOGUE_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionReport {
    pub name: String,
    pub status: Status,
    /// `rva`, `size` and `prologue` are filled only when `status` is `Found`.
    pub rva: Option<u32>,
    /// `None` for a leaf function, which has no `.pdata` entry.
    pub size: Option<u32>,
    pub prologue: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Located {
    /// One entry per role, in `ROLES` order.
    pub functions: Vec<FunctionReport>,
    /// Struct offsets read from Discord's code; absent if not established.
    pub constants: BTreeMap<String, u32>,
}

/// Finds every role in one image.
pub fn locate(pe: &PeImage, pdata: &Pdata) -> Located {
    locate_with(pe, pdata, &StringRefs::collect(pe, &strings()))
}

/// The strings the rules start from.
pub(crate) fn strings() -> BTreeSet<&'static str> {
    [sidebar::STRINGS, kit::STRINGS, pages::STRINGS, controls::STRINGS, analytics::STRINGS, header::STRINGS].concat().into_iter().chain(plugins::strings()).collect()
}

/// `locate` with the string scan already done; `refs` must cover `strings()`.
pub(crate) fn locate_with(pe: &PeImage, pdata: &Pdata, refs: &StringRefs) -> Located {
    let cx = Ctx { pe, pdata, refs };
    let sidebar = sidebar::find(&cx);
    let kit = kit::find(&cx);
    let pages = pages::find(&cx, kit.placeholder(), sidebar.row_vtables.clone());
    let controls = controls::find(&cx, kit.style());
    let plugins = plugins::find(&cx);
    // All need callers from the whole of `.text`, which is read once for everyone.
    let mut wanted = pages.callers_of();
    wanted.extend(sidebar.callers_of());
    wanted.extend(kit.callers_of());
    wanted.extend(controls.callers_of());
    wanted.extend(plugins.callers_of());
    let sites = call_sites(pe, &wanted);
    let logout_icon = sidebar.logout_icon;
    let mut out = Picks::default();
    sidebar.finish(&cx, &sites, &mut out);
    kit.finish(&cx, &sites, &mut out);
    pages.finish(&cx, &sites, &mut out);
    // Last: it builds on what the kit found.
    controls.finish(&cx, &sites, &mut out);
    analytics::find(&cx, &mut out);
    header::find(&cx, &mut out);
    icons::find(&cx, logout_icon, &mut out);
    plugins.finish(&cx, &sites, &mut out);
    refuse_raw_children(&cx, &mut out);
    Located {
        functions: ROLES.iter().map(|role| cx.report(role, out.functions.get(role))).collect(),
        constants: out.constants,
    }
}

/// The kinds of child an element can have, by number. Discord looks them up in
/// a table without a check.
const CHILD_KINDS: u64 = 0xC;
/// What puts one child into an element is a small function.
const PUTS_CHILD_MAX: u32 = 0x200;

/// Every child in an element starts with the number of its kind. A function
/// that leaves writing it to its caller is refused for every role: with
/// anything else there, for example an element of gpui's, Discord crashes when
/// it draws or copies the element.
fn refuse_raw_children(cx: &Ctx, out: &mut Picks) {
    let code = |pick: &Pick| pick.ok().and_then(|rva| cx.code(rva));
    let push = out.functions.get("kit.child").and_then(code).and_then(|c| Some(c.calls().last()?.target));
    let Some(push) = push else { return };
    let raw = |code: &Code| {
        let calls = code.calls();
        let small = code.ins.last().is_some_and(|i| i.next_ip() < (code.begin + PUTS_CHILD_MAX) as u64);
        let numbered = |index| (0..CHILD_KINDS).any(|kind| stacks(code.args(index), None, 4, kind) || starts_with(code.args(index), kind));
        small && calls.iter().any(|c| c.target == push && !numbered(c.index))
    };
    for pick in out.functions.values_mut() {
        if code(pick).is_some_and(|c| raw(&c)) {
            *pick = Err(Status::Missing);
        }
    }
}

/// Whether the second argument is a place on the stack that starts with `kind`,
/// written through the register that passes it.
fn starts_with(args: &[Instruction], kind: u64) -> bool {
    let place = last_write(args, Register::RDX)
        .filter(|i| i.mnemonic() == Mnemonic::Lea && matches!(i.memory_base(), Register::RBP | Register::RSP));
    place.is_some_and(|place| {
        let written = args.iter().filter_map(store).filter(|s| s.ip > place.ip() && (s.base, s.offset) == (Register::RDX, 0));
        written.last().is_some_and(|s| s.constant() == (0, 4, Some(kind)))
    })
}

/// The one thing that fits, or why there is none (`Missing` or `Ambiguous`).
type Pick<T = u32> = Result<T, Status>;

/// What the rules found. A role nobody filled in is missing.
#[derive(Default)]
struct Picks {
    functions: BTreeMap<&'static str, Pick>,
    constants: BTreeMap<String, u32>,
}

fn only<T>(candidates: impl IntoIterator<Item = T>) -> Pick<T> {
    let mut candidates = candidates.into_iter();
    match (candidates.next(), candidates.next()) {
        (Some(one), None) => Ok(one),
        (None, _) => Err(Status::Missing),
        _ => Err(Status::Ambiguous),
    }
}

/// The image, as the rules see it.
struct Ctx<'a> {
    pe: &'a PeImage<'a>,
    pdata: &'a Pdata,
    refs: &'a StringRefs,
}

impl Ctx<'_> {
    fn code(&self, rva: u32) -> Option<Code> {
        Code::at(self.pe, self.pdata, rva)
    }

    /// Functions that load the address of `text`, in address order.
    fn functions_using(&self, text: &str) -> Vec<Code> {
        let rvas = self.refs.strings(text);
        let hits = self.refs.refs.iter().filter(|(_, target)| rvas.contains(target));
        let begins: BTreeSet<u32> = hits.filter_map(|&(at, _)| Some(self.pdata.containing(at)?.begin)).collect();
        // The reference scan matches bytes; decoding confirms the instruction.
        let loads = |c: &Code| c.ins.iter().filter_map(lea_target).any(|t| rvas.contains(&t));
        begins.into_iter().filter_map(|b| self.code(b)).filter(loads).collect()
    }

    fn bytes(&self, rva: u32, len: usize) -> Option<&[u8]> {
        let off = self.pe.rva_to_off(rva)?;
        self.pe.bytes.get(off..off.checked_add(len)?)
    }

    /// Whether `args` pass `text` as a pointer and a length.
    fn passes_str(&self, args: &[Instruction], ptr: Register, len: Register, text: &str) -> bool {
        sets(args, len, text.len() as u64)
            && last_write(args, ptr).and_then(lea_target).is_some_and(|at| self.bytes(at, text.len()) == Some(text.as_bytes()))
    }

    /// The text of the `&'static str` stored at `rva`.
    fn str_at(&self, rva: u32) -> Option<&[u8]> {
        let len = u64::from_le_bytes(self.bytes(rva.checked_add(8)?, 8)?.try_into().ok()?);
        self.bytes(self.ptr_at(rva)?, len.try_into().ok()?)
    }

    /// The RVA the pointer stored at `rva` goes to.
    fn ptr_at(&self, rva: u32) -> Option<u32> {
        let ptr = u64::from_le_bytes(self.bytes(rva, 8)?.try_into().ok()?);
        ptr.checked_sub(self.pe.image_base)?.try_into().ok()
    }

    /// Where `.rdata` holds a pointer to `rva`, in address order.
    fn pointers_to(&self, rva: u32) -> Vec<u32> {
        let Some(rdata) = self.pe.section(".rdata") else { return Vec::new() };
        let pointer = (self.pe.image_base + rva as u64).to_le_bytes();
        memchr::memmem::find_iter(self.pe.section_bytes(rdata), &pointer)
            .map(|off| rdata.rva + off as u32)
            .filter(|at| at % 8 == 0)
            .collect()
    }

    /// The `sites` that call or jump to `target`, without those that turn out
    /// to be bytes inside another instruction.
    fn real_sites(&self, sites: &[(u32, u32)], target: u32) -> Vec<u32> {
        let real = |at: u32| {
            let Some(func) = self.pdata.containing(at) else { return true };
            self.code(func.begin).is_none_or(|c| c.ins.iter().any(|i| i.ip() == at as u64))
        };
        sites.iter().filter(|&&(at, to)| to == target && real(at)).map(|&(at, _)| at).collect()
    }

    /// The function with the only call to `target`, and the call's index in it.
    fn only_caller(&self, sites: &[(u32, u32)], target: u32) -> Option<(Code, usize)> {
        let [site] = self.real_sites(sites, target)[..] else { return None };
        let caller = self.code(self.pdata.containing(site)?.begin)?;
        let index = caller.ins.iter().position(|i| i.ip() == site as u64)?;
        Some((caller, index))
    }

    fn report(&self, role: &str, pick: Option<&Pick>) -> FunctionReport {
        let (status, rva) = match pick {
            Some(Ok(rva)) => (Status::Found, Some(*rva)),
            Some(Err(status)) => (*status, None),
            None => (Status::Missing, None),
        };
        let start = rva.and_then(|r| self.pe.rva_to_off(r)).map_or(&[][..], |off| &self.pe.bytes[off..]);
        FunctionReport {
            name: role.to_string(),
            status,
            rva,
            size: rva.and_then(|r| self.pdata.containing(r)).map(|f| f.end - f.begin),
            prologue: start[..start.len().min(PROLOGUE_LEN)].to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{b, Op::Call};
    use super::*;

    #[test]
    fn no_role_puts_in_a_child_of_an_unknown_kind() {
        let mut i = kit::tests::image();
        // movups xmm0,[rdx]; movaps [rbp-60h],xmm0
        let copy = b(&[0x0F, 0x10, 0x02, 0x0F, 0x29, 0x45, 0xA0]);
        // mov dword [rbp-60h],kind
        let kind = |kind| b(&[0xC7, 0x45, 0xA0, kind, 0, 0, 0]);
        i.func("raw", vec![Call("deref_mut"), copy, Call("push"), b(&[0xC3])]);
        i.func("icon", vec![Call("deref_mut"), kind(9), Call("push"), b(&[0xC3])]);
        i.func("unknown", vec![Call("deref_mut"), kind(0xC), Call("push"), b(&[0xC3])]);
        // lea rdx,[rbp-58h]; mov dword [rdx],kind; mov [rdx+8],rsi
        let through = |kind| b(&[0x48, 0x8D, 0x55, 0xA8, 0xC7, 0x02, kind, 0, 0, 0, 0x48, 0x89, 0x72, 0x08]);
        i.func("boxed", vec![Call("deref_mut"), through(0), Call("push"), b(&[0xC3])]);
        i.func("odd", vec![Call("deref_mut"), through(0xC), Call("push"), b(&[0xC3])]);
        // Then rdx becomes the caller's: mov rdx,rdi
        i.func("swapped", vec![Call("deref_mut"), through(0), b(&[0x48, 0x89, 0xFA]), Call("push"), b(&[0xC3])]);
        let found = i.ask(|cx, at| {
            let names = ["child", "icon", "raw", "unknown", "gap", "boxed", "odd", "swapped"];
            let roles = ["kit.child", "a.icon", "a.raw", "a.unknown", "kit.gap", "a.boxed", "a.odd", "a.swapped"];
            let mut out = Picks::default();
            out.functions.extend(roles.into_iter().zip(names.map(|n| Ok(at[n]))));
            refuse_raw_children(cx, &mut out);
            roles.map(|r| out.functions[r].is_ok())
        });
        assert_eq!(found, [true, true, false, false, true, true, false, false]);
    }
}

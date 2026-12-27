//! Rules for what single plugins and their shared pieces need, one file per
//! area. They come last and nothing else builds on them.
//!
//! An area's file has `AREA`, and next to it `EXPECTED` for the tests with a
//! real exe. Its line in `areas!` is all it needs outside of that file.

use iced_x86::{FlowControl, Instruction, Mnemonic, Register};

use super::code::{last_write, Call, Code};
use super::signature::passes;
use super::{only, Ctx, Pick, Picks};
use crate::report::Status;

macro_rules! areas {
    ($($area:ident,)*) => {
        $(mod $area;)*
        const AREAS: &[Area] = &[$($area::AREA),*];
        /// What each area expects of the real exe, in the order of the roles.
        #[cfg(any(test, feature = "test-support"))]
        pub const EXPECTED: &[Expected] = &[$($area::EXPECTED),*];
    };
}

// One per line, sorted.
areas! {
    channels,
    chat_pane,
    composer,
    details,
    format_bar,
    friends,
    history,
    lens,
    lists,
    lists_dots,
    lists_heading,
    look,
    media,
    media_menus,
    message_log,
    messages,
    messages_bar,
    messages_keys,
    messages_mention,
    modal,
    music_player,
    names,
    navigation,
    own_icons,
    people,
    presence,
    presence_notice,
    presence_rows,
    rail,
    read_state,
    servers,
    sidebar,
    slider,
    stream_preview,
    title_bar,
    toolbar,
    user_banner,
    user_panel,
    user_panel_activity,
    user_panel_box,
    user_panel_spotify,
    voice,
    voice_boost,
}

/// What one area looks for.
struct Area {
    /// The functions, each as "<area>.<what>", in report order.
    roles: &'static [&'static str],
    /// The strings its rules start from.
    strings: &'static [&'static str],
    /// Discord's icons by name; each found one gives the constant "icon.<name>".
    icons: &'static [&'static str],
    find: Find,
}

enum Find {
    /// Fills in the area's roles and constants.
    Now(fn(&Ctx, &mut Picks)),
    /// For rules that need callers from the whole of `.text`, which is read
    /// once for everyone.
    Callers(fn(&Ctx) -> Box<dyn Finish>),
}

/// The second half of such a rule.
trait Finish {
    /// The functions whose callers it wants.
    fn callers_of(&self) -> Vec<u32>;
    /// `sites`: every call to what anyone wanted, as (where, target).
    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks);
}

/// What the tests must find in 2.0.101989, from reading its disassembly.
#[cfg(any(test, feature = "test-support"))]
pub struct Expected {
    /// Every role of the area, in the same order, and where it is.
    pub functions: &'static [(&'static str, u32)],
    /// Those of them without a `.pdata` entry.
    pub leaves: &'static [&'static str],
    /// Its constants, icons included. Another area may have the same icon.
    pub constants: &'static [(&'static str, u32)],
    /// The roles that are hooked once every plugin and shared piece runs.
    pub hooked: &'static [&'static str],
}

/// How many roles all areas have.
pub(super) const ROLE_COUNT: usize = {
    let (mut count, mut area) = (0, 0);
    while area < AREAS.len() {
        count += AREAS[area].roles.len();
        area += 1;
    }
    count
};

/// The `common` roles, then those of the areas.
pub(super) const fn roles_after<const N: usize>(common: &[&'static str]) -> [&'static str; N] {
    assert!(N == common.len() + ROLE_COUNT);
    let mut all = [""; N];
    let mut n = 0;
    while n < common.len() {
        all[n] = common[n];
        n += 1;
    }
    let mut area = 0;
    while area < AREAS.len() {
        let mut role = 0;
        while role < AREAS[area].roles.len() {
            all[n] = AREAS[area].roles[role];
            n += 1;
            role += 1;
        }
        area += 1;
    }
    all
}

pub(super) fn strings() -> impl Iterator<Item = &'static str> {
    AREAS.iter().flat_map(|a| a.strings).copied()
}

pub(super) fn icons() -> impl Iterator<Item = &'static str> {
    AREAS.iter().flat_map(|a| a.icons).copied()
}

/// The areas that wait for callers.
pub(super) struct Found(Vec<Box<dyn Finish>>);

pub(super) fn find(cx: &Ctx) -> Found {
    let waiting = AREAS.iter().filter_map(|a| match a.find {
        Find::Callers(find) => Some(find(cx)),
        Find::Now(_) => None,
    });
    Found(waiting.collect())
}

impl Found {
    pub fn callers_of(&self) -> Vec<u32> {
        self.0.iter().flat_map(|f| f.callers_of()).collect()
    }

    pub fn finish(self, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        for area in AREAS {
            if let Find::Now(find) = area.find {
                find(cx, out);
            }
        }
        for found in self.0 {
            found.finish(cx, sites, out);
        }
    }
}

/// The only function that uses all of `texts`.
fn only_using(cx: &Ctx, texts: &[&str]) -> Pick<Code> {
    let (first, others) = texts.split_first().expect("a text");
    let mut users = cx.functions_using(first);
    for text in others {
        let also: Vec<u32> = cx.functions_using(text).iter().map(|c| c.begin).collect();
        users.retain(|c| also.contains(&c.begin));
    }
    only(users)
}

/// Discord's colours in themes are sorted by name, four bytes each. This is the
/// name of one that `kit` reads the offset of from the code.
const TEXT_STRONG: &str = "text-strong";

/// The offset of a colour in a theme. Discord has tables of the names; one
/// counts if it is sorted up to both and has text-strong at the place that the
/// code uses, and all of them must agree. `name` must be among the area's `strings`.
fn theme_color(cx: &Ctx, out: &Picks, name: &str) -> Option<u32> {
    /// More than the theme has.
    const MAX: u32 = 0x1000;
    let strong = *out.constants.get("theme.text_strong")? / 4;
    let at = |table: u32, n: u32| cx.str_at(table.checked_add(n * 16)?).filter(|name| !name.is_empty());
    let fits = |table: u32, n: u32| {
        at(table, strong) == Some(TEXT_STRONG.as_bytes()) && (0..n.max(strong)).all(|i| at(table, i).is_some_and(|a| at(table, i + 1).is_some_and(|b| a < b)))
    };
    let places = cx.refs.strings(name).iter().flat_map(|&text| cx.pointers_to(text)).filter(|&p| cx.str_at(p) == Some(name.as_bytes()));
    let numbers = places.flat_map(|p| {
        (0..MAX).filter(move |&n| p.checked_sub(n * 16).is_some_and(|table| fits(table, n)))
    });
    only(numbers.collect::<std::collections::BTreeSet<_>>()).ok().map(|n| n * 4)
}

/// All of `roles`, or for each the reason why not.
fn fill<const N: usize>(out: &mut Picks, roles: &[&'static str; N], found: Pick<[u32; N]>) {
    for (i, role) in roles.iter().enumerate() {
        out.functions.insert(role, found.map(|rvas| rvas[i]));
    }
}

/// The place of the only call to `target`, if it hands over exactly `count`
/// parameters: for functions whose own code is too large to tell.
fn only_call(cx: &Ctx, sites: &[(u32, u32)], target: u32, count: usize) -> Pick<(Code, Call)> {
    let at = only(cx.real_sites(sites, target))?;
    let code = cx.pdata.containing(at).and_then(|f| cx.code(f.begin)).ok_or(Status::Missing)?;
    let call = code.calls().into_iter().find(|c| c.target == target).ok_or(Status::Missing)?;
    if passes(code.args(call.index), count) {
        Ok((code, call))
    } else {
        Err(Status::Missing)
    }
}

/// Whether a hook's jump, 14 bytes in whole instructions, has room. For
/// functions with a call soon after that, where the usual check, of more
/// bytes, says no.
fn takes_a_jump(code: &Code) -> bool {
    const JUMP: u64 = 14;
    let mut first = code.ins.iter().take_while(|i| i.ip() < u64::from(code.begin) + JUMP);
    first.all(|i| i.flow_control() == FlowControl::Next && !i.is_ip_rel_memory_operand()) && !code.jumps_into(&code.prologue())
}

/// The stack address `ins` gives `reg`, as a base and an offset.
fn place(ins: &[Instruction], reg: Register) -> Option<(Register, u64)> {
    let lea = last_write(ins, reg).filter(|i| i.mnemonic() == Mnemonic::Lea && i.memory_index() == Register::None)?;
    matches!(lea.memory_base(), Register::RBP | Register::RSP).then(|| (lea.memory_base(), lea.memory_displacement64()))
}

#[cfg(test)]
mod tests {
    use super::super::{COMMON, ROLES};
    use super::*;
    use super::super::fixture::Image;
    use crate::xref::StringRefs;
    use std::collections::BTreeSet;

    #[test]
    fn a_colour_is_found_by_its_name() {
        const NAME: &str = "text-voice-connected";
        let find = |tables: &[&[&str]]| {
            let mut i = Image::default();
            for table in tables {
                i.str_table(16, &table.iter().map(|t| t.to_string()).collect::<Vec<_>>());
            }
            i.ask(|cx, _| {
                let refs = StringRefs::collect(cx.pe, &BTreeSet::from([NAME]));
                let mut out = Picks::default();
                out.constants.insert("theme.text_strong".into(), 8);
                theme_color(&Ctx { refs: &refs, ..*cx }, &out, NAME)
            })
        };
        let theme = ["a", "b", TEXT_STRONG, "text-subtle", NAME, "white"];
        assert_eq!(find(&[&theme]), Some(16));
        assert_eq!(find(&[&theme, &["b", TEXT_STRONG, NAME], &theme]), Some(16), "a smaller table, and a second one that agrees");
        assert_eq!(find(&[&theme, &["a", "b", TEXT_STRONG, NAME]]), None, "two places");
        assert_eq!(find(&[&["a", NAME, TEXT_STRONG]]), None, "not sorted");
        assert_eq!(find(&[&["a", TEXT_STRONG, NAME]]), None, "not the table that the code uses");
        assert_eq!(find(&[&["a", "b", TEXT_STRONG, "text-voice-connected-too"]]), None, "a longer name");
    }

    #[test]
    fn roles_are_the_common_ones_and_then_each_areas() {
        assert_eq!(&ROLES[..COMMON.len()], COMMON);
        let of_areas: Vec<_> = AREAS.iter().flat_map(|a| a.roles).copied().collect();
        assert_eq!(&ROLES[COMMON.len()..], of_areas);
        assert_eq!(ROLES.iter().collect::<BTreeSet<_>>().len(), ROLES.len(), "a role is there twice");
    }

    #[test]
    fn every_area_expects_what_it_looks_for() {
        for (area, expected) in AREAS.iter().zip(EXPECTED) {
            assert_eq!(expected.functions.iter().map(|f| f.0).collect::<Vec<_>>(), area.roles);
            for role in expected.leaves.iter().chain(expected.hooked) {
                assert!(area.roles.contains(role), "{role}");
            }
            for icon in area.icons {
                assert!(expected.constants.iter().any(|c| c.0 == format!("icon.{icon}")), "{icon}");
            }
        }
    }
}

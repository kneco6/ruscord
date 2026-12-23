//! The numbers of the icons Ruscord's sidebar rows use, by their names. Discord
//! does not check a number, so one from another build would read garbage.

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, OpKind};
use memchr::memmem;

use super::code::{lea_target, Code};
use super::{only, Ctx, Picks};

/// Each constant and its icon.
const ICONS: [(&str, &str); 3] = [
    ("icon.PaintPalette", "PaintPalette"),
    ("icon.PuzzlePiece", "PuzzlePiece"),
    ("icon.CircleInformation", "CircleInformation"),
];
/// The icon of the Log Out row, to compare the table with a number in use.
const LOGOUT_ICON: &str = "DoorExit";

/// `icon path(cx: number)`: movzx eax,cx; lea rax,[rax+rax*4]; shl eax,4;
/// lea rcx,[table]; mov rcx,[rax+rcx+10h]; mov rax,[rcx+18h];
/// mov rdx,[rcx+20h]; ret. It shows the layout below. The table's address is
/// between the two parts, relative to the end of the `lea`.
const PATH_START: &[u8] = &[0x0F, 0xB7, 0xC1, 0x48, 0x8D, 0x04, 0x80, 0xC1, 0xE0, 0x04, 0x48, 0x8D, 0x0D];
const PATH_END: &[u8] = &[0x48, 0x8B, 0x4C, 0x08, 0x10, 0x48, 0x8B, 0x41, 0x18, 0x48, 0x8B, 0x51, 0x20, 0xC3];
/// Bytes per entry, which starts with the name; the offset of its pointer to
/// the drawing; the offset of the file name in that.
const ENTRY_SIZE: u32 = 0x50;
const ENTRY_DRAWING: u32 = 0x10;
const DRAWING_PATH: u32 = 0x18;
/// How many icons are plausible. 0xFFFF is "no icon".
const COUNT_MIN: u64 = 100;
const COUNT_MAX: u64 = 0xFFFE;
/// The search by name, which knows how many there are, is compiled next to
/// `icon path`: this many bytes before and after it are searched.
const NEARBY: u32 = 0x1_0000;

/// Adds all of `ICONS` or none of them, and each one of the plugins' that is
/// there. `logout_icon`: the number of the Log Out row.
pub(super) fn find(cx: &Ctx, logout_icon: Option<u16>, out: &mut Picks) {
    let Some(names) = names(cx) else { return };
    let number = |name: &str| names.iter().position(|n| *n == name.as_bytes()).map(|n| n as u32);
    if logout_icon.is_none() || number(LOGOUT_ICON) != logout_icon.map(u32::from) {
        return;
    }
    let numbers: Option<Vec<_>> = ICONS.iter().map(|&(key, name)| Some((key.to_string(), number(name)?))).collect();
    out.constants.extend(numbers.unwrap_or_default());
    out.constants.extend(super::plugins::icons().filter_map(|name| Some((format!("icon.{name}"), number(name)?))));
}

/// `icon path` itself, for whoever draws an icon.
pub(super) fn path(cx: &Ctx) -> Option<u32> {
    path_and_table(cx).map(|(next, _)| next - PATH_START.len() as u32 - 4)
}

/// The end of `icon path`'s `lea`, and the table.
fn path_and_table(cx: &Ctx) -> Option<(u32, u32)> {
    let text = cx.pe.section(".text")?;
    let bytes = cx.pe.section_bytes(text);
    let path = |at: usize| {
        let (disp, end) = bytes.get(at + PATH_START.len()..)?.split_at_checked(4)?;
        let next = text.rva + (at + PATH_START.len() + 4) as u32;
        end.starts_with(PATH_END).then_some((next, next.wrapping_add_signed(i32::from_le_bytes(disp.try_into().ok()?))))
    };
    only(memmem::find_iter(bytes, PATH_START).filter_map(path)).ok()
}

/// The name of every icon, by number.
fn names<'a>(cx: &'a Ctx) -> Option<Vec<&'a [u8]>> {
    let (at, table) = path_and_table(cx)?;

    let count = count(cx, at, table)?;
    let names: Vec<&[u8]> = (0..count).map(|n| name(cx, table, n)).collect::<Option<_>>()?;
    // The name after the last one must not fit in: then the count is right.
    let sorted = names.windows(2).all(|w| w[0] < w[1]);
    let ends = name(cx, table, count).is_none_or(|next| names.last().is_some_and(|last| next <= *last));
    (sorted && ends).then_some(names)
}

/// The number the one other function near `at` that uses the table both starts
/// from and compares with.
fn count(cx: &Ctx, at: u32, table: u32) -> Option<u32> {
    let mut rva = at.saturating_sub(NEARBY);
    let mut users = Vec::new();
    while rva < at + NEARBY {
        match cx.pdata.containing(rva) {
            Some(func) => {
                users.extend(cx.code(func.begin).filter(|c| c.ins.iter().filter_map(lea_target).any(|t| t == table)));
                rva = func.end;
            }
            // Between functions, which start at any address.
            None => rva += 1,
        }
    }
    let user = only(users).ok()?;
    let constants = |wanted: Mnemonic| -> BTreeSet<u64> { numbers(&user, wanted).collect() };
    let both = &constants(Mnemonic::Mov) & &constants(Mnemonic::Cmp);
    only(both).ok().map(|n| n as u32)
}

/// Plausible counts among the constants that `wanted` instructions use with a register.
fn numbers(code: &Code, wanted: Mnemonic) -> impl Iterator<Item = u64> + '_ {
    let uses = code.ins.iter().filter(move |i| i.mnemonic() == wanted && i.op0_kind() == OpKind::Register);
    uses.filter_map(|i| i.try_immediate(1).ok()).filter(|n| (COUNT_MIN..=COUNT_MAX).contains(n))
}

/// The name in entry `n`, if its drawing is the file of that name.
fn name<'a>(cx: &'a Ctx, table: u32, n: u32) -> Option<&'a [u8]> {
    let entry = table.checked_add(n.checked_mul(ENTRY_SIZE)?)?;
    let name = cx.str_at(entry)?;
    let path = cx.str_at(cx.ptr_at(entry.checked_add(ENTRY_DRAWING)?)?.checked_add(DRAWING_PATH)?)?;
    let file = path.strip_prefix(b"icons/")?.strip_suffix(b".svg")?;
    (!name.is_empty() && file == name).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::super::sidebar::tests::image as sidebar_image;
    use super::super::ROLES;
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    const COUNT: usize = 130;

    /// Sorted names, with the four that matter among them.
    fn names() -> Vec<String> {
        let mut names: Vec<String> = ["PaintPalette", "PuzzlePiece", "CircleInformation", "DoorExit"].map(String::from).into();
        names.extend((names.len()..COUNT).map(|n| format!("Icon{n:03}")));
        names.sort();
        names
    }

    fn index(name: &str) -> usize {
        names().iter().position(|n| n == name).unwrap()
    }

    /// movzx eax,cx; lea rax,[rax+rax*4]; shl eax,4
    const INDEX: &[u8] = &[0x0F, 0xB7, 0xC1, 0x48, 0x8D, 0x04, 0x80, 0xC1, 0xE0, 0x04];
    /// mov rcx,[rax+rcx+10h]; mov rax,[rcx+18h]; mov rdx,[rcx+20h]; ret
    const PATH: &[u8] = &[0x48, 0x8B, 0x4C, 0x08, 0x10, 0x48, 0x8B, 0x41, 0x18, 0x48, 0x8B, 0x51, 0x20, 0xC3];

    fn count(first: usize, second: usize) -> Vec<Op> {
        vec![
            with32(&[0x41, 0xBF], first as u32, &[]),        // mov r15d,first
            with32(&[0x49, 0x81, 0xFE], second as u32, &[]), // cmp r14,second
        ]
    }

    /// The sidebar with a Log Out row that has icon `logout`, and a table of
    /// `(name, path)`.
    fn image_with(entries: &[(String, String)], logout: usize) -> Image {
        let mut i = sidebar_image();
        i.ops("host").insert(8, b(&[0x66, 0xC7, 0x44, 0x24, 0x20, logout as u8, 0])); // mov word [rsp+20h],logout
        let mut table = Vec::new();
        for (name, path) in entries {
            let (name_at, path_at) = (i.string(name), i.string(path));
            let variant = i.words(&[0, 0, 0, Image::pointer(path_at), path.len() as u64]);
            table.extend([Image::pointer(name_at), name.len() as u64, Image::pointer(variant)]);
            table.extend([0; 7]);
        }
        let table = i.words(&table);
        i.leaf("icon_path", vec![b(INDEX), Lea(Reg::Rcx, table), b(PATH)]);
        i.func("icon_by_name", [count(COUNT, COUNT), vec![Lea(Reg::Rax, table), b(RET)]].concat());
        i
    }

    fn entries() -> Vec<(String, String)> {
        names().into_iter().map(|n| (n.clone(), format!("icons/{n}.svg"))).collect()
    }

    fn image() -> Image {
        image_with(&entries(), index("DoorExit"))
    }

    fn icons(r: &Run) -> Vec<(&str, u32)> {
        // Whatever happens to the icons, no role is affected but the function
        // that knows their files.
        let without = sidebar_image().locate();
        assert!(ROLES.iter().all(|role| *role == "lists.icon_path" || r.status(role) == without.status(role)));
        r.located.constants.iter().map(|(k, v)| (k.as_str(), *v)).collect()
    }

    #[test]
    fn finds_the_icons_by_name() {
        let want = ["CircleInformation", "PaintPalette", "PuzzlePiece"].map(|n| (format!("icon.{n}"), index(n) as u32));
        let r = image().locate();
        assert_eq!(icons(&r), want.each_ref().map(|(k, v)| (k.as_str(), *v)));
    }

    #[test]
    fn plugin_icons_are_found_one_by_one() {
        let mut e = entries();
        for (old, new) in [("Icon010", "Screen"), ("Icon011", "VrHeadset")] {
            let at = e.iter().position(|e| e.0 == old).unwrap();
            e[at] = (new.into(), format!("icons/{new}.svg"));
        }
        e.sort();
        let at = |name: &str| e.iter().position(|e| e.0 == name).unwrap();
        let r = image_with(&e, at("DoorExit")).locate();
        let want = ["CircleInformation", "PaintPalette", "PuzzlePiece", "Screen", "VrHeadset"];
        let want = want.map(|n| (format!("icon.{n}"), at(n) as u32));
        assert_eq!(icons(&r), want.each_ref().map(|(k, v)| (k.as_str(), *v)));
    }

    fn assert_absent(what: &str, i: &Image) {
        assert_eq!(icons(&i.locate()), [], "{what}");
    }

    #[test]
    fn every_entry_must_be_valid() {
        type Change = fn(&mut Vec<(String, String)>);
        let changes: [(&str, Change); 7] = [
            ("another path", |e| e[50].1 = "icons/Other.svg".into()),
            ("another folder", |e| e[50].1 = format!("image/{}.svg", e[50].0)),
            ("unsorted", |e| e.swap(50, 51)),
            ("twice", |e| e[51] = e[50].clone()),
            ("one missing at the end", |e| _ = e.pop()),
            ("one more than counted", |e| e.push(("Zoom".into(), "icons/Zoom.svg".into()))),
            ("an icon with another name", |e| {
                let at = e.iter().position(|e| e.0 == "PuzzlePiece").unwrap();
                e[at] = ("PuzzlePieces".into(), "icons/PuzzlePieces.svg".into());
            }),
        ];
        for (what, change) in changes {
            let mut e = entries();
            change(&mut e);
            assert_absent(what, &image_with(&e, index("DoorExit")));
        }
    }

    #[test]
    fn log_out_must_have_its_icon() {
        assert_absent("another icon", &image_with(&entries(), index("DoorExit") + 1));
        let mut i = image();
        i.ops("host").remove(8);
        assert_absent("no icon", &i);
        i.ops("host").insert(8, with32(&[0xC7, 0x44, 0x24, 0x20], index("DoorExit") as u32, &[])); // mov dword [rsp+20h],..
        assert_absent("another size", &i);

        let mut e = entries();
        let at = index("DoorExit");
        e[at] = ("DoorExits".into(), "icons/DoorExits.svg".into());
        let mut i = image_with(&e, at);
        assert_absent("no such icon", &i);
        i.ops("host").remove(8);
        assert_absent("neither", &i);
    }

    #[test]
    fn the_count_comes_from_the_code() {
        let table = match image().ops("icon_path")[1] {
            Lea(_, table) => table,
            _ => unreachable!(),
        };
        let load = |numbers: Vec<Op>| [numbers, vec![Lea(Reg::Rax, table), b(RET)]].concat();
        for (what, numbers) in [
            ("too few", count(COUNT - 1, COUNT - 1)),
            ("too many", count(COUNT + 1, COUNT + 1)),
            ("not the same", count(COUNT, COUNT + 1)),
            ("only compared", vec![count(COUNT, COUNT).remove(1)]),
            ("two of them", [count(COUNT, COUNT), count(COUNT + 1, COUNT + 1)].concat()),
        ] {
            let mut i = image();
            i.func("icon_by_name", load(numbers));
            assert_absent(what, &i);
        }
        let mut i = image();
        i.remove("icon_by_name");
        assert_absent("nobody counts", &i);
        let mut i = image();
        i.func("icon_by_name2", load(count(COUNT, COUNT)));
        assert_absent("two that count", &i);
    }

    #[test]
    fn the_table_comes_from_one_function() {
        let mut i = image();
        let ops = i.ops("icon_path").clone();
        i.leaf("icon_path2", ops);
        assert_absent("two of them", &i);
        let mut i = image();
        i.replace("icon_path", b(PATH), b(&[0x48, 0x8B, 0x4C, 0x08, 0x18, 0x48, 0x8B, 0x41, 0x18, 0x48, 0x8B, 0x51, 0x20, 0xC3]));
        assert_absent("another layout", &i);
        // A call before it changes nothing.
        let mut i = image();
        i.func("aaa", vec![Call("icon_path"), b(RET)]);
        assert_eq!(icons(&i.locate()).len(), 3);
    }
}

//! How wide the list of channels is, for CollapsibleUI.
//!
//! Of the functions that know the type of the dragged edge, a small one gives
//! the width of the server list and the channel list together, and one asks it
//! to save the new width. A third function takes the server list's own width
//! off that, which comes from a small function without parameters.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{lea_target, store, Code, Value};
use super::super::signature::takes;
use super::super::{only, Ctx, Pick, Picks};
use super::{takes_a_jump, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::report::Status;

const EDGE: &str = "discord_desktop_workspace::ui::sidebar_resize::SidebarResize";

/// The last two: the edge is grabbed, or moved with a key.
const ROLES: [&str; 5] =
    ["lists.sidebar_width", "lists.sidebar_save", "lists.servers_width", "lists.sidebar_drag", "lists.sidebar_key"];

pub(super) const AREA: Area = Area {
    roles: &ROLES,
    strings: &[EDGE],
    icons: &["ChannelList"],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("lists.sidebar_width", 0x8A76AC3),
        ("lists.sidebar_save", 0x8A76B4E),
        ("lists.servers_width", 0xDAF745D),
        ("lists.sidebar_drag", 0x8995590),
        ("lists.sidebar_key", 0x89953E0),
    ],
    leaves: &[],
    constants: &[("icon.ChannelList", 0x56)],
    hooked: &ROLES,
};

/// The size of the small one is about half of this.
const SMALL: u64 = 0x100;
/// In a closure's vtable: the function that takes its address.
const CALL: u32 = 0x20;
/// What the edge starts with while it is dragged.
const DRAGS: u64 = 1;
/// Where the edge keeps the width.
const WIDTH: u64 = 0x30;

struct Sidebar {
    width: Pick,
    save: Pick,
    drag: Pick,
    key: Pick,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    let users = cx.functions_using(EDGE);
    let width = only(users.iter().filter(|c| is_width(cx, c)).map(|c| c.begin));
    let saves = |c: &&Code| width.is_ok_and(|w| c.calls().iter().any(|call| call.target == w)) && c.has_movable_prologue() && takes(cx, c, 2);
    let save = width.and_then(|_| only(users.iter().filter(saves).map(|c| c.begin)));
    let drag = only(users.iter().filter(|c| takes_a_jump(c) && starts_drag(cx, c)).map(|c| c.begin));
    // Both end with writing the width to the settings.
    let writes = save.ok().and_then(|s| last_call(users.iter().find(|c| c.begin == s)?));
    let moves = |c: &&Code| {
        c.ins.iter().any(loads_width) && writes.is_some() && last_call(c) == writes && c.has_movable_prologue()
    };
    let key = only(users.iter().filter(moves).map(|c| c.begin));
    Box::new(Sidebar { width, save, drag, key })
}

/// The last function it calls before it returns; panics come behind that.
fn last_call(code: &Code) -> Option<u32> {
    let end = code.ins.iter().position(|i| i.mnemonic() == Mnemonic::Ret)?;
    code.calls().iter().rev().find(|c| c.index < end).map(|c| c.target)
}

/// Whether it takes where the pointer is, in xmm1, and hands that to a closure
/// which keeps it with the number of a drag and the width of now. There is a
/// twin that also frees the listener after that, for a listener used once.
fn starts_drag(cx: &Ctx, code: &Code) -> bool {
    let Some(first) = code.calls().first().map(|c| c.index) else { return false };
    let end = code.ins.iter().position(|i| i.mnemonic() == Mnemonic::Ret);
    let twin = code.calls().get(1).is_some_and(|second| end.is_none_or(|end| second.index < end));
    let before = &code.ins[..first];
    let at = before.iter().position(|i| store(i).is_some_and(|s| s.size == 4 && s.value == Value::Reg(Register::XMM1)));
    let given = at.is_some_and(|at| !before[..at].iter().any(|i| i.op0_kind() == OpKind::Register && i.op0_register() == Register::XMM1));
    let begins = |c: &Code| {
        c.ins.iter().any(loads_width) && c.ins.iter().filter_map(store).any(|s| (s.offset, s.size, s.value) == (0, 4, Value::Imm(DRAGS)))
    };
    let closures = before.iter().filter_map(lea_target).filter_map(|vtable| cx.code(cx.ptr_at(vtable.checked_add(CALL)?)?));
    given && !twin && closures.into_iter().any(|c| begins(&c))
}

fn loads_width(ins: &Instruction) -> bool {
    ins.mnemonic() == Mnemonic::Movss && ins.op1_kind() == OpKind::Memory && ins.memory_displacement64() == WIDTH
}

/// Workspace and app; gives a float.
fn is_width(cx: &Ctx, code: &Code) -> bool {
    let small = code.ins.last().is_some_and(|i| i.next_ip() - u64::from(code.begin) < SMALL);
    let loads = code.ins.iter().any(|i| {
        i.mnemonic() == Mnemonic::Movss && i.op0_register() == Register::XMM0 && i.op1_kind() == OpKind::Memory && i.memory_displacement64() == WIDTH
    });
    small && loads && takes_a_jump(code) && takes(cx, code, 2)
}

impl Finish for Sidebar {
    fn callers_of(&self) -> Vec<u32> {
        self.width.into_iter().collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let servers = self.width.and_then(|width| {
            let callers = cx.real_sites(sites, width).into_iter().filter_map(|at| cx.code(cx.pdata.containing(at)?.begin));
            only(callers.filter_map(|c| servers(cx, &c, width)))
        });
        // Without the way back, or if its hidden edge could be dragged, the
        // list must not be hidden.
        let found = [self.width, self.save, servers, self.drag, self.key];
        let all = found.iter().all(|f| f.is_ok());
        for (role, pick) in ROLES.into_iter().zip(found) {
            out.functions.insert(role, if all { pick } else { pick.and(Err(Status::Missing)) });
        }
    }
}

/// `width() - servers() + a constant`, and nothing else.
fn servers(cx: &Ctx, code: &Code, width: u32) -> Option<u32> {
    let [first, second] = code.calls()[..] else { return None };
    let takes_off = code.ins[second.index..].iter().any(|i| i.mnemonic() == Mnemonic::Subss && i.op1_register() == Register::XMM0);
    let none = cx.code(second.target).is_some_and(|c| takes(cx, &c, 0) && by_density(&c));
    (first.target == width && takes_off && none).then_some(second.target)
}

/// One of a few numbers from a table, by what the call at the start gives. The
/// hook moves that call, which it can as long as it is just this.
fn by_density(code: &Code) -> bool {
    use Mnemonic::{Add, Call, Lea, Movss, Movzx, Ret, Sub};
    code.ins.iter().map(|i| i.mnemonic()).eq([Sub, Lea, Call, Movzx, Lea, Movss, Add, Ret])
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg, Run};
    use super::{EDGE, ROLES};
    use crate::report::Status::{self, Ambiguous, Found, Missing};
    use Op::{Call, Lea};

    const ENTER: &[u8] = &[0x48, 0x83, 0xEC, 0x28]; // sub rsp,28h
    const EXIT: &[u8] = &[0x48, 0x83, 0xC4, 0x28, 0xC3]; // add rsp,28h; ret
    const LOAD: &[u8] = &[0xF3, 0x0F, 0x10, 0x46, 0x30]; // movss xmm0,[rsi+30h]
    const SUB: &[u8] = &[0xF3, 0x0F, 0x5C, 0xF0]; // subss xmm6,xmm0
    /// mov rsi,rcx; mov rdi,rdx, and room for the hook's check.
    const KEEP: &[u8] = &[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD7, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90];
    const ROOM: &[u8] = &[0x90; 8];
    const LOAD_7: &[u8] = &[0xF3, 0x0F, 0x10, 0x7E, 0x30]; // movss xmm7,[rsi+30h]
    const POINTER: &[u8] = &[0xF3, 0x0F, 0x11, 0x4C, 0x24, 0x20]; // movss [rsp+20h],xmm1
    const BEGIN: &[u8] = &[0xC7, 0x02, 1, 0, 0, 0]; // mov dword [rdx],1
    const NUMBER: &[u8] = &[0x0F, 0xB6, 0xC0]; // movzx eax,al
    const ENTRY: &[u8] = &[0xF3, 0x0F, 0x10, 0x04, 0x81]; // movss xmm0,[rcx+rax*4]

    fn image() -> Image {
        let mut i = Image::default();
        add(&mut i);
        i
    }

    /// Everything the rules here need.
    pub(in crate::locate) fn add(i: &mut Image) {
        let edge = i.string(EDGE);
        i.func("other", vec![b(&[0xC3])]);
        i.func("width", vec![b(ENTER), b(KEEP), Call("other"), b(LOAD), Lea(Reg::R8, edge), b(EXIT)]);
        i.func("save", vec![b(ENTER), b(KEEP), b(ROOM), Lea(Reg::R8, edge), Call("width"), Call("write"), b(EXIT)]);
        i.func("write", vec![b(&[0x90, 0xC3])]);
        i.func("begin", vec![b(LOAD), b(BEGIN), b(&[0xC3])]);
        let closure = i.vtable(&[(0x20, "begin")]);
        i.func("grab", vec![b(ENTER), b(KEEP), b(POINTER), Lea(Reg::Rcx, closure), Lea(Reg::R8, edge), Call("other"), b(EXIT)]);
        i.func("grab_once", vec![b(ENTER), b(KEEP), b(POINTER), Lea(Reg::Rcx, closure), Lea(Reg::R8, edge), Call("other"), Call("other"), b(EXIT)]);
        i.func("key", vec![b(ENTER), b(KEEP), b(ROOM), b(LOAD_7), Lea(Reg::R8, edge), Call("other"), Call("write"), b(EXIT), Call("other")]);
        i.func("drag", vec![b(ENTER), b(KEEP), Lea(Reg::R8, edge), Call("other"), b(EXIT)]);
        let table = i.words(&[0]);
        i.func(
            "servers",
            vec![b(ENTER), Lea(Reg::Rcx, table), Call("other"), b(NUMBER), Lea(Reg::Rcx, table), b(ENTRY), b(EXIT)],
        );
        i.func("channels", vec![b(ENTER), Call("width"), Call("servers"), b(SUB), b(EXIT)]);
        i.func("paint", vec![b(ENTER), Call("width"), Call("other"), b(EXIT)]);
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    fn statuses(r: &Run) -> [Status; 5] {
        ROLES.map(|role| r.status(role))
    }

    #[test]
    fn finds_all_five() {
        let r = run(|_| {});
        assert_eq!(statuses(&r), [Found; 5]);
        r.assert_at("lists.sidebar_drag", "grab");
        r.assert_at("lists.sidebar_key", "key");
        r.assert_at("lists.sidebar_width", "width");
        r.assert_at("lists.sidebar_save", "save");
        r.assert_at("lists.servers_width", "servers");
    }

    #[test]
    fn all_five_or_none() {
        let cases: [(&str, fn(&mut Image)); 10] = [
            ("the drag begins without the pointer", |i| i.replace("grab", b(POINTER), b(&[0x90]))),
            ("nothing is dragged", |i| i.replace("begin", b(BEGIN), b(&[0xC7, 0x02, 0, 0, 0, 0]))),
            ("a key writes nothing", |i| i.retarget("key", 1, "other")),
            ("a call where the jump goes", |i| i.func("width", vec![b(ENTER), Call("other"), b(KEEP), b(LOAD), b(EXIT)])),
            ("the width elsewhere", |i| i.replace("width", b(LOAD), b(&[0xF3, 0x0F, 0x10, 0x46, 0x38]))),
            ("nobody saves", |i| i.retarget("save", 0, "other")),
            ("nothing taken off", |i| i.replace("channels", b(SUB), b(&[0x90]))),
            ("the servers' width needs something", |i| i.replace("servers", b(ENTER), b(&[0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x01]))),
            ("the servers' width does more", |i| i.replace("servers", b(NUMBER), b(&[0x0F, 0xB6, 0xC0, 0x90]))),
            ("more calls", |i| i.func("channels", vec![b(ENTER), Call("width"), Call("servers"), Call("other"), b(SUB), b(EXIT)])),
        ];
        for (what, change) in cases {
            assert_eq!(statuses(&run(change)), [Missing; 5], "{what}");
        }
    }

    #[test]
    fn two_widths_are_ambiguous() {
        let r = run(|i| {
            let width = i.ops("width").clone();
            i.func("width2", width);
        });
        assert_eq!(statuses(&r)[0], Ambiguous);
        assert!(!statuses(&r).contains(&Found));
    }
}

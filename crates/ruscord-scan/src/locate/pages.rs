//! Page selection: what draws the open page (`settings.page_view`) and frames
//! it (`kit.page_frame`), what changes it (`settings.set_page`), the redraw
//! request (`app.notify`), and the click of Discord's own page rows
//! (`settings.row_click`).

use std::collections::BTreeSet;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::code::{copies, last_write, lea_target, sets, Code};
use super::signature::{passes, takes};
use super::{only, Ctx, Pick, Picks};
use crate::report::Status;

const NATIVE_PAGE_ID: &str = "us-page-native";
const PAGE_ID: &str = "us-page";
/// Sent only when the page changes, by a function with one caller.
const PAGE_EVENT: &str = "impression_user_settings_sessions";
/// Pane names that same caller uses.
const PANELS: [&str; 3] = ["account_panel", "sessions_panel", "phoenix_panel"];

pub(super) const STRINGS: &[&str] = &[NATIVE_PAGE_ID, PAGE_EVENT, PANELS[0], PANELS[1], PANELS[2]];

/// Vtable offsets of a closure's `call_mut` and `call`, after drop, size,
/// align and `call_once`.
const CALL_MUT: u32 = 0x20;
const CALL: u32 = 0x28;
/// Where a page row's click keeps the settings screen; Ruscord reads its id there.
const CLICK_HOST: u64 = 0x38;

/// Parameters of `settings.page_view` (content, title, theme) and
/// `settings.set_page` (host, page, cx).
const VIEW_PARAMS: usize = 3;
const SET_PAGE_PARAMS: usize = 3;

pub(super) struct Pages {
    /// Fits by shape; its caller is still to be checked.
    view: Pick<Code>,
    placeholder: Pick,
    /// The function that sends `PAGE_EVENT`, and the one that runs after a page change.
    event: Pick,
    changed: Pick,
    row_vtables: Pick<Vec<u32>>,
}

/// `placeholder` and `row_vtables` come from the other two rule files.
pub(super) fn find(cx: &Ctx, placeholder: Pick, row_vtables: Pick<Vec<u32>>) -> Pages {
    let calls = |c: &Code, target: u32| c.calls().iter().any(|call| call.target == target);
    let view = placeholder.and_then(|p| only(cx.functions_using(NATIVE_PAGE_ID).into_iter().filter(|c| calls(c, p))));
    let event = only(cx.functions_using(PAGE_EVENT)).map(|c| c.begin);
    let changed = event.and_then(|event| {
        let mut users = cx.functions_using(PANELS[0]);
        for panel in &PANELS[1..] {
            let also: BTreeSet<u32> = cx.functions_using(panel).iter().map(|c| c.begin).collect();
            users.retain(|c| also.contains(&c.begin));
        }
        only(users.into_iter().filter(|c| calls(c, event)).map(|c| c.begin))
    });
    Pages { view, placeholder, event, changed, row_vtables }
}

impl Pages {
    pub fn callers_of(&self) -> Vec<u32> {
        let view = self.view.as_ref().ok().map(|c| c.begin);
        [view, self.event.ok(), self.changed.ok()].into_iter().flatten().collect()
    }

    /// `sites`: every direct call and jump to `callers_of`, among others.
    pub fn finish(self, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        let fits = |v: &Code| takes(cx, v, VIEW_PARAMS) && keeps_element(cx, sites, v.begin);
        let view = self.view.and_then(|v| if fits(&v) { Ok(v) } else { Err(Status::Missing) });
        let frame = match (&view, self.placeholder) {
            (Ok(view), Ok(placeholder)) => frame_of(cx, view, placeholder).ok_or(Status::Missing),
            (Err(status), _) => Err(*status),
            (_, Err(status)) => Err(status),
        };
        out.functions.insert("settings.page_view", view.map(|v| v.begin));
        out.functions.insert("kit.page_frame", frame);

        let select = self.event.and_then(|event| {
            let changed = self.changed?;
            // Exactly one place sends the event, which `changed` was found by.
            if cx.real_sites(sites, event).len() != 1 {
                return Err(Status::Missing);
            }
            let callers: BTreeSet<u32> =
                cx.real_sites(sites, changed).iter().filter_map(|&at| Some(cx.pdata.containing(at)?.begin)).collect();
            only(callers.into_iter().filter_map(|c| cx.code(c)).filter_map(|c| Select::read(c, changed)))
        });
        let part = |read: fn(&Select) -> Option<u32>| {
            let target = select.as_ref().map(read).map_err(|&status| status)?;
            target.filter(|&t| cx.code(t).is_some()).ok_or(Status::Missing)
        };
        let set_page = part(Select::set_page);
        let fits = |rva| cx.code(rva).is_some_and(|c| takes(cx, &c, SET_PAGE_PARAMS));
        let set_page = set_page.and_then(|rva| if fits(rva) { Ok(rva) } else { Err(Status::Missing) });
        out.functions.insert("settings.set_page", set_page);
        out.functions.insert("app.notify", part(Select::notify));

        let click = select.as_ref().map_err(|&status| status).and_then(|select| {
            let clicks: BTreeSet<u32> = self.row_vtables?.iter().filter_map(|&v| cx.ptr_at(v.checked_add(CALL)?)).collect();
            only(clicks.into_iter().filter(|&c| cx.code(c).is_some_and(|c| opens_page(cx, &c, select.code.begin))))
        });
        out.functions.insert("settings.row_click", click);
    }
}

/// Whether the one caller of `view` gives it its arguments, and passes the
/// element it returns on to the next call, which adds it to the window.
fn keeps_element(cx: &Ctx, sites: &[(u32, u32)], view: u32) -> bool {
    let Some((caller, call)) = cx.only_caller(sites, view) else { return false };
    let next = caller.calls().into_iter().find(|c| c.index > call);
    passes(caller.args(call), VIEW_PARAMS)
        && next.is_some_and(|c| copies(caller.args(c.index), Register::RDX, Register::RAX))
}

/// The tail jump right after `view` calls the placeholder:
/// `frame("us-page", 7, placeholder element, true)`.
fn frame_of(cx: &Ctx, view: &Code, placeholder: u32) -> Option<u32> {
    let call = only(view.calls().into_iter().filter(|c| c.target == placeholder)).ok()?;
    let rest = &view.ins[call.index + 1..];
    let end = rest.iter().position(|i| i.flow_control() != FlowControl::Next)?;
    let args = &rest[..end];
    let ok = cx.passes_str(args, Register::RCX, Register::RDX, PAGE_ID)
        && copies(args, Register::R8, Register::RAX)
        && sets(args, Register::R9, 1);
    let frame = view.tail_jump(call.index + 1 + end)?;
    (ok && cx.code(frame).is_some()).then_some(frame)
}

/// The function every page change goes through: `set_page(host, page, cx)`,
/// `changed(host, cx)`, then a tail jump to `notify`.
struct Select {
    code: Code,
}

impl Select {
    fn read(code: Code, changed: u32) -> Option<Select> {
        let fits = matches!(code.calls()[..], [_, second] if second.target == changed);
        (fits && code.tail_jump(code.ins.len() - 1).is_some()).then_some(Select { code })
    }

    /// The first call, if it gets the arguments of `select` unchanged.
    fn set_page(&self) -> Option<u32> {
        let call = *self.code.calls().first()?;
        let args = self.code.args(call.index);
        let untouched = [Register::RCX, Register::RDX, Register::R8].iter().all(|&r| last_write(args, r).is_none());
        untouched.then_some(call.target)
    }

    /// The tail jump, if it gets the app and the entity id out of `cx`.
    fn notify(&self) -> Option<u32> {
        let calls = self.code.calls();
        let end = self.code.ins.len() - 1;
        let args = self.code.args(end);
        let cx = field(args, Register::RCX, 0, 8)?;
        let ok = field(args, Register::RDX, 8, 4) == Some(cx)
            && field(args, Register::R8, 0xC, 4) == Some(cx)
            && copies(self.code.args(calls.first()?.index), cx, Register::R8);
        ok.then(|| self.code.tail_jump(end))?
    }
}

/// The register `base` if `reg` is loaded from `[base+offset]`, `size` bytes wide.
fn field(ins: &[Instruction], reg: Register, offset: u64, size: usize) -> Option<Register> {
    let load = last_write(ins, reg)?;
    let ok = load.mnemonic() == Mnemonic::Mov
        && load.op1_kind() == OpKind::Memory
        && load.memory_index() == Register::None
        && load.memory_displacement64() == offset
        && load.memory_size().size() == size;
    ok.then(|| load.memory_base())
}

/// Whether a row's click starts with the screen kept at `CLICK_HOST` and runs a
/// closure that calls `select`.
fn opens_page(cx: &Ctx, click: &Code, select: u32) -> bool {
    let uses_host = click.calls().first().and_then(|c| last_write(click.args(c.index), Register::RDX)).is_some_and(|i| {
        i.mnemonic() == Mnemonic::Lea && i.memory_base() == Register::RCX && i.memory_displacement64() == CLICK_HOST
    });
    uses_host
        && click
            .ins
            .iter()
            .filter_map(lea_target)
            .filter_map(|vtable| cx.code(cx.ptr_at(vtable.checked_add(CALL_MUT)?)?))
            .any(|update| update.calls().iter().any(|c| c.target == select))
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{b, row_builder, Image, Op, Reg, Run};
    use crate::report::Status::{self, Ambiguous, Found, Missing};
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];
    const ROLES: [(&str, &str); 5] = [
        ("settings.page_view", "view"),
        ("settings.set_page", "set_page"),
        ("app.notify", "notify"),
        ("kit.page_frame", "frame"),
        ("settings.row_click", "click"),
    ];

    /// `lea rdx, [rcx+off]`
    fn capture(off: u8) -> Op {
        b(&[0x48, 0x8D, 0x51, off])
    }

    /// Keeps all three arguments: mov rsi,rcx; mov ebx,edx; mov rdi,r8
    fn params() -> Op {
        b(&[0x48, 0x89, 0xCE, 0x89, 0xD3, 0x4C, 0x89, 0xC7])
    }

    /// mov rcx,rsi; mov rdx,rdi; mov r8,rbx
    fn view_args() -> Op {
        b(&[0x48, 0x89, 0xF1, 0x48, 0x89, 0xFA, 0x49, 0x89, 0xD8])
    }

    /// The last instructions before `select` ends: the arguments of `notify`.
    fn notify_args() -> Op {
        b(&[0x48, 0x8B, 0x0E, 0x8B, 0x56, 0x08, 0x44, 0x8B, 0x46, 0x0C]) // mov rcx,[rsi]; mov edx,[rsi+8]; mov r8d,[rsi+0Ch]
    }

    fn image() -> Image {
        let mut i = Image::default();
        let native = i.string("us-page-native");
        let page = i.string("us-pageus-page-native");
        let placeholder = i.string("us-page-placeholder");
        for name in ["other", "notify", "frame"] {
            i.func(name, vec![b(RET)]);
        }
        i.func("set_page", vec![params(), b(RET)]);

        // What draws a page.
        i.func("placeholder", vec![Lea(Reg::Rdx, placeholder), b(&[0x41, 0xB8, 0x13, 0, 0, 0]), Call("other"), b(RET)]);
        i.func(
            "view",
            vec![
                params(),
                Lea(Reg::Rdx, native),
                Call("other"),
                Jmp("other"),
                Call("placeholder"),
                Lea(Reg::Rcx, page),
                b(&[0xBA, 7, 0, 0, 0]),    // mov edx, 7
                b(&[0x49, 0x89, 0xC0]),    // mov r8, rax
                b(&[0x41, 0xB1, 1]),       // mov r9b, 1
                Jmp("frame"),
                b(RET),
            ],
        );
        i.func("native_too", vec![Lea(Reg::Rdx, native), Call("other"), b(RET)]);
        i.func("window", vec![view_args(), Call("view"), b(&[0x48, 0x89, 0xC2]), Call("other"), b(RET)]); // mov rdx, rax

        // What selects a page.
        let event = i.string("impression_user_settings_sessions");
        let panels = ["account_panel", "sessions_panel", "phoenix_panel"].map(|p| i.string(p));
        let load_panels = panels.map(|p| Lea(Reg::Rdx, p));
        i.func("event", vec![Lea(Reg::R9, event), b(RET)]);
        i.func("changed", [&load_panels[..], &[Call("event"), b(RET)]].concat());
        i.func("panel_names", [&load_panels[..], &[b(RET)]].concat());
        i.func(
            "select",
            vec![
                b(&[0x4C, 0x89, 0xC6]), // mov rsi, r8
                b(&[0x48, 0x89, 0xCF]), // mov rdi, rcx
                Call("set_page"),
                b(&[0x48, 0x89, 0xF9]), // mov rcx, rdi
                b(&[0x48, 0x89, 0xF2]), // mov rdx, rsi
                Call("changed"),
                notify_args(),
                Jmp("notify"),
            ],
        );
        i.func("search_result", vec![Call("set_page"), Call("changed"), b(RET)]);

        // The sidebar's rows, and what a click on one runs.
        let (search, logout) = (i.string("user-settings-search"), i.string("us-logout"));
        i.func("host", vec![Lea(Reg::R8, search), Lea(Reg::Rdx, logout), Call("page_row"), Call("logout_row"), b(RET)]);
        let click = i.vtable(&[(0x18, "click_once"), (0x20, "click"), (0x28, "click")]);
        i.func("page_row", row_builder(click));
        let logout_click = i.vtable(&[(0x20, "logout_click"), (0x28, "logout_click")]);
        i.func("logout_row", row_builder(logout_click));
        i.func("click_once", vec![Call("click"), b(RET)]);
        i.func("logout_click", vec![Call("other"), b(RET)]);
        let update = i.vtable(&[(0x20, "update")]);
        i.func("click", vec![capture(0x38), Call("other"), Lea(Reg::Rax, update), Call("other"), b(RET)]);
        i.func("update", vec![Call("select"), b(RET)]);
        i
    }

    fn statuses(r: &Run) -> [Status; 5] {
        ROLES.map(|(role, _)| r.status(role))
    }

    #[test]
    fn finds_every_page_function() {
        let r = image().locate();
        for (role, name) in ROLES {
            r.assert_at(role, name);
        }
    }

    #[test]
    fn page_view_needs_the_placeholder() {
        let mut i = image();
        i.replace("view", Call("placeholder"), Call("other"));
        assert_eq!(statuses(&i.locate()), [Missing, Found, Found, Missing, Found]);

        let mut i = image();
        let ops = i.ops("placeholder").clone();
        i.func("placeholder2", ops);
        assert_eq!(statuses(&i.locate()), [Ambiguous, Found, Found, Ambiguous, Found]);
    }

    #[test]
    fn two_page_views_are_ambiguous() {
        let mut i = image();
        let ops = i.ops("view").clone();
        i.func("view2", ops);
        assert_eq!(statuses(&i.locate()), [Ambiguous, Found, Found, Ambiguous, Found]);
    }

    #[test]
    fn page_view_has_one_caller_that_keeps_the_element() {
        let mut i = image();
        i.func("window2", vec![Call("view"), b(RET)]);
        assert_eq!(statuses(&i.locate()), [Missing, Found, Found, Missing, Found]);
        let mut i = image();
        i.replace("window", b(&[0x48, 0x89, 0xC2]), b(&[0x48, 0x89, 0xC1])); // mov rcx, rax
        assert_eq!(statuses(&i.locate()), [Missing, Found, Found, Missing, Found]);
    }

    #[test]
    fn page_frame_with_other_arguments_is_missing_alone() {
        for (old, new) in [
            (b(&[0xBA, 7, 0, 0, 0]), b(&[0xBA, 8, 0, 0, 0])),
            (b(&[0x49, 0x89, 0xC0]), b(&[0x49, 0x89, 0xC8])),
            (b(&[0x41, 0xB1, 1]), b(&[0x41, 0xB1, 0])),
            (Jmp("frame"), Call("frame")),
        ] {
            let mut i = image();
            i.replace("view", old.clone(), new);
            assert_eq!(statuses(&i.locate()), [Found, Found, Found, Missing, Found], "{old:?}");
        }
    }

    #[test]
    fn hooked_functions_with_other_parameters_are_missing() {
        let r9 = b(&[0x4C, 0x89, 0xC8]); // mov rax, r9
        let fifth = b(&[0x48, 0x8B, 0x44, 0x24, 0x28]); // mov rax, [rsp+28h]
        let float = b(&[0x0F, 0x28, 0xC3]); // movaps xmm0, xmm3
        let two = b(&[0x48, 0x89, 0xCE, 0x89, 0xD3]); // reads rcx and edx only
        for (name, want) in
            [("view", [Missing, Found, Found, Missing, Found]), ("set_page", [Found, Missing, Found, Found, Found])]
        {
            for extra in [&r9, &fifth, &float] {
                let mut i = image();
                i.ops(name).insert(0, extra.clone());
                assert_eq!(statuses(&i.locate()), want, "{name} with {extra:?}");
            }
            let mut i = image();
            i.replace(name, params(), two.clone());
            assert_eq!(statuses(&i.locate()), want, "{name} with two parameters");
        }
    }

    #[test]
    fn page_view_is_called_with_its_parameters() {
        for (what, args) in [
            ("no theme", vec![0x48, 0x89, 0xF1, 0x48, 0x89, 0xFA]),
            ("r9 too", vec![0x48, 0x89, 0xF1, 0x48, 0x89, 0xFA, 0x49, 0x89, 0xD8, 0x4C, 0x8B, 0x0E]), // mov r9,[rsi]
            ("a fifth", vec![0x48, 0x89, 0xF1, 0x48, 0x89, 0xFA, 0x49, 0x89, 0xD8, 0x48, 0x89, 0x44, 0x24, 0x20]),
        ] {
            let mut i = image();
            i.replace("window", view_args(), b(&args));
            assert_eq!(statuses(&i.locate()), [Missing, Found, Found, Missing, Found], "{what}");
        }
        // r9 as a scratch register is not an argument: mov r9,[rsi]; mov rax,r9
        let mut i = image();
        i.ops("window").insert(1, b(&[0x4C, 0x8B, 0x0E, 0x4C, 0x89, 0xC8]));
        assert_eq!(statuses(&i.locate()), [Found; 5]);
    }

    #[test]
    fn two_selects_are_ambiguous() {
        let mut i = image();
        let ops = i.ops("select").clone();
        i.func("select2", ops);
        assert_eq!(statuses(&i.locate()), [Found, Ambiguous, Ambiguous, Found, Ambiguous]);
    }

    #[test]
    fn select_must_be_built_as_expected() {
        type Change = fn(&mut Image);
        let changes: [Change; 4] = [
            |i| i.ops("select").insert(0, Call("other")),
            |i| i.replace("select", Jmp("notify"), Call("notify")),
            |i| i.replace("changed", Call("event"), Call("other")),
            |i| i.func("event_too", vec![Call("event"), b(RET)]),
        ];
        for (n, change) in changes.into_iter().enumerate() {
            let mut i = image();
            change(&mut i);
            assert_eq!(statuses(&i.locate()), [Found, Missing, Missing, Found, Missing], "change {n}");
        }
    }

    #[test]
    fn set_page_and_notify_check_their_own_arguments() {
        let mut i = image();
        i.ops("select").insert(0, b(&[0xB2, 1])); // mov dl, 1: not the page passed in
        assert_eq!(statuses(&i.locate()), [Found, Missing, Found, Found, Found]);
        for new in [
            b(&[0x48, 0x8B, 0x0E, 0x8B, 0x56, 0x08, 0x44, 0x8B, 0x46, 0x10]), // r8d from [rsi+10h]
            b(&[0x48, 0x8B, 0x0F, 0x8B, 0x57, 0x08, 0x44, 0x8B, 0x47, 0x0C]), // all from rdi, the host
        ] {
            let mut i = image();
            i.replace("select", notify_args(), new);
            assert_eq!(statuses(&i.locate()), [Found, Found, Missing, Found, Found]);
        }
    }

    #[test]
    fn row_click_must_select_a_page_and_use_its_host() {
        type Change = fn(&mut Image);
        let changes: [Change; 3] = [
            |i| i.replace("click", capture(0x38), capture(0x40)),
            |i| i.replace("update", Call("select"), Call("other")),
            |i| i.remove_call("host", "page_row"),
        ];
        for (n, change) in changes.into_iter().enumerate() {
            let mut i = image();
            change(&mut i);
            assert_eq!(statuses(&i.locate()), [Found, Found, Found, Found, Missing], "change {n}");
        }
    }

    #[test]
    fn two_page_row_clicks_are_ambiguous() {
        let mut i = image();
        let ops = i.ops("click").clone();
        i.func("click2", ops);
        let vtable = i.vtable(&[(0x28, "click2")]);
        i.func("page_row2", row_builder(vtable));
        i.ops("host").insert(2, Call("page_row2"));
        assert_eq!(statuses(&i.locate()), [Found, Found, Found, Found, Ambiguous]);
    }

    #[test]
    fn a_missing_page_family_leaves_the_sidebar() {
        let mut i = image();
        i.remove("window");
        i.replace("changed", Call("event"), Call("other"));
        let r = i.locate();
        assert_eq!(statuses(&r), [Missing; 5]);
        r.assert_at("settings.placeholder", "placeholder");
    }
}

//! Names of people, for PlatformIndicators: where Discord works out what a chat
//! message shows (`names.message`) and draws its author's name (`names.author`),
//! where it draws a profile (`names.profile`) and that one's badges
//! (`names.badges`), and how it looks up a user (`names.user`).

use std::collections::BTreeSet;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::super::code::{last_write, lea_target, sets, store, Code, Value};
use super::super::signature::{passes, takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
use super::{only_using, theme_color, Area, Find, Finish};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use crate::disasm::call_sites;
use crate::report::Status;

/// Ids that Rust puts together from a text, with its length before it, and a
/// message's id.
const MESSAGE_ID: &str = "\u{10}message-content-";
const NAME_ID: &str = "\u{5}name-";
/// Only what draws a message has this.
const MESSAGE: &str = "compact-avatar";
const STYLE: &str = "MESSAGE_EDITED";
const PROFILE: &str = "fp-scrim";
const BADGES: &str = "full-profile-badges";
/// The colours of the statuses, and their constants.
const COLORS: [(&str, &str); 4] = [
    ("icon-status-online", "theme.icon_status_online"),
    ("icon-status-idle", "theme.icon_status_idle"),
    ("icon-status-dnd", "theme.icon_status_dnd"),
    ("icon-status-offline", "theme.icon_status_offline"),
];

/// Out, the row, .., the seventh with the state, and two more.
const MESSAGE_PARAMS: usize = 9;
const CONTEXT: i64 = 7;
/// The profile and its context.
const PROFILE_PARAMS: usize = 2;
/// Bytes of a theme are more than this.
const THEME_MIN: u64 = 0x900;
/// The list of elements grows by one element of eight bytes.
const GROW: [(Register, u64); 2] = [(Register::R8, 1), (Register::R9, 8)];
const ELEMENT: u64 = 8;
const GROW_MAX: u32 = 0x40;

pub(super) const AREA: Area = Area {
    roles: &["names.message", "names.author", "names.profile", "names.badges", "names.user", "names.grow"],
    strings: &[MESSAGE_ID, NAME_ID, MESSAGE, STYLE, PROFILE, BADGES, COLORS[0].0, COLORS[1].0, COLORS[2].0, COLORS[3].0],
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("names.message", 0x7F86B50),
        ("names.author", 0x7EBD92D),
        ("names.profile", 0x8FB2CD5),
        ("names.badges", 0x9024A85),
        ("names.user", 0xCC54CE0),
        ("names.grow", 0x25F5C0),
    ],
    leaves: &[],
    constants: &[
        ("names.bot", 0x82),
        ("names.message_author", 0x200),
        ("names.message_state", 0x58),
        ("names.profile_user", 0x788),
        ("names.style_theme", 0x268),
        ("names.users", 0x3A90),
        ("theme.icon_status_dnd", 0x614),
        ("theme.icon_status_idle", 0x618),
        ("theme.icon_status_offline", 0x61C),
        ("theme.icon_status_online", 0x620),
    ],
    hooked: &["names.message", "names.author", "names.profile", "names.badges"],
};

struct Found {
    /// Any that could be the one; the parameters of the call decide.
    messages: Vec<Code>,
    profile: Pick<Code>,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Found { messages: cx.functions_using(MESSAGE_ID), profile: only_using(cx, &[PROFILE]) })
}

impl Finish for Found {
    fn callers_of(&self) -> Vec<u32> {
        self.messages.iter().chain(&self.profile).map(|c| c.begin).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        // They are too branched to count their parameters, so a caller must show them.
        let called = |code: &Code, count: usize| {
            code.has_movable_start()
                && cx.real_sites(sites, code.begin).into_iter().any(|at| {
                    let caller = cx.pdata.containing(at).and_then(|f| cx.code(f.begin));
                    caller.is_some_and(|c| c.index_of(at).is_some_and(|index| passes(c.args(index), count)))
                })
        };
        let missing = Status::Missing;
        let mut put = |name: &str, value: Option<u32>| out.constants.extend(value.map(|v| (name.to_string(), v)));

        let message = only(self.messages.iter().filter(|c| called(c, MESSAGE_PARAMS)));
        put("names.message_state", message.ok().and_then(state));

        let author = only_using(cx, &[MESSAGE]).and_then(|drawn| author(cx, &drawn).ok_or(missing));
        put("names.message_author", author.ok().map(|a| a.1));
        put("names.style_theme", style_theme(cx));

        let profile = self.profile.as_ref().map_err(|e| *e).and_then(|c| if called(c, PROFILE_PARAMS) { Ok(c) } else { Err(missing) });
        let user = profile.and_then(|c| user(cx, c).ok_or(missing));
        if let Ok(user) = &user {
            put("names.users", Some(user.users));
            put("names.bot", Some(user.bot));
            put("names.profile_user", Some(user.profile_user));
        }
        let badges = only_using(cx, &[BADGES]).and_then(|c| if adds_badges(cx, &c) { Ok(c.begin) } else { Err(missing) });

        let grow = grow(cx, out);
        let functions = [
            ("names.message", message.map(|c| c.begin)),
            ("names.author", author.map(|a| a.0)),
            ("names.profile", profile.map(|c| c.begin)),
            ("names.badges", badges),
            ("names.user", user.map(|u| u.get)),
            ("names.grow", grow),
        ];
        out.functions.extend(functions);
        for (color, name) in COLORS {
            let color = theme_color(cx, out, color);
            out.constants.extend(color.map(|c| (name.to_string(), c)));
        }
    }
}

/// An eight-byte `mov reg,[base+offset]` that is not from the stack: (reg, base, offset).
fn load(i: &Instruction) -> Option<(Register, Register, u32)> {
    let fits = i.mnemonic() == Mnemonic::Mov
        && i.op0_kind() == OpKind::Register
        && i.op1_kind() == OpKind::Memory
        && i.memory_size().size() == 8
        && i.memory_index() == Register::None
        && !matches!(i.memory_base(), Register::RSP | Register::RBP | Register::RIP);
    fits.then(|| Some((i.op0_register(), i.memory_base(), i.memory_displacement64().try_into().ok()?)))?
}

/// Where rbp finds the `n`th parameter, counted from 1.
fn slot(code: &Code, n: i64) -> Option<i64> {
    let pushes = code.ins.iter().take_while(|i| i.mnemonic() == Mnemonic::Push).count();
    let [sub, lea] = code.ins.get(pushes..pushes + 2)? else { return None };
    let fits = (sub.mnemonic(), sub.op0_register()) == (Mnemonic::Sub, Register::RSP)
        && (lea.mnemonic(), lea.op0_register(), lea.memory_base(), lea.memory_index()) == (Mnemonic::Lea, Register::RBP, Register::RSP, Register::None);
    let room = sub.try_immediate(1).ok()? as i64;
    fits.then(|| pushes as i64 * 8 + room - lea.memory_displacement64() as i64 + n * 8)
}

/// Where the message's context has the state: what the code takes out of it first.
fn state(code: &Code) -> Option<u32> {
    let slot = slot(code, CONTEXT)?;
    let at = code.ins.iter().position(|i| {
        i.mnemonic() == Mnemonic::Mov
            && i.op0_kind() == OpKind::Register
            && i.op1_kind() == OpKind::Memory
            && (i.memory_base(), i.memory_displacement64() as i64) == (Register::RBP, slot)
    })?;
    let context = code.ins[at].op0_register();
    let after = code.ins[at + 1..].iter();
    let (_, base, offset) = after.map_while(|i| (!i.is_call_near()).then(|| load(i))).flatten().next()?;
    (base == context).then_some(offset)
}

/// What draws the author's name in `drawn`, and where a message has the
/// author's id: right behind its own.
fn author(cx: &Ctx, drawn: &Code) -> Option<(u32, u32)> {
    // It calls through a pointer, so the call must show its parameters.
    let called: BTreeSet<u32> = drawn.calls().iter().filter(|c| passes(drawn.args(c.index), 2)).map(|c| c.target).collect();
    let name = only(cx.functions_using(NAME_ID).into_iter().filter(|c| called.contains(&c.begin))).ok()?;
    // It gets a list of pointers; the message is the first, the style the third.
    let reads = Flow::of(&name)?.reads;
    let gets = [0, 0x10].iter().all(|&at| reads.contains(&(Base::Param(0), at, 8)));
    if !name.has_movable_start() || !gets {
        return None;
    }
    let ids = cx.refs.strings(NAME_ID);
    let used = name.ins.iter().position(|i| lea_target(i).is_some_and(|t| ids.contains(&t)))?;
    let (_, _, id) = name.ins[..used].iter().rev().find_map(load)?;
    let wanted = [id.checked_sub(8)?, id, id + 8];
    // Whoever is clicked: the message, its author and what to do.
    let together = drawn.ins.windows(3).any(|three| {
        let loads: Vec<_> = three.iter().filter_map(load).collect();
        loads.len() == 3 && loads.iter().all(|l| l.1 == loads[0].1) && loads.iter().map(|l| l.2).eq(wanted)
    });
    together.then_some((name.begin, id + 8))
}

/// Where the style that messages are drawn in has its copy of the theme.
pub(super) fn style_theme(cx: &Ctx) -> Option<u32> {
    let copies = cx.functions_using(STYLE).into_iter().flat_map(|code| {
        let calls = code.calls();
        calls.into_iter().filter_map(|c| copied_to(code.args(c.index))).collect::<Vec<_>>()
    });
    only(copies).ok()
}

/// `lea rcx,[style+N]; mov r8d,size; mov rdx,theme`
fn copied_to(args: &[Instruction]) -> Option<u32> {
    let size = last_write(args, Register::R8)?.try_immediate(1).ok()?;
    let to = last_write(args, Register::RCX).filter(|i| i.mnemonic() == Mnemonic::Lea && !i.is_ip_rel_memory_operand())?;
    let from = last_write(args, Register::RDX).filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register);
    let fits = (THEME_MIN..0x2000).contains(&size) && from.is_some() && !matches!(to.memory_base(), Register::RSP | Register::RBP);
    fits.then(|| to.memory_displacement64().try_into().ok())?
}

/// Whether `code` puts what its second parameter describes into the list that
/// is its first: room, elements and their number. The badges come last.
fn adds_badges(cx: &Ctx, code: &Code) -> bool {
    let reads = Flow::of(code).map(|flow| flow.reads).unwrap_or_default();
    let all = |base: usize, places: [i64; 3]| places.iter().all(|&at| reads.contains(&(Base::Param(base), at, 8)));
    code.has_movable_start() && takes(cx, code, 2) && all(0, [0, 8, 0x10]) && all(1, [0, 0x10, 0x28])
}

struct User {
    get: u32,
    /// In the state: the table of users.
    users: u32,
    /// In a user: whether it is a bot.
    bot: u32,
    /// In a profile: whose it is.
    profile_user: u32,
}

/// The only function that the profile gives the state and the person's id, and
/// that looks that person up to see if it is a bot.
fn user(cx: &Ctx, profile: &Code) -> Option<User> {
    // Its big stack frame needs one call first, which keeps the parameters.
    let start = &profile.ins[..profile.calls().get(1)?.index];
    let known: BTreeSet<u32> = start.iter().filter_map(load).filter(|l| l.1 == Register::RCX).map(|l| l.2).collect();
    let found = profile.calls().into_iter().filter_map(|c| {
        let args = profile.args(c.index);
        let id = last_write(args, Register::R8).filter(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Register)?;
        let (_, _, offset) = load(last_write(&profile.ins[..c.index], id.op1_register())?)?;
        let (get, users, bot) = known.contains(&offset).then(|| asks_for_bot(cx, &cx.code(c.target)?))??;
        Some((get, users, bot, offset))
    });
    let (get, users, bot, profile_user) = only(found.collect::<BTreeSet<_>>()).ok()?;
    takes(cx, &cx.code(get)?, 2).then_some(User { get, users, bot, profile_user })
}

/// `lea rcx,[state+users]; call get; test rax,rax; je ..; cmp byte [rax+bot],0`
/// as the first thing: (get, users, bot).
fn asks_for_bot(cx: &Ctx, code: &Code) -> Option<(u32, u32, u32)> {
    if !takes(cx, code, 3) {
        return None;
    }
    let call = *code.calls().first()?;
    let users = last_write(code.args(call.index), Register::RCX)?;
    let [test, branch, compare] = code.ins.get(call.index + 1..call.index + 4)? else { return None };
    let fits = users.mnemonic() == Mnemonic::Lea
        && !users.is_ip_rel_memory_operand()
        && (test.mnemonic(), test.op0_register(), test.op1_register()) == (Mnemonic::Test, Register::RAX, Register::RAX)
        && branch.mnemonic() == Mnemonic::Je
        && (compare.mnemonic(), compare.memory_base(), compare.memory_size().size()) == (Mnemonic::Cmp, Register::RAX, 1)
        && compare.try_immediate(1).ok() == Some(0);
    fits.then(|| Some((call.target, users.memory_displacement64().try_into().ok()?, compare.memory_displacement64().try_into().ok()?)))?
}

/// What makes room in a list of elements: it calls the same as the one for
/// other lists does, with an element's size.
fn grow(cx: &Ctx, out: &Picks) -> Pick {
    let other = out.functions.get("messages.grow").and_then(|p| p.ok()).and_then(|g| cx.code(g)).ok_or(Status::Missing)?;
    let make_room = other.calls().first().ok_or(Status::Missing)?.target;
    let fits = |code: &Code| {
        let Some(call) = code.calls().first().copied().filter(|c| c.target == make_room) else { return false };
        let args = code.args(call.index);
        let size = args.iter().filter_map(store).filter(|s| s.base == Register::RSP && s.offset == 0x20).map(|s| s.value);
        size.eq([Value::Imm(ELEMENT)]) && GROW.iter().all(|&(reg, value)| sets(args, reg, value)) && takes(cx, code, 1)
    };
    let sites = call_sites(cx.pe, &[make_room]);
    let near: BTreeSet<u32> =
        sites.iter().filter_map(|&(at, _)| cx.pdata.containing(at)).filter(|f| f.end - f.begin < GROW_MAX).map(|f| f.begin).collect();
    only(near.into_iter().filter_map(|f| cx.code(f)).filter(fits).map(|c| c.begin))
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, Image, Op, Reg, Run};
    use super::*;
    use crate::report::Status::Missing;
    use Op::{Call, Lea};

    const RET: &[u8] = &[0xC3];
    /// push rbp; sub rsp,40h; lea rbp,[rsp+20h]
    const ENTER: &[u8] = &[0x55, 0x48, 0x83, 0xEC, 0x40, 0x48, 0x8D, 0x6C, 0x24, 0x20];
    /// Room for a hook.
    const NOPS: &[u8] = &[0x90; 32];
    /// mov rcx,[rbp+60h]: the seventh parameter.
    const SEVENTH: &[u8] = &[0x48, 0x8B, 0x4D, 0x60];
    /// mov r13,[rcx+18h]
    const STATE: &[u8] = &[0x4C, 0x8B, 0x69, 0x18];
    /// Sets rcx, rdx, r8 and r9.
    const FOUR: &[u8] = &[0x48, 0x89, 0xD9, 0x48, 0x89, 0xF2, 0x4D, 0x89, 0xE0, 0x45, 0x31, 0xC9];
    /// mov [rsp+20h..],rax, five times
    const STACK: &[u8] =
        &[0x48, 0x89, 0x44, 0x24, 0x20, 0x48, 0x89, 0x44, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x30, 0x48, 0x89, 0x44, 0x24, 0x38, 0x48, 0x89, 0x44, 0x24, 0x40];
    /// mov rcx,rbx; mov rdx,rsi
    const TWO: &[u8] = &[0x48, 0x89, 0xD9, 0x48, 0x89, 0xF2];
    /// mov rax,[rdx+8]; mov rcx,[rdx+10h]; mov rdx,[rdx+18h]
    const CLICKED: &[u8] = &[0x48, 0x8B, 0x42, 0x08, 0x48, 0x8B, 0x4A, 0x10, 0x48, 0x8B, 0x52, 0x18];
    /// mov r15,[rcx]; mov r12,[rcx+10h]; mov rax,[r15+10h]
    const NAME: &[u8] = &[0x4C, 0x8B, 0x39, 0x4C, 0x8B, 0x61, 0x10, 0x49, 0x8B, 0x47, 0x10];
    /// mov rdx,rax; mov r8d,1000h; lea rcx,[rbx+168h]
    const COPY: &[u8] = &[0x48, 0x89, 0xC2, 0x41, 0xB8, 0, 0x10, 0, 0, 0x48, 0x8D, 0x8B, 0x68, 1, 0, 0];
    /// mov rbx,[rcx+78h]; mov rsi,rcx
    const WHOSE: &[u8] = &[0x48, 0x8B, 0x59, 0x78, 0x48, 0x89, 0xCE];
    /// mov r15,[rsi+78h]; lea rcx,[rbp-8]; mov rdx,rdi; mov r8,r15
    const ASK: &[u8] = &[0x4C, 0x8B, 0x7E, 0x78, 0x48, 0x8D, 0x4D, 0xF8, 0x48, 0x89, 0xFA, 0x4D, 0x89, 0xF8];
    /// mov rsi,rcx; mov rbx,rdx; mov rdi,r8; mov rdx,r8; lea rcx,[rbx+90h]
    const LOOK_UP: &[u8] = &[0x48, 0x89, 0xCE, 0x48, 0x89, 0xD3, 0x4C, 0x89, 0xC7, 0x4C, 0x89, 0xC2, 0x48, 0x8D, 0x8B, 0x90, 0, 0, 0];
    /// test rax,rax; je +7; cmp byte [rax+82h],0
    const IS_BOT: &[u8] = &[0x48, 0x85, 0xC0, 0x74, 7, 0x80, 0xB8, 0x82, 0, 0, 0, 0];
    /// mov rax,[rcx]; mov rax,[rdx]
    const GET: &[u8] = &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x02];
    /// mov rax,[rcx]; mov rax,[rcx+8]; mov rax,[rcx+10h]; the same with rdx, 0, 10h and 28h
    const LIST: &[u8] =
        &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x41, 8, 0x48, 0x8B, 0x41, 0x10, 0x48, 0x8B, 0x02, 0x48, 0x8B, 0x42, 0x10, 0x48, 0x8B, 0x42, 0x28];

    /// mov rax,[rcx]; mov qword [rsp+20h],8; mov r8d,1; mov r9d,size
    fn room(size: u8) -> Op {
        b(&[0x48, 0x8B, 0x01, 0x48, 0xC7, 0x44, 0x24, 0x20, 8, 0, 0, 0, 0x41, 0xB8, 1, 0, 0, 0, 0x41, 0xB9, size, 0, 0, 0])
    }

    fn image() -> Image {
        let mut i = Image::default();
        let [message, name, drawn, style, profile, badges] = [MESSAGE_ID, NAME_ID, MESSAGE, STYLE, PROFILE, BADGES].map(|s| i.string(s));
        for other in ["other", "stack"] {
            i.func(other, vec![b(RET)]);
        }
        i.func("message", vec![b(ENTER), b(NOPS), b(SEVENTH), b(STATE), Lea(Reg::Rdx, message), Call("other"), b(RET)]);
        i.func("caller", vec![b(FOUR), b(STACK), Call("message"), b(TWO), Call("profile"), b(RET)]);
        // Another one has the same text.
        i.func("evidence", vec![b(NOPS), Lea(Reg::Rdx, message), b(RET)]);

        i.func("author", vec![b(NOPS), b(NAME), Lea(Reg::Rdx, name), b(RET)]);
        i.func("author2", vec![b(NOPS), b(NAME), Lea(Reg::Rdx, name), b(RET)]);
        i.func("drawn", vec![Lea(Reg::Rax, drawn), b(CLICKED), Call("other"), b(TWO), Call("author"), b(RET)]);
        i.func("style", vec![Lea(Reg::Rax, style), Call("other"), b(COPY), Call("other"), b(RET)]);

        i.func("profile", vec![b(ENTER), b(NOPS), Call("stack"), b(WHOSE), Call("other"), Lea(Reg::Rax, profile), b(ASK), Call("may"), b(RET)]);
        i.func("may", vec![b(LOOK_UP), Call("get"), b(IS_BOT), b(RET)]);
        i.func("get", vec![b(GET), b(RET)]);
        i.func("badges", vec![b(NOPS), b(LIST), Lea(Reg::Rax, badges), b(RET)]);
        i
    }

    fn run(change: impl Fn(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    const ROLES: [(&str, &str); 5] =
        [("names.message", "message"), ("names.author", "author"), ("names.profile", "profile"), ("names.badges", "badges"), ("names.user", "get")];

    #[test]
    fn finds_all_but_what_other_areas_lead_to() {
        let r = run(|_| ());
        for (role, name) in ROLES {
            r.assert_at(role, name);
        }
        let wanted = [
            ("names.bot", 0x82),
            ("names.message_author", 0x18),
            ("names.message_state", 0x18),
            ("names.profile_user", 0x78),
            ("names.style_theme", 0x168),
            ("names.users", 0x90),
        ];
        let got: Vec<_> = r.located.constants.iter().filter(|c| c.0.starts_with("names.")).map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(got, wanted);
    }

    #[test]
    fn code_that_looks_different_is_not_used() {
        type Change = (&'static str, &'static str, fn(&mut Image));
        let changes: [Change; 10] = [
            ("names.message", "a parameter less", |i| i.replace("caller", b(STACK), b(&STACK[..20]))),
            ("names.author", "never drawn", |i| i.retarget("drawn", 1, "other")),
            ("names.author", "a parameter more", |i| i.replace("drawn", b(TWO), b(FOUR))),
            ("names.author", "ids that are not together", |i| i.replace("drawn", b(CLICKED), b(&CLICKED[..8]))),
            ("names.author", "another list", |i| i.replace("author", b(NAME), b(&[&NAME[..6], &[0x18], &NAME[7..]].concat()))),
            ("names.profile", "a parameter more", |i| i.replace("caller", b(TWO), b(FOUR))),
            ("names.badges", "another list", |i| i.replace("badges", b(LIST), b(&LIST[..18]))),
            ("names.user", "somebody else", |i| i.replace("profile", b(ASK), b(&[&[0x4C, 0x8B, 0x7E, 0x70], &ASK[4..]].concat()))),
            ("names.user", "not asked for a bot", |i| i.replace("may", b(IS_BOT), b(&[&IS_BOT[..11], &[1]].concat()))),
            ("names.user", "a parameter less", |i| i.replace("get", b(GET), b(&GET[..3]))),
        ];
        for (role, what, change) in changes {
            let r = run(change);
            assert_eq!(r.status(role), Missing, "{role}: {what}");
        }
        let r = run(|i| i.replace("message", b(SEVENTH), b(&[0x48, 0x8B, 0x4D, 0x58])));
        assert!(!r.located.constants.contains_key("names.message_state"), "the state of another parameter");
        let r = run(|i| i.replace("style", b(COPY), b(&[&COPY[..6], &[1], &COPY[7..]].concat())));
        assert!(!r.located.constants.contains_key("names.style_theme"), "a copy of something small");
    }

    #[test]
    fn room_for_elements_is_made_like_for_other_lists() {
        let grow = |functions: &[(&'static str, u8)]| {
            let mut i = image();
            i.func("room", vec![b(&GET[..3]), b(RET)]);
            i.func("messages", vec![room(9), Call("room"), b(RET)]);
            for &(name, size) in functions {
                i.func(name, vec![room(size), Call("room"), b(RET)]);
            }
            i.ask(|cx, rvas| {
                let mut out = Picks::default();
                out.functions.insert("messages.grow", Ok(rvas["messages"]));
                super::grow(cx, &out).ok().map(|at| *rvas.iter().find(|r| *r.1 == at).unwrap().0)
            })
        };
        assert_eq!(grow(&[("a", 8), ("b", 16)]), Some("a"));
        assert_eq!(grow(&[("a", 4), ("b", 16)]), None);
        assert_eq!(grow(&[("a", 8), ("b", 8)]), None, "two");
    }
}

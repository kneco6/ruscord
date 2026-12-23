//! Pictures: how far the large view zooms (`media.zoom_limit`), and what opens
//! it with a profile picture, or with a server's icon or banner.

use iced_x86::{Instruction, Register};

use super::super::code::{copies, sets, store, Call, Code, Value};
use super::super::signature::{takes, Base, Flow};
use super::super::{only, Ctx, Pick, Picks};
#[cfg(any(test, feature = "test-support"))]
use super::Expected;
use super::{Area, Find, Finish};
use crate::report::Status;

const ZOOM: &str = "discord_desktop_media_viewer::viewer::pan::PanStage";
/// Rust's message when `clamp` gets its limits the wrong way round, as this
/// build stores it: `$` is the length of the text up to the first value.
const CLAMP: &str = "$min > max, or either was NaN. min = ";

const AVATAR: &str = "user_profile_avatar";
/// The name Discord itself opens a list of pictures with.
const LIST: &str = "GameProfileMedia";
const SERVER_INFO: &str = "copy-server-info";
/// Pieces of the two addresses, each after its length.
const ICONS: &str = "\u{6}icons/";
const BANNERS: &str = "\u{8}banners/";

const STRINGS: &[&str] = &[ZOOM, CLAMP, AVATAR, LIST, SERVER_INFO, ICONS, BANNERS, WIDTH];

/// Parts of the address of a picture shown in the app.
const WIDTH: &str = "\u{6}width=";
const LOSSLESS: &[u8; 16] = b"quality=lossless";
/// Its stack parameters and their sizes: the box to fit in, the scale, whether
/// to keep the format, the sizes to choose from, the mode, and a flag.
const ADDRESS_STACK: [(i64, i64); 6] = [(0x28, 8), (0x30, 4), (0x38, 1), (0x40, 8), (0x48, 1), (0x50, 1)];

/// How the viewer is told to show a person's picture: this, whether there is
/// a server, the server, the person.
const AVATAR_KIND: u64 = 0x8000_0000_0000_0001;
const AVATAR_FIELDS: [(i64, Register); 3] = [(0x08, Register::RDX), (0x10, Register::R8), (0x18, Register::RCX)];
/// Size of one line of a server's info, and what the lines with an address
/// start with.
const INFO_SIZE: u64 = 0x20;
const ICON_LINE: u64 = 1;
const BANNER_LINE: u64 = 2;

pub(super) const AREA: Area = Area {
    roles: &[
        "media.zoom_limit",
        "media.viewer_table",
        "media.open_avatar",
        "media.open_list",
        "media.server_info",
        "media.server_info_drop",
        "media.alloc",
        "media.picture_address",
    ],
    strings: STRINGS,
    icons: &[],
    find: Find::Callers(find),
};

#[cfg(any(test, feature = "test-support"))]
pub(super) const EXPECTED: Expected = Expected {
    functions: &[
        ("media.zoom_limit", 0xF3E12F7),
        ("media.viewer_table", 0xA20276A),
        ("media.open_avatar", 0x54EF200),
        ("media.open_list", 0xA0DF700),
        ("media.server_info", 0x6D7921F),
        ("media.server_info_drop", 0x6CADCE6),
        ("media.alloc", 0x69901C0),
        ("media.picture_address", 0xF3FA03E),
    ],
    leaves: &[],
    constants: &[],
    hooked: &["media.zoom_limit", "media.picture_address"],
};

struct Media {
    /// The function that gives the limit, and the one that jumps to it.
    zoom: Pick<(u32, u32)>,
    /// Opens the viewer, whatever it shows.
    open: Pick,
    /// Opens it with a list of pictures, and asks whether there is a viewer.
    list: Pick<(u32, u32)>,
    info: Pick<Info>,
}

struct Info {
    make: u32,
    drop: u32,
    alloc: u32,
}

fn find(cx: &Ctx) -> Box<dyn Finish> {
    Box::new(Media {
        zoom: zoom(cx),
        open: only(cx.functions_using(AVATAR)).map(|c| c.begin),
        list: list(cx),
        info: only(cx.functions_using(SERVER_INFO)).and_then(|menu| info(cx, &menu).ok_or(Status::Missing)),
    })
}

impl Finish for Media {
    fn callers_of(&self) -> Vec<u32> {
        self.zoom.iter().map(|z| z.0).chain(self.open.ok()).collect()
    }

    fn finish(self: Box<Self>, cx: &Ctx, sites: &[(u32, u32)], out: &mut Picks) {
        // The hook changes the limit for everyone who asks.
        let zoom = self.zoom.and_then(|(limit, jumps)| {
            let caller = cx.only_caller(sites, limit).ok_or(Status::Missing)?.0;
            if caller.begin == jumps { Ok(limit) } else { Err(Status::Missing) }
        });
        let mut put = |role, pick| {
            out.functions.insert(role, pick);
        };
        put("media.zoom_limit", zoom);
        put("media.open_avatar", self.open.and_then(|open| avatar(cx, &cx.real_sites(sites, open))));
        put("media.open_list", self.list.map(|l| l.0));
        put("media.viewer_table", self.list.map(|l| l.1));
        let of_info = |get: fn(&Info) -> u32| self.info.as_ref().map(get).map_err(|s| *s);
        put("media.picture_address", address(cx));
        put("media.server_info", of_info(|i| i.make));
        put("media.server_info_drop", of_info(|i| i.drop));
        put("media.alloc", of_info(|i| i.alloc));
    }
}

/// The function that sets the zoom asks for the limit, then clamps with it.
fn zoom(cx: &Ctx) -> Pick<(u32, u32)> {
    let clamps: Vec<u32> = cx.functions_using(CLAMP).iter().map(|c| c.begin).collect();
    let asks = cx.functions_using(ZOOM).iter().flat_map(|set| limits(set, &clamps)).collect::<Vec<_>>();
    let ask = only(asks).and_then(|ask| cx.code(ask).ok_or(Status::Missing))?;
    let limit = ask.tail_jump(ask.ins.len() - 1).and_then(|limit| cx.code(limit)).ok_or(Status::Missing)?;
    if gives_limit(cx, &limit) { Ok((limit.begin, ask.begin)) } else { Err(Status::Missing) }
}

/// The calls whose result `set` hands straight to one of `clamps` as the limit.
fn limits(set: &Code, clamps: &[u32]) -> Vec<u32> {
    let calls = set.calls();
    let pairs = calls.windows(2).filter(|w| {
        clamps.contains(&w[1].target) && copies(set.args(w[1].index), Register::XMM1, Register::XMM0)
    });
    pairs.map(|w| w[0].target).collect()
}

/// The picture, then its width, height and scale as floats.
fn gives_limit(cx: &Ctx, limit: &Code) -> bool {
    let params = Flow::of(limit).and_then(|f| f.params(cx));
    let fits = params.is_some_and(|p| p.registers == [true, false, false, false] && p.floats && p.stack.is_empty());
    let Some(first) = limit.calls().first().copied() else { return false };
    let kept = |reg| limit.ins[..first.index].iter().any(|i| i.op_count() == 2 && i.op1_register() == reg);
    fits && [Register::XMM1, Register::XMM2, Register::XMM3].into_iter().all(kept) && limit.has_movable_prologue()
}

/// Makes the address: it asks for a size, and for some files for all quality.
fn address(cx: &Ctx) -> Pick {
    let loads = |i: &Instruction| i.is_ip_rel_memory_operand() && u32::try_from(i.ip_rel_memory_address()).is_ok_and(|at| cx.bytes(at, 16) == Some(LOSSLESS));
    let make = only(cx.functions_using(WIDTH).into_iter().filter(|c| c.ins.iter().any(loads)))?;
    let fits = Flow::of(&make).is_some_and(|flow| {
        // The original's size: whether it is known, width and height.
        let known = [0x00, 0x04, 0x08].iter().all(|&at| flow.reads.contains(&(Base::Param(3), at, 4)));
        let params = flow.params(cx).is_some_and(|p| p.registers == [true; 4] && p.stack == (5..=10).map(|n| n * 8).collect());
        known && params && ADDRESS_STACK.iter().all(|&(at, size)| flow.reads.contains(&(Base::Stack, at, size)))
    });
    if fits && make.has_movable_prologue() { Ok(make.begin) } else { Err(Status::Missing) }
}

/// The one of the viewer's openers that only fills in a person and a server.
fn avatar(cx: &Ctx, sites: &[u32]) -> Pick {
    let fits = |code: &Code| {
        let Some(open) = code.calls().first().copied() else { return false };
        let before = code.args(open.index);
        let kind = before.iter().any(|i| i.op_count() == 2 && i.try_immediate(1).ok() == Some(AVATAR_KIND));
        let stores: Vec<_> = before.iter().filter_map(store).filter(|s| !s.on_stack()).collect();
        let fields = AVATAR_FIELDS.iter().all(|&(at, reg)| stores.iter().any(|s| (s.offset, s.value) == (at, Value::Reg(reg))));
        kind && fields && code.calls().len() == 1 && takes(cx, code, 5)
    };
    only(sites.iter().filter_map(|&at| cx.code(cx.pdata.containing(at)?.begin)).filter(fits)).map(|c| c.begin)
}

/// Both places that show a game's pictures hand them to the same function.
fn list(cx: &Ctx) -> Pick<(u32, u32)> {
    let named = |code: &Code| -> Vec<u32> {
        let names = |c: &Call| cx.passes_str(code.args(c.index), Register::R8, Register::R9, LIST);
        code.calls().iter().filter(|c| names(c)).map(|c| c.target).collect()
    };
    let mut open: Vec<u32> = cx.functions_using(LIST).iter().flat_map(named).collect();
    open.sort_unstable();
    open.dedup();
    let open = only(open).and_then(|open| cx.code(open).ok_or(Status::Missing))?;
    let table = open.calls().first().and_then(|c| cx.code(c.target)).ok_or(Status::Missing)?;
    if takes(cx, &open, 6) && takes(cx, &table, 2) { Ok((open.begin, table.begin)) } else { Err(Status::Missing) }
}

/// "Copy Server Info" first makes the lines, then frees them.
fn info(cx: &Ctx, menu: &Code) -> Option<Info> {
    let calls = menu.calls();
    let [make, drop] = *calls.get(..2)? else { return None };
    let same_list = copies(menu.args(make.index), Register::RCX, Register::RDI) && copies(menu.args(drop.index), Register::RCX, Register::RDI);
    let (make, drop) = (cx.code(make.target)?, cx.code(drop.target)?);

    let sizes = |args: &[_], size, align| sets(args, size, INFO_SIZE) && sets(args, align, 8);
    let last = drop.ins.len() - 1;
    let frees = drop.tail_jump(last).is_some() && sizes(drop.args(last), Register::R8, Register::RDX);
    let makes = make.calls();
    let alloc = only(makes.iter().filter(|c| sizes(make.args(c.index), Register::RCX, Register::RDX))).ok()?.target;

    // Each address is stored right after it is made, behind its number.
    let numbered = |text, line: u64| {
        let users: Vec<u32> = cx.functions_using(text).iter().map(|c| c.begin).collect();
        let made = only(makes.iter().filter(|c| users.contains(&c.target))).ok();
        made.and_then(|c| make.ins[c.index + 1..].iter().find_map(store)).is_some_and(|s| s.size == 1 && s.value == Value::Imm(line))
    };
    let ok = same_list && frees && numbered(ICONS, ICON_LINE) && numbered(BANNERS, BANNER_LINE);
    (ok && takes(cx, &make, 3) && takes(cx, &drop, 1)).then_some(Info { make: make.begin, drop: drop.begin, alloc })
}

#[cfg(test)]
mod tests {
    use super::super::super::fixture::{b, with32, Image, Op, Reg, Run};
    use super::{AVATAR, BANNERS, CLAMP, ICONS, LIST, SERVER_INFO, WIDTH, ZOOM};
    use crate::report::Status::{Ambiguous, Missing};
    use Op::{Call, Jmp, Lea};

    const RET: &[u8] = &[0xC3];
    /// movaps xmm1,xmm0; movaps xmm0,xmm6
    const AS_LIMIT: &[u8] = &[0x0F, 0x28, 0xC8, 0x0F, 0x28, 0xC6];
    /// movaps xmm6,xmm3; movaps xmm7,xmm2; movaps xmm8,xmm1
    const KEEP: &[u8] = &[0x0F, 0x28, 0xF3, 0x0F, 0x28, 0xFA, 0x44, 0x0F, 0x28, 0xC1];

    /// mov r11,8000000000000001h
    const KIND: &[u8] = &[0x49, 0xBB, 1, 0, 0, 0, 0, 0, 0, 0x80];
    /// mov [rax+8],rdx; mov [rax+10h],r8; mov [rax+18h],rcx
    const FIELDS: &[u8] = &[0x48, 0x89, 0x50, 0x08, 0x4C, 0x89, 0x40, 0x10, 0x48, 0x89, 0x48, 0x18];
    const LIST_LEN: &[u8] = &[0x41, 0xB9, 0x10, 0, 0, 0]; // mov r9d,10h
    const SAME_LIST: &[u8] = &[0x48, 0x89, 0xF9]; // mov rcx,rdi
    const ICON_LINE: &[u8] = &[0xC6, 0x45, 0xE0, 1]; // mov byte [rbp-20h],1
    const BANNER_LINE: &[u8] = &[0xC6, 0x45, 0xE0, 2];
    /// mov ecx,20h; mov edx,8
    const NEW_LINE: &[u8] = &[0xB9, 0x20, 0, 0, 0, 0xBA, 8, 0, 0, 0];
    /// mov edx,8; mov r8d,20h
    const LINE_SIZE: &[u8] = &[0xBA, 8, 0, 0, 0, 0x41, 0xB8, 0x20, 0, 0, 0];
    const VIEW: &[&str] = &["media.viewer_table", "media.open_list"];
    const INFO: &[&str] = &["media.server_info", "media.server_info_drop", "media.alloc"];

    /// The viewer and the lines of "Copy Server Info".
    fn add_views(i: &mut Image) {
        let mut s = |text: &str| i.string(text);
        let (avatar, list, info, icons, banners) = (s(AVATAR), s(LIST), s(SERVER_INFO), s(ICONS), s(BANNERS));
        i.func("open", vec![Lea(Reg::Rax, avatar), b(RET)]);
        let opener = |kind: &[u8]| {
            vec![
                // sub rsp,0A8h; mov r10,[rsp+0D0h]
                b(&[0x48, 0x81, 0xEC, 0xA8, 0, 0, 0, 0x4C, 0x8B, 0x94, 0x24, 0xD0, 0, 0, 0]),
                b(kind),
                b(&[0x48, 0x8D, 0x44, 0x24, 0x48, 0x4C, 0x89, 0x18]), // lea rax,[rsp+48h]; mov [rax],r11
                b(FIELDS),
                // mov [rsp+28h],r10; mov [rsp+20h],r9; mov rcx,rax
                b(&[0x4C, 0x89, 0x54, 0x24, 0x28, 0x4C, 0x89, 0x4C, 0x24, 0x20, 0x48, 0x89, 0xC1]),
                Call("open"),
                b(&[0x48, 0x81, 0xC4, 0xA8, 0, 0, 0, 0xC3]),
            ]
        };
        i.func("avatar", opener(KIND));
        i.func("widget", opener(&[0x49, 0xBB, 3, 0, 0, 0, 0, 0, 0, 0x80]));

        i.func("table", vec![b(&[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x12]), b(RET)]); // mov rax,[rcx]; mov rdx,[rdx]
        i.func(
            "open_list",
            vec![
                b(&[0x48, 0x83, 0xEC, 0x28]), // sub rsp,28h
                // mov rax,[rcx]; mov rax,r8; add rax,r9; add rax,rdx; mov r10,[rsp+50h]; mov rdx,[rsp+58h]
                b(&[0x48, 0x8B, 0x01, 0x4C, 0x89, 0xC0, 0x4C, 0x01, 0xC8, 0x48, 0x01, 0xD0]),
                b(&[0x4C, 0x8B, 0x54, 0x24, 0x50, 0x48, 0x8B, 0x54, 0x24, 0x58]),
                b(&[0x48, 0x8D, 0x4C, 0x24, 0x20]), // lea rcx,[rsp+20h]
                Call("table"),
                b(&[0x48, 0x83, 0xC4, 0x28, 0xC3]),
            ],
        );
        for name in ["game", "game_store"] {
            i.func(name, vec![Lea(Reg::R8, list), b(LIST_LEN), Call("open_list"), b(RET)]);
        }

        i.func("copy_info", vec![b(SAME_LIST), Call("info"), b(SAME_LIST), Call("info_drop"), Lea(Reg::Rdx, info), Call("size"), b(RET)]);
        i.func("alloc", vec![b(RET)]);
        i.func("icon_address", vec![Lea(Reg::Rdx, icons), b(RET)]);
        i.func("banner_address", vec![Lea(Reg::Rdx, banners), b(RET)]);
        i.func(
            "info",
            vec![
                // push rbp; mov rbp,rsp; sub rsp,40h; mov rax,[rcx]; mov rax,rdx; add rax,r8
                b(&[0x55, 0x48, 0x89, 0xE5, 0x48, 0x83, 0xEC, 0x40, 0x48, 0x8B, 0x01, 0x48, 0x89, 0xD0, 0x4C, 0x01, 0xC0]),
                b(NEW_LINE),
                Call("alloc"),
                Call("icon_address"),
                b(ICON_LINE),
                Call("banner_address"),
                b(BANNER_LINE),
                b(&[0x48, 0x83, 0xC4, 0x40, 0x5D, 0xC3]),
            ],
        );
        i.func("info_drop", vec![b(&[0x48, 0x8B, 0x01]), Call("size"), b(LINE_SIZE), Jmp("free")]);
        i.func("free", vec![b(RET)]);
    }

    /// mov eax,[r9]; mov eax,[r9+4]; mov eax,[r9+8]
    const ORIGINAL: &[u8] = &[0x41, 0x8B, 0x01, 0x41, 0x8B, 0x41, 0x04, 0x41, 0x8B, 0x41, 0x08];
    const SCALE: &[u8] = &[0xF3, 0x0F, 0x10, 0x44, 0x24, 0x58]; // movss xmm0,[rsp+58h]
    const KEEP_FORMAT: &[u8] = &[0x8A, 0x44, 0x24, 0x60]; // mov al,[rsp+60h]

    fn add_address(i: &mut Image) {
        let (width, lossless) = (i.string(WIDTH), i.string("quality=lossless"));
        i.func(
            "address",
            vec![
                b(&[0x48, 0x83, 0xEC, 0x28]), // sub rsp,28h
                b(&[0x48, 0x89, 0xC8, 0x48, 0x01, 0xD0, 0x4C, 0x01, 0xC0]), // mov rax,rcx; add rax,rdx; add rax,r8
                b(ORIGINAL),
                b(&[0x48, 0x8B, 0x44, 0x24, 0x50]), // mov rax,[rsp+50h]
                b(SCALE),
                b(KEEP_FORMAT),
                b(&[0x48, 0x8B, 0x44, 0x24, 0x68, 0x8A, 0x44, 0x24, 0x70, 0x8A, 0x44, 0x24, 0x78]), // the last three
                Lea(Reg::Rdx, width),
                Lea(Reg::Rax, lossless),
                b(&[0x48, 0x83, 0xC4, 0x28, 0xC3]),
            ],
        );
        i.func("thumbnail", vec![Lea(Reg::Rdx, width), b(RET)]);
    }

    #[test]
    fn finds_what_makes_a_pictures_address() {
        image().locate().assert_at("media.picture_address", "address");
        let role = &["media.picture_address"];
        assert_missing("no known size", role, |i| i.replace("address", b(ORIGINAL), b(&[0x41, 0x8B, 0x01])));
        assert_missing("another scale", role, |i| i.replace("address", b(SCALE), b(&[0xF2, 0x0F, 0x10, 0x44, 0x24, 0x58])));
        assert_missing("a larger flag", role, |i| i.replace("address", b(KEEP_FORMAT), b(&[0x8B, 0x44, 0x24, 0x60])));
        let two = changed(|i| {
            let same = i.ops("address").clone();
            i.func("address2", same);
        });
        assert_eq!(two.status("media.picture_address"), Ambiguous);
    }

    fn image() -> Image {
        let mut i = Image::default();
        add_views(&mut i);
        add_address(&mut i);
        let (zoom, clamp) = (i.string(ZOOM), i.string(CLAMP));
        i.func("clamp", vec![Lea(Reg::Rcx, clamp), b(RET)]);
        i.func("size", vec![b(RET)]);
        i.func(
            "set_zoom",
            vec![Call("size"), b(&[0x48, 0x89, 0xF9]), Call("ask"), b(AS_LIMIT), Call("clamp"), Lea(Reg::R8, zoom), Call("size"), b(RET)],
        );
        i.func("ask", vec![Call("size"), Jmp("limit")]);
        i.func(
            "limit",
            vec![
                // push rsi; sub rsp,60h; movaps [rsp+50h],xmm8; movaps [rsp+40h],xmm7; movaps [rsp+30h],xmm6
                b(&[0x56, 0x48, 0x83, 0xEC, 0x60, 0x44, 0x0F, 0x29, 0x44, 0x24, 0x50, 0x0F, 0x29, 0x7C, 0x24, 0x40, 0x0F, 0x29, 0x74, 0x24, 0x30]),
                b(KEEP),
                b(&[0x48, 0x8B, 0x01]), // mov rax,[rcx]
                Call("size"),
                // movaps xmm0,xmm6; add rsp,60h; pop rsi; ret
                b(&[0x0F, 0x28, 0xC6, 0x48, 0x83, 0xC4, 0x60, 0x5E, 0xC3]),
            ],
        );
        // Others that name the same view.
        i.func("draw", vec![Call("ask"), Call("size"), Lea(Reg::R8, zoom), b(RET)]);
        i
    }

    fn changed(change: impl FnOnce(&mut Image)) -> Run {
        let mut i = image();
        change(&mut i);
        i.locate()
    }

    #[test]
    fn finds_the_zoom_limit() {
        image().locate().assert_at("media.zoom_limit", "limit");
    }

    fn assert_missing(what: &str, roles: &[&str], change: impl FnOnce(&mut Image)) {
        let run = changed(change);
        for role in roles {
            assert_eq!(run.status(role), Missing, "{what}: {role}");
        }
    }

    #[test]
    fn finds_what_opens_a_picture() {
        let run = image().locate();
        run.assert_at("media.open_avatar", "avatar");
        run.assert_at("media.open_list", "open_list");
        run.assert_at("media.viewer_table", "table");
        run.assert_at("media.server_info", "info");
        run.assert_at("media.server_info_drop", "info_drop");
        run.assert_at("media.alloc", "alloc");
    }

    #[test]
    fn refuses_changed_openers() {
        const PERSON: &[&str] = &["media.open_avatar"];
        assert_missing("another kind", PERSON, |i| i.replace("avatar", b(KIND), b(&[0x49, 0xBB, 2, 0, 0, 0, 0, 0, 0, 0x80])));
        // Person and server the other way round.
        assert_missing("another order", PERSON, |i| {
            i.replace("avatar", b(FIELDS), b(&[0x48, 0x89, 0x50, 0x08, 0x48, 0x89, 0x48, 0x10, 0x4C, 0x89, 0x40, 0x18]));
        });
        let two = changed(|i| {
            let same = i.ops("avatar").clone();
            i.func("avatar2", same);
        });
        assert_eq!(two.status("media.open_avatar"), Ambiguous);
        assert_missing("another name length", VIEW, |i| {
            for f in ["game", "game_store"] {
                i.replace(f, b(LIST_LEN), with32(&[0x41, 0xB9], 0x11, &[]));
            }
        });
        assert_eq!(changed(|i| i.retarget("game", 0, "open")).status("media.open_list"), Ambiguous);
        assert_missing("fewer parameters", VIEW, |i| i.replace("open_list", b(&[0x4C, 0x8B, 0x54, 0x24, 0x50, 0x48, 0x8B, 0x54, 0x24, 0x58]), b(&[0x90])));
    }

    #[test]
    fn refuses_a_changed_server_info() {
        assert_missing("another line size", INFO, |i| i.replace("info", b(NEW_LINE), b(&[0xB9, 0x28, 0, 0, 0, 0xBA, 8, 0, 0, 0])));
        assert_missing("another line size when freed", INFO, |i| i.replace("info_drop", b(LINE_SIZE), b(&[0xBA, 8, 0, 0, 0, 0x41, 0xB8, 0x28, 0, 0, 0])));
        assert_missing("icon and banner swapped", INFO, |i| {
            i.replace("info", b(ICON_LINE), b(&[0x90]));
            i.replace("info", b(BANNER_LINE), b(ICON_LINE));
            i.replace("info", b(&[0x90]), b(BANNER_LINE));
        });
        assert_missing("another list is freed", INFO, |i| {
            *i.ops("copy_info").iter_mut().rfind(|o| **o == b(SAME_LIST)).unwrap() = b(&[0x48, 0x89, 0xF1]);
        });
    }

    #[test]
    fn refuses_a_changed_zoom_limit() {
        let missing = |what: &str, change: fn(&mut Image)| {
            assert_eq!(changed(change).status("media.zoom_limit"), Missing, "{what}");
        };
        missing("no clamp", |i| i.remove_call("set_zoom", "clamp"));
        missing("the result is the value, not the limit", |i| i.replace("set_zoom", b(AS_LIMIT), b(&[0x0F, 0x28, 0xCE])));
        missing("no jump at the end", |i| i.replace("ask", Jmp("limit"), b(RET)));
        missing("one float less", |i| i.replace("limit", b(KEEP), b(&KEEP[..6])));
        missing("another parameter", |i| i.replace("limit", b(&[0x48, 0x8B, 0x01]), b(&[0x48, 0x8B, 0x02])));
        missing("somebody else asks too", |i| i.func("other", vec![Call("limit"), b(RET)]));
        let two = changed(|i| {
            i.func("ask2", vec![Jmp("limit")]);
            i.ops("set_zoom").extend([Call("ask2"), b(AS_LIMIT), Call("clamp"), b(RET)]);
        });
        assert_eq!(two.status("media.zoom_limit"), Ambiguous);
    }
}

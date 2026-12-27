//! The installer window. It shows a `View` and hands clicks to a `Work`,
//! which runs on a second thread. Everything it draws sits on standard
//! controls, so keyboard and screen readers work as in any other window.

use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::checks::Problem;
use crate::look::{animations, colorref, text_scale, wide, Color, Colors};
use crate::paint::{self, buffered, fill, height, inset, measure, text, width, Font, Shapes};
use crate::steps::Agreed;
use crate::view::{view, Action, Answer, Extra, Found, Question, Row, State, Step, Tone, View, INSTALLER};

pub const CLASS: &str = "RuscordInstaller";

const TERMS: &str = "Ruscord changes the Discord app. That is against Discord's terms; use it at your own risk.";
const STARTING: &str = "Starting\u{2026}";

/// What the buttons do. Runs on a second thread.
pub trait Work: Send + Sync + 'static {
    fn check(&self) -> Found;
    /// `say` changes the line while it works. The result is the last line.
    fn run(&self, action: Action, say: &dyn Fn(&str)) -> Result<String, Problem>;
    /// What "Open log" opens.
    fn log(&self) -> Option<PathBuf>;
}

#[derive(Default)]
pub struct Options {
    pub title: String,
    /// Opened by Windows' installed apps to uninstall.
    pub to_uninstall: bool,
    /// For screenshots, instead of the person's settings.
    pub colors: Option<Colors>,
    pub scale: Option<f32>,
}

enum Msg {
    Say(String),
    Found(Found),
    Finished(Action, Found, Result<String, Problem>),
}

const WM_WORK: u32 = WM_APP;
/// Leaves an "&" in a static control's text alone; not in windows-sys.
const SS_NOPREFIX: u32 = 0x80;
const TICK: usize = 1;
const FRAME_MS: u32 = 16;

const HEADING: i32 = 201;
/// The installer's own version, beside the headline.
const OWN: i32 = 206;
const DISCORD: i32 = 202;
const RUSCORD: i32 = 203;
const LINE: i32 = 204;
const NOTE: i32 = 205;
const INSTALL: i32 = 101;
const REPAIR: i32 = 102;
const UNINSTALL: i32 = 103;
const EXTRA: i32 = 104;
/// In reading and Tab order.
const CONTROLS: [i32; 10] = [HEADING, OWN, DISCORD, RUSCORD, LINE, EXTRA, NOTE, INSTALL, REPAIR, UNINSTALL];
const BUTTONS: [i32; 4] = [EXTRA, INSTALL, REPAIR, UNINSTALL];
/// The buttons at the bottom, from left to right.
const BOTTOM: [i32; 3] = [INSTALL, REPAIR, UNINSTALL];

/// Room around a button for the focus ring.
const RING: f32 = 3.0;

struct Fonts {
    heading: Font,
    body: Font,
    small: Font,
    symbol: Font,
}

impl Fonts {
    fn new(scale: f32) -> Self {
        Fonts {
            heading: Font::new(&["Segoe UI Variable Display Semib", "Segoe UI Semibold"], 22.0 * scale, 600),
            body: Font::new(&["Segoe UI Variable Text"], 14.0 * scale, 400),
            small: Font::new(&["Segoe UI Variable Small"], 12.0 * scale, 400),
            symbol: Font::new(&["Segoe Fluent Icons", "Segoe MDL2 Assets"], 16.0 * scale, 400),
        }
    }
}

/// Where everything goes, in pixels of the client area.
#[derive(Clone, Copy)]
struct Layout {
    size: SIZE,
    card: RECT,
    /// The lines between the card's three parts.
    split: [i32; 2],
    places: [RECT; CONTROLS.len()],
}

struct Ui {
    hwnd: HWND,
    work: Arc<dyn Work>,
    send: Sender<Msg>,
    inbox: Receiver<Msg>,
    state: RefCell<State>,
    shown: RefCell<View>,
    colors: Cell<Colors>,
    fonts: RefCell<Fonts>,
    scale: Cell<f32>,
    /// The highest the message part has been, so the window doesn't jump about.
    message: Cell<i32>,
    layout: Cell<Layout>,
    focus: Cell<HWND>,
    busy_since: Cell<Instant>,
    fixed_colors: bool,
    fixed_scale: bool,
}

fn tone_color(c: &Colors, t: Tone) -> Color {
    match t {
        Tone::Good => c.good,
        Tone::Attention => c.attention,
        Tone::Off => c.off,
    }
}

/// The button Enter presses, also the coloured one.
fn default_button(v: &View) -> Option<i32> {
    if v.question.is_some() {
        Some(UNINSTALL)
    } else if v.install {
        Some(INSTALL)
    } else if v.extra == Some(Extra::Retry) {
        Some(EXTRA)
    } else {
        None
    }
}

/// What a screen reader says for a row.
fn spoken(r: &Row) -> String {
    format!("{}: {}", r.name, r.state)
}

fn own_version() -> String {
    format!("Installer {INSTALLER}")
}

fn extra_label(e: Extra) -> &'static str {
    match e {
        Extra::Retry => "Re&try",
        Extra::OpenLog => "Open &log",
        Extra::CloseAnyway => "&Close anyway",
    }
}

fn repair_label(v: &View) -> &'static str {
    if v.updates { "U&pdate" } else { "&Repair" }
}

/// Label of a button at the bottom, and whether it can be pressed. While a
/// question is open they are its answers.
fn bottom(v: &View, i: usize) -> (&'static str, bool) {
    match v.question.map(|q| q.answers()[i]) {
        None => [("&Install", v.install), (repair_label(v), v.repair), ("&Uninstall", v.uninstall)][i],
        Some(None) => ("", false),
        Some(Some(Answer::Cancel)) => ("&Cancel", true),
        Some(Some(Answer::Quit)) => ("&Quit Discord", true),
        Some(Some(Answer::Keep)) => ("&Keep", true),
        Some(Some(Answer::Delete)) => ("&Delete", true),
    }
}

impl Ui {
    fn item(&self, id: i32) -> HWND {
        unsafe { GetDlgItem(self.hwnd, id) }
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale.get()).round() as i32
    }

    /// A hairline: 1 pixel up to 175 %.
    fn thin(&self) -> i32 {
        (self.scale.get() as i32).max(1)
    }

    /// Changes the state and shows it.
    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.borrow_mut());
        let v = view(&self.state.borrow());
        let old = self.shown.replace(v.clone());
        if v == old {
            return;
        }
        // Before a button is disabled, which would leave the keyboard nowhere.
        let focus = unsafe { GetFocus() };
        if let Some(e) = v.extra {
            set_text(self.item(EXTRA), extra_label(e));
        }
        set_text(self.item(DISCORD), &spoken(&v.discord));
        set_text(self.item(RUSCORD), &spoken(&v.ruscord));
        set_text(self.item(LINE), &v.line);
        self.arrange();
        unsafe {
            ShowWindow(self.item(EXTRA), if v.extra.is_some() { SW_SHOWNA } else { SW_HIDE });
            for (i, id) in BOTTOM.into_iter().enumerate() {
                let (label, on) = bottom(&v, i);
                set_text(self.item(id), label);
                EnableWindow(self.item(id), on as i32);
                ShowWindow(self.item(id), if label.is_empty() { SW_HIDE } else { SW_SHOWNA });
            }
            if v.busy && !old.busy {
                self.busy_since.set(Instant::now());
                if animations() {
                    SetTimer(self.hwnd, TICK, FRAME_MS, None);
                }
            } else if !v.busy {
                KillTimer(self.hwnd, TICK);
            }
            RedrawWindow(self.hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
        if focus == self.hwnd || (is_ours(self.hwnd, focus) && (!usable(focus) || v.question != old.question)) {
            self.focus_best();
        }
        if v.line != old.line {
            announce(self.item(LINE), &v.line);
        }
    }

    /// The first thing worth pressing, or the window itself when there is
    /// nothing to do: Enter right after an install must not start a repair.
    fn focus_best(&self) {
        let v = self.shown.borrow().clone();
        let state = self.state.borrow().clone();
        let id = match (&state.step, v.extra) {
            (Step::Done(..), _) => None,
            (Step::Asking(_), _) => Some(UNINSTALL),
            (_, Some(_)) => Some(EXTRA),
            _ if state.to_uninstall && v.uninstall => Some(UNINSTALL),
            _ if v.install => Some(INSTALL),
            _ if v.repair => Some(REPAIR),
            _ if v.uninstall => Some(UNINSTALL),
            _ => None,
        };
        unsafe { SetFocus(id.map_or(self.hwnd, |id| self.item(id))) };
    }

    fn arrange(&self) {
        let l = self.lay_out();
        let old = self.layout.replace(l);
        unsafe {
            for (id, r) in CONTROLS.iter().zip(&l.places) {
                SetWindowPos(self.item(*id), null_mut(), r.left, r.top, width(r), height(r), SWP_NOZORDER | SWP_NOACTIVATE);
            }
            if (l.size.cx, l.size.cy) != (old.size.cx, old.size.cy) {
                let (w, h) = self.outer(l.size);
                SetWindowPos(self.hwnd, null_mut(), 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    fn outer(&self, client: SIZE) -> (i32, i32) {
        let mut r = RECT { left: 0, top: 0, right: client.cx, bottom: client.cy };
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32;
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            AdjustWindowRectExForDpi(&mut r, style, 0, ex, GetDpiForWindow(self.hwnd));
        }
        (width(&r), height(&r))
    }

    fn lay_out(&self) -> Layout {
        let px = |v: f32| self.px(v);
        let fonts = self.fonts.borrow();
        let v = self.shown.borrow();
        let ring = px(RING);
        let (left, right) = (px(24.0), px(24.0 + 408.0));
        let pad = px(16.0);
        let rect = |left, top, right, bottom| RECT { left, top, right, bottom };

        let heading = rect(left, px(14.0), right, px(14.0) + measure(fonts.heading.0, "Ruscord", right).0);
        let (own_h, own_w) = measure(fonts.small.0, &own_version(), right);
        let own_top = heading.top + paint::ascent(fonts.heading.0) - paint::ascent(fonts.small.0);
        let own = rect(right - own_w, own_top, right, own_top + own_h);
        let heading = rect(left, heading.top, own.left - px(8.0), heading.bottom);
        let row = px(44.0);
        let top = heading.bottom + px(12.0);
        let split = [top + row, top + 2 * row];

        let extra_w = v.extra.map_or(0, |e| {
            let label = extra_label(e).replace('&', "");
            (measure(fonts.body.0, &label, right).1 + px(28.0)).max(px(88.0))
        });
        let line_right = right - pad - if extra_w > 0 { extra_w + px(16.0) } else { 0 };
        let line_h = measure(fonts.body.0, &v.line, line_right - left - pad).0;
        // Room for three lines; more makes the window higher.
        let message = px(82.0).max(line_h + px(24.0)).max(self.message.get());
        self.message.set(message);
        let card = rect(left, top, right, split[1] + message);
        let line_top = split[1] + (message - line_h) / 2;
        let line = rect(left + pad, line_top, line_right, line_top + line_h);
        let button_h = px(32.0);
        let extra_top = split[1] + (message - button_h) / 2;
        let extra = rect(right - pad - extra_w, extra_top, right - pad, extra_top + button_h);

        let note_left = left + px(28.0);
        let note_h = measure(fonts.small.0, TERMS, right - note_left).0.max(px(20.0));
        let note = rect(left, card.bottom + px(16.0), right, card.bottom + px(16.0) + note_h);

        let buttons_top = note.bottom + px(20.0);
        let gap = px(8.0);
        let w = (right - left - 2 * gap) / 3;
        let button = |i: i32| {
            let x = left + i * (w + gap);
            inset(&rect(x, buttons_top, if i == 2 { right } else { x + w }, buttons_top + button_h), -ring)
        };
        // Clear of the card's lines and round corners.
        let within = |r: RECT| {
            let thin = self.thin();
            rect(r.left + px(8.0), r.top + thin, r.right - px(8.0), r.bottom)
        };
        Layout {
            size: SIZE { cx: right + left, cy: buttons_top + button_h + px(24.0) },
            card,
            split,
            places: [
                heading,
                own,
                within(rect(card.left, card.top, card.right, split[0])),
                within(rect(card.left, split[0], card.right, split[1])),
                line,
                inset(&extra, -ring),
                note,
                button(0),
                button(1),
                button(2),
            ],
        }
    }

    /// Reads the person's settings again and shows them.
    fn restyle(&self) {
        if !self.fixed_colors {
            self.colors.set(Colors::of_windows());
        }
        if !self.fixed_scale {
            let wanted = unsafe { GetDpiForWindow(self.hwnd) } as f32 / 96.0 * text_scale();
            let area = work_area(self.hwnd);
            // Never bigger than the screen: a small one with a huge text size.
            let fits = (height(&area) as f32 / 420.0).min(width(&area) as f32 / 480.0);
            self.scale.set(wanted.min(fits).max(0.5));
        }
        *self.fonts.borrow_mut() = Fonts::new(self.scale.get());
        self.message.set(0);
        let c = self.colors.get();
        let dark = c.dark as i32;
        let caption = colorref(c.back);
        unsafe {
            // Older Windows versions don't know these and keep their own look.
            DwmSetWindowAttribute(self.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&raw const dark).cast(), 4);
            DwmSetWindowAttribute(self.hwnd, DWMWA_CAPTION_COLOR as u32, (&raw const caption).cast(), 4);
        }
        self.arrange();
        unsafe { RedrawWindow(self.hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN) };
    }

    fn clicked(&self, id: i32) {
        let question = self.shown.borrow().question;
        if let (Some(q), Some(i)) = (question, BOTTOM.iter().position(|b| *b == id)) {
            return self.answer(q, q.answers()[i].unwrap_or(Answer::Cancel));
        }
        let extra = self.shown.borrow().extra;
        match id {
            INSTALL => self.start(Action::Install),
            REPAIR => self.start(Action::Repair),
            UNINSTALL => self.ask(),
            EXTRA => match extra {
                Some(Extra::Retry) => {
                    let failed = match self.state.borrow().step {
                        Step::Failed(a, _) => Some(a),
                        _ => None,
                    };
                    match failed {
                        // Discord may run by now, or not any more.
                        Some(Action::Uninstall(_)) => self.ask(),
                        Some(a) => self.start(a),
                        None => self.check(),
                    }
                }
                Some(Extra::OpenLog) => {
                    if let Some(log) = self.work.log() {
                        let (open, log) = (wide("open"), wide(&log.to_string_lossy()));
                        unsafe { ShellExecuteW(self.hwnd, open.as_ptr(), log.as_ptr(), null(), null(), SW_SHOWNORMAL) };
                    }
                }
                Some(Extra::CloseAnyway) => unsafe {
                    DestroyWindow(self.hwnd);
                },
                None => {}
            },
            _ => {}
        }
    }

    fn ask(&self) {
        if !self.shown.borrow().busy {
            self.update(|s| s.step = Step::Asking(s.first_question()));
        }
    }

    fn answer(&self, q: Question, a: Answer) {
        let uninstall = |keep_settings| match q {
            Question::KeepSettings { quit_discord } => self.start(Action::Uninstall(Agreed { quit_discord, keep_settings })),
            Question::QuitDiscord => {}
        };
        match a {
            Answer::Cancel => self.update(|s| s.step = Step::Ready),
            Answer::Quit => self.update(|s| s.step = Step::Asking(Question::KeepSettings { quit_discord: true })),
            Answer::Keep => uninstall(true),
            Answer::Delete => uninstall(false),
        }
    }

    fn check(&self) {
        self.update(|s| s.step = Step::Checking);
        self.on_thread(|work, send| send(Msg::Found(checked(work))));
    }

    fn start(&self, action: Action) {
        // A click that was already on its way when the first one started.
        if self.shown.borrow().busy {
            return;
        }
        self.update(|s| s.step = Step::Working(action, STARTING.into()));
        self.on_thread(move |work, send| {
            let say = |line: &str| send(Msg::Say(line.into()));
            let result = catch_unwind(AssertUnwindSafe(|| work.run(action, &say)))
                .unwrap_or_else(|_| Err(Problem::Io("Something went wrong. Click Retry to try again.".into())));
            send(Msg::Finished(action, checked(work), result));
        });
    }

    fn on_thread(&self, job: impl FnOnce(&dyn Work, &dyn Fn(Msg)) + Send + 'static) {
        let (work, to, hwnd) = (self.work.clone(), self.send.clone(), self.hwnd as isize);
        std::thread::spawn(move || {
            job(&*work, &|m| {
                // Fails only when the window is gone.
                let _ = to.send(m);
                unsafe { PostMessageW(hwnd as HWND, WM_WORK, 0, 0) };
            });
        });
    }

    fn take(&self, m: Msg) {
        self.update(|s| match m {
            Msg::Say(line) => {
                if let Step::Working(_, l) = &mut s.step {
                    *l = line;
                }
            }
            Msg::Found(found) => {
                s.found = found;
                s.step = Step::Ready;
            }
            Msg::Finished(action, found, result) => {
                s.found = found;
                s.closing = false;
                s.step = match result {
                    Ok(line) => Step::Done(action, line),
                    Err(p) => Step::Failed(action, p),
                };
            }
        });
    }

    fn paint(&self, to: HDC) {
        let mut all = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe { GetClientRect(self.hwnd, &mut all) };
        let (c, l) = (self.colors.get(), self.layout.get());
        let thin = self.thin();
        buffered(to, &all, |dc| {
            fill(dc, &all, c.back);
            Shapes::new(dc).round(&l.card, self.px(8.0) as f32, Some(c.card), Some((c.border, thin as f32)));
            for y in l.split {
                fill(dc, &RECT { left: l.card.left + thin, top: y, right: l.card.right - thin, bottom: y + thin }, c.border);
            }
            if self.shown.borrow().busy {
                self.paint_progress(dc);
            }
        });
    }

    /// The strip that moves while something is being done.
    fn progress_strip(&self) -> RECT {
        let l = self.layout.get();
        let thin = self.thin();
        RECT { left: l.card.left + thin, top: l.split[1], right: l.card.right - thin, bottom: l.split[1] + self.px(2.0).max(2) }
    }

    fn paint_progress(&self, dc: HDC) {
        let (r, c) = (self.progress_strip(), self.colors.get().primary.normal);
        if !animations() {
            return fill(dc, &r, c);
        }
        let turn = self.busy_since.get().elapsed().as_secs_f32() / 1.8 % 1.0;
        // Slow at both ends.
        let at = turn * turn * (3.0 - 2.0 * turn);
        let (w, bar) = (width(&r) as f32, width(&r) as f32 * 0.35);
        let x = r.left + (at * (w + bar) - bar) as i32;
        let (left, right) = (x.max(r.left), (x + bar as i32).min(r.right));
        fill(dc, &RECT { left, right, ..r }, c);
    }

    fn paint_text(&self, to: HDC, id: i32, r: RECT) {
        let (c, fonts, v) = (self.colors.get(), self.fonts.borrow(), self.shown.borrow());
        let on_card = matches!(id, DISCORD | RUSCORD | LINE);
        const ONE: DRAW_TEXT_FORMAT = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        const WRAP: DRAW_TEXT_FORMAT = DT_WORDBREAK | DT_NOPREFIX;
        buffered(to, &r, |dc| {
            fill(dc, &r, if on_card { c.card } else { c.back });
            match id {
                HEADING => text(dc, fonts.heading.0, c.text, "Ruscord", &r, ONE),
                OWN => text(dc, fonts.small.0, c.quiet, &own_version(), &r, ONE | DT_RIGHT),
                LINE => text(dc, fonts.body.0, c.text, &v.line, &r, WRAP),
                NOTE => {
                    text(dc, fonts.symbol.0, c.attention, "\u{E7BA}", &RECT { bottom: r.top + self.px(20.0), ..r }, ONE);
                    let r = RECT { left: r.left + self.px(28.0), ..r };
                    text(dc, fonts.small.0, c.quiet, TERMS, &r, WRAP);
                }
                DISCORD | RUSCORD => {
                    let row = if id == DISCORD { &v.discord } else { &v.ruscord };
                    let pad = self.px(16.0) - self.px(8.0);
                    let r = RECT { left: r.left + pad, right: r.right - pad, ..r };
                    let state_w = measure(fonts.body.0, row.state, width(&r)).1;
                    let dot = self.px(8.0) as f32;
                    let x = (r.right - state_w - self.px(8.0)) as f32 - dot;
                    let name = RECT { right: x as i32 - self.px(8.0), ..r };
                    text(dc, fonts.body.0, c.text, &row.name, &name, ONE | DT_END_ELLIPSIS);
                    text(dc, fonts.body.0, c.quiet, row.state, &r, ONE | DT_RIGHT);
                    let y = r.top as f32 + (height(&r) as f32 - dot) / 2.0 + self.scale.get();
                    Shapes::new(dc).dot(x, y.round(), dot, tone_color(&c, row.tone));
                }
                _ => {}
            }
        });
    }

    fn paint_button(&self, d: &NMCUSTOMDRAW) {
        let (c, fonts) = (self.colors.get(), self.fonts.borrow());
        let button = d.hdr.hwndFrom;
        let id = d.hdr.idFrom as i32;
        let is = |flag: u32| d.uItemState & flag != 0;
        let enabled = unsafe { IsWindowEnabled(button) } != 0;
        let look = if !enabled {
            c.disabled
        } else if default_button(&self.shown.borrow()) == Some(id) {
            c.primary
        } else {
            c.button
        };
        let face = match () {
            _ if is(CDIS_SELECTED) => look.pressed,
            _ if is(CDIS_HOT) => look.hot,
            _ => look.normal,
        };
        let cues = unsafe { SendMessageW(button, WM_QUERYUISTATE, 0, 0) } as u32;
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe { GetClientRect(button, &mut r) };
        let label = get_text(button);
        buffered(d.hdc, &r, |dc| {
            fill(dc, &r, if id == EXTRA { c.card } else { c.back });
            let s = Shapes::new(dc);
            let body = inset(&r, self.px(RING));
            s.round(&body, 4.0 * self.scale.get(), Some(face), Some((look.border, self.thin() as f32)));
            if is(CDIS_FOCUS) && cues & UISF_HIDEFOCUS == 0 {
                s.round(&r, 6.5 * self.scale.get(), None, Some((c.text, self.px(2.0) as f32)));
            }
            drop(s);
            let accel = if cues & UISF_HIDEACCEL != 0 { DT_HIDEPREFIX } else { 0 };
            text(dc, fonts.body.0, look.text, &label, &body, DT_SINGLELINE | DT_CENTER | DT_VCENTER | accel);
        });
    }
}

/// `check`, with a panic turned into something the person can act on.
fn checked(work: &dyn Work) -> Found {
    catch_unwind(AssertUnwindSafe(|| work.check())).unwrap_or_else(|_| Found {
        problems: vec![Problem::Io("Something went wrong while looking for Discord. Click Retry to try again.".into())],
        ..Found::default()
    })
}

fn is_ours(parent: HWND, h: HWND) -> bool {
    !h.is_null() && unsafe { IsChild(parent, h) } != 0
}

fn usable(h: HWND) -> bool {
    unsafe { IsWindowEnabled(h) != 0 && GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_VISIBLE != 0 }
}

fn set_text(h: HWND, s: &str) {
    if get_text(h) != s {
        unsafe { SetWindowTextW(h, wide(s).as_ptr()) };
    }
}

fn get_text(h: HWND) -> String {
    let mut b = vec![0u16; unsafe { GetWindowTextLengthW(h) } as usize + 1];
    let n = unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n as usize])
}

/// Has a screen reader say the new line; nothing else would make it.
fn announce(h: HWND, line: &str) {
    unsafe {
        if UiaClientsAreListening() == 0 {
            return;
        }
        let mut provider = null_mut();
        if UiaHostProviderFromHwnd(h, &mut provider) != 0 || provider.is_null() {
            return;
        }
        let (text, id) = (SysAllocString(wide(line).as_ptr()), SysAllocString(wide("line").as_ptr()));
        UiaRaiseNotificationEvent(provider, NotificationKind_Other, NotificationProcessing_MostRecent, text, id);
        SysFreeString(text);
        SysFreeString(id);
        // IUnknown::Release
        let release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 =
            std::mem::transmute(*(*provider.cast::<*const usize>()).add(2));
        release(provider);
    }
}

fn work_area(h: HWND) -> RECT {
    unsafe {
        let mut m: MONITORINFO = std::mem::zeroed();
        m.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m);
        m.rcWork
    }
}

fn ui<'a>(hwnd: HWND) -> Option<&'a Ui> {
    // Freed in WM_NCDESTROY, the last message a window gets.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Ui).as_ref() }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(ui) = ui(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_WORK => {
            while let Ok(m) = ui.inbox.try_recv() {
                ui.take(m);
            }
            0
        }
        WM_COMMAND => {
            let (id, code) = ((wp & 0xFFFF) as i32, (wp >> 16 & 0xFFFF) as u32);
            let question = ui.shown.borrow().question;
            if let (IDCANCEL, Some(q)) = (id, question) {
                ui.answer(q, Answer::Cancel);
            } else if id == IDCANCEL {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            } else if code == BN_CLICKED && BUTTONS.contains(&id) && usable(ui.item(id)) {
                ui.clicked(id);
            }
            0
        }
        // Enter, when no button has the focus.
        DM_GETDEFID => default_button(&ui.shown.borrow()).map_or(0, |id| (DC_HASDEFID << 16) as isize | id as isize),
        WM_CLOSE => {
            let working = matches!(ui.state.borrow().step, Step::Working(..));
            if working {
                ui.update(|s| s.closing = true);
                ui.focus_best();
            } else {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_ACTIVATE => {
            if wp & 0xFFFF == WA_INACTIVE as usize {
                ui.focus.set(GetFocus());
            } else {
                let last = ui.focus.get();
                if is_ours(hwnd, last) && usable(last) {
                    SetFocus(last);
                } else {
                    ui.focus_best();
                }
            }
            0
        }
        WM_TIMER if wp == TICK => {
            InvalidateRect(hwnd, &ui.progress_strip(), 0);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            ui.paint(dc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_NOTIFY if (*(lp as *const NMHDR)).code == NM_CUSTOMDRAW => {
            ui.paint_button(&*(lp as *const NMCUSTOMDRAW));
            CDRF_SKIPDEFAULT as LRESULT
        }
        WM_DPICHANGED => {
            let r = &*(lp as *const RECT);
            SetWindowPos(hwnd, null_mut(), r.left, r.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            ui.restyle();
            0
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            ui.restyle();
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DESTROY => {
            KillTimer(hwnd, TICK);
            PostQuitMessage(0);
            0
        }
        WM_NCDESTROY => {
            let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Ui;
            drop(Box::from_raw(p));
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The texts are plain static controls, which screen readers know as text,
/// but the installer draws them.
unsafe extern "system" fn text_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match (msg, ui(GetParent(h))) {
        (WM_PAINT, Some(ui)) => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            let dc = BeginPaint(h, &mut ps);
            GetClientRect(h, &mut r);
            ui.paint_text(dc, GetDlgCtrlID(h), r);
            EndPaint(h, &ps);
            0
        }
        (WM_ERASEBKGND, _) => 1,
        // The control's own answer would draw the new text its own way.
        (WM_SETTEXT, _) => DefWindowProcW(h, msg, wp, lp),
        _ => {
            let own: WNDPROC = std::mem::transmute(STATIC_PROC.load(Ordering::Relaxed));
            CallWindowProcW(own, h, msg, wp, lp)
        }
    }
}

/// How a static control answers by itself.
static STATIC_PROC: AtomicIsize = AtomicIsize::new(0);

pub struct Window(HWND);

impl Window {
    /// Creates the window without showing it.
    pub fn create(work: Arc<dyn Work>, options: Options) -> Result<Window, String> {
        let class = wide(CLASS);
        let none = null_mut();
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let hwnd = unsafe {
            let module = GetModuleHandleW(null());
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: module,
                hIcon: paint::icon(GetSystemMetrics(SM_CXICON) * 2),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class.as_ptr(),
                hIconSm: paint::icon(GetSystemMetrics(SM_CXSMICON)),
            };
            // Fails when a second window is made, with the class already there.
            RegisterClassExW(&wc);
            let title = wide(&options.title);
            let at = CW_USEDEFAULT;
            CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, at, at, 100, 100, none, none, module, null())
        };
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let state = State {
            found: Found::default(),
            step: Step::Checking,
            to_uninstall: options.to_uninstall,
            closing: false,
        };
        let scale = options.scale.unwrap_or(1.0);
        let (send, inbox) = channel();
        let ui = Box::new(Ui {
            hwnd,
            work,
            send,
            inbox,
            shown: RefCell::new(view(&state)),
            state: RefCell::new(state),
            colors: Cell::new(options.colors.unwrap_or_else(Colors::of_windows)),
            fonts: RefCell::new(Fonts::new(scale)),
            scale: Cell::new(scale),
            message: Cell::new(0),
            layout: Cell::new(unsafe { std::mem::zeroed() }),
            focus: Cell::new(null_mut()),
            busy_since: Cell::new(Instant::now()),
            fixed_colors: options.colors.is_some(),
            fixed_scale: options.scale.is_some(),
        });
        let v = ui.shown.borrow().clone();
        let own = own_version();
        for id in CONTROLS {
            let (kind, label, on) = match id {
                HEADING => ("Static", "Ruscord", true),
                OWN => ("Static", own.as_str(), true),
                DISCORD => ("Static", spoken(&v.discord).leak() as &str, true),
                RUSCORD => ("Static", spoken(&v.ruscord).leak() as &str, true),
                LINE => ("Static", v.line.as_str(), true),
                NOTE => ("Static", TERMS, true),
                INSTALL => ("Button", "&Install", v.install),
                REPAIR => ("Button", repair_label(&v), v.repair),
                UNINSTALL => ("Button", "&Uninstall", v.uninstall),
                _ => ("Button", "", true),
            };
            let style = WS_CHILD
                | if kind == "Static" { SS_NOPREFIX } else { WS_TABSTOP | BS_PUSHBUTTON as u32 }
                | if id == EXTRA { 0 } else { WS_VISIBLE }
                | if on { 0 } else { WS_DISABLED };
            let (kind, label) = (wide(kind), wide(label));
            unsafe {
                let h = CreateWindowExW(0, kind.as_ptr(), label.as_ptr(), style, 0, 0, 0, 0, hwnd, id as isize as HMENU, null_mut(), null());
                if !BUTTONS.contains(&id) {
                    STATIC_PROC.store(GetWindowLongPtrW(h, GWLP_WNDPROC), Ordering::Relaxed);
                    SetWindowLongPtrW(h, GWLP_WNDPROC, text_proc as *const () as isize);
                }
            }
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ui) as isize);
            // No focus ring until the keyboard is used.
            SendMessageW(hwnd, WM_CHANGEUISTATE, UIS_INITIALIZE as usize, 0);
        }
        let w = Window(hwnd);
        w.ui().restyle();
        Ok(w)
    }

    fn ui(&self) -> &Ui {
        ui(self.0).expect("the window is open")
    }

    /// Shows the window, runs the first check and stays until it is closed.
    pub fn run(self) {
        let u = self.ui();
        let (area, (w, h)) = (work_area(self.0), u.outer(u.layout.get().size));
        let (x, y) = (area.left + (width(&area) - w) / 2, area.top + (height(&area) - h) / 2);
        unsafe {
            SetWindowPos(self.0, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
            let animated = animations();
            u.on_thread(|work, send| send(Msg::Found(checked(work))));
            if animated {
                SetTimer(self.0, TICK, FRAME_MS, None);
            }
            ShowWindow(self.0, SW_SHOWNORMAL);
            SetForegroundWindow(self.0);
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                if IsDialogMessageW(self.0, &m) == 0 {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
        }
    }

    /// A picture of the window in a given state. It is drawn outside every
    /// screen and never gets the focus.
    pub fn picture(&self, state: State, to: &std::path::Path) -> Result<(), String> {
        let u = self.ui();
        // As high as in a window that opens with this.
        u.message.set(0);
        u.update(|s| *s = state);
        unsafe {
            let ex = GetWindowLongPtrW(self.0, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(self.0, GWL_EXSTYLE, (ex | WS_EX_NOACTIVATE) as isize);
            SetWindowPos(self.0, null_mut(), -20000, -20000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            // As opened with the mouse, whatever was used last.
            let hide = (UISF_HIDEFOCUS | UISF_HIDEACCEL) << 16 | UIS_SET;
            SendMessageW(self.0, WM_CHANGEUISTATE, hide as usize, 0);
            ShowWindow(self.0, SW_SHOWNOACTIVATE);
            RedrawWindow(self.0, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW);
            // Buttons fade into a new look.
            let start = Instant::now();
            while start.elapsed().as_millis() < 600 {
                pump();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            DwmFlush();
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetWindowRect(self.0, &mut r);
            // Without the invisible edge around every window.
            let mut seen = r;
            DwmGetWindowAttribute(self.0, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&raw mut seen).cast(), size_of::<RECT>() as u32);
            let screen = GetDC(null_mut());
            let (all, cut) = (CreateCompatibleDC(screen), CreateCompatibleDC(screen));
            let whole = CreateCompatibleBitmap(screen, width(&r), height(&r));
            let bitmap = CreateCompatibleBitmap(screen, width(&seen), height(&seen));
            let old = (SelectObject(all, whole), SelectObject(cut, bitmap));
            // Windows brings a window outside the screens up to date only
            // when it is asked for, so the first picture is an old one.
            let print = || windows_sys::Win32::Storage::Xps::PrintWindow(self.0, all, PW_RENDERFULLCONTENT);
            print();
            std::thread::sleep(std::time::Duration::from_millis(100));
            DwmFlush();
            let ok = print();
            BitBlt(cut, 0, 0, width(&seen), height(&seen), all, seen.left - r.left, seen.top - r.top, SRCCOPY);
            SelectObject(all, old.0);
            SelectObject(cut, old.1);
            DeleteObject(whole);
            DeleteDC(all);
            DeleteDC(cut);
            ReleaseDC(null_mut(), screen);
            let saved = if ok != 0 { paint::save_png(bitmap, to) } else { Err("PrintWindow failed".into()) };
            DeleteObject(bitmap);
            saved
        }
    }
}

/// Handles the messages that are waiting.
fn pump() {
    unsafe {
        let mut m: MSG = std::mem::zeroed();
        while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    /// Fails its first run, then works. Waits for `go` before each result.
    struct Script {
        ran: Mutex<Vec<Action>>,
        go: Mutex<Receiver<()>>,
    }

    impl Work for Script {
        fn check(&self) -> Found {
            let ran = self.ran.lock().unwrap_or_else(|e| e.into_inner());
            let installed = ran.len() > 1 && !matches!(ran.last(), Some(Action::Uninstall(_)));
            // Each action leaves another version.
            let version = installed.then(|| format!("0.0.{}", ran.len()));
            Found { version, compared: None, discord: Some("2.0.1".into()), installed, problems: Vec::new(), phoenix_runs: installed }
        }

        fn run(&self, action: Action, say: &dyn Fn(&str)) -> Result<String, Problem> {
            say("Copying");
            self.go.lock().unwrap().recv().unwrap();
            let mut ran = self.ran.lock().unwrap_or_else(|e| e.into_inner());
            ran.push(action);
            match ran.len() {
                1 => Err(Problem::DiscordRunning),
                2 => Ok("Ruscord is working.".into()),
                3 => panic!("a bug in a step"),
                _ => Ok("Ruscord is removed.".into()),
            }
        }

        fn log(&self) -> Option<PathBuf> {
            None
        }
    }

    fn until(what: &str, ok: impl Fn() -> bool) {
        let start = Instant::now();
        while !ok() {
            assert!(start.elapsed() < Duration::from_secs(10), "never happened: {what}");
            pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The window is never shown.
    #[test]
    fn buttons_run_the_steps_and_the_window_shows_the_result() {
        let (go, wait) = channel();
        let work = Arc::new(Script { ran: Mutex::default(), go: Mutex::new(wait) });
        let w = Window::create(work.clone(), Options::default()).unwrap();
        let u = w.ui();
        let line = || get_text(u.item(LINE));
        let on = |id| usable(u.item(id));
        let click = |id| unsafe { SendMessageW(w.0, WM_COMMAND, id as usize, u.item(id) as isize) };
        let step = || u.state.borrow().step.clone();

        u.check();
        assert!(!on(INSTALL) && !on(REPAIR) && !on(UNINSTALL) && !on(EXTRA), "nothing to press while it looks");
        until("ready", || on(INSTALL));
        assert_eq!(get_text(u.item(DISCORD)), "Discord (Phoenix 2.0.1): ready");
        assert!(!on(REPAIR) && !on(UNINSTALL) && !on(EXTRA));

        click(INSTALL);
        until("the step's line", || line() == "Copying");
        click(INSTALL);
        assert!(!on(INSTALL));
        // Closing asks, and leaves the window open.
        unsafe { SendMessageW(w.0, WM_CLOSE, 0, 0) };
        assert!(on(EXTRA) && line().contains("isn't finished"), "{}", line());
        assert_eq!(get_text(u.item(EXTRA)), "&Close anyway");
        go.send(()).unwrap();
        until("the problem", || line() == Problem::DiscordRunning.message());
        assert_eq!(get_text(u.item(EXTRA)), "Re&try");

        click(EXTRA);
        go.send(()).unwrap();
        until("the result", || line() == "Ruscord is working.");
        assert!(!on(INSTALL) && on(REPAIR) && on(UNINSTALL) && !on(EXTRA));
        assert_eq!(*work.ran.lock().unwrap(), [Action::Install, Action::Install], "Retry repeats the action");
        let row = || get_text(u.item(RUSCORD));
        assert_eq!(row(), "Ruscord (0.0.2): working");
        // What a screen reader finds after the headline.
        let own = unsafe { GetWindow(u.item(HEADING), GW_HWNDNEXT) };
        assert_eq!((get_text(own), get_text(u.item(HEADING))), (format!("Installer {INSTALLER}"), "Ruscord".into()));

        // A bug in a step must not leave the window busy for ever.
        click(REPAIR);
        go.send(()).unwrap();
        until("the end", || matches!(step(), Step::Failed(Action::Repair, Problem::Io(_))));
        assert_eq!(row(), "Ruscord (0.0.3): installed");

        // Uninstalling asks first; Cancel and Esc change nothing.
        let label = |id| get_text(u.item(id));
        click(UNINSTALL);
        assert_eq!(line(), Question::QuitDiscord.text());
        assert_eq!((label(REPAIR).as_str(), label(UNINSTALL).as_str(), on(INSTALL)), ("&Cancel", "&Quit Discord", false));
        click(REPAIR);
        assert_eq!((step(), label(UNINSTALL).as_str()), (Step::Ready, "&Uninstall"));
        click(UNINSTALL);
        click(UNINSTALL);
        assert_eq!(line(), "Keep my Ruscord settings and DM categories?");
        assert_eq!([INSTALL, REPAIR, UNINSTALL].map(label), ["&Cancel", "&Delete", "&Keep"]);
        unsafe { SendMessageW(w.0, WM_COMMAND, IDCANCEL as usize, 0) };
        assert_eq!(step(), Step::Ready);
        click(UNINSTALL);
        click(UNINSTALL);
        click(REPAIR);
        go.send(()).unwrap();
        until("the uninstall", || matches!(step(), Step::Done(..) | Step::Failed(..)));
        assert_eq!(row(), "Ruscord: not installed");
        let agreed = Agreed { quit_discord: true, keep_settings: false };
        let ran = work.ran.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(ran[3..], [Action::Uninstall(agreed)], "and nothing ran before the answers");
        drop(ran);

        unsafe { SendMessageW(w.0, WM_CLOSE, 0, 0) };
        assert_eq!(unsafe { IsWindow(w.0) }, 0, "closes at once when nothing is being done");
    }

    /// As in the installer: `system_dlls.rs`. With the real steps, on a made-up
    /// PC. The window is never shown.
    #[test]
    fn opens_and_closes_with_windows_own_dlls_only() {
        use windows_sys::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
        assert_ne!(unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }, 0);
        let (pc, source, t) = crate::steps::tests::ready();
        let before = pc.state();
        let w = Window::create(Arc::new(crate::work::tests::work(t, source)), Options::default()).unwrap();
        let u = w.ui();
        u.check();
        until("the look at the PC", || get_text(u.item(LINE)) == Problem::PhoenixOff.message());
        let file = pc.dir.path().join("window.png");
        let now = u.state.borrow().clone();
        w.picture(now, &file).unwrap();
        assert!(std::fs::metadata(&file).unwrap().len() > 5000);
        std::fs::remove_file(&file).unwrap();
        unsafe { SendMessageW(w.0, WM_CLOSE, 0, 0) };
        assert_eq!(unsafe { IsWindow(w.0) }, 0);
        assert_eq!(pc.state(), before, "nothing was changed");
    }

    #[test]
    fn everything_fits_at_every_size() {
        let work = Arc::new(crate::fake::Fake { installed: false.into(), pause: Duration::ZERO });
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25] {
            let w = Window::create(work.clone(), Options { scale: Some(scale), ..Options::default() }).unwrap();
            let u = w.ui();
            let long = "A long reason from the log that goes on and on. ".repeat(12);
            for problem in [Problem::PhoenixOff, Problem::DidNotLoad(long)] {
                u.update(|s| s.step = Step::Failed(Action::Install, problem));
                let l = u.layout.get();
                let at = |id| l.places[CONTROLS.iter().position(|c| *c == id).unwrap()];
                for (id, r) in CONTROLS.iter().zip(&l.places) {
                    assert!(r.left >= 0 && r.top >= 0 && r.right <= l.size.cx && r.bottom <= l.size.cy, "{id} at {scale}");
                }
                assert!(at(LINE).top >= l.split[1] && at(LINE).bottom <= l.card.bottom, "line at {scale}");
                let (name, own) = (at(HEADING), at(OWN));
                assert!(name.right < own.left && own.right == l.card.right && own.bottom < l.card.top, "headline at {scale}");
                for (id, font, label) in [(HEADING, &u.fonts.borrow().heading, "Ruscord"), (OWN, &u.fonts.borrow().small, own_version().as_str())] {
                    assert!(measure(font.0, label, 9999).1 <= width(&at(id)) && measure(font.0, label, 9999).0 <= height(&at(id)), "{label} at {scale}");
                }
                assert!(at(LINE).right <= at(EXTRA).left && l.card.bottom <= at(NOTE).top, "at {scale}");
                for (id, label) in [(INSTALL, "Install"), (UNINSTALL, "Uninstall"), (UNINSTALL, "Quit Discord")] {
                    let room = width(&at(id)) - 2 * u.px(RING + 8.0);
                    assert!(measure(u.fonts.borrow().body.0, label, 9999).1 <= room, "{label} at {scale}");
                }
            }
            unsafe { DestroyWindow(w.0) };
        }
    }
}

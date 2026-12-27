//! The two windows of a plugin: what is to be known about it, and its options.
//! Each change of an option is saved at once.

use std::ffi::c_void;

use serde_json::Value;

use super::draw::{switch, El, Switch, SwitchRow};
use super::message::{Action, Carried, Message, VTable};
use crate::log;
use crate::plugins::options::{Kind, Opt, Range, MAX_TEXT};
use crate::plugins::Plugin;
use crate::shared::field::{self, Field};
use crate::shared::modal::{self, After, Color, Content, Draw, Event, Place, Style};

/// Saves an option and sets it. Gets the app for what else must be redrawn.
pub type Save = fn(*mut c_void, &'static Plugin, &'static Opt, Value) -> Result<(), String>;

/// What this Discord has for them. Without one there is a plainer way, or the
/// value is only shown.
#[derive(Clone, Copy)]
pub struct Controls {
    pub switch_row: Option<SwitchRow>,
    pub field: Option<field::Parts>,
}

pub struct InfoWindow {
    pub plugin: &'static Plugin,
    /// Why it does not run.
    pub problem: Option<&'static str>,
}

impl InfoWindow {
    /// Ready to open.
    pub fn window(self) -> modal::Window {
        modal::Window::new("plugin-info", self.plugin.name, modal::Size::Large, self)
    }
}

/// What it does, and why it does not run.
fn about(d: &Draw, plugin: &Plugin, problem: Option<&str>) -> El {
    let mut top = vec![d.text(Style::Body, Color::Default, plugin.description)];
    top.extend(problem.map(|p| d.text(Style::Small, Color::Bad, p)));
    top.extend(plugin.notice.map(|n| d.card(Some(Color::Card), 12.0, 8.0, d.text(Style::Body, Color::Default, n))));
    d.column(12.0, top)
}

fn authors(d: &Draw, plugin: &Plugin) -> El {
    let mut authors = vec![d.text(Style::Title, Color::Strong, "Authors")];
    for (n, o) in plugin.origin.all().enumerate() {
        let what = match n {
            _ if o.is_custom() => "Made by",
            0 => "Original by",
            _ => "Also after the one by",
        };
        authors.push(d.text(Style::Body, Color::Default, &format!("{what} {}.", o.by())));
        // Not to click: what opens a link in Discord wants the window, and
        // Discord does not tell a dialog which one it is in.
        authors.extend((!o.source.is_empty()).then(|| d.text(Style::Small, Color::Subtle, o.source)));
    }
    if !plugin.origin.is_custom() {
        authors.push(d.text(Style::Body, Color::Default, "Thank you for the idea and all the work!"));
    }
    d.column(8.0, authors)
}

impl Content for InfoWindow {
    fn draw(&mut self, d: &Draw) -> El {
        d.column(24.0, vec![about(d, self.plugin, self.problem), authors(d, self.plugin)])
    }

    fn on(&mut self, _: Event, _: &Place) -> After {
        After::Nothing
    }
}

/// Its card has only the gear, so this window also tells what `InfoWindow` does.
pub struct PluginWindow {
    plugin: &'static Plugin,
    /// Why it does not run.
    problem: Option<&'static str>,
    /// Unique in Discord's window, one for each option.
    ids: &'static [&'static str],
    controls: Controls,
    save: Save,
    /// The choice whose list is open.
    open: Option<usize>,
    states: Vec<State>,
}

/// Of an option.
#[derive(Default)]
struct State {
    /// What stands in the field, if that is not what is set.
    typed: Option<String>,
    error: Option<String>,
}

// What a click gives, besides the option's number: one of these, or the number
// of a choice.
const FLIP: u64 = 1 << 32;
const OPEN: u64 = 2 << 32;
const LESS: u64 = 3 << 32;
const MORE: u64 = 4 << 32;

impl PluginWindow {
    pub fn new(plugin: &'static Plugin, problem: Option<&'static str>, ids: &'static [&'static str], controls: Controls, save: Save) -> PluginWindow {
        let states = plugin.options.iter().map(|_| State::default()).collect();
        PluginWindow { plugin, problem, ids, controls, save, open: None, states }
    }

    /// Ready to open.
    pub fn window(self) -> modal::Window {
        modal::Window::new("plugin-settings", format!("{} Settings", self.plugin.name), modal::Size::Large, self).reading(read)
    }

    fn option(&self, d: &Draw, n: usize, opt: &'static Opt) -> El {
        let about = || (!opt.description.is_empty()).then(|| d.text(Style::Small, Color::Subtle, opt.description));
        let mut parts = Vec::new();
        match (&opt.kind, self.controls.switch_row, self.ids.get(n)) {
            (Kind::Switch { .. }, Some(row), Some(id)) => {
                let s = Switch { action: Action::Option(n), id, name: opt.name, description: "", on: opt.on(), enabled: true, info: None, settings: None };
                // SAFETY: Discord draws now, with this theme, and `read` knows
                // the message.
                parts.push(unsafe { switch(row, &s, about(), true, d.theme()) });
            }
            _ => {
                let mut head = vec![d.text(Style::BodyMedium, Color::Strong, opt.name)];
                head.extend(about());
                parts.push(d.column(4.0, head));
                parts.push(self.control(d, n, opt));
            }
        }
        if opt.restart {
            parts.push(d.text(Style::Small, Color::Muted, "Applies the next time Discord starts."));
        }
        if let Some(error) = &self.states[n].error {
            parts.push(d.text(Style::Small, Color::Bad, error));
        }
        d.column(8.0, parts)
    }

    /// What stands below the name.
    fn control(&self, d: &Draw, n: usize, opt: &'static Opt) -> El {
        let data = |what: u64| [n as u64, what];
        match opt.kind {
            Kind::Switch { .. } => d.row(0.0, vec![d.button(if opt.on() { "On" } else { "Off" }, modal::Kind::Other, data(FLIP))]),
            Kind::Choice { choices, .. } => {
                let now = d.row(8.0, vec![d.text(Style::Body, Color::Default, choices[opt.chosen()].1), d.text(Style::Body, Color::Muted, "\u{25BE}")]);
                let mut all = vec![d.press(d.card(Some(Color::Card), 10.0, 8.0, now), data(OPEN))];
                if self.open == Some(n) {
                    let choice = |(c, (_, name)): (usize, &(&str, &str))| {
                        let background = (c == opt.chosen()).then_some(Color::Chosen);
                        d.press(d.card(background, 8.0, 4.0, d.text(Style::Body, Color::Default, name)), data(c as u64))
                    };
                    all.push(d.card(Some(Color::Card), 4.0, 8.0, d.column(0.0, choices.iter().enumerate().map(choice).collect())));
                }
                d.column(4.0, all)
            }
            Kind::Number { .. } => {
                let step = |sign: &str, what| d.press(d.tile(Color::Button, 40.0, 40.0, 8.0, Some(d.text(Style::Body, Color::ButtonText, sign))), data(what));
                let steps = d.row(8.0, vec![step("\u{2212}", LESS), step("+", MORE)]);
                d.beside(8.0, 88.0, steps, self.field(d, n, &opt.value().to_string()))
            }
            Kind::Slider { marks, .. } => {
                let names: Vec<String> = marks.iter().map(f64::to_string).collect();
                let now = opt.value();
                let far = |n: &usize| (marks[*n] - now).abs();
                let chosen = (0..marks.len()).min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(0);
                let exact = far(&chosen) < 1e-6;
                let mut parts = vec![d.slider(&names, chosen, exact, |mark| data(mark as u64))];
                parts.extend((!exact).then(|| d.text(Style::Small, Color::Muted, &format!("Now {}", (now * 100.0).round() / 100.0))));
                d.column(4.0, parts)
            }
            Kind::Text { .. } => self.field(d, n, &opt.typed()),
        }
    }

    fn field(&self, d: &Draw, n: usize, set: &str) -> El {
        let text = self.states[n].typed.as_deref().unwrap_or(set);
        let field = self.controls.field.as_ref().zip(self.ids.get(n)).and_then(|(parts, id)| {
            // SAFETY: as for the switch.
            unsafe { field::draw(parts, &Field { number: n.try_into().ok()?, id, text, hint: self.plugin.options[n].name }, d.theme()) }
        });
        field.unwrap_or_else(|| d.text(Style::Body, Color::Default, text))
    }

    /// What the event sets which option to. `None`: nothing to save.
    fn change(&mut self, event: Event) -> Option<(usize, &'static Opt, Value)> {
        let n = match event {
            Event::Click([n, _]) => usize::try_from(n).ok()?,
            Event::Text(n, _) => n.into(),
        };
        let opt = *self.plugin.options.get(n)?;
        let state = self.states.get_mut(n)?;
        state.error = None;
        let value = match (&opt.kind, event) {
            (Kind::Switch { .. }, Event::Click([_, FLIP])) => (!opt.on()).into(),
            (Kind::Choice { .. }, Event::Click([_, OPEN])) => {
                self.open = (self.open != Some(n)).then_some(n);
                return None;
            }
            (Kind::Choice { choices, .. }, Event::Click([_, c])) => {
                self.open = None;
                choices.get(usize::try_from(c).ok()?)?.0.into()
            }
            (Kind::Slider { marks, .. }, Event::Click([_, mark])) => (*marks.get(usize::try_from(mark).ok()?)?).into(),
            (Kind::Number { range, .. }, Event::Click([_, what @ (LESS | MORE)])) => {
                state.typed = None;
                stepped(range, opt.value(), what == MORE).into()
            }
            (Kind::Number { range, .. }, Event::Text(_, text)) => {
                let number = text.trim().replace(',', ".").parse().ok().filter(|v| (range.min..=range.max).contains(v));
                state.typed = Some(text);
                if number.is_none() {
                    state.error = Some(format!("Enter a number from {} to {}.", range.min, range.max));
                }
                number?.into()
            }
            (Kind::Text { .. }, Event::Text(_, text)) => {
                if text.len() > MAX_TEXT {
                    state.error = Some("This text is too long.".into());
                    state.typed = Some(text);
                    return None;
                }
                state.typed = None;
                text.into()
            }
            _ => return None,
        };
        Some((n, opt, value))
    }
}

/// The next step up or down, within the range.
fn stepped(range: &Range, now: f64, up: bool) -> f64 {
    let next = if up { now + range.step } else { now - range.step };
    // Or 0.1 and 0.2 would make 0.30000000000000004.
    ((next * 1e6).round() / 1e6).clamp(range.min, range.max)
}

/// What the switches and fields in the window say.
unsafe fn read(message: *const Message, vtable: *const VTable) -> Option<Event> {
    match (Carried { message, vtable }).action() {
        Some(Action::Option(n)) => Some(Event::Click([n as u64, FLIP])),
        Some(_) => None,
        None => field::read(message, vtable).map(|(n, text)| Event::Text(n, text)),
    }
}

impl Content for PluginWindow {
    fn draw(&mut self, d: &Draw) -> El {
        let options = d.column(20.0, self.plugin.options.iter().enumerate().map(|(n, opt)| self.option(d, n, opt)).collect());
        d.column(24.0, vec![about(d, self.plugin, self.problem), options, authors(d, self.plugin)])
    }

    fn on(&mut self, event: Event, place: &Place) -> After {
        if let Some((n, opt, value)) = self.change(event) {
            let typed = value.as_str().map(String::from);
            if let Err(e) = (self.save)(place.app, self.plugin, opt, value) {
                log::append(&format!("plugin {}: {} was not saved: {e}", self.plugin.id, opt.key));
                let state = &mut self.states[n];
                state.error = Some("Could not be saved. The log says why.".into());
                if let Kind::Text { .. } = opt.kind {
                    // Nothing that was typed gets lost.
                    state.typed = typed;
                }
            }
        }
        After::Redraw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::choices::Choices;
    use crate::plugins::origin::Origin;
    use crate::settings::draw::{SmolStr, SwitchOpts};
    use crate::settings::message::VTABLE;
    use crate::shared::heap;
    use crate::shared::modal::tests::{made, shown, take};
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        static CHOICES: RefCell<Option<Choices>> = const { RefCell::new(None) };
        static SAVED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn save(app: *mut c_void, plugin: &'static Plugin, opt: &'static Opt, value: Value) -> Result<(), String> {
        assert_eq!(app as usize, 8);
        SAVED.with_borrow_mut(|s| s.push(format!("{} {} {value}", plugin.id, opt.key)));
        CHOICES.with_borrow_mut(|c| c.as_mut().ok_or("disk full")?.set_option(plugin, opt, value))
    }

    unsafe fn str_of(t: *const u8) -> &'static str {
        let [_, ptr, len] = *(t as *const [usize; 3]);
        std::str::from_utf8(std::slice::from_raw_parts(ptr as *const u8, len)).unwrap()
    }
    unsafe extern "C-unwind" fn switch_row(id: *mut SmolStr, label: *mut SmolStr, opts: *mut SwitchOpts, on: u8, disabled: u8, m: *const Message, v: *const VTable, _: *const u8) -> El {
        let description = (opts as *const El).add(7).read();
        let description = if description.is_null() { "none".into() } else { take(description) };
        let event = read(m, v).unwrap();
        heap::drop_rc(m.cast(), (&raw const *v).cast());
        made(format!("SWITCH {} {:?} on={on} off={disabled} {event:?} <{description}>", str_of(id.cast()), str_of(label.cast())))
    }
    fn field() -> El {
        made(format!("FIELD {}", field::tests::LOG.take().pop().unwrap()))
    }

    const IDS: &[&str] = &["id-0", "id-1", "id-2", "id-3"];
    const RANGE: Range = Range { min: 1.0, max: 2.0, step: 0.1 };

    /// A window of its own for each test, with one option of each kind.
    fn window() -> PluginWindow {
        let opt = |o: Opt| -> &'static Opt { Box::leak(Box::new(o)) };
        let options = vec![
            opt(Opt::switch("s", "Log", "Keeps x.", true)),
            opt(Opt::choice("c", "Style", "", &[("red", "Red text"), ("bar", "Red bar")], 1)),
            opt(Opt::number("n", "Zoom", "How much.", RANGE, 1.1).at_restart()),
            opt(Opt::text("t", "Ignore", "Ids.", "12")),
        ];
        with(options)
    }

    fn with(options: Vec<&'static Opt>) -> PluginWindow {
        let plugin = Plugin { id: "x", name: "X", origin: Origin::TEST, description: "Does x.", needs: &[], notice: None, options: options.leak(), start: |_| Ok(()), status: None };
        let controls = Controls { switch_row: Some(switch_row), field: Some(field::tests::parts_with(field)) };
        PluginWindow::new(Box::leak(Box::new(plugin)), None, IDS, controls, save)
    }

    fn drawn(w: &mut PluginWindow) -> String {
        shown(|d| w.draw(d))
    }

    /// Whether these stand in the window in this order.
    fn in_order(all: &str, parts: &[&str]) {
        let mut rest = all;
        for part in parts {
            let at = rest.find(part).unwrap_or_else(|| panic!("no {part} there in {all}"));
            rest = &rest[at + part.len()..];
        }
    }

    const PLACE: Place = Place { app: 8 as _ };

    /// The home of the choices; it goes with the test.
    struct Home(PathBuf);
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn home(test: &str) -> Home {
        let home = std::env::temp_dir().join(format!("ruscord-window-{test}-{}", std::process::id()));
        CHOICES.set(Some(Choices::load(&home)));
        Home(home)
    }

    fn click(w: &mut PluginWindow, n: u64, what: u64) -> Vec<String> {
        assert_eq!(w.on(Event::Click([n, what]), &PLACE), After::Redraw);
        SAVED.take()
    }
    fn typing(w: &mut PluginWindow, n: u8, text: &str) -> Vec<String> {
        assert_eq!(w.on(Event::Text(n, text.into()), &PLACE), After::Redraw);
        SAVED.take()
    }

    fn info(origin: Origin, notice: Option<&'static str>, problem: Option<&'static str>) -> String {
        static OPT: Opt = Opt::switch("s", "Log", "Keeps x.", true);
        let plugin = Plugin { id: "x", name: "X", origin, description: "Does x.", needs: &[], notice, options: vec![&OPT].leak(), start: |_| Ok(()), status: None };
        let mut w = InfoWindow { plugin: Box::leak(Box::new(plugin)), problem };
        assert_eq!(w.on(Event::Click([0, FLIP]), &PLACE), After::Nothing);
        shown(|d| w.draw(d))
    }

    #[test]
    fn the_information_tells_all_and_sets_nothing() {
        const THANKS: &str = "\"Thank you for the idea and all the work!\"";
        const FIRST: [&str; 3] = ["style=6 ink=c1 \"Authors\"", "\"Original by Ann and Bo, for Vencord.\"", "\"https://github.com/x/y\""];
        let all = info(Origin::TEST, None, None);
        in_order(&all, &["style=12 ink=c0 \"Does x.\"", FIRST[0], FIRST[1], FIRST[2], THANKS]);
        for no in ["ink=cb", "Also", "click:", "SWITCH", "Log", "Settings"] {
            assert!(!all.contains(no), "{no} in {all}");
        }
        in_order(&info(Origin::TEST, Some("Tells x."), Some("Could not start.")), &["\"Does x.\"", "ink=cb \"Could not start.\"", "\"Tells x.\"", FIRST[0]]);
        static SECOND: Origin = Origin::better_discord("https://github.com/z", &["Cy"]);
        in_order(&info(Origin::TEST.and(&SECOND), None, None), &[FIRST[1], FIRST[2], "\"Also after the one by Cy, for BetterDiscord.\"", "\"https://github.com/z\"", THANKS]);
        let custom = info(Origin::custom("https://a.b", &["Di"]), None, None);
        in_order(&custom, &[FIRST[0], "\"Made by Di.\"", "\"https://a.b\""]);
        assert!(!custom.contains("Original") && !custom.contains(THANKS), "{custom}");
        assert!(!info(Origin::custom("", &["Di"]), None, None).contains("\"\""), "no empty line without a link");
    }

    #[test]
    fn the_settings_also_tell_what_the_information_does() {
        let mut w = window();
        w.problem = Some("Could not start.");
        in_order(&drawn(&mut w), &["\"Does x.\"", "ink=cb \"Could not start.\"", "\"Log\"", "\"Ignore\"", "\"Authors\"", "\"Original by Ann and Bo, for Vencord.\""]);
        assert!(!drawn(&mut window()).contains("ink=cb"));
        let (settings, info) = (window().window(), InfoWindow { plugin: window().plugin, problem: None }.window());
        assert_eq!([settings.title(), info.title()], ["X Settings", "X"]);
    }

    #[test]
    fn each_option_has_its_control() {
        let all = drawn(&mut window());
        in_order(&all, &[
            "SWITCH id-0 \"Log\" on=1 off=0 Click([0, 4294967296]) <el min0 style=f ink=d0 \"Keeps x.\">",
            "style=13 ink=c1 \"Style\"", "\"Red bar\"", "click:",
            "\"Zoom\"", "\"How much.\"", "\"\u{2212}\"", "\"+\"", "FIELD new id-2 \"1.1\"", "\"Applies the next time Discord starts.\"",
            "\"Ignore\"", "\"Ids.\"", "FIELD new id-3 \"12\"",
        ]);
        assert!(!all.contains("Red text"), "the list is closed");
        assert_eq!(all.matches("Applies the next").count(), 1);
    }

    #[test]
    fn without_discords_controls_there_are_plain_ones() {
        let mut w = window();
        w.controls = Controls { switch_row: None, field: None };
        let all = drawn(&mut w);
        in_order(&all, &["\"Log\"", "\"Keeps x.\"", "\"On\"", "click:", "\"Red bar\"", "\"+\"", "\"1.1\"", "\"12\""]);
        assert!(!all.contains("SWITCH") && !all.contains("FIELD"));
    }

    #[test]
    fn a_switch_is_saved_at_once() {
        let _home = home("switch");
        let mut w = window();
        assert_eq!(click(&mut w, 0, FLIP), ["x s false"]);
        in_order(&drawn(&mut w), &["\"Log\" on=0"]);
        assert_eq!(click(&mut w, 0, FLIP), ["x s true"]);
    }

    #[test]
    fn a_choice_is_made_from_a_list() {
        let _home = home("choice");
        let mut w = window();
        assert_eq!(click(&mut w, 1, OPEN), [""; 0]);
        let all = drawn(&mut w);
        in_order(&all, &["\"Red bar\"", "\"Red text\"", "bg=c7", "\"Red bar\""]);
        assert_eq!(all.matches("bg=c7").count(), 1, "only the one that is set");
        assert_eq!(click(&mut w, 1, 0), ["x c \"red\""]);
        let all = drawn(&mut w);
        assert!(all.contains("Red text") && !all.contains("Red bar"), "it closes: {all}");
        click(&mut w, 1, OPEN);
        assert_eq!(click(&mut w, 1, OPEN), [""; 0]);
        assert!(!drawn(&mut w).contains("Red bar"), "a second click closes it");
    }

    #[test]
    fn a_number_goes_in_steps_and_stays_in_its_range() {
        let _home = home("steps");
        let mut w = window();
        assert_eq!(click(&mut w, 2, MORE), ["x n 1.2"]);
        assert_eq!(click(&mut w, 2, MORE), ["x n 1.3"], "not 1.3000000000000003");
        for _ in 0..3 {
            click(&mut w, 2, LESS);
        }
        assert_eq!(w.plugin.options[2].value(), 1.0);
        for _ in 0..20 {
            click(&mut w, 2, MORE);
        }
        assert_eq!(w.plugin.options[2].value(), 2.0);
        assert!(!drawn(&mut w).contains("ink=cb"), "the end is no error");
    }

    #[test]
    fn a_slider_goes_to_the_mark_that_is_clicked() {
        let _home = home("slider");
        let mut w = with(vec![Box::leak(Box::new(Opt::slider("z", "Zoom", "How much.", &[1.0, 1.5, 2.0], 1.5)))]);
        let chosen = |w: &mut PluginWindow| {
            let all = drawn(w);
            in_order(&all, &["\"Zoom\"", "\"How much.\"", "\"1\"", "\"1.5\"", "\"2\""]);
            ["1", "1.5", "2"].map(|m| all.contains(&format!("ink=c1 {m:?}")))
        };
        assert_eq!(chosen(&mut w), [false, true, false]);
        assert_eq!(click(&mut w, 0, 2), ["x z 2.0"]);
        assert_eq!(chosen(&mut w), [false, false, true]);
        for stray in [3, FLIP, MORE] {
            assert_eq!(click(&mut w, 0, stray), [""; 0]);
        }
        assert!(typing(&mut w, 0, "1").is_empty());
    }

    #[test]
    fn a_value_between_the_marks_is_told() {
        let _home = home("between");
        let opt: &'static Opt = Box::leak(Box::new(Opt::slider("z", "Zoom", "", &[1.0, 1.5, 2.0], 1.5).between()));
        let mut w = with(vec![opt]);
        assert!(!drawn(&mut w).contains("Now"));
        let set = |w: &PluginWindow, value: f64| save(PLACE.app, w.plugin, opt, value.into()).unwrap();
        set(&w, 1.8765);
        in_order(&drawn(&mut w), &["ink=c1 \"2\"", "\"Now 1.88\""]);
        set(&w, 1.999_999_9);
        assert!(!drawn(&mut w).contains("Now"), "as good as there");
    }

    #[test]
    fn a_number_can_be_typed() {
        let _home = home("number");
        let mut w = window();
        for (typed, value) in [("1.", "1.0"), ("1.5", "1.5"), (" 1,75 ", "1.75")] {
            assert_eq!(typing(&mut w, 2, typed), [format!("x n {value}")]);
            in_order(&drawn(&mut w), &[&format!("FIELD new id-2 {typed:?}")]);
        }
        for bad in ["", "x", "0.9", "2.1", "NaN", "inf"] {
            assert_eq!(typing(&mut w, 2, bad), [""; 0], "{bad}");
            in_order(&drawn(&mut w), &[&format!("FIELD new id-2 {bad:?}"), "ink=cb \"Enter a number from 1 to 2.\"", "\"Ignore\""]);
        }
        assert_eq!(click(&mut w, 2, LESS), ["x n 1.65"], "from what is set");
        let all = drawn(&mut w);
        assert!(all.contains("FIELD new id-2 \"1.65\"") && !all.contains("ink=cb"), "{all}");
    }

    #[test]
    fn a_text_is_saved_while_it_is_typed() {
        let _home = home("text");
        let mut w = window();
        assert_eq!(typing(&mut w, 3, "12, 3"), ["x t \"12, 3\""]);
        assert_eq!(typing(&mut w, 3, ""), ["x t \"\""]);
        in_order(&drawn(&mut w), &["FIELD new id-3 \"\""]);
        let long = "x".repeat(MAX_TEXT + 1);
        assert_eq!(typing(&mut w, 3, &long), [""; 0]);
        in_order(&drawn(&mut w), &[&long, "ink=cb \"This text is too long.\""]);
    }

    #[test]
    fn what_cannot_be_saved_is_told() {
        CHOICES.set(None);
        let mut w = window();
        const TOLD: &str = "ink=cb \"Could not be saved. The log says why.\"";
        click(&mut w, 0, FLIP);
        in_order(&drawn(&mut w), &["\"Log\" on=1", TOLD, "\"Style\""]);
        typing(&mut w, 3, "abc");
        in_order(&drawn(&mut w), &["FIELD new id-3 \"abc\"", TOLD]);
        let _home = home("again");
        click(&mut w, 0, FLIP);
        typing(&mut w, 3, "abcd");
        assert!(!drawn(&mut w).contains("Could not"), "gone once it works");
    }

    #[test]
    fn what_fits_no_option_does_nothing() {
        let _home = home("stray");
        let mut w = window();
        for (n, what) in [(9, FLIP), (u64::MAX, FLIP), (0, OPEN), (0, 1), (1, 2), (1, FLIP), (2, 0), (3, FLIP)] {
            assert_eq!(click(&mut w, n, what), [""; 0], "{n} {what}");
        }
        for n in [0, 1, 9] {
            assert_eq!(typing(&mut w, n, "1"), [""; 0]);
        }
    }

    #[test]
    fn only_messages_for_the_window_are_read() {
        let of = |action| unsafe { read(Message::of(action), &VTABLE) };
        assert_eq!(of(Action::Option(3)), Some(Event::Click([3, FLIP])));
        assert_eq!([Action::Toggle(0), Action::Info(0), Action::Window(0), Action::KeepOff(0)].map(of), [None, None, None, None]);
        shown(|d| window().draw(d));
        let said = field::tests::typed("abc");
        assert_eq!(field::tests::carried(said, 0x20, |m, v| unsafe { read(m, v) }), Some(Event::Text(3, "abc".into())));
    }
}

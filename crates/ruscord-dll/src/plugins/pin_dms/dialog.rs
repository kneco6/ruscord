//! The window that asks for a category's name and colour: Discord's own dialog
//! with the choices of the original.

use std::ffi::c_void;
use std::sync::OnceLock;

use super::store::{DEFAULT_COLOR, MAX_NAME};
use crate::host::Host;
use crate::log;
use crate::settings::message::{Message, VTable};
use crate::shared::field::{self, Field};
use crate::shared::keys::{self, Shortcut};
use crate::shared::modal::{self, After, Color, Content, Draw, El, Event, Kind, Place, Size, Style, Window};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub name: String,
    /// 0xRRGGBB
    pub color: u32,
    /// If not, it is a new one.
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub name: String,
    pub color: u32,
}

/// Called on the UI thread with the app, once. If the window is just closed,
/// there is no answer.
pub type OnAnswer = Box<dyn Fn(Answer, *mut c_void)>;

/// Discord's colours for roles.
const COLORS: [[u32; 10]; 2] = [
    [0x1ABC9C, 0x2ECC71, 0x3498DB, 0x9B59B6, 0xE91E63, 0xF1C40F, 0xE67E22, 0xE74C3C, 0x95A5A6, 0x607D8B],
    [0x11806A, 0x1F8B4C, 0x206694, 0x71368A, 0xAD1457, 0xC27C0E, 0xA84300, 0x992D22, 0x979C9F, 0x546E7A],
];

/// The first word of a click's data.
const PICK: u64 = 1;
const SAVE: u64 = 2;
/// Of the window.
const ID: &str = "pin-dms";
/// The text fields.
const NAME: u8 = 0;
const OWN: u8 = 1;

static FIELD: OnceLock<field::Parts> = OnceLock::new();

/// From the plugin's `start`.
pub fn init(host: &Host) -> Result<(), String> {
    modal::init(host)?;
    // SAFETY: the report is of this image.
    let _ = FIELD.set(unsafe { field::Parts::new(host) }?);
    // Discord's field says nothing at Enter.
    let enter = Shortcut { key: "enter", ctrl: false, alt: false, shift: false };
    // SAFETY: a key comes on the UI thread, with its window and app.
    if let Err(e) = keys::on(host, enter, |press| unsafe { modal::send(press.window, press.app, ID, Event::Click([SAVE, 0])) }) {
        log::append(&format!("plugin pin-dms: Enter does not save: {e}"));
    }
    Ok(())
}

/// Opens the window.
///
/// # Safety
///
/// As for `modal::open`.
pub unsafe fn open(ask: Ask, answer: OnAnswer, window: *mut c_void, app: *mut c_void) {
    let title = if ask.exists { "Edit Category" } else { "New Category" };
    let form = Form { own: hex(ask.color), ask, answer };
    if !modal::open(window, app, Window::new(ID, title, Size::Medium, form).reading(typed)) {
        log::append("plugin pin-dms: Discord has no place for the window here");
    }
}

unsafe fn typed(message: *const Message, vtable: *const VTable) -> Option<Event> {
    field::read(message, vtable).map(|(number, text)| Event::Text(number, text))
}

struct Form {
    ask: Ask,
    /// What is typed as an own colour.
    own: String,
    answer: OnAnswer,
}

fn hex(color: u32) -> String {
    format!("#{color:06X}")
}

/// `#99AAB5`, also without the sign.
fn color(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    let fits = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    fits.then(|| u32::from_str_radix(digits, 16).ok())?
}

impl Form {
    fn field(&self, d: &Draw, number: u8, id: &'static str, text: &str, hint: &'static str) -> El {
        // SAFETY: this runs while Discord draws with this theme.
        let field = FIELD.get().and_then(|parts| unsafe { field::draw(parts, &Field { number, id, text, hint }, d.theme()) });
        field.unwrap_or_else(|| d.text(Style::Body, Color::Muted, text))
    }

    /// The chosen one has a tick.
    fn tile(&self, d: &Draw, color: u32, chosen: bool, [width, height, corners]: [f32; 3]) -> El {
        let tick = chosen.then(|| d.text(Style::SmallMedium, Color::Own(0xFFFFFF), "✓"));
        d.press(d.tile(Color::Own(color), width, height, corners, tick), [PICK, color.into()])
    }

    fn known(&self) -> bool {
        COLORS.iter().flatten().any(|c| *c == self.ask.color)
    }
}

impl Content for Form {
    fn draw(&mut self, d: &Draw) -> El {
        let name = self.field(d, NAME, "ruscord-dms-name", &self.ask.name, "Name");
        let name = d.column(8.0, vec![d.text(Style::BodyMedium, Color::Default, "Name"), name]);

        let row = |colors: &[u32; 10]| d.row(10.0, colors.iter().map(|&c| self.tile(d, c, c == self.ask.color, [20.0, 20.0, 4.0])).collect());
        let small = d.column(10.0, COLORS.iter().map(row).collect());
        // The large one is an own colour, typed below, or else the default. It
        // is never one of the small ones: each click must be different.
        let own = if self.known() { DEFAULT_COLOR } else { self.ask.color };
        let tiles = d.row(12.0, vec![self.tile(d, own, !self.known(), [66.0, 50.0, 4.0]), small]);
        let typed = self.field(d, OWN, "ruscord-dms-color", &self.own, "#99AAB5");
        let colors = d.column(8.0, vec![d.text(Style::BodyMedium, Color::Default, "Color"), tiles, typed]);

        let label = if self.ask.exists { "Save" } else { "Create" };
        let button = if self.ask.name.trim().is_empty() {
            d.card(Some(Color::Button), 8.0, 8.0, d.text(Style::SmallMedium, Color::Muted, label))
        } else {
            d.button(label, Kind::Main, [SAVE, 0])
        };
        let bottom = d.beside(0.0, 368.0, d.space(1.0), d.row(0.0, vec![button]));
        d.column(24.0, vec![name, colors, bottom])
    }

    fn on(&mut self, event: Event, place: &Place) -> After {
        match event {
            Event::Text(NAME, text) => self.ask.name = text.chars().take(MAX_NAME).collect(),
            Event::Text(OWN, text) => {
                if let Some(color) = color(&text) {
                    self.ask.color = color;
                }
                self.own = text;
            }
            Event::Click([PICK, color]) => {
                self.ask.color = color as u32;
                self.own = hex(self.ask.color);
            }
            Event::Click([SAVE, _]) if !self.ask.name.trim().is_empty() => {
                (self.answer)(Answer { name: self.ask.name.clone(), color: self.ask.color }, place.app);
                return After::Close;
            }
            _ => return After::Nothing,
        }
        After::Redraw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::heap;
    use crate::shared::modal::tests::{made, shown};
    use std::cell::RefCell;
    use std::rc::Rc;

    const PLACE: Place = Place { app: 0x88 as *mut c_void };

    /// A form, and what it answered.
    fn form(name: &str) -> (Form, Rc<RefCell<Vec<Answer>>>) {
        let answers = Rc::new(RefCell::new(Vec::new()));
        let to = answers.clone();
        let answer: OnAnswer = Box::new(move |a, app| {
            assert_eq!(app, PLACE.app);
            to.borrow_mut().push(a);
        });
        (Form { ask: Ask { name: name.into(), color: 0xAABBCC, exists: true }, own: hex(0xAABBCC), answer }, answers)
    }

    #[test]
    fn a_name_with_any_character_is_saved() {
        let (mut f, answers) = form("Old 🎉");
        assert_eq!(f.on(Event::Text(NAME, "Жизнь 👩‍👩‍👧 ジョジョ".into()), &PLACE), After::Redraw);
        assert_eq!(f.on(Event::Click([SAVE, 0]), &PLACE), After::Close);
        assert_eq!(answers.take(), [Answer { name: "Жизнь 👩‍👩‍👧 ジョジョ".into(), color: 0xAABBCC }]);
    }

    #[test]
    fn it_starts_with_what_was_there() {
        let (mut f, answers) = form("Old 🎉");
        f.on(Event::Click([SAVE, 0]), &PLACE);
        assert_eq!(answers.take(), [Answer { name: "Old 🎉".into(), color: 0xAABBCC }]);
    }

    #[test]
    fn an_empty_name_is_not_saved() {
        let (mut f, answers) = form("a");
        f.on(Event::Text(NAME, "  ".into()), &PLACE);
        assert_eq!(f.on(Event::Click([SAVE, 0]), &PLACE), After::Nothing);
        assert!(answers.take().is_empty());
        f.on(Event::Text(NAME, "x".repeat(500)), &PLACE);
        assert_eq!(f.ask.name.len(), MAX_NAME);
    }

    #[test]
    fn a_color_is_chosen_or_typed() {
        let (mut f, _) = form("a");
        assert!(!f.known() && !COLORS.iter().flatten().any(|c| *c == DEFAULT_COLOR));
        f.on(Event::Click([PICK, 0x3498DB]), &PLACE);
        assert_eq!((f.ask.color, f.own.as_str(), f.known()), (0x3498DB, "#3498DB", true));
        f.on(Event::Text(OWN, "#1234".into()), &PLACE);
        assert_eq!((f.ask.color, f.own.as_str()), (0x3498DB, "#1234"), "not finished yet");
        f.on(Event::Text(OWN, "123abc".into()), &PLACE);
        assert_eq!(f.ask.color, 0x123ABC);
        for bad in ["", "#", "+12345", "12345G", "1234567", "ééé"] {
            assert_eq!(color(bad), None, "{bad}");
        }
    }

    /// The fields own and free their texts as Discord's do.
    #[test]
    fn typing_reaches_the_form_through_discords_field() {
        let _ = FIELD.set(field::tests::parts_with(|| made("FIELD".into())));
        let (mut f, answers) = form("Old friends from school 🎉");
        let draw = |f: &mut Form| assert_eq!(shown(|d| f.draw(d)).matches("FIELD").count(), 2);
        let hears = |said| field::tests::carried(said, 0x20, |m, v| unsafe { typed(m, v) }).unwrap();
        draw(&mut f);
        for text in ["", "#12", "#123ABC"] {
            let mut said = field::tests::typed(text);
            let event = hears(said);
            // We only read it: the message stays Discord's to free.
            unsafe { field::tests::drop_said(said.as_mut_ptr()) };
            assert_eq!(event, Event::Text(OWN, text.into()));
            assert_eq!(f.on(event, &PLACE), After::Redraw);
            draw(&mut f);
        }
        let cleared = hears(field::tests::x());
        assert_eq!(cleared, Event::Text(OWN, String::new()));
        f.on(cleared, &PLACE);
        draw(&mut f);
        f.on(Event::Click([SAVE, 0]), &PLACE);
        assert_eq!(answers.take(), [Answer { name: "Old friends from school 🎉".into(), color: 0x123ABC }]);
        field::tests::gone();
        assert_eq!(heap::left(), 0, "Discord has freed all of it");
    }
}

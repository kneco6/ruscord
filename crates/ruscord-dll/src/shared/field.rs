//! Discord's one-line text field with its X, as in its settings search.
//!
//! What is typed leaves Discord as a message, as a click does. The owner of
//! the page or window gets it as a (message, vtable) pair and passes it to
//! `read` before Discord sees it: to Discord it says that its own settings
//! search has changed. Without such a place, do not draw a field.
//!
//! The field shows the text it is drawn with, so the owner keeps what `read`
//! gives, and has the page drawn again.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::MaybeUninit;

use crate::host::Host;
use crate::settings::draw::{El, SmolStr};
use crate::settings::message::{Message, VTable};

/// What `Parts::new` uses of Discord, by scanner role.
pub const NEEDS: &[&str] = &["look.search_new", "look.search_on_clear", "look.search_build", "history.new_text"];

/// How many fields can be told apart.
pub const FIELDS: usize = 32;

/// Discord's unfinished field, 0x4B0 bytes.
type Raw = [u64; 0x96];
/// In it: how high it is, the vtable of what makes a message of a new text,
/// the text shown while it is empty, and the one that is read aloud.
const SIZE: usize = 0x279;
const CHANGE: usize = 0x438;
const HINT: usize = 0x478;
const LABEL: usize = 0x490;
/// 40 high; 0 is 32 and 2 is 44.
const MEDIUM: u8 = 1;

/// Discord's settings message, of which only the first byte says what it is.
type Said = [u8; 0x20];
/// The tag of a new text, which is at 8. Ours never have a mark next to the
/// tag: Discord leaves those bytes as they were, so its own message could have
/// what one of ours left there.
const TYPED: u8 = 3;

/// That text: Rust's `String` as Discord's build lays it out, so capacity,
/// address and length. Not its `SmolStr`. Discord frees the address unless the
/// capacity is 0.
type Text = [usize; 3];

/// "The field was cleared" is an empty text at one of these addresses. Like
/// every empty text it has no capacity, so nothing of ours is ever freed.
static CLEARED: [u8; FIELDS] = [0; FIELDS];

/// What was typed, and where Discord keeps that text: its messages are moved,
/// never copied.
struct Typed {
    number: u8,
    at: usize,
    text: String,
}

/// More than can be on their way at once.
const MOST: usize = 8;

thread_local! {
    /// What was typed into our fields and has not come to `read` yet.
    static ON_THE_WAY: RefCell<VecDeque<Typed>> = const { RefCell::new(VecDeque::new()) };
}

/// Discord's functions for it.
#[derive(Clone, Copy)]
pub struct Parts {
    /// The id, and the text, which is moved out.
    new: unsafe extern "C-unwind" fn(*mut Raw, *const u8, usize, *mut SmolStr) -> *mut Raw,
    /// Moves the field out of the second pointer.
    on_clear: unsafe extern "C-unwind" fn(*mut Raw, *mut Raw, *const Said) -> *mut Raw,
    build: unsafe extern "C-unwind" fn(*mut Raw, *const u8) -> El,
    copy: unsafe extern "C-unwind" fn(*mut SmolStr, *const u8, usize) -> *mut SmolStr,
    /// Address of the vtable that is replaced.
    change: usize,
}

pub struct Field<'a> {
    /// Below `FIELDS`, and unique in the page or window.
    pub number: u8,
    /// Unique in the whole of Discord's window.
    pub id: &'static str,
    pub text: &'a str,
    /// Shown while the field is empty, and read aloud as its name.
    pub hint: &'static str,
}

impl Parts {
    /// # Safety
    ///
    /// `host` must describe the image it was made from.
    pub unsafe fn new(host: &Host) -> Result<Parts, String> {
        Ok(Parts {
            new: host.call("look.search_new")?,
            on_clear: host.call("look.search_on_clear")?,
            build: host.call("look.search_build")?,
            copy: host.call("history.new_text")?,
            change: host.base + host.constant("look.search_change")? as usize,
        })
    }
}

/// The field's element. `None` if Discord's differs from the known one.
///
/// # Safety
///
/// `theme` must be the one Discord draws with now, and this must run on
/// Discord's UI thread.
pub unsafe fn draw(parts: &Parts, field: &Field, theme: *const u8) -> Option<El> {
    let change = CHANGES.get(field.number as usize)?;
    let mut text = MaybeUninit::<SmolStr>::uninit();
    (parts.copy)(text.as_mut_ptr(), field.text.as_ptr(), field.text.len());
    let (mut raw, mut done) = (MaybeUninit::<Raw>::uninit(), MaybeUninit::<Raw>::uninit());
    (parts.new)(raw.as_mut_ptr(), field.id.as_ptr(), field.id.len(), text.as_mut_ptr());
    let at = raw.as_mut_ptr() as *mut u8;
    let slot = at.add(CHANGE) as *mut *const Change;
    if slot.read() as usize != parts.change {
        // Not freed: nothing is known about it.
        return None;
    }
    slot.write(change);
    at.add(SIZE).write(MEDIUM);
    // Both are still "Discord's own text", which needs no freeing.
    (at.add(HINT) as *mut SmolStr).write(SmolStr::new(field.hint));
    (at.add(LABEL) as *mut SmolStr).write(SmolStr::new(field.hint));
    (parts.on_clear)(done.as_mut_ptr(), raw.as_mut_ptr(), &cleared(field.number));
    Some((parts.build)(done.as_mut_ptr(), theme))
}

/// The number of the field and its new text, if the message is from one of
/// ours. The message stays Discord's. Read each message once: a second time
/// it is nobody's.
///
/// # Safety
///
/// Both must come from Discord, as one message.
pub unsafe fn read(message: *const Message, vtable: *const VTable) -> Option<(u8, String)> {
    // Its size and alignment come after what drops it.
    if *(vtable as *const usize).add(1) != size_of::<Said>() || *(vtable as *const usize).add(2) != 8 {
        return None;
    }
    // Behind the two counts.
    let said = (message as *const u8).add(0x10);
    if *said != TYPED {
        return None;
    }
    let [_, at, len] = (said.add(8) as *const Text).read();
    let number = at.wrapping_sub(CLEARED.as_ptr() as usize);
    if number < FIELDS {
        return Some((number as u8, String::new()));
    }
    ON_THE_WAY.with_borrow_mut(|all| {
        // Only a text at a place we know is looked at: this may be a message
        // of another kind.
        let found = all.iter().position(|t| {
            t.at == at && t.text.len() == len && t.text.as_bytes() == unsafe { std::slice::from_raw_parts(at as *const u8, len) }
        })?;
        // Those before it are lost.
        all.drain(..=found).next_back().map(|t| (t.number, t.text))
    })
}

/// Discord takes it over.
fn cleared(number: u8) -> Said {
    let text: Text = [0, &raw const CLEARED[number as usize] as usize, 0];
    let mut said = [0; 0x20];
    said[0] = TYPED;
    for (to, word) in said[8..].chunks_exact_mut(8).zip(text) {
        to.copy_from_slice(&word.to_ne_bytes());
    }
    said
}

/// The vtable of Discord's closure: `dyn Fn(text) -> message`, without data.
#[repr(C)]
struct Change {
    drop: usize,
    size: usize,
    align: usize,
    /// Once, by unique and by shared reference; without data all the same.
    call: [unsafe extern "C-unwind" fn(*mut Said, *const c_void, *mut Text) -> *mut Said; 3],
}

/// Moves the text into the message, as Discord's does, and remembers it.
unsafe extern "C-unwind" fn changed<const NUMBER: u8>(out: *mut Said, _data: *const c_void, text: *mut Text) -> *mut Said {
    let [_, at, len] = *text;
    // SAFETY: a `String` of Discord's, whose address is never 0.
    let typed = String::from_utf8_lossy(std::slice::from_raw_parts(at as *const u8, len)).into_owned();
    ON_THE_WAY.with_borrow_mut(|all| {
        if all.len() == MOST {
            all.pop_front();
        }
        all.push_back(Typed { number: NUMBER, at, text: typed });
    });
    let mut said: Said = [0; 0x20];
    said[0] = TYPED;
    said[8..].copy_from_slice(&*(text as *const [u8; 24]));
    out.write(said);
    out
}

const fn change<const NUMBER: u8>() -> Change {
    Change { drop: 0, size: 0, align: 1, call: [changed::<NUMBER>; 3] }
}

macro_rules! changes {
    ($($n:literal)*) => { [$(change::<$n>()),*] };
}

static CHANGES: [Change; FIELDS] = changes!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31);

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::shared::heap;
    use std::cell::RefCell;

    /// Where Discord's unfinished field keeps the text it shows, the message for
    /// "cleared", and its closure.
    const TEXT: usize = 0x418;
    const ON_CLEAR: usize = 0x3D8;
    const CLOSURE: usize = CHANGE - 8;

    /// A finished field. Like Discord's element it owns its parts, and frees
    /// them when it goes.
    struct Built {
        raw: Box<Raw>,
        /// What a click on the X sends: there is one only next to a text.
        clear: Option<*mut u8>,
    }

    impl Built {
        fn at(&self, at: usize) -> *const u8 {
            unsafe { (self.raw.as_ptr() as *const u8).add(at) }
        }
        fn word(&self, at: usize) -> usize {
            unsafe { (self.at(at) as *const usize).read() }
        }
    }

    impl Drop for Built {
        fn drop(&mut self) {
            unsafe {
                for at in [TEXT, HINT, LABEL] {
                    heap::drop_smol(self.at(at));
                }
                heap::drop_rc(self.word(CLOSURE) as _, self.word(CHANGE) as _);
                if let Some(clear) = self.clear {
                    heap::drop_rc(clear, (&raw const SAID).cast());
                }
            }
        }
    }

    /// Discord drops its message: only a new text has something to free, and
    /// that is a `String`.
    pub(crate) unsafe extern "C-unwind" fn drop_said(said: *mut u8) {
        if *said == 3 {
            heap::drop_string(said.add(8));
        }
    }
    static SAID: (unsafe extern "C-unwind" fn(*mut u8), usize, usize) = (drop_said, size_of::<Said>(), 8);

    thread_local! {
        pub(crate) static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        /// The field on the screen; the next one replaces it.
        static BUILT: RefCell<Option<Built>> = const { RefCell::new(None) };
    }

    fn log(s: String) {
        LOG.with_borrow_mut(|l| l.push(s));
    }

    /// Discord's closure, which ours stands in for.
    unsafe extern "C-unwind" fn discords(_: *mut Said, _: *const c_void, _: *mut Text) -> *mut Said {
        panic!("the settings search would change")
    }
    static DISCORDS: Change = Change { drop: 0, size: 0, align: 1, call: [discords; 3] };

    /// One of Discord's `SmolStr`s.
    fn text_of(at: *const u8) -> String {
        unsafe {
            let word = |n: usize| (at.add(n * 8) as *const usize).read();
            let (start, len) = match *at {
                len @ 0..=0x17 => (at as usize + 1, len as usize),
                0x18 => (word(1), word(2)),
                0x19 => (word(1) + 0x10, word(2)),
                tag => panic!("no text: {tag:#x}"),
            };
            std::str::from_utf8(std::slice::from_raw_parts(start as *const u8, len)).unwrap().into()
        }
    }

    /// A short text stands in the string itself, a longer one behind two counts.
    unsafe extern "C-unwind" fn copy(out: *mut SmolStr, ptr: *const u8, len: usize) -> *mut SmolStr {
        let mut new = [0u8; 24];
        if len <= 0x17 {
            new[0] = len as u8;
            new.as_mut_ptr().add(1).copy_from_nonoverlapping(ptr, len);
        } else {
            let counted = heap::alloc((0x10 + len).next_multiple_of(8), 8);
            (counted as *mut [usize; 2]).write([1, 1]);
            counted.add(0x10).copy_from_nonoverlapping(ptr, len);
            new = std::mem::transmute::<[usize; 3], [u8; 24]>([0x19, counted as usize, len]);
        }
        (out as *mut [u8; 24]).write(new);
        out
    }
    unsafe extern "C-unwind" fn new(out: *mut Raw, id: *const u8, len: usize, text: *mut SmolStr) -> *mut Raw {
        let id = std::str::from_utf8(std::slice::from_raw_parts(id, len)).unwrap();
        log(format!("new {id} {:?}", text_of(text.cast())));
        let at = out as *mut u8;
        at.write_bytes(0xEE, size_of::<Raw>());
        at.add(TEXT).copy_from_nonoverlapping(text.cast(), 24);
        let closure = heap::alloc(0x10, 8);
        (closure as *mut [usize; 2]).write([1, 1]);
        (at.add(CLOSURE) as *mut *mut u8).write(closure);
        (at.add(CHANGE) as *mut *const Change).write(&DISCORDS);
        for n in [ON_CLEAR, HINT, LABEL] {
            at.add(n).write(0xFF);
        }
        out
    }
    unsafe extern "C-unwind" fn on_clear(out: *mut Raw, field: *mut Raw, said: *const Said) -> *mut Raw {
        let slot = (field as *mut u8).add(ON_CLEAR);
        drop_said(slot);
        slot.copy_from_nonoverlapping(said.cast(), size_of::<Said>());
        out.copy_from_nonoverlapping(field, 1);
        out
    }
    /// What Discord's does with the parts: without a text there is no X, and
    /// its message goes at once.
    unsafe fn finish(field: *mut Raw) {
        let mut built = Built { raw: Box::new(*field), clear: None };
        let said = built.at(ON_CLEAR) as *mut u8;
        if text_of(built.at(TEXT)).is_empty() {
            drop_said(said);
        } else if *said != 0xFF {
            let message = heap::alloc(0x30, 8);
            (message as *mut [usize; 2]).write([1, 1]);
            message.add(0x10).copy_from_nonoverlapping(said, size_of::<Said>());
            built.clear = Some(message);
        }
        BUILT.set(Some(built));
    }
    unsafe extern "C-unwind" fn build(field: *mut Raw, theme: *const u8) -> El {
        log(format!("build in {:#x}", theme as usize));
        finish(field);
        9 as El
    }

    /// Fakes of Discord's functions. What they did is in `LOG`.
    pub(crate) fn parts() -> Parts {
        Parts { new, on_clear, build, copy, change: &DISCORDS as *const Change as usize }
    }

    /// With an element of the test's own.
    pub(crate) fn parts_with(element: fn() -> El) -> Parts {
        thread_local!(static ELEMENT: std::cell::Cell<Option<fn() -> El>> = const { std::cell::Cell::new(None) });
        unsafe extern "C-unwind" fn other(field: *mut Raw, _: *const u8) -> El {
            finish(field);
            ELEMENT.get().unwrap()()
        }
        ELEMENT.set(Some(element));
        Parts { build: other, ..parts() }
    }

    fn field(number: u8) -> Field<'static> {
        Field { number, id: "ruscord-find", text: "abc", hint: "Search for a plugin..." }
    }

    fn drawn(parts: &Parts, field: &Field) -> (Option<El>, Vec<String>) {
        let el = unsafe { draw(parts, field, 0x77 as *const u8) };
        (el, LOG.take())
    }

    /// Discord wraps what it says in a counted message, and passes it on.
    pub(crate) fn carried<R>(said: Said, size: usize, look: impl Fn(*const Message, *const VTable) -> R) -> R {
        let message: (usize, usize, Said) = (1, 1, said);
        let vtable = [0, size, 8, 0];
        look((&raw const message).cast(), (&raw const vtable).cast())
    }

    fn heard(said: Said) -> Option<(u8, String)> {
        carried(said, 0x20, |m, v| unsafe { read(m, v) })
    }

    /// Discord has a new text, and asks the field what to say.
    pub(crate) fn typed(text: &str) -> Said {
        BUILT.with_borrow(|b| unsafe {
            let b = b.as_ref().unwrap();
            let change = &*(b.word(CHANGE) as *const Change);
            let mut said = [0xCC; 0x20];
            assert_eq!((change.call[2])(&mut said, (b.word(CLOSURE) + 0x10) as _, &mut heap::string(text)), &raw mut said);
            said
        })
    }

    /// Nothing is on the screen any more.
    pub(crate) fn gone() {
        BUILT.take();
    }

    /// The X is clicked.
    pub(crate) fn x() -> Said {
        BUILT.with_borrow(|b| unsafe { (b.as_ref().unwrap().clear.expect("no X without a text").add(0x10) as *const Said).read() })
    }

    #[test]
    fn layout_is_discords() {
        use std::mem::offset_of;
        assert_eq!((size_of::<Raw>(), size_of::<Change>()), (0x4B0, 0x30));
        assert_eq!((offset_of!(Change, size), offset_of!(Change, align), offset_of!(Change, call)), (8, 16, 24));
    }

    #[test]
    fn a_field_has_its_text_and_hint() {
        let (el, calls) = drawn(&parts(), &field(5));
        assert_eq!((el, calls), (Some(9 as El), vec![r#"new ruscord-find "abc""#.to_string(), "build in 0x77".into()]));
        BUILT.with_borrow(|b| {
            let b = b.as_ref().unwrap();
            assert_eq!(unsafe { *b.at(SIZE) }, MEDIUM);
            for at in [HINT, LABEL] {
                assert_eq!(text_of(b.at(at)), "Search for a plugin...");
            }
            // Dropped like Discord's own: no data and no drop function.
            let change = unsafe { &*(b.word(CHANGE) as *const Change) };
            assert_eq!((change.drop, change.size, change.align), (0, 0, 1));
        });
    }

    #[test]
    fn what_is_typed_is_told_with_the_fields_number() {
        for number in [0, 5, 31] {
            drawn(&parts(), &field(number));
            let said = typed("Größe");
            assert_eq!(said[0], TYPED);
            assert_eq!(heard(said), Some((number, "Größe".into())));
            for _ in 0..2 {
                assert_eq!(heard(x()), Some((number, String::new())), "each time it is clicked");
            }
        }
    }

    #[test]
    fn other_messages_are_not_ours() {
        drawn(&parts(), &field(5));
        let said = typed("x");
        let with = |at: usize, v: u8| {
            let mut said = said;
            said[at] = v;
            said
        };
        assert_eq!(heard(with(0, 6)), None, "another message");
        assert_eq!(heard(with(16, !said[16])), None, "a text elsewhere, which is not looked at");
        for size in [8, 0x18, 0x28] {
            assert_eq!(carried(said, size, |m, v| unsafe { read(m, v) }), None);
        }
        // A message of our own clicks.
        let click = Message::of(crate::settings::message::Action::Restart);
        assert_eq!(unsafe { read(click, &crate::settings::message::VTABLE) }, None);
    }

    #[test]
    fn discords_own_search_is_never_ours() {
        drawn(&parts(), &field(5));
        // Whatever ours left in the bytes that Discord does not write.
        let ours = typed("x");
        let mut theirs = ours;
        theirs[8..].copy_from_slice(&unsafe { std::mem::transmute::<Text, [u8; 24]>(heap::string("x")) });
        assert_eq!(heard(theirs), None, "the same text, but not from our field");
        assert_eq!(heard(ours), Some((5, "x".into())));
        assert_eq!(heard(ours), None, "only once");
        let mut theirs = x();
        theirs[0] = 4;
        assert_eq!(heard(theirs), None, "Discord's was cleared");
    }

    #[test]
    fn texts_that_never_came_are_forgotten() {
        drawn(&parts(), &field(5));
        let first = typed("a");
        let second = typed("b");
        assert_eq!(heard(second), Some((5, "b".into())));
        assert_eq!(heard(first), None);
        for _ in 0..2 * MOST {
            typed("c");
        }
        assert_eq!(ON_THE_WAY.with_borrow(VecDeque::len), MOST);
        let last = typed("d");
        assert_eq!(heard(last), Some((5, "d".into())));
        assert_eq!(ON_THE_WAY.with_borrow(VecDeque::len), 0);
    }

    #[test]
    fn a_field_with_another_closure_is_not_drawn() {
        let (el, calls) = drawn(&Parts { change: 8, ..parts() }, &field(5));
        assert_eq!((el, calls.len()), (None, 1));
        assert_eq!(drawn(&parts(), &field(FIELDS as u8)), (None, vec![]), "no such number");
    }

    #[test]
    fn discord_frees_only_what_is_its_own() {
        for text in ["", "abc", "a text that is too long for the string itself"] {
            for _ in 0..3 {
                drawn(&parts(), &Field { text, ..field(5) });
            }
            for new in ["", "abcd"] {
                let mut said = typed(new);
                assert_eq!(heard(said), Some((5, new.into())));
                unsafe { drop_said(said.as_mut_ptr()) };
            }
            gone();
            assert_eq!(heap::left(), 0, "{text:?}");
        }
    }
}

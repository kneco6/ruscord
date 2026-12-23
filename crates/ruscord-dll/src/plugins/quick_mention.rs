//! QuickMention: a button in the bar of a message that writes a mention of its
//! author in the text box. It sends nothing.

use std::ffi::c_void;
use std::sync::OnceLock;

use super::{Origin, Plugin};
use crate::host::Host;
use crate::shared::chat::{App, AuthorAt, Chat, Window};
use crate::shared::hover_bar::{self, Button, Click};

/// Pane's handle, text, length, whether to take the focus, window, app.
type TypeText = unsafe extern "C-unwind" fn(*const Handle, *const u8, usize, bool, *mut Window, *mut App);
/// Client, person.
type KnowsUser = unsafe extern "C-unwind" fn(*const c_void, u64) -> bool;
/// Client, and the pane, which starts with its channel.
type MayWrite = unsafe extern "C-unwind" fn(*const c_void, *const u8) -> bool;

/// An id of Discord's own. What it is for is not read here.
#[repr(C)]
struct Handle {
    id: [u32; 2],
    rest: [u64; 2],
}

struct Discord {
    chat: Chat,
    author: AuthorAt,
    type_text: TypeText,
    knows_user: KnowsUser,
    may_write: MayWrite,
}

static DISCORD: OnceLock<Discord> = OnceLock::new();

const NEEDS: &[&str] = &[
    "messages.type_text",
    "messages.knows_user",
    "messages.may_write",
    // As in hover_bar::NEEDS.
    "messages.bar_button",
    "messages.bar_add",
    "messages.bar_react",
    "messages.bar_press",
    // As in chat::NEEDS.
    "messages.wrap_row",
    "messages.row_data",
    "messages.pane_clone",
    "messages.pane_drop",
    "messages.edit",
    "messages.reply",
    "messages.lookup",
    "messages.find",
    "messages.drop_message",
    "messages.window_state",
    "messages.store",
    "messages.lock",
    "messages.unlock",
    "messages.allowed",
];

pub const QUICK_MENTION: Plugin = Plugin {
    id: "quick-mention",
    name: "QuickMention",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/quickMention", &["kemo"]),
    description: "Adds an @ button to the bar that appears when you point at a message. It writes a mention of the author in the text box. Nothing is sent until you send it.",
    needs: NEEDS,
    notice: None,
    options: &[],
    start,
    status: None,
};

/// Discord lets one reply wherever one may write, and the bar already knows that.
const BUTTON: Button = Button { id: "quick-mention", icon: "At", tooltip: "Quick Mention", shows: |message| message.may_reply, action: click };

fn start(host: &Host) -> Result<(), String> {
    // SAFETY: the types are those of the roles, from Discord's own code.
    let discord = unsafe {
        Discord {
            chat: Chat::find(host)?,
            author: AuthorAt::find(host)?,
            type_text: host.call("messages.type_text")?,
            knows_user: host.call("messages.knows_user")?,
            may_write: host.call("messages.may_write")?,
        }
    };
    let _ = DISCORD.set(discord);
    hover_bar::add(host, BUTTON)
}

fn click(click: &Click) {
    if let Some(d) = DISCORD.get() {
        // SAFETY: clicks come on the UI thread, while Discord holds no lock.
        unsafe { d.mention(click) }
    }
}

impl Discord {
    /// Checks the same as Discord does before its own mention: the author of a
    /// webhook's message, say, is nobody it knows.
    unsafe fn mention(&self, &Click { message, pane: id, window, app }: &Click) {
        let Some(pane) = self.chat.entity(app, id) else { return };
        let Some(user) = self.chat.author(self.author, pane, message, app) else { return };
        let client = self.chat.client(window, app);
        if !(self.knows_user)(client, user) || !(self.may_write)(client, pane) {
            return;
        }
        // The same text as Discord's own mention, which its text box shows as
        // the person's name.
        let text = format!("<@{user}> ");
        (self.type_text)(&Handle { id, rest: [0; 2] }, text.as_ptr(), text.len(), true, window, app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;
    use crate::shared::chat::testing::{chat, did, take, APP, AUTHOR, CLIENT, PANE_ID, WINDOW, WORLD};
    use crate::shared::hover_bar::Message;
    use std::cell::Cell;

    thread_local!(static SAYS: Cell<(bool, bool)> = const { Cell::new((true, true)) });

    unsafe extern "C-unwind" fn type_text(pane: *const Handle, text: *const u8, len: usize, focus: bool, window: *mut Window, app: *mut App) {
        assert_eq!(((*pane).id, focus, window, app), (PANE_ID, true, WINDOW, APP));
        did(std::str::from_utf8(std::slice::from_raw_parts(text, len)).unwrap());
    }
    unsafe extern "C-unwind" fn knows_user(client: *const c_void, user: u64) -> bool {
        assert_eq!((client, user), (CLIENT, 11));
        SAYS.get().0
    }
    unsafe extern "C-unwind" fn may_write(client: *const c_void, pane: *const u8) -> bool {
        assert_eq!((client, pane), (CLIENT, WORLD.with_borrow(|w| w.pane.as_ptr().cast())));
        SAYS.get().1
    }

    /// What Discord does for a click on the button of message 5.
    fn mention() -> Vec<String> {
        let fake = Discord { chat: chat(), author: AUTHOR, type_text, knows_user, may_write };
        unsafe { fake.mention(&Click { message: 5, pane: PANE_ID, window: WINDOW, app: APP }) };
        take()
    }

    #[test]
    fn a_click_writes_the_authors_mention() {
        assert_eq!(mention(), ["find 5", "drop message", "<@11> "]);
    }

    #[test]
    fn nothing_is_written_where_discord_would_not_mention() {
        for says in [(false, true), (true, false)] {
            SAYS.set(says);
            assert_eq!(mention(), ["find 5", "drop message"], "{says:?}");
        }
    }

    #[test]
    fn a_message_or_chat_that_is_gone_does_nothing() {
        WORLD.with_borrow_mut(|w| w.found = false);
        assert_eq!(mention(), ["find 5"]);
        WORLD.with_borrow_mut(|w| w.alive = false);
        assert_eq!(mention(), [""; 0]);
    }

    #[test]
    fn the_button_is_there_where_one_may_write() {
        let shows = |may_reply| (BUTTON.shows)(&Message { id: 5, may_reply });
        assert_eq!((shows(true), shows(false)), (true, false));
    }

    #[test]
    fn start_needs_every_function() {
        for missing in &NEEDS[..3] {
            let functions: Vec<(&str, &[u8])> = NEEDS.iter().filter(|n| *n != missing).map(|&n| (n, &[][..])).collect();
            let (mut report, base) = image(&functions);
            report.constants.extend(["pane", "chat", "editing", "author", "author_id"].map(|n| (format!("messages.{n}"), 8)));
            assert!(start(&Host { report: &report, base }).unwrap_err().contains(missing));
        }
    }
}

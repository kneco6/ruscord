//! Which Ruscord page is open. Kept only here: Discord's own state never
//! learns about our pages.

use super::message::{Filter, List};

/// Discord's id of one settings screen; a reopened screen has a new one.
type HostId = [u32; 2];

struct Open {
    page: usize,
    host: HostId,
    content: u64,
    /// The plugins whose notices are shown. Gone with the page.
    told: Vec<usize>,
    /// What is listed. Gone with the page as well.
    view: View,
    /// What the last reload found, until something else is done.
    found: Option<&'static str>,
}

/// Which plugins the person wants to see.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct View {
    pub filter: Filter,
    /// Only plugins with this tag.
    pub tag: Option<&'static str>,
    /// The list that is open.
    pub open: Option<List>,
    /// As it stands in the search field.
    pub search: String,
}

/// The open Ruscord page, and what is needed to notice that it no longer is.
#[derive(Default)]
pub struct Pages {
    open: Option<Open>,
    host: Option<HostId>,
    content: Option<u64>,
}

impl Pages {
    /// The sidebar is drawn. `host` is `None` when it shows no page row
    /// (during a search). Returns our open page.
    pub fn sidebar(&mut self, host: Option<HostId>) -> Option<usize> {
        self.host = host.or(self.host);
        self.open.take_if(|o| Some(o.host) != self.host);
        self.page()
    }

    /// The content area is drawn, with Discord's page known by `key`.
    /// Returns our page if it goes on top of that one.
    pub fn content(&mut self, key: u64) -> Option<usize> {
        self.content = Some(key);
        self.open.take_if(|o| o.content != key);
        self.page()
    }

    /// One of our rows was clicked. Returns the screen to redraw.
    pub fn click(&mut self, page: usize) -> Option<HostId> {
        let (host, content) = (self.host?, self.content?);
        self.open = Some(Open { page, host, content, told: Vec::new(), view: View::default(), found: None });
        Some(host)
    }

    /// Discord changes to one of its own pages.
    pub fn discord_page(&mut self) {
        self.open = None;
    }

    /// The screen to redraw when our open page has something new to show.
    pub fn host(&self) -> Option<HostId> {
        self.host
    }

    /// Shows the notice of a plugin as long as the page is open.
    pub fn tell(&mut self, plugin: usize) {
        if let Some(open) = self.open.as_mut().filter(|o| !o.told.contains(&plugin)) {
            open.told.push(plugin);
        }
    }

    pub fn told(&self) -> Vec<usize> {
        self.open.as_ref().map(|o| o.told.clone()).unwrap_or_default()
    }

    pub fn show(&mut self, filter: Filter) {
        if let Some(open) = &mut self.open {
            open.view.filter = filter;
            open.view.open = None;
        }
    }

    pub fn show_tag(&mut self, tag: Option<&'static str>) {
        if let Some(open) = &mut self.open {
            open.view.tag = tag;
            open.view.open = None;
        }
    }

    /// Opens a list, or closes it. Only one is open at a time.
    pub fn choose(&mut self, list: List) {
        if let Some(open) = &mut self.open {
            open.view.open = (open.view.open != Some(list)).then_some(list);
        }
    }

    pub fn found(&mut self, what: Option<&'static str>) {
        if let Some(open) = &mut self.open {
            open.found = what;
        }
    }

    pub fn news(&self) -> Option<&'static str> {
        self.open.as_ref()?.found
    }

    pub fn search(&mut self, text: String) {
        if let Some(open) = &mut self.open {
            open.view.search = text;
        }
    }

    pub fn view(&self) -> View {
        self.open.as_ref().map(|o| o.view.clone()).unwrap_or_default()
    }

    /// Our open page. Only looks: it may be about to close.
    pub fn page(&self) -> Option<usize> {
        self.open.as_ref().map(|o| o.page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: [u32; 2] = [7, 9];

    fn open_about() -> Pages {
        let mut p = Pages::default();
        p.sidebar(Some(HOST));
        p.content(0x100);
        assert_eq!(p.click(2), Some(HOST));
        p
    }

    #[test]
    fn click_opens_the_page_until_discord_changes_page() {
        let mut p = open_about();
        assert_eq!((p.sidebar(Some(HOST)), p.content(0x100)), (Some(2), Some(2)));
        assert_eq!(p.click(0), Some(HOST));
        assert_eq!((p.sidebar(Some(HOST)), p.content(0x100)), (Some(0), Some(0)));
        p.discord_page();
        assert_eq!((p.sidebar(Some(HOST)), p.content(0x200)), (None, None));
    }

    #[test]
    fn reopened_settings_start_on_a_discord_page() {
        // A new settings screen has a new state id and new content.
        let mut p = open_about();
        assert_eq!(p.sidebar(Some([8, 1])), None);
        assert_eq!(p.content(0x100), None);
        let mut p = open_about();
        assert_eq!(p.content(0x300), None);
        assert_eq!(p.sidebar(Some(HOST)), None);
    }

    #[test]
    fn notices_go_with_the_page() {
        let mut p = Pages::default();
        p.tell(3);
        assert!(p.told().is_empty(), "no page to tell it on");
        let leave: [fn(&mut Pages); 4] =
            [|p| p.discord_page(), |p| _ = p.click(2), |p| _ = p.sidebar(Some([8, 1])), |p| _ = p.content(0x300)];
        for leave in leave {
            let mut p = open_about();
            (p.tell(3), p.tell(1), p.tell(3));
            (p.sidebar(Some(HOST)), p.content(0x100));
            assert_eq!(p.told(), [3, 1], "they stay while the page is drawn again");
            leave(&mut p);
            assert!(p.told().is_empty());
        }
    }

    #[test]
    fn one_list_is_open_until_a_choice() {
        let mut p = open_about();
        let mut open = |act: fn(&mut Pages)| {
            act(&mut p);
            p.view().open
        };
        let (filters, tags) = (Some(List::Filters), Some(List::Tags));
        assert_eq!([open(|p| p.choose(List::Filters)), open(|p| p.choose(List::Filters)), open(|p| p.choose(List::Filters))], [filters, None, filters]);
        assert_eq!(open(|p| p.search("x".into())), filters, "only a choice closes it");
        assert_eq!(open(|p| p.show(Filter::All)), None);
        open(|p| p.choose(List::Filters));
        assert_eq!(open(|p| p.choose(List::Tags)), tags, "the other one closes");
        assert_eq!(open(|p| p.show_tag(Some("Chat"))), None);
        assert_eq!(p.view().tag, Some("Chat"));
        p.show_tag(None);
        assert_eq!(p.view().tag, None);
    }

    #[test]
    fn what_a_reload_found_goes_with_the_page() {
        let mut p = Pages::default();
        p.found(Some("x"));
        assert_eq!(p.news(), None, "no page to tell it on");
        let mut p = open_about();
        p.found(Some("x"));
        (p.sidebar(Some(HOST)), p.content(0x100));
        assert_eq!(p.news(), Some("x"));
        p.click(1);
        assert_eq!(p.news(), None);
    }

    #[test]
    fn what_is_listed_goes_with_the_page() {
        let mut p = Pages::default();
        (p.show(Filter::On), p.search("x".into()), p.choose(List::Filters), p.show_tag(Some("Chat")));
        assert_eq!(p.view(), View::default(), "no page to search on");
        let leave: [fn(&mut Pages); 4] =
            [|p| p.discord_page(), |p| _ = p.click(2), |p| _ = p.sidebar(Some([8, 1])), |p| _ = p.content(0x300)];
        for leave in leave {
            let mut p = open_about();
            (p.show(Filter::Off), p.search("no".into()), p.show_tag(Some("Chat")), p.choose(List::Tags));
            (p.sidebar(Some(HOST)), p.content(0x100));
            assert_eq!(p.view(), View { filter: Filter::Off, tag: Some("Chat"), open: Some(List::Tags), search: "no".into() });
            leave(&mut p);
            assert_eq!(p.view(), View::default());
        }
    }

    #[test]
    fn search_without_page_rows_keeps_the_page() {
        let mut p = open_about();
        assert_eq!(p.sidebar(None), Some(2));
        assert_eq!(p.host(), Some(HOST));
        assert_eq!(p.click(1), Some(HOST));
    }

    #[test]
    fn click_before_anything_was_drawn_does_nothing() {
        let mut p = Pages::default();
        assert_eq!((p.click(1), p.host()), (None, None));
        p.sidebar(Some(HOST));
        assert_eq!(p.click(1), None);
        assert_eq!(p.content(0x100), None);
    }
}

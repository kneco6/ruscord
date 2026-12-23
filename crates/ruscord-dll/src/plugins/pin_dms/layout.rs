//! Which conversations the list shows, in which order, and the headings
//! between them.

use std::collections::{HashMap, HashSet};

use super::store::Account;

/// Above a category's conversations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub id: u32,
    pub name: String,
    pub color: u32,
    pub collapsed: bool,
}

/// What besides the categories decides how the list looks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct How {
    /// The conversations of a category in the order they were put in, not the
    /// latest first.
    pub custom: bool,
    /// Those without a category can be closed too.
    pub can_close_rest: bool,
    /// The conversation that is open now, if it would be hidden otherwise.
    pub open: Option<u64>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub ids: Vec<u64>,
    /// Discord's own heading stands above the conversation with this index,
    /// below the categories. `None`: it stays Discord's.
    pub title: Option<usize>,
    /// The same for the categories' headings, in order. The index after the
    /// last conversation is the space below the list.
    above: HashMap<usize, Vec<Heading>>,
}

impl Layout {
    /// `shown`: the conversations as Discord orders them. No headings
    /// without conversations: then Discord has a picture there.
    pub fn new(shown: &[u64], account: &Account, how: &How) -> Layout {
        let mut layout = Layout::default();
        if shown.is_empty() {
            return layout;
        }
        let known: HashSet<u64> = shown.iter().copied().collect();
        let mut placed = HashSet::new();
        for c in &account.categories {
            let of_category: HashSet<u64> = c.channels.iter().copied().filter(|&ch| known.contains(&ch) && placed.insert(ch)).collect();
            let order = if how.custom { &c.channels[..] } else { shown };
            let heading = Heading { id: c.id, name: c.name.clone(), color: c.color, collapsed: c.collapsed };
            layout.above.entry(layout.ids.len()).or_default().push(heading);
            let visible = |ch: &&u64| of_category.contains(ch) && (!c.collapsed || how.open == Some(**ch));
            layout.ids.extend(order.iter().filter(visible));
        }
        layout.title = (!account.categories.is_empty() || how.can_close_rest).then_some(layout.ids.len());
        let closed = how.can_close_rest && account.rest_closed;
        layout.ids.extend(shown.iter().filter(|&ch| !placed.contains(ch) && (!closed || how.open == Some(*ch))));
        layout
    }

    pub fn above(&self, index: usize) -> &[Heading] {
        self.above.get(&index).map_or(&[], |headings| headings)
    }
}

#[cfg(test)]
mod tests {
    use super::super::store::Category;
    use super::*;

    fn category(id: u32, collapsed: bool, channels: &[u64]) -> Category {
        Category { id, name: format!("c{id}"), color: id, collapsed, channels: channels.to_vec() }
    }

    fn account(categories: Vec<Category>) -> Account {
        Account { categories, ..Account::default() }
    }

    /// The list as text: `#1` is the heading of category 1.
    fn rows(shown: &[u64], account: &Account) -> Vec<String> {
        rows_as(shown, account, How::default())
    }

    fn rows_as(shown: &[u64], account: &Account, how: How) -> Vec<String> {
        let layout = Layout::new(shown, account, &how);
        let mut rows = Vec::new();
        for at in 0..=layout.ids.len() {
            rows.extend(layout.above(at).iter().map(|h| format!("#{}", h.id)));
            rows.extend((layout.title == Some(at)).then(|| "title".into()));
            rows.extend(layout.ids.get(at).map(u64::to_string));
        }
        assert!(layout.above(layout.ids.len() + 1).is_empty());
        rows
    }

    #[test]
    fn categories_come_first_in_discords_order() {
        let a = account(vec![category(1, false, &[30, 10]), category(2, false, &[20])]);
        assert_eq!(rows(&[10, 20, 30, 40], &a), ["#1", "10", "30", "#2", "20", "title", "40"]);
    }

    #[test]
    fn the_persons_own_order_can_be_kept() {
        let a = account(vec![category(1, false, &[30, 99, 10])]);
        assert_eq!(rows_as(&[10, 20, 30], &a, How { custom: true, ..How::default() }), ["#1", "30", "10", "title", "20"]);
    }

    #[test]
    fn a_collapsed_category_hides_its_conversations() {
        let a = account(vec![category(1, true, &[10]), category(2, true, &[20]), category(3, false, &[30])]);
        assert_eq!(rows(&[10, 20, 30, 40], &a), ["#1", "#2", "#3", "30", "title", "40"]);
    }

    #[test]
    fn the_open_conversation_stays() {
        let a = account(vec![category(1, true, &[10, 20]), category(2, false, &[30])]);
        assert_eq!(rows_as(&[10, 20, 30], &a, How { open: Some(20), ..How::default() }), ["#1", "20", "#2", "30", "title"]);
    }

    #[test]
    fn the_others_can_be_closed() {
        let a = Account { rest_closed: true, ..account(vec![category(1, false, &[10])]) };
        assert_eq!(rows(&[10, 20, 30], &a), ["#1", "10", "title", "20", "30"], "not without the option");
        let how = |open| How { can_close_rest: true, open, ..How::default() };
        assert_eq!(rows_as(&[10, 20, 30], &a, how(None)), ["#1", "10", "title"]);
        assert_eq!(rows_as(&[10, 20, 30], &a, how(Some(30))), ["#1", "10", "title", "30"]);
        assert_eq!(rows_as(&[20], &account(vec![]), how(None)), ["title", "20"], "its heading can be clicked");
    }

    #[test]
    fn everything_can_be_collapsed() {
        assert_eq!(rows(&[10, 20], &account(vec![category(1, true, &[10, 20])])), ["#1", "title"]);
    }

    #[test]
    fn an_empty_category_is_still_shown() {
        let a = account(vec![category(1, false, &[99]), category(2, false, &[10])]);
        assert_eq!(rows(&[10], &a), ["#1", "#2", "10", "title"]);
    }

    #[test]
    fn without_categories_it_is_discords_list() {
        assert_eq!(rows(&[20, 10], &account(vec![])), ["20", "10"]);
    }

    #[test]
    fn no_conversations_no_headings() {
        assert_eq!(Layout::new(&[], &account(vec![category(1, false, &[1])]), &How::default()), Layout::default());
    }

    #[test]
    fn nothing_is_shown_twice_or_lost() {
        let a = account(vec![category(1, false, &[1, 2]), category(2, false, &[2, 3])]);
        let shown = [5, 4, 3, 2, 1];
        let mut ids = Layout::new(&shown, &a, &How::default()).ids;
        assert_eq!(ids.len(), 5);
        ids.sort();
        assert_eq!(ids, [1, 2, 3, 4, 5]);
    }
}

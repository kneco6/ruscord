//! The bar at the top of the settings, which names the open page.

use super::draw::SmolStr;

/// What Discord writes into the bar: "group / parent / title", of which only
/// the title is always there.
#[repr(C)]
pub struct Crumbs {
    /// First word -1: none.
    parent: [usize; 8],
    title: SmolStr,
    group_number: usize,
    group: SmolStr,
}

impl Crumbs {
    /// A copy that says only `title`. It shares Discord's texts, so it must
    /// neither be dropped nor outlive the original.
    ///
    /// # Safety
    ///
    /// The copy must only be lent out while the original is.
    pub unsafe fn with_title(&self, title: &'static str) -> Crumbs {
        let mut copy = std::ptr::read(self);
        copy.parent[0] = usize::MAX;
        copy.title = SmolStr::new(title);
        copy.group = SmolStr::none();
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_has_our_title_and_nothing_around_it() {
        let discords: [u8; 0x78] = std::array::from_fn(|i| i as u8 + 1);
        let before = discords;
        let crumbs: &Crumbs = unsafe { &*(&std::mem::ManuallyDrop::new(Aligned(discords)) as *const _ as *const Crumbs) };
        assert_eq!(size_of::<Crumbs>(), 0x78);
        let title = "Plugins";
        let copy: [u8; 0x78] = unsafe { std::mem::transmute(crumbs.with_title(title)) };
        assert_eq!(copy[..8], [0xFF; 8], "no parent");
        assert_eq!(copy[8..0x40], before[8..0x40]);
        assert_eq!(copy[0x40], 0x18, "a text that is never freed");
        assert_eq!(copy[0x48..0x50], (title.as_ptr() as usize).to_le_bytes());
        assert_eq!(copy[0x50..0x58], title.len().to_le_bytes());
        assert_eq!(copy[0x58..0x60], before[0x58..0x60]);
        assert_eq!(copy[0x60], 0xFF, "no group");
    }

    #[repr(align(8))]
    struct Aligned(#[allow(dead_code)] [u8; 0x78]);
}

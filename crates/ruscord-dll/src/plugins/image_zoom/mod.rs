//! ImageZoom: the large view of a picture zooms further in, and has a lens
//! while the left button is held.

mod lens;

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use super::choices::Choices;
use super::options::Opt;
use super::{Origin, Plugin};
use crate::host::Host;
use crate::log;
use crate::shared::menus::{self, Action, Click, Item, Menu, Target};

pub const IMAGE_ZOOM: Plugin = Plugin {
    id: "image-zoom",
    name: "ImageZoom",
    origin: Origin::vencord("https://github.com/Vendicated/Vencord/tree/main/src/plugins/imageZoom", &["Syncxv"]),
    description: "Hold the left button on a picture you opened for a round lens: the wheel zooms, Shift and the wheel change its size. Discord's own zoom goes up to 10 times. The lens does not work in videos.",
    needs: &["media.zoom_limit"],
    notice: None,
    options: &[&SAVE, &INVERT, &SQUARE, &ZOOM, &SIZE, &SPEED],
    start,
    status: Some(status),
};

static SAVE: Opt = Opt::switch("save-zoom-values", "Save Zoom Values", "Keeps the zoom and size you set with the wheel for the next time.", true);
static INVERT: Opt = Opt::switch("invert-scroll", "Invert Scroll", "Turning the wheel away from you zooms in.", true);
static SQUARE: Opt = Opt::switch("square", "Square Lens", "Makes the lens square instead of round.", false);
// The wheel also stops between the marks.
static ZOOM: Opt = Opt::slider("zoom", "Zoom", "How much larger the lens shows the picture.", ZOOMS, 2.0).between();
static SIZE: Opt = Opt::slider("size", "Lens Size", "Its width and height.", SIZES, 100.0).between();
static SPEED: Opt = Opt::slider("zoom-speed", "Zoom Speed", "How much one turn of the wheel changes.", SPEEDS, 0.5).between();
const ZOOMS: &[f64] = &[1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 7.0, 9.0, 13.0, 17.0, 21.0, 25.0, 29.0, 33.0, 37.0, 41.0, 45.0, 50.0];
/// These two as in the original.
const SIZES: &[f64] = &[50.0, 100.0, 150.0, 200.0, 250.0, 300.0, 350.0, 400.0, 450.0, 500.0, 550.0, 600.0, 650.0, 700.0, 750.0, 800.0, 850.0, 900.0, 950.0, 1000.0];
const SPEEDS: &[f64] = &[0.1, 0.3, 0.5, 0.7, 0.9, 1.1, 1.3, 1.5, 1.7, 1.9, 2.1, 2.3, 2.5, 2.7, 2.9, 3.1, 3.3, 3.5, 3.7, 3.9, 4.1, 4.3, 4.5, 4.7, 4.9, 5.0];

/// Discord stops at 2.5 for all but large pictures.
const LIMIT: f32 = 10.0;

/// The picture, its shown width and height, the screen's scale.
type ZoomLimit = unsafe extern "C-unwind" fn(*const c_void, f32, f32, f32) -> f32;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// Without the lens the higher limit is still of use.
fn start(host: &Host) -> Result<(), String> {
    // SAFETY: plugins start before Discord's own code. The hook stays in.
    unsafe { host.hook("media.zoom_limit", zoom_limit as ZoomLimit as usize, &ORIGINAL) }?;
    let menu = lens::start(host).and_then(|()| {
        if let Some(icon) = host.constant("icon.CheckmarkSmall").ok().and_then(|n| n.try_into().ok()) {
            let _ = CHECK.set(icon);
        }
        menus::add(host, Menu::Image, entries)
    });
    if let Err(e) = menu {
        log::append(&format!("image-zoom: {e}"));
    }
    Ok(())
}

fn status() -> String {
    if lens::works() { "with the lens" } else { "without the lens" }.into()
}

/// In front of what is set now.
static CHECK: OnceLock<u16> = OnceLock::new();

/// Discord's menus have no sliders, so there are a few values to choose from;
/// the plugin's window has them.
const CHOICES: [(&Opt, &[f64]); 3] = [
    (&ZOOM, &[1.5, 2.0, 3.0, 5.0, 10.0, 20.0, 50.0]),
    (&SIZE, &[50.0, 100.0, 150.0, 200.0, 300.0, 500.0, 1000.0]),
    (&SPEED, &[0.1, 0.25, 0.5, 1.0, 2.0, 5.0]),
];

fn entries(_: &Target) -> Vec<Item> {
    let check = |on: bool| if on { CHECK.get().copied() } else { None };
    let mut all = vec![Item::line(), Item::new(SQUARE.name, None, Action::run(turn_square, [0; 2])).checked(SQUARE.on())];
    all.extend(CHOICES.iter().zip(0..).map(|((opt, values), n)| {
        let choose = |value: &f64| Item::new(value.to_string(), check(opt.value() == *value), Action::run(choose, [n, value.to_bits()]));
        Item::new(format!("{}: {}", opt.name, opt.value()), None, Action::Submenu(values.iter().map(choose).collect()))
    }));
    all
}

fn turn_square(_: &Click) {
    save(&SQUARE, (!SQUARE.on()).into());
}

fn choose(click: &Click) {
    if let Some((opt, _)) = CHOICES.get(click.data[0] as usize) {
        save(opt, f64::from_bits(click.data[1]).into());
    }
}

fn save(opt: &Opt, value: serde_json::Value) {
    if let Err(e) = Choices::load(&log::home()).set_option(&IMAGE_ZOOM, opt, value) {
        log::append(&format!("image-zoom: not saved: {e}"));
    }
}

unsafe extern "C-unwind" fn zoom_limit(picture: *const c_void, width: f32, height: f32, scale: f32) -> f32 {
    let original: ZoomLimit = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    original(picture, width, height, scale).max(LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::image;

    /// `movaps xmm0, xmm3`: the limit is the scale it was called with.
    const RETURNS_SCALE: &[u8] = &[0x0F, 0x28, 0xC3];

    #[test]
    fn raises_the_limit_and_never_lowers_it() {
        let (report, base) = image(&[("media.zoom_limit", RETURNS_SCALE)]);
        start(&Host { report: &report, base }).unwrap();
        let limit: ZoomLimit = unsafe { std::mem::transmute(base) };
        let limit = |original| unsafe { limit(std::ptr::null(), 1.0, 2.0, original) };
        assert_eq!([2.5, 10.0, 16.0].map(limit), [10.0, 10.0, 16.0]);
        assert_eq!(limit(f32::NAN), 10.0);
    }

    #[test]
    fn the_menu_shows_and_changes_what_is_set() {
        let _one = lens::one_test();
        let labels = |items: &[Item]| items.iter().map(|i| i.label.clone()).collect::<Vec<_>>();
        let all = entries(&Target::default());
        assert_eq!(labels(&all), ["", "Square Lens", "Zoom: 2", "Lens Size: 100", "Zoom Speed: 0.5"]);
        assert_eq!((all[1].icon, all[1].checked), (None, Some(false)));
        SQUARE.set_json(&serde_json::json!(true));
        assert_eq!(entries(&Target::default())[1].checked, Some(true));
        assert!(all[2..].iter().all(|i| i.checked.is_none()));
        let Action::Submenu(zooms) = &all[2].action else { panic!("a submenu") };
        assert_eq!(labels(zooms), ["1.5", "2", "3", "5", "10", "20", "50"]);
        for (opt, values) in CHOICES {
            assert!(values.iter().all(|&v| opt.takes(&v.into())), "{}", opt.key);
        }
        for (n, (opt, _)) in CHOICES.iter().enumerate() {
            let Action::Submenu(items) = &all[2 + n].action else { panic!("a submenu") };
            let Action::Run(_, data) = items[0].action else { panic!("a click") };
            assert_eq!((data[0], CHOICES[n].1[0]), (n as u64, f64::from_bits(data[1])), "{}", opt.key);
        }
    }

    #[test]
    fn does_not_start_without_the_function() {
        let (report, base) = image(&[]);
        assert!(start(&Host { report: &report, base }).unwrap_err().contains("media.zoom_limit"));
    }
}

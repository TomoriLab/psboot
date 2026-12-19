//! The test theme under tests/burg/themes drawn as the boot menu and as a message, its pictures kept with
//! `PSBOOT_UI_PPM` as the other pictures are; and the program that made its pictures.
use crate::bind;
use crate::gfx::{Canvas, Fonts, Rect};
use crate::look::tests::keep;
use crate::look::{self, Cache};
use crate::menu::Item;
use crate::theme::Theme;
use psboot_core::icon::Look;
use std::path::{Path, PathBuf};

fn themes() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/burg/themes")
}

fn theme() -> Theme {
    Theme::burg(&themes(), "plain").expect("the test theme makes a boot menu")
}

/// Six entries, the fifth with no class in the theme and no icon, the sixth to be warned of; three tools.
fn items() -> Vec<Item> {
    let entry = |title: &str, id: &str| Item {
        title: title.into(),
        root: "SSD".into(),
        look: Look { name: title.into(), ids: vec![id.into()], ..Default::default() },
        edit: true,
        ..Default::default()
    };
    let mut v = vec![
        entry("Fedora Linux 43", "fedora"),
        entry("Ubuntu 24.04", "ubuntu"),
        entry("Debian 13", "debian"),
        entry("Windows 11", "windows"),
        Item {
            look: Look { color: Some(0x1793d1), ..entry("Arch Linux", "arch").look },
            ..entry("Arch Linux", "arch")
        },
        Item {
            warn: true,
            look: Look::system("network", "Network", crate::accent::NETWORK),
            ..entry("Network boot", "network")
        },
    ];
    for (t, id) in [("Wi-Fi", "wifi"), ("Bluetooth", "bluetooth"), ("Power", "power")] {
        v.push(Item {
            title: t.into(),
            look: Look::system(id, t, crate::accent::DEVICE),
            tool: true,
            ..Default::default()
        });
    }
    v
}

fn draw(c: &mut Canvas, cache: &mut Cache, t: &Theme, sel: usize, left: Option<f32>) -> look::Layout {
    let mut f = Fonts::new();
    let notes = ["Network: eth0: 192.168.7.20".to_string()];
    look::frame(c, &mut f, cache, t, "psboot", &items(), sel, left, &notes, None, bind::COMMANDS)
}

fn inside(r: &Rect, c: &Canvas) -> bool {
    r.x >= 0.0 && r.y >= 0.0 && r.x + r.w <= c.w as f32 && r.y + r.h <= c.h as f32 && r.w > 0.0 && r.h > 0.0
}

#[test]
fn the_test_theme_draws_the_boot_menu() {
    let t = theme();
    assert_eq!(t.vignette, 0.0);
    // Its fonts: one by its family, BURG's graphics font by name; none for a family not there.
    let faces = &t.own.as_ref().unwrap().faces;
    assert_eq!(faces.find("Blocky Bold 26").map(|f| f.name.as_str()), Some("Blocky Regular 21"));
    assert_eq!(faces.find(super::pf2::DEFAULT).map(|f| f.name.as_str()), Some("Unifont Regular 16"));
    assert!(faces.find("Sans Bold 20").is_none());
    let mut cells = vec![];
    for (w, h, name) in [(1920, 1080, "1080"), (3840, 2160, "2160")] {
        let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
        let first = draw(&mut c, &mut cache, &t, 0, Some(0.6));
        keep(&c, &format!(".burg-{name}-first"));
        // The countdown drawn again alone is the frame's own; with less left, only its place changes.
        let was = c.px.clone();
        let mut f = Fonts::new();
        let cd = first.countdown.as_ref().expect("a countdown");
        let a = super::screen::tick(&mut c, &mut f, &mut cache, &t, cd, 0.6).unwrap();
        assert!(c.px == was);
        super::screen::tick(&mut c, &mut f, &mut cache, &t, cd, 0.2).unwrap();
        let changed: Vec<usize> = (0..was.len()).filter(|&i| c.px[i] != was[i]).collect();
        let at = |i: &usize| (a.x..a.x + a.w).contains(&(i % c.w)) && (a.y..a.y + a.h).contains(&(i / c.w));
        assert!(!changed.is_empty() && changed.iter().all(at));
        // Four of the nine items fit; the first four are shown, the last ones are scrolled away.
        let shown: Vec<&Rect> = first.cells.iter().flatten().collect();
        assert_eq!(shown.len(), 4);
        assert!(first.cells[..4].iter().all(Option::is_some) && first.cells[8].is_none());
        assert!(shown.iter().all(|r| inside(r, &c)));
        assert_eq!(first.hit(shown[1].x + 5.0, shown[1].y + 5.0), Some(1));
        assert_eq!((first.step(0, true), first.step(3, false)), (1, 2));
        assert_eq!(first.buttons.len(), 3);
        // The second picked: its item looks otherwise, the first's too.
        let one = cells_px(&c, first.cells[1].unwrap());
        let zero = cells_px(&c, first.cells[0].unwrap());
        draw(&mut c, &mut cache, &t, 1, None);
        assert!(cells_px(&c, first.cells[1].unwrap()) != one && cells_px(&c, first.cells[0].unwrap()) != zero);
        draw(&mut c, &mut cache, &t, 4, None);
        keep(&c, &format!(".burg-{name}-middle"));
        let last = draw(&mut c, &mut cache, &t, 8, None);
        keep(&c, &format!(".burg-{name}-last"));
        assert!(last.cells[8].is_some() && last.cells[0].is_none());
        assert!(last.countdown.is_none());
        cells.push((first.cells.clone(), last.cells.clone()));
    }
    // At 2160 lines everything is twice as large and twice as far.
    let twice = |r: &Option<Rect>| r.map(|r| Rect { x: r.x * 2.0, y: r.y * 2.0, w: r.w * 2.0, h: r.h * 2.0 });
    assert_eq!(cells[0].0.iter().map(twice).collect::<Vec<_>>(), cells[1].0);
    assert_eq!(cells[0].1.iter().map(twice).collect::<Vec<_>>(), cells[1].1);
}

fn cells_px(c: &Canvas, r: Rect) -> Vec<u32> {
    let (x0, y0) = (r.x as usize, r.y as usize);
    (y0..y0 + r.h as usize).flat_map(|y| c.px[y * c.w + x0..y * c.w + x0 + r.w as usize].to_vec()).collect()
}

#[test]
fn a_message_in_the_test_theme() {
    let t = theme();
    let (mut c, mut f, mut cache) = (Canvas::new(1920, 1080), Fonts::new(), Cache::default());
    let why = "Nothing checks what comes from tftp://192.168.7.1:\nanyone on this network can have put it there.";
    look::prompt(
        &mut c,
        &mut f,
        &mut cache,
        &t,
        "psboot",
        "Boot Fedora Linux 43?",
        None,
        why,
        None,
        &bind::CONFIRM.hints(0),
    );
    keep(&c, ".burg-prompt");
    // The theme's background, not psboot's gradient: its corner is the picture's.
    let mut d = Canvas::new(1920, 1080);
    Cache::default().background(&mut d, &Theme::default());
    assert!(c.px[0] != d.px[0]);
    // A menu to go back from has its title, in the theme's text colour.
    let items = items();
    let back =
        look::frame(&mut c, &mut f, &mut cache, &t, "Fedora Linux 43", &items[..3], 0, None, &[], None, bind::BACK);
    keep(&c, ".burg-submenu");
    assert_eq!(back.cells.iter().flatten().count(), 3);
}

/// The native test theme under tests/native/themes: theme.toml with a theme.ui, drawn by the tree at psboot's
/// scale, `h/1080`.
#[test]
fn the_native_test_theme_draws_the_boot_menu() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native/themes/row");
    let t = Theme::from_dir(&std::fs::read_to_string(dir.join("theme.toml")).unwrap(), &dir);
    let b = t.own.as_ref().expect("the native test theme makes a boot menu");
    assert_eq!(b.dialect, super::value::Dialect::Native);
    let vars = b.root.child("vars").unwrap();
    assert_eq!(
        (vars.prop("icon_size"), vars.prop("back"), vars.prop("gap")),
        (Some("100"), Some("#1b1f26"), Some("24"))
    );
    let mut cells = vec![];
    for (w, h, name) in [(1920, 1080, "1080"), (1280, 720, "720")] {
        let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
        let l = draw(&mut c, &mut cache, &t, 1, Some(0.4));
        keep(&c, &format!(".native-{name}"));
        // The theme's own background colour, from its [vars].
        assert_eq!(c.px[w * (h - 2) + 1], 0x1b1f26);
        assert!(l.countdown.is_some());
        cells.push(l.cells.clone());
    }
    // Nine items of 170 x 200 pixels and 24 apart, 1722 pixels, centred in the menu's 1766.
    let first = cells[0][0].unwrap();
    assert_eq!((first.x, first.y, first.w, first.h), (99.0, 360.0, 170.0, 200.0));
    assert_eq!(cells[0][8].unwrap().x, 99.0 + 8.0 * 194.0);
    // At 720 lines everything is two thirds as large and as far.
    for (a, b) in cells[0].iter().zip(&cells[1]) {
        assert_eq!(a.is_some(), b.is_some());
        let (Some(a), Some(b)) = (a, b) else { continue };
        for (x, y) in [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)] {
            assert!((x * 2.0 / 3.0 - y).abs() <= 1.0, "{a:?} {b:?}");
        }
    }
}

/// The native test theme `name` under tests/native/themes.
fn native(name: &str) -> Theme {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native/themes").join(name);
    Theme::from_dir(&std::fs::read_to_string(dir.join("theme.toml")).unwrap(), &dir)
}

/// The native paint test theme: fills, corners, strokes, shadows, see-through panels, text set every way, bars,
/// rings and every picture source, at 1080 and 720 lines; and once at 2160, timed.
#[test]
fn the_native_paint_theme_draws_each_of_its_properties() {
    let t = native("paint");
    assert!(t.own.is_some(), "the paint test theme makes a boot menu");
    for (w, h, name) in [(1920, 1080, "1080"), (1280, 720, "720"), (3840, 2160, "2160")] {
        let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
        let started = std::time::Instant::now();
        let l = draw(&mut c, &mut cache, &t, 1, Some(0.4));
        let first = started.elapsed();
        let again = std::time::Instant::now();
        draw(&mut c, &mut cache, &t, 2, Some(0.3));
        draw(&mut c, &mut cache, &t, 1, Some(0.4));
        eprintln!("paint at {w}x{h}: first frame {first:?}, then {:?} a frame", again.elapsed() / 2);
        keep(&c, &format!(".n23-paint-{name}"));
        assert_eq!(l.cells.iter().flatten().count(), 9);
        let k = h as f32 / 1080.0;
        let at = |x: f32, y: f32| c.px[(y * k) as usize * w + (x * k) as usize];
        let ch = |p: u32, sh: u32| (p >> sh) & 0xff;
        // Half the accent over the dark background; the radial disc white in its middle and nothing at its corner.
        let half = at(150.0, 115.0);
        assert!(ch(half, 0) > 0x80 && ch(half, 0) < 0xc0 && ch(half, 16) < ch(half, 0), "{half:06x}");
        let corner = at(802.0, 42.0);
        assert!(ch(at(875.0, 115.0), 8) > 0xf0 && ch(corner, 0) < ch(corner, 16) + 0x10, "{corner:06x}");
        // The white panel at half its opacity, its black text too.
        let white = at(1262.0, 180.0);
        assert!(ch(white, 8) > 0x80 && ch(white, 8) < 0xa0, "{white:06x}");
        // A shadow under the frosted panel: darker below it than beside it.
        assert!(ch(at(400.0, 205.0), 8) < ch(at(275.0, 205.0), 8));
        // The glow round the accent stroke is blue.
        let glow = at(1100.0, 30.0);
        assert!(ch(glow, 0) > ch(glow, 16) + 16, "{glow:06x}");
        // The big ring shows the 0.4 left of the countdown: drawn at its right, only its track at its left.
        let (right, left) = (at(810.0, 425.0), at(698.0, 425.0));
        assert!(ch(right, 8) > 0xd0 && ch(left, 8) < 0x80, "{right:06x} {left:06x}");
    }
}

/// A selection move at 3840x2160 timed: the menu drawn by the today test tree, by the built-in tree as the default
/// theme and as `light`, and by `classic`'s own tree:
/// `cargo test --release -p psboot-ui -- --ignored a_4k_selection_move --nocapture`.
#[test]
#[ignore]
fn a_4k_selection_move_timed() {
    let mut items = items();
    items[1].root = "SSD".into();
    let notes = ["Network: eth0: 192.168.7.20".to_string()];
    let mut f = Fonts::new();
    let themes = [
        ("today", native("today")),
        ("built-in", shipped(None)),
        ("light", shipped(Some("light"))),
        ("classic", shipped(Some("classic"))),
    ];
    for (name, t) in themes {
        let (mut c, mut cache) = (Canvas::new(3840, 2160), Cache::default());
        let mut frame = |sel: usize| {
            look::frame(&mut c, &mut f, &mut cache, &t, "", &items, sel, Some(0.4), &notes, None, bind::COMMANDS);
        };
        frame(0);
        let mut best = std::time::Duration::MAX;
        let started = std::time::Instant::now();
        for i in 0..20 {
            let one = std::time::Instant::now();
            frame(1 + i % 4);
            best = best.min(one.elapsed());
        }
        eprintln!("{name}: {:?} a move, {best:?} at best", started.elapsed() / 20);
    }
}

/// The native test theme with places for psboot's own parts: its tools, notes, title, detail, hints, warning
/// mark, countdown and states drawn where it puts them, nothing of psboot's drawn over it.
#[test]
fn the_native_places_theme_holds_psboots_parts() {
    use super::state::{FOCUS, HOVER};
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native/themes/places");
    let t = Theme::from_dir(&std::fs::read_to_string(dir.join("theme.toml")).unwrap(), &dir);
    assert!(t.own.is_some());
    let mut items = items();
    for it in items.iter_mut().filter(|it| it.tool) {
        it.root = if it.title == "Wi-Fi" { "Not connected".into() } else { String::new() };
        it.off = it.title == "Wi-Fi";
    }
    let notes = ["Network: eth0: 192.168.7.20".to_string(), "Version 0.9".to_string()];
    let mut f = Fonts::new();
    let mut cells = vec![];
    for (w, h, name) in [(1920, 1080, "1080"), (1280, 720, "720")] {
        let s = h as f32 / 1080.0;
        let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
        // Ubuntu picked with 4 s left, the pointer over Windows.
        cache.seconds = Some(4);
        cache.pointer = Some((1000.0 * s, 400.0 * s));
        let l = look::frame(&mut c, &mut f, &mut cache, &t, "psboot", &items, 1, Some(0.4), &notes, None, 6);
        keep(&c, &format!(".n4-main-{name}"));
        let m = &l.drawn.as_ref().unwrap().menu;
        let node = |id: &str| m.screen.find_id(id).and_then(|p| m.screen.at(&p)).unwrap();
        // The title is left out without show_title, the detail is the picked entry's.
        assert!(node("__title__").run.dropped);
        let detail = node("__detail__");
        assert_eq!(detail.children[0].prop("text"), Some("Ubuntu 24.04"));
        assert_eq!(detail.children[1].prop("text"), Some("SSD"));
        assert_eq!(node("__notes__").children.len(), 2);
        // A node whose `when` does not hold is no room between its neighbours.
        let shown = node("shown");
        assert!(shown.children[1].run.dropped && !shown.children[1].laid.visible);
        assert_eq!(shown.children[2].laid.outer.x, shown.children[0].laid.outer.right() + 12);
        // The tools in the top right corner, in their own place; the six entries in the menu.
        let tools = &l.cells[6..];
        assert!(tools.iter().all(|r| r.is_some_and(|r| r.y < 100.0 * s && r.x > w as f32 / 2.0)));
        assert!(l.cells[..6].iter().all(|r| r.is_some_and(|r| r.y >= 300.0 * s)));
        let wifi = tools[0].unwrap();
        assert_eq!(l.hit(wifi.x + 2.0, wifi.y + 2.0), Some(6));
        // The pointer's item is in its hover state; the hints' boxes are kept.
        assert_eq!(l.hovered.map(|i| l.hover[i]), l.cells[3]);
        assert!(m.screen.at(&m.items[3].path).unwrap().run.states & HOVER != 0);
        assert_eq!(cache.hints.len(), 4);
        assert!(cache.hints.iter().all(|(_, r)| r.y > h as f32 * 0.9 && r.x > 0.0 && r.x + r.w < w as f32));
        // The countdown in the picked item only.
        assert!(m.timeout.as_ref().is_some_and(|p| p.starts_with(&m.items[1].path)));
        assert!(l.countdown.is_some());
        cells.push(l.cells.clone());

        // A submenu: its title shown; no countdown.
        cache.pointer = None;
        let l = look::frame(&mut c, &mut f, &mut cache, &t, "Advanced", &items, 5, None, &[], None, bind::BACK);
        keep(&c, &format!(".n4-submenu-{name}"));
        let m = &l.drawn.as_ref().unwrap().menu;
        let title = m.screen.find_id("__title__").and_then(|p| m.screen.at(&p)).unwrap();
        assert!(!title.run.dropped && title.prop("text") == Some("Advanced"));
        assert!(l.countdown.is_none());

        // The focus on the theme's button, reached by its anchors; the pointer over Bluetooth.
        let at = m.screen.find_id("power").unwrap();
        cache.focus = Some(at.clone());
        cache.pointer = tools[1].map(|r| (r.x + 4.0, r.y + 4.0));
        let l = look::frame(&mut c, &mut f, &mut cache, &t, "psboot", &items, 2, None, &notes, None, 6);
        keep(&c, &format!(".n4-focus-{name}"));
        let m = &l.drawn.as_ref().unwrap().menu;
        assert!(m.screen.at(&at).unwrap().run.states & FOCUS != 0);
        assert!(m.screen.at(&m.items[7].path).unwrap().run.states & HOVER != 0);
        assert_eq!(l.buttons.len(), 1);
    }
    // At 720 lines everything is two thirds as large and as far.
    for (a, b) in cells[0].iter().zip(&cells[1]) {
        let (Some(a), Some(b)) = (a, b) else { panic!("{a:?} {b:?}") };
        for (x, y) in [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)] {
            assert!((x * 2.0 / 3.0 - y).abs() <= 1.5, "{a:?} {b:?}");
        }
    }
}

/// Fourteen entries: the six of [`items`] over again, each with its own name.
fn many() -> Vec<Item> {
    let six = &items()[..6];
    (0..14).map(|i| Item { title: format!("{} ({i})", six[i % 6].title), ..six[i % 6].clone() }).collect()
}

/// A native grid of fourteen entries, shrunk and scrolled to the picked one; its countdown, with a shadow wider
/// than its box, drawn again alone is what a whole frame draws.
#[test]
fn a_grid_and_its_countdown_drawn_again_alone() {
    let t = native("grid");
    let items = many();
    let mut f = Fonts::new();
    for (w, h, name) in [(1920, 1080, "1080"), (1280, 720, "720"), (3840, 2160, "2160")] {
        let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
        let l = look::frame(&mut c, &mut f, &mut cache, &t, "", &items, 12, Some(0.6), &[], None, 0);
        keep(&c, &format!(".n5-grid-{name}"));
        let shown: Vec<usize> = (0..14).filter(|&i| l.cells[i].is_some()).collect();
        assert!(shown.contains(&12) && !shown.contains(&0), "{shown:?}");
        let cd = l.countdown.as_ref().expect("a countdown in the picked item");
        let n = cd.menu.screen.at(&cd.path).unwrap();
        let s = h as f32 / 1080.0;
        assert!(n.laid.shrink > 0.0 && n.laid.shrink < 1.0);
        assert!((cd.area.h as f32) > n.laid.outer.h as f32 * s + 10.0 * s, "the shadow is in the area");
        let again = super::screen::tick(&mut c, &mut f, &mut cache, &t, cd, 0.25).unwrap();
        assert_eq!((again.x, again.y), (cd.area.x, cd.area.y));
        let mut whole = Canvas::new(w, h);
        look::frame(&mut whole, &mut f, &mut Cache::default(), &t, "", &items, 12, Some(0.25), &[], None, 0);
        let off = c.px.iter().zip(&whole.px).filter(|(a, b)| a != b).count();
        assert_eq!(off, 0, "{off} pixels differ at {w}x{h}");
    }
}

/// A native tree's installer bar in its place (here the built-in one, grafted), nothing of psboot's over it; drawn
/// again alone for a new part, a moving bar's clock or a longer step, it is what a whole frame draws.
#[test]
fn a_native_installer_bar_drawn_again_alone() {
    use crate::menu::{Bar, BarAt};
    let t = native("grid");
    let items = many();
    let mut f = Fonts::new();
    let bar = |part: Option<f32>, at: f32, step: &str| BarAt {
        bar: Bar { step: step.into(), part, detail: "1.2 of 2.9 GB".into() },
        at,
    };
    let frame = |c: &mut Canvas, f: &mut Fonts, cache: &mut Cache, b: &BarAt| {
        look::frame(c, f, cache, &t, "Installing", &items, 12, None, &[], Some(b), 0)
    };
    for (w, h, name) in [(1920, 1080, "1080"), (1280, 720, "720")] {
        let pairs = [
            (bar(Some(0.4), 0.3, "Copying"), bar(Some(0.6), 0.5, "Copying")),
            (bar(None, 0.5, "Waiting for the network"), bar(None, 1.25, "Waiting for the network")),
            (bar(Some(0.2), 0.2, "Copying"), bar(Some(0.2), 0.2, "Copying what is left, which takes a while")),
        ];
        for (i, (a, b)) in pairs.iter().enumerate() {
            let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
            let l = frame(&mut c, &mut f, &mut cache, a);
            assert!(l.bar.is_none(), "psboot's own bar is not drawn over a native tree");
            let bd = l.tree_bar.as_ref().expect("the bar in its place");
            let before = c.px.clone();
            assert!(super::screen::bar_tick(&mut c, &mut f, &mut cache, &t, bd, b).is_some());
            assert!(c.px != before, "{i}: the bar changed");
            let mut whole = Canvas::new(w, h);
            let l = frame(&mut whole, &mut f, &mut Cache::default(), b);
            let off = c.px.iter().zip(&whole.px).filter(|(p, q)| p != q).count();
            assert_eq!(off, 0, "{i}: {off} pixels differ at {w}x{h}");
            keep(&whole, &format!(".n5-bar{i}-{name}"));
            // A bar that stops moving or starts is a whole frame again.
            let other = bar(if a.bar.part.is_some() { None } else { Some(0.5) }, 0.5, "x");
            let bd = l.tree_bar.as_ref().unwrap();
            assert!(super::screen::bar_tick(&mut c, &mut f, &mut cache, &t, bd, &other).is_none());
        }
    }
}

/// A theme with no screen is no BURG theme: psboot's own look.
#[test]
fn a_theme_without_a_menu_is_psboots_own() {
    let dir = super::node::tests::scratch("nomenu");
    super::node::tests::put(&dir, "t/theme", "screen { panel { } }");
    assert!(Theme::burg(&dir, "t").is_none());
}

/// Capitals, digits and a few marks drawn on a grid of 5×7 for the test theme's font, a row a string.
const BLOCKY: &[(char, [&str; 7])] = &[
    ('A', [" ### ", "#   #", "#   #", "#####", "#   #", "#   #", "#   #"]),
    ('B', ["#### ", "#   #", "#   #", "#### ", "#   #", "#   #", "#### "]),
    ('C', [" ####", "#    ", "#    ", "#    ", "#    ", "#    ", " ####"]),
    ('D', ["#### ", "#   #", "#   #", "#   #", "#   #", "#   #", "#### "]),
    ('E', ["#####", "#    ", "#    ", "#### ", "#    ", "#    ", "#####"]),
    ('F', ["#####", "#    ", "#    ", "#### ", "#    ", "#    ", "#    "]),
    ('G', [" ####", "#    ", "#    ", "# ###", "#   #", "#   #", " ####"]),
    ('H', ["#   #", "#   #", "#   #", "#####", "#   #", "#   #", "#   #"]),
    ('I', ["#####", "  #  ", "  #  ", "  #  ", "  #  ", "  #  ", "#####"]),
    ('J', ["  ###", "   # ", "   # ", "   # ", "   # ", "#  # ", " ##  "]),
    ('K', ["#   #", "#  # ", "# #  ", "##   ", "# #  ", "#  # ", "#   #"]),
    ('L', ["#    ", "#    ", "#    ", "#    ", "#    ", "#    ", "#####"]),
    ('M', ["#   #", "## ##", "# # #", "# # #", "#   #", "#   #", "#   #"]),
    ('N', ["#   #", "##  #", "# # #", "#  ##", "#   #", "#   #", "#   #"]),
    ('O', [" ### ", "#   #", "#   #", "#   #", "#   #", "#   #", " ### "]),
    ('P', ["#### ", "#   #", "#   #", "#### ", "#    ", "#    ", "#    "]),
    ('Q', [" ### ", "#   #", "#   #", "#   #", "# # #", "#  # ", " ## #"]),
    ('R', ["#### ", "#   #", "#   #", "#### ", "# #  ", "#  # ", "#   #"]),
    ('S', [" ####", "#    ", "#    ", " ### ", "    #", "    #", "#### "]),
    ('T', ["#####", "  #  ", "  #  ", "  #  ", "  #  ", "  #  ", "  #  "]),
    ('U', ["#   #", "#   #", "#   #", "#   #", "#   #", "#   #", " ### "]),
    ('V', ["#   #", "#   #", "#   #", "#   #", "#   #", " # # ", "  #  "]),
    ('W', ["#   #", "#   #", "#   #", "# # #", "# # #", "## ##", "#   #"]),
    ('X', ["#   #", "#   #", " # # ", "  #  ", " # # ", "#   #", "#   #"]),
    ('Y', ["#   #", "#   #", " # # ", "  #  ", "  #  ", "  #  ", "  #  "]),
    ('Z', ["#####", "    #", "   # ", "  #  ", " #   ", "#    ", "#####"]),
    ('0', [" ### ", "#   #", "#  ##", "# # #", "##  #", "#   #", " ### "]),
    ('1', ["  #  ", " ##  ", "  #  ", "  #  ", "  #  ", "  #  ", " ### "]),
    ('2', [" ### ", "#   #", "    #", "   # ", "  #  ", " #   ", "#####"]),
    ('3', ["#####", "   # ", "  #  ", "   # ", "    #", "#   #", " ### "]),
    ('4', ["   # ", "  ## ", " # # ", "#  # ", "#####", "   # ", "   # "]),
    ('5', ["#####", "#    ", "#### ", "    #", "    #", "#   #", " ### "]),
    ('6', ["  ## ", " #   ", "#    ", "#### ", "#   #", "#   #", " ### "]),
    ('7', ["#####", "    #", "   # ", "  #  ", " #   ", " #   ", " #   "]),
    ('8', [" ### ", "#   #", "#   #", " ### ", "#   #", "#   #", " ### "]),
    ('9', [" ### ", "#   #", "#   #", " ####", "    #", "   # ", " ##  "]),
    ('.', ["     ", "     ", "     ", "     ", "     ", " ##  ", " ##  "]),
    (':', ["     ", " ##  ", " ##  ", "     ", " ##  ", " ##  ", "     "]),
    ('-', ["     ", "     ", "     ", " ### ", "     ", "     ", "     "]),
    ('\'', ["  #  ", "  #  ", "     ", "     ", "     ", "     ", "     "]),
    ('!', ["  #  ", "  #  ", "  #  ", "  #  ", "  #  ", "     ", "  #  "]),
    ('?', [" ### ", "#   #", "    #", "   # ", "  #  ", "     ", "  #  "]),
];

/// The test theme's fonts, made here: "Blocky Regular 21", the grid above at 3 pixels a cell; and "Unifont Regular
/// 16", BURG's graphics font's name, with only the shades U+2591 and U+2592 in cells of 8×16, for glyph fills.
pub(crate) fn test_fonts() -> (Vec<u8>, Vec<u8>) {
    use super::pf2::tests::{draft, write};
    let mut glyphs: Vec<_> = BLOCKY
        .iter()
        .map(|(c, rows)| {
            let big: Vec<String> = rows
                .iter()
                .flat_map(|r| {
                    let wide: String = r.chars().flat_map(|c| [if c == '#' { '#' } else { '.' }; 3]).collect();
                    [wide.clone(), wide.clone(), wide]
                })
                .collect();
            draft(*c as u32, &big, 0, 0, 18)
        })
        .collect();
    glyphs.push(draft::<&str>(' ' as u32, &[], 0, 0, 12));
    let blocky = write("Blocky Regular 21", "Blocky", false, 21, 21, 6, &glyphs);
    let shade = |dense: bool| -> Vec<String> {
        (0..16)
            .map(|y: usize| {
                (0..8)
                    .map(|x: usize| if (x + y).is_multiple_of(4) || dense && (x + y) % 4 == 2 { '#' } else { '.' })
                    .collect()
            })
            .collect()
    };
    let (light, medium) = (shade(false), shade(true));
    let cells = write(
        "Unifont Regular 16",
        "Unifont",
        false,
        16,
        14,
        2,
        &[draft(0x2591, &light, 0, -2, 8), draft(0x2592, &medium, 0, -2, 8)],
    );
    (blocky, cells)
}

/// A TGA of 32 bits, run-length coded, its rows from the bottom as most writers put them.
fn tga(w: u16, h: u16, px: &dyn Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut b = super::tga::tests::head(10, (0, 0, 0, 0), w, h, 32, 8);
    let all: Vec<[u8; 4]> = (0..h as u32)
        .rev()
        .flat_map(|y| (0..w as u32).map(move |x| (x, y)))
        .map(|(x, y)| {
            let [r, g, bl, a] = px(x, y);
            [bl, g, r, a]
        })
        .collect();
    let mut i = 0;
    while i < all.len() {
        let run = all[i..].iter().take(128).take_while(|&&p| p == all[i]).count();
        if run > 1 {
            b.push(0x80 | (run - 1) as u8);
            b.extend(all[i]);
        } else {
            b.push(0);
            b.extend(all[i]);
        }
        i += run.max(1);
    }
    b
}

/// The pictures and fonts of the test theme, written again into tests/burg/themes; tests/burg/themes/plain/back.jpg is
/// made from the back.ppm it writes with `convert back.ppm -quality 88 back.jpg`.
#[test]
#[ignore]
fn make_the_test_themes_pictures() {
    let root = themes();
    let save = |name: &str, w: u32, h: u32, px: &dyn Fn(u32, u32) -> [u8; 4]| {
        let mut out = vec![];
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgba);
        let mut wr = e.write_header().unwrap();
        let data: Vec<u8> = (0..w * h).flat_map(|i| px(i % w, i / w)).collect();
        wr.write_image_data(&data).unwrap();
        drop(wr);
        std::fs::write(root.join(name), out).unwrap();
    };
    // How much of the pixel (x, y) a box with round corners covers.
    let rounded = |x: u32, y: u32, size: f32, r: f32, inset: f32| {
        let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
        let (lo, hi) = (inset + r, size - inset - r);
        let dx = (lo - cx).max(cx - hi).max(0.0);
        let dy = (lo - cy).max(cy - hi).max(0.0);
        (0.5 - ((dx * dx + dy * dy).sqrt() - r)).clamp(0.0, 1.0)
    };
    let over = |under: [f32; 4], top: [f32; 4]| {
        let a = top[3] + under[3] * (1.0 - top[3]);
        let ch = |i: usize| if a > 0.0 { (top[i] * top[3] + under[i] * under[3] * (1.0 - top[3])) / a } else { 0.0 };
        [ch(0), ch(1), ch(2), a]
    };
    let rgba = |c: [f32; 4]| [c[0], c[1], c[2], c[3]].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    let rgb = |hex: u32, a: f32| {
        [(hex >> 16 & 0xff) as f32 / 255.0, (hex >> 8 & 0xff) as f32 / 255.0, (hex & 0xff) as f32 / 255.0, a]
    };

    // A frame of 48 x 48 cut into nine pieces of 16 x 16.
    let frame = |prefix: &str, fill: [f32; 4], line: [f32; 4], width: f32| {
        let px = |x: u32, y: u32| {
            let outer = rounded(x, y, 48.0, 14.0, 1.0);
            let inner = rounded(x, y, 48.0, 14.0 - width, 1.0 + width);
            let f = [fill[0], fill[1], fill[2], fill[3] * inner];
            let l = [line[0], line[1], line[2], line[3] * (outer - inner).max(0.0)];
            rgba(over(f, l))
        };
        for (name, (cx, cy)) in [
            ("tl", (0, 0)),
            ("t", (1, 0)),
            ("tr", (2, 0)),
            ("l", (0, 1)),
            ("bg", (1, 1)),
            ("r", (2, 1)),
            ("bl", (0, 2)),
            ("b", (1, 2)),
            ("br", (2, 2)),
        ] {
            save(&format!("plain/{prefix}-{name}.png"), 16, 16, &|x, y| px(x + 16 * cx, y + 16 * cy));
        }
    };
    frame("box", rgb(0x10141e, 0.78), rgb(0xffffff, 0.16), 1.5);
    frame("sel", rgb(0x5b8def, 0.26), rgb(0x8db4ff, 1.0), 3.0);
    save("plain/stripe.png", 8, 8, &|x, y| {
        rgba(if (x + y) % 8 == 0 { rgb(0x2a3448, 0.9) } else { rgb(0x0c1018, 0.86) })
    });
    save("plain/fg.png", 8, 8, &|_, y| rgba(rgb(if y < 4 { 0x8db4ff } else { 0x6f9cf0 }, 1.0)));
    save("plain/bg.png", 8, 8, &|_, _| rgba(rgb(0xffffff, 0.14)));
    let tick = tga(8, 8, &|x, y| rgba(rgb(0xdfe8ff, rounded(x, y, 8.0, 3.5, 0.5))));
    std::fs::write(root.join("plain/tick.tga"), tick).unwrap();
    let (blocky, cells) = test_fonts();
    std::fs::create_dir_all(root.join("fonts")).unwrap();
    std::fs::write(root.join("fonts/blocky.pf2"), blocky).unwrap();
    std::fs::write(root.join("plain/cells.pf2"), cells).unwrap();

    // Icons: a disc with a letter, grey and small, or in the system's colour and large when picked.
    let mut f = Fonts::new();
    let mut icon = |name: &str, size: u32, color: u32, letter: &str| {
        let mut c = Canvas::new(size as usize, size as usize);
        let fs = size as f32 * 0.56;
        let w = f.width(true, fs, letter);
        f.text(&mut c, true, fs, (size as f32 - w) / 2.0, size as f32 * 0.70, 0xffffff, letter);
        let px = |x: u32, y: u32| {
            let disc = rounded(x, y, size as f32, size as f32 / 2.0 - 2.0, 1.0);
            let shade = 1.0 - 0.25 * y as f32 / size as f32;
            let base = rgb(color, disc);
            let base = [base[0] * shade, base[1] * shade, base[2] * shade, base[3]];
            let ink = (c.px[(y * size + x) as usize] & 0xff) as f32 / 255.0;
            rgba(over(base, [1.0, 1.0, 1.0, ink * disc]))
        };
        save(name, size, size, &px);
    };
    for (os, color, letter) in [
        ("fedora", 0x3c6eb4, "f"),
        ("ubuntu", 0xe95420, "u"),
        ("debian", 0xc70036, "d"),
        ("windows", 0x0078d4, "w"),
        ("unknown", 0x6b7280, "?"),
    ] {
        icon(&format!("icons/grey_{os}.png"), 72, 0x59606c, letter);
        icon(&format!("icons/{os}.png"), 104, color, letter);
    }

    // The background, to be made a JPEG: a dusk gradient with two soft glows.
    let (w, h) = (640u32, 360u32);
    let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
    for y in 0..h {
        for x in 0..w {
            let t = y as f32 / h as f32;
            let glow = |gx: f32, gy: f32, r: f32| (1.0 - ((x as f32 - gx).hypot(y as f32 - gy) / r)).max(0.0).powi(2);
            let (g1, g2) = (glow(150.0, 90.0, 260.0), glow(520.0, 300.0, 300.0));
            let c = [
                0.05 + 0.10 * t + 0.20 * g2 + 0.05 * g1,
                0.07 + 0.03 * t + 0.10 * g1 + 0.04 * g2,
                0.14 + 0.08 * t + 0.30 * g1 + 0.12 * g2,
            ];
            ppm.extend(c.map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8));
        }
    }
    std::fs::write(root.join("plain/back.ppm"), ppm).unwrap();
}

/// The test theme's keys: its own bindings, one mapped to another, and a command that is not psboot's.
#[test]
fn the_test_themes_keys() {
    use super::keys::{Action, KeyName};
    let t = theme();
    let b = t.own.as_ref().unwrap();
    assert_eq!(b.key(KeyName::F(9)), Some(&Action::Off));
    assert_eq!(b.key(KeyName::F(10)), Some(&Action::Restart));
    assert_eq!(b.key(KeyName::Char('n')), Some(&Action::NextClass(None)));
    assert_eq!(b.key(KeyName::Char('q')), Some(&Action::Back));
    // Tab is not bound: BURG's own meaning, the next anchor, comes from psboot's screen; F6 is Tab.
    assert_eq!(b.key(KeyName::Tab), None);
    assert_eq!(b.key(KeyName::F(6)), Some(&Action::NextAnchor));
    assert_eq!(b.key(KeyName::F(7)), Some(&Action::PrevAnchor));
    assert_eq!(b.key(KeyName::Char('x')), None);
    // The next of the same class: the only Fedora is itself; Windows from Fedora; none of a class not there or
    // from an item with no class.
    let items = items();
    let next = |from, class| super::screen::next_class(b, &items, from, class);
    assert_eq!((next(0, None), next(0, Some("windows")), next(1, Some("fedora"))), (Some(0), Some(3), Some(0)));
    assert_eq!((next(0, Some("haiku")), next(4, None)), (None, None));
}

/// psboot's screens in the test theme's dialogs over its boot menu: a message, a question, a line typed, a
/// passphrase and an entry; and each one's picture.
#[test]
fn dialogs_in_the_test_theme() {
    use super::screen::{Shown, dialog};
    use crate::osk::Osk;
    let t = theme();
    let b = t.own.as_ref().unwrap();
    let (mut c, mut f, mut cache) = (Canvas::new(1920, 1080), Fonts::new(), Cache::default());
    draw(&mut c, &mut cache, &t, 1, None);
    let mut show =
        |cache: &mut Cache, label: &str, note: &str, typed: Shown, osk: Option<&Osk>, keys: &[bind::Shown]| {
            dialog(&mut c, &mut f, cache, &t, b, "psboot", label, note, typed, osk, keys).map(|k| (k, c.px.clone()))
        };
    let why = "Nothing checks what comes from tftp://192.168.7.1: anyone on this network can have put it there.";
    let (_, px) = show(
        &mut cache,
        "Network boot has no signature.",
        why,
        Shown::Message { answer: true },
        None,
        &bind::TELL.hints(0),
    )
    .expect("the theme's message");
    // Its OK button is a hint to click, as Enter.
    assert!(cache.hints.iter().filter(|h| h.0 == 0).count() == 2);
    keep(&Canvas { px, ..Canvas::new(1920, 1080) }, ".r2c-message");
    let (_, px) =
        show(&mut cache, "Boot Fedora Linux 43?", why, Shown::Message { answer: true }, None, &bind::confirm("boot"))
            .unwrap();
    keep(&Canvas { px, ..Canvas::new(1920, 1080) }, ".r2c-question");
    // While something takes a while, no button.
    let (_, busy) = show(&mut cache, "Starting Wi-Fi", "", Shown::Message { answer: false }, None, &[]).unwrap();
    assert!(cache.hints.is_empty());
    keep(&Canvas { px: busy, ..Canvas::new(1920, 1080) }, ".r2c-busy");

    let osk = Osk::default();
    let line = Shown::Line { text: "Home network 5G", at: 6, secret: false };
    let (keys, px) = show(&mut cache, "Wi-Fi name", "", line, Some(&osk), &bind::LINE.screen.hints(0)).unwrap();
    assert!(!keys.is_empty());
    keep(&Canvas { px, ..Canvas::new(1920, 1080) }, ".r2c-line");

    // A passphrase shows as stars: two of the same length look the same, whatever they are.
    cache.caps = true;
    let secret = |text: &'static str| Shown::Line { text, at: 8, secret: true };
    let hints = bind::LINE.screen.hints(0);
    let (_, one) = show(&mut cache, "Passphrase for SSD", "", secret("••••••••"), Some(&osk), &hints).unwrap();
    let (_, two) = show(&mut cache, "Passphrase for SSD", "", secret("********"), Some(&osk), &hints).unwrap();
    assert!(one == two);
    keep(&Canvas { px: one, ..Canvas::new(1920, 1080) }, ".r2c-secret");
    cache.caps = false;

    let lines: Vec<String> = [
        "load_video",
        "insmod gzio",
        "search --no-floppy --fs-uuid --set=root 1b2c3d4e",
        "linux /vmlinuz-6.12 root=UUID=1b2c3d4e ro quiet splash",
        "initrd /initrd.img-6.12",
    ]
    .map(String::from)
    .to_vec();
    let entry = Shown::Lines { lines: &lines, at: (3, 26) };
    let note = "Ctrl-x boots these lines once; nothing is saved.";
    let (_, px) =
        show(&mut cache, "Fedora Linux 43", note, entry, None, &bind::ENTRY.screen.hints(bind::SHELL)).unwrap();
    keep(&Canvas { px, ..Canvas::new(1920, 1080) }, ".r2c-entry");
    // More lines than its editor takes: psboot's own screen.
    let many = vec![String::new(); 101];
    let entry = Shown::Lines { lines: &many, at: (0, 0) };
    assert!(show(&mut cache, "Fedora Linux 43", "", entry, None, &[]).is_none());
}

/// A submenu pops up by the picked item; Tab's anchors take the focus to the theme's buttons, whose actions Enter
/// does.
#[test]
fn a_popup_and_the_focus_in_the_test_theme() {
    use super::keys::Action;
    use super::screen::Stop;
    let t = theme();
    let b = t.own.as_ref().unwrap();
    let (mut c, mut f, mut cache) = (Canvas::new(1920, 1080), Fonts::new(), Cache::default());
    let menu = draw(&mut c, &mut cache, &t, 1, None);
    let picked = menu.cells[1].unwrap();
    let items = items();
    let sub = look::frame(&mut c, &mut f, &mut cache, &t, "Ubuntu 24.04", &items[..4], 2, None, &[], None, bind::BACK);
    keep(&c, ".r2c-submenu");
    // Under the item that opened it, from its left edge.
    let first = sub.cells[0].unwrap();
    assert_eq!(sub.cells.iter().flatten().count(), 4);
    assert!(first.y >= picked.y + picked.h && first.x >= picked.x && first.x < picked.x + 40.0);

    // Tab from the picked item to the bar's first button, Help; Right to Restart and Power off, and round to the
    // menu; Tab from the bar back to the menu.
    let drawn = menu.drawn.as_ref().unwrap();
    let Some(Stop::Node(help)) = drawn.step(None, 1, true, true) else { panic!("no button") };
    assert_eq!(drawn.action(b, &help), Some(Action::Help));
    let Some(Stop::Node(restart)) = drawn.step(Some(&help), 1, true, false) else { panic!("no second button") };
    assert_eq!(drawn.action(b, &restart), Some(Action::Restart));
    let Some(Stop::Node(off)) = drawn.step(Some(&restart), 1, true, false) else { panic!("no third button") };
    assert_eq!(drawn.action(b, &off), Some(Action::Off));
    assert!(matches!(drawn.step(Some(&off), 1, true, false), Some(Stop::Item(_))));
    assert!(matches!(drawn.step(Some(&restart), 1, true, true), Some(Stop::Item(_))));
    assert!(matches!(drawn.step(Some(&help), 1, false, true), Some(Stop::Item(_))));
    cache.focus = Some(restart);
    let focused = draw(&mut c, &mut cache, &t, 1, None);
    keep(&c, ".r2c-focus");
    // The focus on a button: the picked item no longer looks picked.
    let was = cells_px(&c, focused.cells[1].unwrap());
    cache.focus = None;
    draw(&mut c, &mut cache, &t, 1, None);
    assert!(cells_px(&c, focused.cells[1].unwrap()) != was);
}

/// A theme without dialogs, or whose dialog cannot hold psboot's text, leaves psboot's own screens.
#[test]
fn a_theme_without_dialogs_keeps_psboots_screens() {
    use super::screen::{Loaded, Shown, dialog};
    let dir = super::node::tests::scratch("nodialog");
    let menu = "screen { panel { id = __menu__ } } template_menuitem { panel { width = 10 height = 10 } }";
    super::node::tests::put(&dir, "a/theme", menu);
    super::node::tests::put(
        &dir,
        "b/theme",
        &format!(
            "{menu} dialog_message {{ panel {{ direction = left_to_right text {{ }} panel {{ command = true }} }} }}"
        ),
    );
    super::node::tests::put(&dir, "c/theme", &format!("{menu} dialog_line {{ panel {{ text {{ }} }} }}"));
    let (mut c, mut f, mut cache) = (Canvas::new(640, 480), Fonts::new(), Cache::default());
    let t = Theme::default();
    let mut try_one = |name: &str, label: &str, typed: Shown| {
        let b = Loaded::get(&dir, name).unwrap();
        dialog(&mut c, &mut f, &mut cache, &t, &b, "psboot", label, "", typed, None, &[]).is_some()
    };
    assert!(!try_one("a", "One\ntwo", Shown::Message { answer: true }));
    // Rows across: two rows cannot go there; one can.
    assert!(!try_one("b", "One\ntwo", Shown::Message { answer: true }));
    assert!(try_one("b", "One", Shown::Message { answer: true }));
    // No edit widget for the line.
    assert!(!try_one("c", "One", Shown::Line { text: "x", at: 1, secret: false }));
}

/// A typed line's or an entry's dialog with its edit widget and no place for text, as the stock themes have it, is
/// used: psboot's label goes just above its box.
#[test]
fn a_dialog_with_only_its_edit_is_used_with_psboots_label_above_it() {
    use super::screen::{Loaded, Shown, dialog};
    let dir = super::node::tests::scratch("editonly");
    let theme = "screen { panel { id = __menu__ } } template_menuitem { panel { width = 10 height = 10 } }
        dialog_line { panel { parameters = \"text=edit.text\" attach_hcenter = 0 attach_vcenter = 0
            background = \",,#203040,#0\" edit { columns = 30 } } }
        dialog_edit { panel { attach_hcenter = 0 attach_top = 0 background = \",,#203040,#0\" edit { lines = 4 } } }";
    super::node::tests::put(&dir, "t/theme", theme);
    let b = Loaded::get(&dir, "t").unwrap();
    let mut t = Theme::default();
    t.text = 0xffffff;
    let (mut f, mut cache) = (Fonts::new(), Cache::default());
    let mut drawn = |label: &str, typed: Shown| {
        let mut c = Canvas::new(640, 480);
        dialog(&mut c, &mut f, &mut cache, &t, &b, "", label, "", typed, None, &[]).map(|_| c)
    };
    let lit = |c: &Canvas, y0: usize, y1: usize| (y0..y1).any(|y| c.px[y * c.w..(y + 1) * c.w].contains(&0xffffff));
    let line = Shown::Line { text: "", at: 0, secret: false };
    let blank = drawn("", line).expect("the theme's dialog");
    let c = drawn("Wi-Fi name", Shown::Line { text: "", at: 0, secret: false }).expect("the theme's dialog");
    // The box is 16 px high in the middle; the label's white is above it and nowhere below it.
    assert!(!lit(&blank, 0, 480));
    assert!(lit(&c, 180, 232));
    assert!(!lit(&c, 232, 480));
    // A box at the top leaves no room above: the label goes under it.
    let lines = ["linux /vmlinuz".to_string()];
    let c = drawn("Fedora", Shown::Lines { lines: &lines, at: (0, 0) }).expect("the theme's dialog");
    assert!(lit(&c, 64, 140));
}

/// The QEMU test with `classic` (psboot-test's `click_next`) looks for the pixels of exactly classic's selection
/// colour, `#2f6fed`, and clicks beside their box at its middle height, to the side with more room: that has to
/// be another entry. The box is the picked entry's tile and start button: the cell's width, from its top down to
/// under the button.
#[test]
fn classics_picked_tile_is_where_the_qemu_test_looks_for_it() {
    let t = shipped(Some("classic"));
    assert_eq!(t.selection, 0x2f6fed);
    let mut f = Fonts::new();
    let notes = ["Network: eth0: 10.0.2.15".to_string()];
    for (w, h) in [(640, 480), (1024, 768), (1280, 800), (1920, 1080)] {
        for sel in [0, 1, 4] {
            let mut c = Canvas::new(w, h);
            let l = look::frame(
                &mut c,
                &mut f,
                &mut Cache::default(),
                &t,
                "psboot",
                &items(),
                sel,
                Some(0.8),
                &notes,
                None,
                bind::COMMANDS,
            );
            let at: Vec<(usize, usize)> =
                (0..c.px.len()).filter(|&i| c.px[i] == 0x2f6fed).map(|i| (i % w, i / w)).collect();
            let (x0, x1) = (at.iter().map(|p| p.0).min().unwrap(), at.iter().map(|p| p.0).max().unwrap());
            let (y0, y1) = (at.iter().map(|p| p.1).min().unwrap(), at.iter().map(|p| p.1).max().unwrap());
            let cell = l.cells[sel].unwrap();
            // Every such pixel is the picked entry's: its tile and its start button.
            assert!(at.iter().all(|&(x, y)| cell.contains(x as f32 + 0.5, y as f32 + 0.5)), "{w}x{h} {sel}");
            let near = |p: usize, q: f32| (p as f32 - q).abs() <= 3.0;
            let bottom = cell.y + cell.h * 2.16 / 2.26;
            assert!(near(x0, cell.x) && near(x1, cell.x + cell.w - 1.0), "{w}x{h} {sel}: {x0} {x1} {cell:?}");
            assert!(near(y0, cell.y) && near(y1, bottom), "{w}x{h} {sel}: {y0} {y1} {cell:?}");
            let step = (x1 - x0) / 2 + 10;
            let x = if (x0 + x1) / 2 < w / 2 { x1 + step } else { x0 - step };
            let hit = l.hit(x as f32, ((y0 + y1) / 2) as f32);
            assert!(hit.is_some_and(|i| i != sel && !items()[i].tool), "{w}x{h} {sel}: {hit:?}");
        }
    }
}

/// Entries as systems name themselves: names, os-release ids and ANSI colours, the network boot warned of. `n` is
/// 2, 6 or 14; three corner tools follow, Wi-Fi not connected.
fn named_items(n: usize) -> Vec<Item> {
    let entry = |title: &str, id: &str, color: Option<u32>, root: &str| Item {
        title: title.into(),
        root: root.into(),
        look: Look { name: title.into(), ids: vec![id.into()], color, ..Default::default() },
        edit: true,
        ..Default::default()
    };
    let all = [
        entry("Fedora Linux 43", "fedora", Some(0x3c6eb4), "Samsung 990 PRO"),
        entry("Ubuntu 24.04.3 LTS", "ubuntu", Some(0xe95420), "Samsung 990 PRO"),
        entry("Debian GNU/Linux 13", "debian", Some(0xc70036), "WD Blue SN580"),
        entry("Windows 11", "windows", None, "WD Blue SN580"),
        entry("Arch Linux", "arch", Some(0x1793d1), "USB drive"),
        entry("openSUSE Tumbleweed", "opensuse-tumbleweed", Some(0x73ba25), "Samsung 990 PRO"),
        entry("NixOS 25.11", "nixos", Some(0x7ebae4), "Crucial P3"),
        entry("Linux Mint 22.2", "linuxmint", Some(0x6fb53b), "Crucial P3"),
        entry("Pop!_OS 24.04", "pop", Some(0x48b9c7), "Crucial P3"),
        entry("Fedora Silverblue 43", "fedora", Some(0x3c6eb4), "Samsung 990 PRO"),
        entry("elementary OS 8", "elementary", Some(0x64baff), "USB drive"),
        entry("Alpine Linux 3.22", "alpine", Some(0x0d597f), "USB drive"),
        entry("macOS Sequoia", "macos", None, "Macintosh HD"),
    ];
    let net = Item {
        warn: true,
        look: Look::system("network", "Network", crate::accent::NETWORK),
        ..entry("Network boot", "network", None, "tftp 192.168.7.1")
    };
    let mut v: Vec<Item> = match n {
        2 => vec![all[0].clone(), all[3].clone()],
        6 => all[..5].iter().cloned().chain([net]).collect(),
        _ => all.iter().cloned().chain([net]).collect(),
    };
    for (t, id, state) in [("Wi-Fi", "wifi", "Not connected"), ("Bluetooth", "bluetooth", "On"), ("Power", "power", "")]
    {
        v.push(Item {
            title: t.into(),
            root: state.into(),
            off: id == "wifi",
            look: Look::system(id, t, crate::accent::DEVICE),
            tool: true,
            ..Default::default()
        });
    }
    v
}

/// An Advanced submenu of five items.
fn advanced() -> Vec<Item> {
    let fedora = |title: &str| Item {
        title: title.into(),
        root: "Samsung 990 PRO".into(),
        look: Look {
            name: "Fedora Linux 43".into(),
            ids: vec!["fedora".into()],
            color: Some(0x3c6eb4),
            ..Default::default()
        },
        edit: true,
        ..Default::default()
    };
    let system = |title: &str, id: &str| Item {
        title: title.into(),
        look: Look::system(id, title, crate::accent::DEVICE),
        ..Default::default()
    };
    vec![
        fedora("Fedora Linux 43 (6.17.7)"),
        fedora("Fedora Linux 43 (6.17.4)"),
        system("Boot from a file", "folder"),
        system("Firmware settings", "advanced"),
        system("Restart", "refresh"),
    ]
}

/// The default theme (`None`) or a theme of the repository's themes/, as psboot loads it.
fn shipped(name: Option<&str>) -> Theme {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
    match name {
        Some(n) => Theme::from_dir(&std::fs::read_to_string(root.join(n).join("theme.toml")).unwrap(), &root.join(n)),
        None => {
            let mut t = Theme::default();
            t.builtin = super::screen::Loaded::builtin(&root, "", &[]);
            t
        }
    }
}

/// The boot menu of the default theme, `light` and `classic` in every scene the owner looks at, kept as
/// `.n10-<theme>-<scene>-<w>x<h>`: every entry and tool on the screen, the tools at the top, the picked entry
/// shown; a passphrase and a question drawn by psboot over it. Each picture of the menu is pinned by its sum in
/// [`SHIPPED`] (without the `svg` feature [`SHIPPED_PLAIN`]): a change of the look fails here, and its message
/// gives the sums to pin once the new pictures are approved.
#[test]
fn the_shipped_themes_in_every_scene() {
    use crate::menu::{Bar, BarAt};
    let themes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
    let (_, w) = super::native::load(&themes, Some(Path::new("classic/theme.ui")), &[]);
    assert!(w.is_empty(), "classic: {w:?}");
    let pad = crate::pad::parse(
        "id *\nsouth cross\neast circle\nnorth triangle\nwest square\nselect Create\nstart Options\n",
    );
    let notes = ["Network: eth0 192.168.7.20".to_string()];
    let three: Vec<String> = ["Bluetooth: connected to Wireless Controller", "Network: eth0 192.168.7.20", "Typed: 3"]
        .map(String::from)
        .into();
    let bar = BarAt {
        bar: Bar { step: "Copying the system".into(), part: Some(0.4), detail: "1.2 of 2.9 GB".into() },
        at: 0.4,
    };
    let moving = BarAt { bar: Bar { step: "Reading the image".into(), part: None, detail: String::new() }, at: 1.3 };
    let gone = "Fedora Linux 43 on it and everything else it holds are gone, and nothing brings them back. ".repeat(3);
    let question: Vec<Item> = [("Back", ""), ("Delete it", gone.trim_end())]
        .map(|(title, root)| Item {
            title: title.into(),
            root: root.into(),
            look: Look::system("disk", title, crate::accent::DEVICE),
            ..Default::default()
        })
        .into();
    let all = [(1920, 1080), (1280, 720), (3840, 2160), (3024, 1964)];
    let two = [(1920, 1080), (1280, 720)];
    let one = [(1920, 1080)];
    let mut f = Fonts::new();
    let mut sums = String::new();
    type Scene<'a> = (&'a str, Vec<Item>, &'a str, usize, Option<f32>, &'a [String], Option<&'a BarAt>, u8, bool);
    // Name, items, title, picked, countdown, notes, bar, keys, pad.
    let scenes: Vec<(Scene, &[(usize, usize)])> = vec![
        (("main", named_items(6), "", 1, Some(0.4), &notes, None, bind::COMMANDS, false), &all),
        (("two", named_items(2), "", 0, Some(0.7), &notes, None, bind::COMMANDS, false), &all),
        (("many", named_items(14), "", 9, Some(0.4), &notes, None, bind::COMMANDS, false), &all),
        (("warned", named_items(6), "", 5, Some(0.9), &[], None, bind::COMMANDS, false), &two),
        (("notes", named_items(6), "", 0, None, &three, None, bind::COMMANDS, false), &two),
        (("pad", named_items(6), "", 2, Some(0.4), &notes, None, bind::COMMANDS, true), &two),
        (("submenu", advanced(), "Advanced", 0, None, &[], None, bind::BACK, true), &all),
        (("bar", named_items(6), "Installing Fedora Linux 43", 1, None, &notes, Some(&bar), 0, false), &all),
        (("moving", named_items(6), "Installing Fedora Linux 43", 1, None, &[], Some(&moving), 0, false), &one),
        (("hover", named_items(6), "", 1, None, &notes, None, bind::COMMANDS, false), &two),
        (
            ("question", question, "Delete partition 5 of nvme0n1 for good?", 1, None, &[], None, bind::BACK, false),
            &two,
        ),
    ];
    for theme in [None, Some("light"), Some("classic")] {
        let t = shipped(theme);
        let name = theme.unwrap_or("default");
        for ((scene, items, title, sel, left, notes, bar, keys, pad_on), sizes) in &scenes {
            for &(w, h) in sizes.iter() {
                let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
                cache.seconds = left.map(|_| 4);
                cache.pad = if *pad_on { pad.clone() } else { None };
                let s = h as f32 / 1080.0;
                let mut frame = |c: &mut Canvas, cache: &mut Cache| {
                    look::frame(c, &mut f, cache, &t, title, items, *sel, *left, notes, *bar, *keys)
                };
                if *scene == "hover" {
                    let l = frame(&mut c, &mut cache);
                    let r = l.cells[3].unwrap();
                    cache.pointer = Some((r.x + r.w / 2.0, r.y + r.h / 2.0));
                }
                let l = frame(&mut c, &mut cache);
                keep(&c, &format!(".n10-{name}-{scene}-{w}x{h}"));
                sums.push_str(&format!("{name} {scene} {w}x{h} {:016x}\n", sum(&c)));
                assert!(l.cells[*sel].is_some_and(|r| inside(&r, &c)), "{name} {scene} {w}x{h}");
                assert!(l.cells.iter().flatten().all(|r| inside(r, &c)), "{name} {scene} {w}x{h}");
                if items.last().is_some_and(|i| i.tool) {
                    let tools = &l.cells[l.cells.len() - 3..];
                    assert!(tools.iter().all(|r| r.is_some_and(|r| r.y < 120.0 * s)), "{name} {scene} {w}x{h}");
                }
                if *scene == "hover" {
                    assert!(l.hovered.is_some());
                }
                if *scene == "main" && (w, h) == (1920, 1080) {
                    let why = "Nothing checks what comes from tftp://192.168.7.1:\nanyone on this network can have put it \
                               there.";
                    let mut d = Canvas::new(w, h);
                    d.px.copy_from_slice(&c.px);
                    let hints = bind::CONFIRM.hints(0);
                    look::prompt(
                        &mut d,
                        &mut f,
                        &mut cache,
                        &t,
                        "psboot",
                        "Boot Network boot?",
                        None,
                        why,
                        None,
                        &hints,
                    );
                    keep(&d, &format!(".n10-{name}-confirm-{w}x{h}"));
                    let (osk, keys) = (crate::osk::Osk::default(), bind::LINE.screen.hints(0));
                    cache.caps = true;
                    let label = "Unlock Samsung 990 PRO";
                    let typed = Some(("••••••••", 8));
                    let note = "Fedora Linux 43 is encrypted.";
                    look::prompt(&mut c, &mut f, &mut cache, &t, "psboot", label, typed, note, Some(&osk), &keys);
                    keep(&c, &format!(".n10-{name}-passphrase-{w}x{h}"));
                }
            }
        }
    }
    let pinned = if cfg!(feature = "svg") { SHIPPED } else { SHIPPED_PLAIN };
    let changed: Vec<&str> = sums.lines().filter(|l| !pinned.lines().any(|p| p == *l)).collect();
    assert!(
        changed.is_empty() && sums.lines().count() == pinned.lines().count(),
        "the boot menu's pictures changed: {changed:?}\nAfter looking at them, pin them as they are now:\n{sums}"
    );
}

/// Each released theme.toml key changes the boot menu that the built-in tree draws with it, and an empty theme.toml
/// draws the default theme.
#[test]
fn every_theme_toml_key_changes_the_built_in_look() {
    let root = super::node::tests::scratch("keys");
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("fonts");
    let png = |rgb: [u8; 3]| {
        let mut out = vec![];
        let mut e = png::Encoder::new(&mut out, 16, 16);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&rgb.repeat(256)).unwrap();
        out
    };
    let notes = ["Network: eth0 192.168.7.20".to_string()];
    let items = named_items(6);
    let draw = |t: &Theme| {
        let mut c = Canvas::new(960, 540);
        let mut f = Fonts::with(t.fonts.as_ref());
        look::frame(
            &mut c,
            &mut f,
            &mut Cache::default(),
            t,
            "psboot",
            &items,
            1,
            Some(0.4),
            &notes,
            None,
            bind::COMMANDS,
        );
        c
    };
    let theme = |n: usize, toml: &str, files: &[(&str, Vec<u8>)]| {
        let dir = root.join(format!("t{n}"));
        std::fs::create_dir_all(dir.join("icons")).unwrap();
        for (f, b) in files {
            std::fs::write(dir.join(f), b).unwrap();
        }
        let t = Theme::from_dir(toml, &dir);
        assert!(t.builtin.is_some() && t.own.is_none(), "{toml}");
        t
    };
    let base = draw(&theme(0, "", &[]));
    assert!(base.px == draw(&shipped(None)).px, "an empty theme.toml");
    let otf = |name: &str| std::fs::read(fonts.join(name)).unwrap();
    type Files<'a> = Vec<(&'a str, Vec<u8>)>;
    let cases: Vec<(&str, Files)> = vec![
        ("[background]\ncolor = \"#203040\"", vec![]),
        ("[background]\ntop = \"#405060\"", vec![]),
        ("[background]\nbottom = \"#402010\"", vec![]),
        ("[background]\nvignette = 0.9", vec![]),
        ("[background]\nimage = \"bg.png\"", vec![("bg.png", png([0xa0, 0x30, 0x30]))]),
        ("[colors]\ntext = \"#ff8000\"", vec![]),
        ("[colors]\ndim = \"#00ff00\"", vec![]),
        ("[colors]\nselection = \"#ff0000\"", vec![]),
        ("[colors]\nselection_alpha = 0.6", vec![]),
        ("[layout]\nselection = \"ring\"", vec![]),
        ("[layout]\nselection = \"underline\"", vec![]),
        ("[layout]\nicon = 100", vec![]),
        ("[layout]\ntitle = true", vec![]),
        ("[fonts]\nregular = \"r.otf\"", vec![("r.otf", otf("Inter-SemiBold.otf"))]),
        (
            "[fonts]\nregular = \"r.otf\"\nbold = \"b.otf\"",
            vec![("r.otf", otf("Inter-Regular.otf")), ("b.otf", otf("Inter-Regular.otf"))],
        ),
        ("", vec![("icons/ubuntu.png", png([0x30, 0xa0, 0x30]))]),
        ("[vars]\naccent = \"#ff00ff\"", vec![]),
    ];
    for (n, (toml, files)) in cases.iter().enumerate() {
        let c = draw(&theme(n + 1, toml, files));
        keep(&c, &format!(".n10-key-{n}"));
        let changed = (0..c.px.len()).filter(|&i| c.px[i] != base.px[i]).count();
        assert!(changed > 50, "{toml} {:?}: {changed} pixels changed", files.iter().map(|f| f.0).collect::<Vec<_>>());
    }
    // A picture that does not read leaves the tree's background.
    let bad = theme(99, "[background]\nimage = \"bad.png\"", &[("bad.png", b"not a picture".to_vec())]);
    assert!(draw(&bad).px == base.px);
    let _ = std::fs::remove_dir_all(root);
}

/// FNV-1a of a picture's pixels.
fn sum(c: &Canvas) -> u64 {
    c.px.iter()
        .flat_map(|p| p.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// The sums of [`the_shipped_themes_in_every_scene`]'s pictures of the boot menu: theme, scene, size, sum.
const SHIPPED: &str = "\
default main 1920x1080 39901d56c092a75c
default main 1280x720 89be15e1ed0dd4ce
default main 3840x2160 dbaaa42344c3392f
default main 3024x1964 7f9474da3d2e2a08
default two 1920x1080 aa26df241c5cc2aa
default two 1280x720 73167873bd3108b0
default two 3840x2160 3f66c160babb6e52
default two 3024x1964 e7f75862d96a266d
default many 1920x1080 f27629d9d7fbaf31
default many 1280x720 6b25b0e1b2ec5215
default many 3840x2160 812610bdbaee57a0
default many 3024x1964 43a4472b2f285c69
default warned 1920x1080 00c9792840820f24
default warned 1280x720 5038b919c2c1bc7e
default notes 1920x1080 461d4e5ccccef20f
default notes 1280x720 d62188d3bff78fd2
default pad 1920x1080 c33c43dc93b7a4c6
default pad 1280x720 dc46a7a81efe1473
default submenu 1920x1080 6f8183b1690d54d7
default submenu 1280x720 658c787c982e0dda
default submenu 3840x2160 4a94cb69dffccf24
default submenu 3024x1964 f98921553814b227
default bar 1920x1080 53272c7e082add1e
default bar 1280x720 2cf5cfdb1fb87dd0
default bar 3840x2160 263f8256af786657
default bar 3024x1964 01616210a29690a0
default moving 1920x1080 977dd932b48d8014
default hover 1920x1080 b75ead12e909cf52
default hover 1280x720 24297e91c0b1cfd1
default question 1920x1080 b9084c5269464e31
default question 1280x720 fcd70da706fe2d01
light main 1920x1080 a533c7c95e84621f
light main 1280x720 6cbf6d3342a8dff9
light main 3840x2160 417b596d7803a44e
light main 3024x1964 e40cb5dacc151626
light two 1920x1080 8f7e0c96ec45d754
light two 1280x720 76ffeb1d2dbec990
light two 3840x2160 b03ad54ad1bba10d
light two 3024x1964 4c36fb5efa7f056c
light many 1920x1080 a1b72f2585a742f8
light many 1280x720 aa5fc4c303a1b9d2
light many 3840x2160 2ad8fe49d8d0784d
light many 3024x1964 63715cd1f2705d29
light warned 1920x1080 a9d7d9a3c447e4fb
light warned 1280x720 c5528cdd9e151bb8
light notes 1920x1080 632928c15a56f1e5
light notes 1280x720 180ac20deb65f46e
light pad 1920x1080 c174959e3bc6b6bb
light pad 1280x720 ff35c8cd2e04c282
light submenu 1920x1080 3e027518084d1dce
light submenu 1280x720 a54d8aa27bcedd63
light submenu 3840x2160 c4ecdf2b1c332edb
light submenu 3024x1964 09069a1f6fbb724c
light bar 1920x1080 6e23765734da6d87
light bar 1280x720 b7fa047e5b2c2058
light bar 3840x2160 e38aecb2e955bd4c
light bar 3024x1964 ce776ca1fe2622f7
light moving 1920x1080 c9c83e92b0d42ad7
light hover 1920x1080 283da2cc1db6a854
light hover 1280x720 a6b0a59c5caf3e71
light question 1920x1080 9a164f80db1ce733
light question 1280x720 5fc131301658cd4a
classic main 1920x1080 74bf20a9348a9e7f
classic main 1280x720 d2d15a56a6faeb73
classic main 3840x2160 c56ba039495159c3
classic main 3024x1964 0a8483378c74745f
classic two 1920x1080 97788292c1e80f5a
classic two 1280x720 8c17ff5f8a5ae7fb
classic two 3840x2160 f1343efa06710b98
classic two 3024x1964 3f3606f1fd8f817d
classic many 1920x1080 504a63c21ead362a
classic many 1280x720 bf97a343ee0404c2
classic many 3840x2160 18dcac07bc97127c
classic many 3024x1964 503acb2d7c4cef70
classic warned 1920x1080 a165ce30758d4847
classic warned 1280x720 0596e2572a0573e0
classic notes 1920x1080 982922c50e247dec
classic notes 1280x720 c94f1f5f5200e990
classic pad 1920x1080 966555edfea72398
classic pad 1280x720 fa7ed09ae40cd26a
classic submenu 1920x1080 a2f7716e7f49a3c7
classic submenu 1280x720 2b24ea04532c0d20
classic submenu 3840x2160 7f2a67d295a1a7c6
classic submenu 3024x1964 b21012949f54db01
classic bar 1920x1080 27aca518947e9d3e
classic bar 1280x720 06b276b88688bf04
classic bar 3840x2160 75207df2639d8d43
classic bar 3024x1964 f96b5d03a875c802
classic moving 1920x1080 c945ab6fd8c285d2
classic hover 1920x1080 680124fd110860f1
classic hover 1280x720 23577f34df7a6542
classic question 1920x1080 ae282f1093f92882
classic question 1280x720 0e15ed443e14dff9
";

/// The same without the `svg` feature, where icons that are SVG are not drawn.
const SHIPPED_PLAIN: &str = "\
default main 1920x1080 bcbaa16e0b4d9533
default main 1280x720 7aecb63f3ab5ccea
default main 3840x2160 f7e2ca3b8fcb7ed7
default main 3024x1964 db9b61fc4a34c676
default two 1920x1080 5589800fae00aad4
default two 1280x720 26f07a0fb1c52728
default two 3840x2160 0e98bcb3b20d6223
default two 3024x1964 48099e8f115d6975
default many 1920x1080 ab5ecae046c6f02e
default many 1280x720 92dae14ee25cd5b2
default many 3840x2160 4cd7fedf95ac35ad
default many 3024x1964 8ff4e551ed96e92e
default warned 1920x1080 f4c83a162b15d470
default warned 1280x720 990c64c9c8deb141
default notes 1920x1080 2521f991c1cdcd04
default notes 1280x720 a22b147d98287b4e
default pad 1920x1080 2b31980c8f7ebf4a
default pad 1280x720 4e76af0a3b69ce5c
default submenu 1920x1080 02e8589a119569dd
default submenu 1280x720 fdc44993f59fd7e1
default submenu 3840x2160 fb6ec9873e6a1fed
default submenu 3024x1964 c59507e8c064bd55
default bar 1920x1080 89fe6c215dd956ae
default bar 1280x720 033e776d4048029f
default bar 3840x2160 5a3f4ee4ec8a6275
default bar 3024x1964 a85503af826b1af8
default moving 1920x1080 75acca648530f2a8
default hover 1920x1080 d39e75707e9fd13b
default hover 1280x720 3d42d9eca80855d1
default question 1920x1080 05024a4a9ca0bca5
default question 1280x720 f67c9ec9f9c271af
light main 1920x1080 359ae856bcf510a4
light main 1280x720 287e8c9b0274ac2b
light main 3840x2160 0f0f329af3fc4f95
light main 3024x1964 eba79d7587373ac7
light two 1920x1080 35cb5975ad793521
light two 1280x720 74c989c79d8c2655
light two 3840x2160 05e86eec40ab55f3
light two 3024x1964 f8c8ae3dfbb36e20
light many 1920x1080 d7a3e91dd2a4c8e6
light many 1280x720 224fb68a55a254cd
light many 3840x2160 d179655a220461c9
light many 3024x1964 d372e357f9200b0d
light warned 1920x1080 f7ff3e84343e0e03
light warned 1280x720 42fedb4b0bf79c57
light notes 1920x1080 13fa8cea786eb7a7
light notes 1280x720 31a5fae581ef890b
light pad 1920x1080 6805c1d0a56c9d4f
light pad 1280x720 2eda51939ad310d0
light submenu 1920x1080 005b1d71d65af6dd
light submenu 1280x720 ade3348679f9429b
light submenu 3840x2160 b76c5ffa1c2c979e
light submenu 3024x1964 baf74b0b3333e82a
light bar 1920x1080 83d2b16f6eb888d1
light bar 1280x720 5ca221c897a429a4
light bar 3840x2160 bf98dd2778f4f28d
light bar 3024x1964 218b2343bdfe44eb
light moving 1920x1080 13c65696e3b9f3f9
light hover 1920x1080 602e8163b38e851a
light hover 1280x720 8a99a0003f23e543
light question 1920x1080 f1a14797b2b82f63
light question 1280x720 c50784280242a081
classic main 1920x1080 7defd57ca60a3ca8
classic main 1280x720 293f7005eb528a5a
classic main 3840x2160 107b9f021c2b82b1
classic main 3024x1964 7220f76b6d9b81d2
classic two 1920x1080 0d5995eb5d569784
classic two 1280x720 68978918ada34f5c
classic two 3840x2160 fd40948de1271ac8
classic two 3024x1964 dd8890100650e410
classic many 1920x1080 72d80512cfe29159
classic many 1280x720 0be132983366e92d
classic many 3840x2160 066701fc22efaff3
classic many 3024x1964 afed7105620b6699
classic warned 1920x1080 1aa9b610caa07674
classic warned 1280x720 6da857de0faa0286
classic notes 1920x1080 ed7f9d30e775e0df
classic notes 1280x720 c2a222ab58cd7d4f
classic pad 1920x1080 11c8146ece34af96
classic pad 1280x720 a37530cccc45c69f
classic submenu 1920x1080 b0ec8cb997be4867
classic submenu 1280x720 f7cf7c9c5e1fbf3b
classic submenu 3840x2160 8727e9e18c5b7303
classic submenu 3024x1964 c84e5d712c8a917b
classic bar 1920x1080 f51fe568dc27043d
classic bar 1280x720 c0f88c6c6f29a7ab
classic bar 3840x2160 0ce11693133add0d
classic bar 3024x1964 f46d8e0ca9be11e3
classic moving 1920x1080 7a355d1b9ac55ff9
classic hover 1920x1080 3ffb7efcbbea6e82
classic hover 1280x720 ccd01ad0369f536b
classic question 1920x1080 4c90475546b08419
classic question 1280x720 18c2fbf50f164527
";

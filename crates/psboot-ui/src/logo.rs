//! Unless psboot.logo_log=0, from psboot's start: the firmware's boot logo (ACPI's BGRT) stays on the screen as its
//! background, scaled to it (psboot's logo where uboot-shim drew it when the BGRT is psboot's own), else the platform's ([`PICTURE`]) is drawn, else black; with psboot.quiet=0 the
//! kernel's log and psboot's over it in the console's font (with psboot.logo_log=errors the kernel's errors even
//! when quiet), until the menu, a dialog, a shell or a failure takes the screen, or the kernel that boots does. Once
//! the menu or a dialog is done, the log has the screen again: a picture to the kexec, never the console between.
//! The entry picked in the menu to boot puts its icon in the logo's place ([`entry`]).
use crate::fb::Fb;
use crate::gfx::{Area, Canvas};
use crate::out::Pixels;
use crate::turn::Turn;
use psboot_core::icon::Look;
use psboot_core::log;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::fd::IntoRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const BGRT: &str = "/sys/firmware/acpi/bgrt";
/// The platform's logo for a firmware without one (psboot-build's `logo` set), drawn in the middle of the screen:
/// [`PICTURE_SIZE`] pixels across on one [`HIDPI`] wide or more, half that on others, as m1n1 draws its own.
const PICTURE: &str = "/usr/share/psboot/logo.png";
const PICTURE_SIZE: usize = 256;
const HIDPI: usize = 2560;
/// The largest image read: a 4K screen's, 32 bits a pixel.
const IMAGE_MAX: u64 = 40 << 20;
/// Lines kept, and the most drawn: a 4K screen's rows.
const KEPT: usize = 120;
/// Records of the kernel's log read before the screen is drawn again.
const BURST: usize = 2048;
const TICK: Duration = Duration::from_millis(100);
/// How long a picture that is done stays for the next one ([`park`]) before the log has the screen.
const NEXT: Duration = Duration::from_millis(300);
/// The console's only font in psboot's kernels, TER10x18 (earlycon=efifb and fbcon have no other to choose):
/// Terminus Font Bold, ' ' to '~', a row two bytes from the left, rows from the top.
const FONT: &[u8] = include_bytes!("../fonts/terminus/ter-u18b.bin");
const CW: usize = 10;
const CH: usize = 18;

const OURS: u32 = 0xffffff;
const SHADOW: u32 = 0x000000;
const KERNEL: u32 = 0x9aa0a6;
const ERROR: u32 = 0xf28b82;

static LINES: Mutex<VecDeque<(u32, String)>> = Mutex::new(VecDeque::new());
static NEWS: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
/// [`now`] waits for a picture of what is logged.
static ASKED: AtomicBool = AtomicBool::new(false);
static DRAWING: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
/// The terminal whose screen it has, kept open: the console has it back however psboot ends.
static TTY: AtomicI32 = AtomicI32::new(-1);
/// Set by [`start`] unless psboot.logo_log=0: the firmware's logo, if it has one.
static LOGO: OnceLock<Option<Logo>> = OnceLock::new();
/// The entry that boots: its icon, drawn in place of the logo ([`entry`]).
static ENTRY: Mutex<Option<Logo>> = Mutex::new(None);
/// [`ENTRY`] changed since the picture was drawn.
static FRESH: AtomicBool = AtomicBool::new(false);
/// The menu's or a dialog's screen, done but still showing its picture.
static PARKED: Mutex<Option<Pixels>> = Mutex::new(None);
/// How the last picture [`park`]ed was turned for the panel.
static TURN: Mutex<Option<Turn>> = Mutex::new(None);
/// Where the kernel's log was read to, for the next start.
static KMSG: Mutex<Option<File>> = Mutex::new(None);
static HOOKS: Once = Once::new();

extern "C" fn text() {
    STOP.store(true, Ordering::Relaxed);
    crate::fb::text(TTY.load(Ordering::Relaxed));
}

fn push(colour: u32, line: String) {
    let mut lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
    if lines.len() == KEPT {
        lines.pop_front();
    }
    lines.push_back((colour, crate::out::safe(&line).replace('\n', " ")));
    NEWS.store(true, Ordering::Relaxed);
}

/// Not with psboot.quiet: a line of psboot's that matters comes with the console back ([`crate::quiet`]).
fn heard(line: &str) {
    if !STOP.load(Ordering::Relaxed) && !psboot_core::hushed() {
        push(OURS, format!("{}: {line}", psboot_core::name()));
    }
}

struct Logo {
    w: usize,
    h: usize,
    px: Vec<u32>,
    /// Where the firmware drew it; none for [`PICTURE`].
    at: Option<(usize, usize)>,
    /// The BGRT that uboot-shim makes where the firmware has none, its picture the word psboot for the OS after
    /// psboot: psboot's logo is drawn in its place ([`Logo::psboot`]).
    psboot: bool,
}

/// An uncompressed BMP of 24 or 32 bits a pixel, which a BGRT's image is: width, height, 0x00RRGGBB from the top.
fn bmp(b: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let (start, w, h) = (u32_at(10)? as usize, u32_at(18)? as i32, u32_at(22)? as i32);
    let (bits, packed) = (u32_at(26)? >> 16, u32_at(30)?);
    let bytes = match (bits, packed) {
        (24, 0) => 3,
        (32, 0 | 3) => 4,
        _ => return None,
    };
    if !b.starts_with(b"BM") || !(1..=8192).contains(&w) || h == 0 || h.unsigned_abs() > 8192 {
        return None;
    }
    let (w, rows) = (w as usize, h.unsigned_abs() as usize);
    let pitch = (w * bytes + 3) & !3;
    let mut px = Vec::with_capacity(w * rows);
    for y in 0..rows {
        // From the bottom up unless the height is negative.
        let at = if h > 0 { rows - 1 - y } else { y };
        let row = b.get(start + at * pitch..)?.get(..w * bytes)?;
        px.extend(row.chunks_exact(bytes).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0])));
    }
    Some((w, rows, px))
}

impl Logo {
    fn read() -> Result<Logo, String> {
        let number = |f: &str| fs::read_to_string(format!("{BGRT}/{f}")).ok()?.trim().parse::<usize>().ok();
        let image =
            psboot_core::read_file(format!("{BGRT}/image"), IMAGE_MAX).map_err(|e| format!("{BGRT}/image: {e}"))?;
        let (w, h, px) = bmp(&image).ok_or("its image is no BMP of 24 or 32 bits a pixel")?;
        let at = (number("xoffset").unwrap_or(0), number("yoffset").unwrap_or(0));
        let psboot = word(w, h, &px);
        Ok(Logo { w, h, px, at: Some(at), psboot })
    }

    /// psboot's logo where uboot-shim drew it on a screen `w` by `h`, its pixels as they were.
    fn psboot(w: usize, h: usize) -> Option<Logo> {
        let p = psboot_logo::place(psboot_logo::LOGO, w as u64, h as u64)?;
        let at = Some((p.x as usize, p.y as usize));
        Some(Logo { w: p.w as usize, h: p.h as usize, px: pixels(&p), at, psboot: false })
    }

    /// [`PICTURE`]'s, or an entry's icon: PNG, SVG or ICNS, on black.
    fn picture(b: &[u8]) -> Option<Logo> {
        let s = crate::icons::decode(b, PICTURE_SIZE)?;
        // Premultiplied: over black, its colour as it is.
        Some(Logo { w: s.w, h: s.h, px: s.px.iter().map(|p| p & 0xffffff).collect(), at: None, psboot: false })
    }

    /// Where it goes on a screen `w` by `h`, and how much bigger: where the firmware drew it when that is the
    /// middle of this screen's width; scaled with its place when the firmware's screen was as wide as twice its
    /// left edge and its width (another mode than the firmware's); else in the middle, made smaller to fit. The
    /// platform's in the middle of the panel, with the `top` rows above this screen.
    fn place(&self, w: usize, h: usize, top: usize) -> (usize, usize, f32) {
        let Some((x, y)) = self.at else {
            let f: f32 = if w >= HIDPI { 1.0 } else { 0.5 };
            let f = f.min(w as f32 / self.w as f32).min(h as f32 / self.h as f32);
            return ((w - size(self.w, f)) / 2, ((h + top).saturating_sub(size(self.h, f)) / 2).saturating_sub(top), f);
        };
        let fits = |x: usize, y: usize, f: f32| x + size(self.w, f) <= w && y + size(self.h, f) <= h;
        let theirs = 2 * x + self.w;
        if theirs.abs_diff(w) <= w / 50 && fits(x, y, 1.0) {
            return (x, y, 1.0);
        }
        let f = w as f32 / theirs as f32;
        let (sx, sy) = ((x as f32 * f) as usize, (y as f32 * f) as usize);
        if theirs.abs_diff(w) > w / 50 && fits(sx, sy, f) {
            return (sx, sy, f);
        }
        let f = (w as f32 / self.w as f32).min(h as f32 / self.h as f32).min(1.0);
        ((w - size(self.w, f)) / 2, (h - size(self.h, f)) / 2, f)
    }

    /// Its pixels `f` times as big: each the mean of those it covers.
    fn scaled(&self, f: f32) -> (usize, usize, Vec<u32>) {
        if (f - 1.0).abs() < 0.01 {
            return (self.w, self.h, self.px.clone());
        }
        let (w, h) = (size(self.w, f), size(self.h, f));
        let span = |i: usize, n: usize| {
            let a = ((i as f32 / f) as usize).min(n - 1);
            (a, (((i + 1) as f32 / f).ceil() as usize).clamp(a + 1, n))
        };
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            let (y0, y1) = span(y, self.h);
            for x in 0..w {
                let (x0, x1) = span(x, self.w);
                let (mut sum, n) = ([0u32; 3], ((y1 - y0) * (x1 - x0)) as u32);
                for p in (y0..y1).flat_map(|sy| &self.px[sy * self.w..][x0..x1]) {
                    sum[0] += p >> 16 & 0xff;
                    sum[1] += p >> 8 & 0xff;
                    sum[2] += p & 0xff;
                }
                px.push(((sum[0] / n) << 16) | ((sum[1] / n) << 8) | (sum[2] / n));
            }
        }
        (w, h, px)
    }
}

/// psboot_logo's picture at p's size, black where it skips.
fn pixels(p: &psboot_logo::Place) -> Vec<u32> {
    let mut px = vec![0; (p.w * p.h) as usize];
    psboot_logo::paint(p, |c, r, v| px[(r * p.w + c) as usize] = v);
    px
}

/// A BGRT's picture is uboot-shim's (its OEM ID psboot, which Linux does not show where ACPI's interpreter did not
/// start, as on the PS5): the word psboot at one of its sizes.
fn word(w: usize, h: usize, px: &[u32]) -> bool {
    (1..9)
        .filter_map(|s| psboot_logo::every(psboot_logo::WORD, s))
        .any(|p| (p.w, p.h) == (w as u64, h as u64) && pixels(&p) == px)
}

/// The rows of the panel above the framebuffer, where the firmware leaves them out of the framebuffer it hands on but
/// drew its logo in the middle of the whole panel: `psboot.screen_top_offset=`, in decimal or `0x` hexadecimal.
fn screen_top_offset() -> usize {
    rows(psboot_core::kernel_option("screen_top_offset").as_deref())
}

/// `said` as a number of rows, 0 when it is missing or no number.
fn rows(said: Option<&str>) -> usize {
    let n = |v: &str| match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(hex) => usize::from_str_radix(hex, 16).ok(),
        None => v.parse().ok(),
    };
    said.and_then(n).unwrap_or(0)
}

/// `n` pixels `f` times as big, at least one.
fn size(n: usize, f: f32) -> usize {
    ((n as f32 * f).round() as usize).max(1)
}

/// A kernel's record of /dev/kmsg, `<priority>,<sequence>,<time>,<flags>;<text>` and lines of its device: its
/// level and text. None for one of debugging, and for a program's, which has a facility: psboot's own with
/// psboot.quiet=1, and [`heard`] has those.
fn record(b: &[u8]) -> Option<(u32, String)> {
    let s = String::from_utf8_lossy(b);
    let (head, text) = s.split_once(';')?;
    let priority: u32 = head.split(',').next()?.parse().ok()?;
    (priority < 7).then(|| (priority, text.lines().next().unwrap_or_default().to_string()))
}

/// The kernel's lines drawn, up to which level: with psboot.quiet none, but errors with psboot.logo_log=errors.
fn most(hushed: bool, logo_log: Option<&str>) -> Option<u32> {
    match (hushed, logo_log) {
        (false, _) => Some(6),
        (true, Some("errors")) => Some(3),
        (true, _) => None,
    }
}

/// Reads what the kernel logged since; whether there was any to show ([`most`]).
fn read(kmsg: &mut File) -> bool {
    let mut buf = [0u8; 8192];
    let mut any = false;
    let most = most(psboot_core::hushed(), psboot_core::kernel_option("logo_log").as_deref());
    for _ in 0..BURST {
        match kmsg.read(&mut buf) {
            Ok(n) => {
                if let Some((level, text)) = record(&buf[..n]).filter(|r| most.is_some_and(|m| r.0 <= m)) {
                    push(if level <= 3 { ERROR } else { KERNEL }, text);
                    any = true;
                }
            }
            // Records the kernel wrote over before they were read.
            Err(e) if e.kind() == ErrorKind::BrokenPipe => {}
            Err(_) => break,
        }
    }
    any
}

/// The first framebuffer as it is now: another driver's (the firmware's gives way to a KMS driver's) is another.
fn screen() -> Option<(u64, String)> {
    Some((fs::metadata("/dev/fb0").ok()?.ino(), fs::read_to_string("/proc/fb").unwrap_or_default()))
}

/// The rows of `c`: '?' for what the font has not.
fn glyph(c: char) -> impl Iterator<Item = u16> {
    let i = if (' '..='~').contains(&c) { c as usize - 0x20 } else { '?' as usize - 0x20 };
    FONT[i * 2 * CH..][..2 * CH].chunks_exact(2).map(|r| u16::from_be_bytes([r[0], r[1]]))
}

struct Shown {
    fb: Fb,
    /// How the picture, which is upright, is turned for the panel, as the menu's is.
    turn: Turn,
    c: Canvas,
    /// The picture without the lines.
    under: Vec<u32>,
    rows: usize,
}

/// `logo` on `c`, the upright picture of a screen it is turned for by `turn`: the firmware's where the firmware
/// drew it on the panel and as it drew it there, any other upright. Its size and place.
fn put(c: &mut Canvas, turn: Turn, logo: &Logo, top: usize) -> (usize, usize, usize, usize) {
    let panel = logo.at.is_some();
    let (sw, sh) = if panel { turn.size(c.w, c.h) } else { (c.w, c.h) };
    let (x, y, f) = logo.place(sw, sh, top);
    let (w, h, px) = logo.scaled(f);
    for (row, sy) in px.chunks_exact(w).zip(y..sh) {
        for (p, sx) in row.iter().zip(x..sw) {
            let (cx, cy) = if panel { turn.back().place(sx, sy, sw, sh) } else { (sx, sy) };
            c.px[cy * c.w + cx] = *p;
        }
    }
    (w, h, x, y)
}

impl Shown {
    fn open(tty: &File) -> std::io::Result<Shown> {
        let fb = Fb::open(tty)?;
        // The kernel's say of the panel is known once a menu or a dialog has had the screen.
        let found = *TURN.lock().unwrap_or_else(|e| e.into_inner());
        let turn = Turn::wanted().or(found).unwrap_or_default();
        let (w, h) = turn.size(fb.w, fb.h);
        let c = Canvas::new(w, h);
        let rows = (c.h / CH).clamp(1, KEPT);
        let mut s = Shown { fb, turn, under: vec![], c, rows };
        s.paint();
        Ok(s)
    }

    /// The picture under the lines: the icon of the entry that boots, else the firmware's logo or the platform's.
    fn paint(&mut self) {
        FRESH.store(false, Ordering::Relaxed);
        let entry = ENTRY.lock().unwrap_or_else(|e| e.into_inner());
        let c = &mut self.c;
        c.px.fill(0);
        let ours;
        let mut logo = entry.as_ref().or(LOGO.get().and_then(Option::as_ref));
        if logo.is_some_and(|l| l.psboot) {
            let (w, h) = self.turn.size(c.w, c.h);
            ours = Logo::psboot(w, h);
            logo = ours.as_ref();
        }
        if let Some(logo) = logo {
            let (w, h, x, y) = put(c, self.turn, logo, screen_top_offset());
            let what = if entry.is_some() { "the entry's icon" } else { "the boot logo" };
            log!("the log over {what} ({w}x{h} at {x},{y})");
        }
        self.under = c.px.clone();
    }

    fn draw(&mut self, all: bool) {
        let w = self.c.w;
        let end = (self.rows * CH).min(self.c.h);
        self.c.px[..end * w].copy_from_slice(&self.under[..end * w]);
        // Not while they are drawn: a line logged meanwhile waits for nothing.
        let lines: Vec<(u32, String)> = {
            let kept = LINES.lock().unwrap_or_else(|e| e.into_inner());
            kept.iter().skip(kept.len().saturating_sub(self.rows)).cloned().collect()
        };
        // Under each letter, the same a pixel down and right: the lines read over the logo.
        for at in [1, 0] {
            for (i, (fg, line)) in lines.iter().enumerate() {
                let colour = if at == 0 { *fg } else { SHADOW };
                for (j, c) in line.chars().take(w / CW).enumerate() {
                    for (y, row) in glyph(c).enumerate().filter(|(y, _)| i * CH + y + at < end) {
                        for x in (0..CW).filter(|x| row << x & 0x8000 != 0 && j * CW + x + at < w) {
                            self.c.px[(i * CH + y + at) * w + j * CW + x + at] = colour;
                        }
                    }
                }
            }
        }
        let a = if all { self.c.all() } else { Area { x: 0, y: 0, w, h: end } };
        self.fb.show(&self.c, self.turn, a);
    }
}

/// `parked`: a picture is on the screen ([`park`]), for the next one for a while.
fn run(tty: File, parked: bool) {
    let kept = KMSG.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut kmsg = kept.or_else(|| OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open("/dev/kmsg").ok());
    let until = Instant::now() + if parked { NEXT } else { Duration::ZERO };
    while !STOP.load(Ordering::Relaxed) && !ASKED.load(Ordering::Relaxed) && Instant::now() < until {
        thread::park_timeout(until.saturating_duration_since(Instant::now()));
    }
    let (mut on, mut shown): (Option<(u64, String)>, Option<Shown>) = (None, None);
    let mut waiting = parked;
    while !STOP.load(Ordering::Relaxed) {
        let asked = ASKED.load(Ordering::Relaxed);
        let news = kmsg.as_mut().is_some_and(read) | NEWS.swap(false, Ordering::Relaxed) | asked;
        let fresh = FRESH.load(Ordering::Relaxed);
        let now = screen();
        if now != on {
            // The new one has the screen before the old one goes: no console between. Nor a picture that is
            // taken meanwhile ([`unpark`]), which stays when there is no log to draw.
            let mut picture = PARKED.lock().unwrap_or_else(|e| e.into_inner());
            if waiting && picture.is_none() {
                break;
            }
            let new =
                now.as_ref().and_then(|_| Shown::open(&tty).map_err(|e| log!("no log over the boot logo: {e}")).ok());
            on = now;
            if let Some(mut s) = new {
                s.draw(true);
                drop(picture.take());
                (shown, waiting) = (Some(s), false);
            } else {
                drop(shown.take());
            }
        } else if let Some(s) = shown.as_mut().filter(|_| news || fresh) {
            if fresh {
                s.paint();
            }
            s.draw(fresh);
        }
        if asked {
            ASKED.store(false, Ordering::Relaxed);
        }
        thread::park_timeout(TICK);
    }
    ASKED.store(false, Ordering::Relaxed);
    *KMSG.lock().unwrap_or_else(|e| e.into_inner()) = kmsg;
}

/// Starts it, unless psboot.logo_log=0 is on the kernel's command line: the screen is the log's from now on, the
/// logo alone while psboot is quiet.
pub fn start() {
    let asked = psboot_core::kernel_option("logo_log").as_deref().map(psboot_core::boolean);
    if asked == Some(Some(false)) {
        return;
    }
    let logo = match Logo::read() {
        Ok(l) => {
            let (x, y) = l.at.unwrap_or_default();
            let whose = if l.psboot { "uboot-shim's BGRT, psboot's logo for" } else { "the firmware's boot logo:" };
            log!("{whose} {}x{} at {x},{y}", l.w, l.h);
            Some(l)
        }
        Err(e) => {
            if asked.is_some() {
                log!("psboot.logo_log: no boot logo from the firmware: {e}");
            }
            let b = psboot_core::read_file(PICTURE, IMAGE_MAX).ok();
            let l = b.and_then(|b| Logo::picture(&b));
            if l.is_none() && Path::new(PICTURE).exists() {
                log!("{PICTURE}: no picture");
            }
            l
        }
    };
    if LOGO.set(logo).is_ok() {
        begin(false);
    }
}

fn begin(parked: bool) {
    let mut drawing = DRAWING.lock().unwrap_or_else(|e| e.into_inner());
    if drawing.is_some() {
        return;
    }
    let Ok(tty) = OpenOptions::new().write(true).open(crate::TTY) else { return };
    let Ok(kept) = tty.try_clone() else { return };
    TTY.store(kept.into_raw_fd(), Ordering::Relaxed);
    HOOKS.call_once(|| {
        // A panic aborts, and an exit runs no thread to its end: neither may leave the shell that follows
        // without a screen.
        let was = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |p| {
            text();
            was(p)
        }));
        unsafe { libc::atexit(text) };
        psboot_core::listen(heard);
    });
    STOP.store(false, Ordering::Relaxed);
    *drawing = Some(thread::spawn(move || run(tty, parked)));
}

/// The entry picked to boot, or a system to restart into: its icon, when it has one (a letter is none), white where
/// it is psboot's own, in the logo's place as big as the platform's, on black, from now to the kexec or restart, the
/// log over it as over the logo.
/// Nothing where the log does not have the screen: psboot.logo_log=0, a menu in text, the console after a shell.
pub fn entry(look: &Look) {
    if DRAWING.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
        return;
    }
    let theme = crate::theme::Theme::load();
    let Some(icon) = theme.entry_icon(look, 0xffffff).and_then(|b| Logo::picture(&b)) else { return };
    *ENTRY.lock().unwrap_or_else(|e| e.into_inner()) = Some(icon);
    FRESH.store(true, Ordering::Relaxed);
    if let Some(t) = DRAWING.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        t.thread().unpark();
    }
}

/// It can have the screen: [`start`] was called, and psboot.logo_log is not 0.
pub(crate) fn on() -> bool {
    LOGO.get().is_some()
}

/// The menu's or a dialog's screen, done, its picture still on it, turned by `turn`: the next one's ([`unpark`])
/// if it comes soon, else the log's from then on, which leaves it when it cannot draw.
pub(crate) fn park(px: Pixels, turn: Turn) {
    *TURN.lock().unwrap_or_else(|e| e.into_inner()) = Some(turn);
    *PARKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(px);
    begin(true);
}

/// The screen [`park`]ed, if the log has not had it yet.
pub(crate) fn unpark() -> Option<Pixels> {
    PARKED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// What is logged so far is on the screen when this returns: the kernel that boots next leaves it there.
pub fn now() {
    let drawing = DRAWING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = drawing.as_ref() else { return };
    ASKED.store(true, Ordering::Relaxed);
    t.thread().unpark();
    for _ in 0..50 {
        if !ASKED.load(Ordering::Relaxed) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// The screen is another's from now on: the console's, or a picture's.
pub(crate) fn stop() {
    let drawing = DRAWING.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(t) = drawing {
        STOP.store(true, Ordering::Relaxed);
        t.thread().unpark();
        let _ = t.join();
        let tty = TTY.swap(-1, Ordering::Relaxed);
        if tty >= 0 {
            unsafe { libc::close(tty) };
        }
    }
    drop(unpark());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(w: i32, h: i32, bits: u16, rows: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 54];
        b[..2].copy_from_slice(b"BM");
        b[10..14].copy_from_slice(&54u32.to_le_bytes());
        b[14..18].copy_from_slice(&40u32.to_le_bytes());
        b[18..22].copy_from_slice(&w.to_le_bytes());
        b[22..26].copy_from_slice(&h.to_le_bytes());
        b[26..28].copy_from_slice(&1u16.to_le_bytes());
        b[28..30].copy_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(rows);
        b
    }

    #[test]
    fn images() {
        // Two rows of three pixels from the bottom up, each padded to four bytes' multiple.
        let rows = [[0u8; 9].as_slice(), &[0; 3], &[3, 2, 1, 6, 5, 4, 9, 8, 7], &[0; 3]].concat();
        let (w, h, px) = bmp(&file(3, 2, 24, &rows)).unwrap();
        assert_eq!((w, h, &px[..]), (3, 2, &[0x010203, 0x040506, 0x070809, 0, 0, 0][..]));
        let (_, _, px) = bmp(&file(1, -2, 32, &[3, 2, 1, 0xff, 0, 0, 0, 0])).unwrap();
        assert_eq!(px, [0x010203, 0]);
        assert!(bmp(&file(3, 2, 24, &rows[..20])).is_none());
        assert!(bmp(&file(3, 2, 8, &rows)).is_none());
        assert!(bmp(b"BM").is_none());
    }

    /// What uboot-shim's bgrt.rs writes: p as a 24-bit BMP, bottom-up.
    fn bgrt_image(p: &psboot_logo::Place) -> Vec<u8> {
        let (w, h, px) = (p.w as usize, p.h as usize, pixels(p));
        let pad = (3 * w).next_multiple_of(4) - 3 * w;
        let rows = px
            .chunks_exact(w)
            .rev()
            .flat_map(|r| r.iter().flat_map(|v| v.to_le_bytes()[..3].to_vec()).chain(vec![0; pad]));
        file(w as i32, h as i32, 24, &rows.collect::<Vec<u8>>())
    }

    #[test]
    fn psboots_bgrt_has_psboots_logo() {
        for (w, h) in [(3840, 2160), (1920, 1080), (1280, 720)] {
            let p = psboot_logo::place(psboot_logo::WORD, w, h).unwrap();
            let (bw, bh, px) = bmp(&bgrt_image(&p)).unwrap();
            assert!(word(bw, bh, &px));
            // Where the shim drew it on this screen, as it was.
            let logo = psboot_logo::place(psboot_logo::LOGO, w, h).unwrap();
            let l = Logo::psboot(w as usize, h as usize).unwrap();
            assert_eq!((l.at, l.w, l.h), (Some((logo.x as usize, logo.y as usize)), logo.w as usize, logo.h as usize));
            assert_eq!(l.place(w as usize, h as usize, 0), (logo.x as usize, logo.y as usize, 1.0));
            assert_eq!(l.px, pixels(&logo));
        }
        // Another picture, or one pixel of it otherwise: a firmware's.
        let p = psboot_logo::place(psboot_logo::WORD, 1920, 1080).unwrap();
        let (bw, bh, mut px) = bmp(&bgrt_image(&p)).unwrap();
        px[bw * bh / 2] ^= 1;
        assert!(!word(bw, bh, &px));
        let logo = psboot_logo::place(psboot_logo::LOGO, 1920, 1080).unwrap();
        let (bw, bh, px) = bmp(&bgrt_image(&logo)).unwrap();
        assert!(!word(bw, bh, &px));
    }

    #[test]
    fn places() {
        let logo = |at| Logo { w: 200, h: 100, px: vec![], at: Some(at), psboot: false };
        assert_eq!(logo((860, 300)).place(1920, 1080, 0), (860, 300, 1.0));
        // The firmware's screen was 1024 wide: as big on this one.
        assert_eq!(logo((412, 200)).place(1920, 1080, 0), (772, 375, 1.875));
        // Drawn for 4K on a 1080p screen: half as big.
        assert_eq!(logo((1820, 1000)).place(1920, 1080, 0), (910, 500, 0.5));
        // Not in the middle of any screen it fits, or too low: in the middle, made smaller to fit.
        assert_eq!(logo((860, 1000)).place(1920, 1080, 0), (860, 490, 1.0));
        assert_eq!(logo((0, 0)).place(100, 50, 0), (0, 0, 0.5));
        // The platform's: in the middle, as big as it is on a HiDPI screen, else half.
        let picture = Logo { w: 256, h: 256, px: vec![], at: None, psboot: false };
        assert_eq!(picture.place(2560, 1600, 0), (1152, 672, 1.0));
        assert_eq!(picture.place(1920, 1080, 0), (896, 476, 0.5));
        assert_eq!(picture.place(200, 100, 0), (50, 0, 100.0 / 256.0));
        // Below a Mac's notch: where m1n1 drew it on the whole panel.
        assert_eq!(picture.place(3024, 1890, 74), (1384, 780, 1.0));
        assert_eq!(picture.place(2560, 1600, 64), (1152, 640, 1.0));
    }

    /// The rows above the framebuffer in hexadecimal, as U-Boot's `fdt get value` gives them, draw the logo where
    /// the same rows in decimal do. PSBOOT_UI_PPM keeps the pictures.
    #[test]
    fn the_screen_top_offset_from_the_command_line() {
        assert_eq!(rows(None), 0);
        assert_eq!((rows(Some("74")), rows(Some("0x0000004A")), rows(Some("0X4a")), rows(Some("0"))), (74, 74, 74, 0));
        assert_eq!((rows(Some("")), rows(Some("x")), rows(Some("0x")), rows(Some("-1"))), (0, 0, 0, 0));
        let logo = Logo { w: 256, h: 256, px: vec![0xffffff; 256 * 256], at: None, psboot: false };
        let frame = |top: usize, name: &str| {
            let mut c = Canvas::new(3024, 1890);
            let at = put(&mut c, Turn::default(), &logo, top);
            crate::look::tests::keep(&c, name);
            (at, c.px)
        };
        let (hex, decimal) = (frame(rows(Some("0x0000004A")), "top-hex"), frame(rows(Some("74")), "top-decimal"));
        assert_eq!(hex.0, (256, 256, 1384, 780));
        assert!(hex == decimal);
        let (none, zero) = (frame(rows(None), "top-none"), frame(rows(Some("0")), "top-zero"));
        assert_eq!(none.0, (256, 256, 1384, 817));
        assert!(none == zero);
    }

    /// On a panel turned in its case, the firmware's logo stays as the firmware drew it; an entry's icon is upright
    /// in the picture, which is turned on its way to the panel.
    #[test]
    fn a_turned_panel() {
        let (pw, ph) = (40, 30);
        let px: Vec<u32> = (1..=8).collect();
        for t in [0, 90, 180, 270].map(|d| Turn::degrees(d).unwrap()) {
            let (w, h) = t.size(pw, ph);
            let mut c = Canvas::new(w, h);
            let firmware = Logo { w: 4, h: 2, px: px.clone(), at: Some((18, 5)), psboot: false };
            assert_eq!(put(&mut c, t, &firmware, 0), (4, 2, 18, 5));
            let mut panel = vec![0u8; pw * ph * 4];
            c.show(t, c.all(), &mut panel, pw * 4);
            let at = |x: usize, y: usize| u32::from_le_bytes(panel[(y * pw + x) * 4..][..4].try_into().unwrap());
            assert_eq!([at(18, 5), at(21, 5), at(18, 6), at(21, 6), at(17, 5)], [1, 4, 5, 8, 0], "{t:?}");
            let mut c = Canvas::new(w, h);
            let icon = Logo { w: 8, h: 4, px: vec![7; 32], at: None, psboot: false };
            let (lw, lh, x, y) = put(&mut c, t, &icon, 0);
            assert_eq!((lw, lh, x, y), (4, 2, (w - 4) / 2, (h - 2) / 2));
            assert_eq!(c.px.iter().filter(|&&p| p == 7).count(), 8);
            assert_eq!((c.px[y * w + x], c.px[(y + 1) * w + x + 3]), (7, 7));
        }
    }

    #[test]
    fn a_platform_picture_on_black() {
        // Its left quarter see-through: black.
        let l = Logo::picture(&crate::icons::tests::png_file(64, 64, [0x12, 0x34, 0x56])).unwrap();
        assert_eq!((l.w, l.h, l.at), (PICTURE_SIZE, PICTURE_SIZE, None));
        assert_eq!((l.px[0], l.px[PICTURE_SIZE * 128 + 200]), (0, 0x123456));
        assert!(Logo::picture(b"no picture").is_none());
    }

    #[test]
    #[cfg(feature = "svg")]
    fn an_entry_icon_on_black() {
        // White on black whatever the theme's text, in the middle.
        let t = crate::theme::Theme::from_dir("[colors]\ntext = \"#1d1f23\"\n", Path::new("/nonexistent"));
        let mac = Look { ids: vec!["macos".into()], ..Default::default() };
        let l = Logo::picture(&t.entry_icon(&mac, 0xffffff).unwrap()).unwrap();
        assert_eq!((l.w, l.h, l.px[0]), (PICTURE_SIZE, PICTURE_SIZE, 0));
        assert_eq!(l.px[PICTURE_SIZE * 150 + 100], 0xffffff);
    }

    #[test]
    fn scales() {
        let px = vec![0x000000, 0x0000ff, 0x00ff00, 0xff0000];
        let logo = Logo { w: 2, h: 2, px, at: Some((0, 0)), psboot: false };
        assert_eq!(logo.scaled(0.5), (1, 1, vec![0x3f3f3f]));
        let (w, h, px) = logo.scaled(2.0);
        assert_eq!((w, h, px[0], px[3], px[15]), (4, 4, 0, 0x0000ff, 0xff0000));
        assert_eq!(logo.scaled(1.0).2, logo.px);
    }

    #[test]
    fn font() {
        assert_eq!(FONT.len(), 95 * 2 * CH);
        // Terminus's A: its bar on row 9 of 18; what it has not is a '?'.
        assert_eq!(glyph('A').nth(9), Some(0x7f80));
        assert!(glyph('é').eq(glyph('?')));
    }

    #[test]
    fn quiet_draws_no_lines_unless_errors_are_asked_for() {
        assert_eq!(most(true, None), None);
        assert_eq!(most(true, Some("1")), None);
        assert_eq!(most(true, Some("errors")), Some(3));
        assert_eq!(most(false, None), Some(6));
        assert_eq!(most(false, Some("errors")), Some(6));
    }

    #[test]
    fn records() {
        assert_eq!(
            record(b"6,339,5140900,-;NET: Registered PF_INET\n SUBSYSTEM=net\n"),
            Some((6, "NET: Registered PF_INET".into()))
        );
        assert_eq!(record(b"3,340,5140901,-,caller=T1;oops\n"), Some((3, "oops".into())));
        assert_eq!(record(b"7,341,5140902,-;debugging\n"), None);
        assert_eq!(record(b"13,342,5140903,-;psboot: its own\n"), None);
        assert_eq!(record(b"no record"), None);
    }
}

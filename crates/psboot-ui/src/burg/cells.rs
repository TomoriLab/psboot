//! A terminal's screen as character cells, each with a foreground and a background from the 16 VGA colours, and
//! BURG's colour values as text mode reads them (menu/ext/data_type.c `grub_menu_parse_color`, format.md 3.4).
use super::layout::Rect;
use super::value::NAMED;

/// The most columns or rows drawn, whatever the terminal says.
pub const SIDE_MAX: usize = 512;
/// The terminal's own colours: light gray on black.
pub const FG: u8 = 7;
pub const BG: u8 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: u8,
    pub bg: u8,
}

const BLANK: Cell = Cell { ch: ' ', fg: FG, bg: BG };

/// Colours to put in a cell; `None` keeps the cell's own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pair {
    pub fg: Option<u8>,
    pub bg: Option<u8>,
}

/// The VGA colour nearest to `rgb` (0xRRGGBB).
pub fn nearest(rgb: u32) -> u8 {
    let d = |a: u32, b: u32| {
        let c = |sh: u32| (i64::from((a >> sh) & 0xff) - i64::from((b >> sh) & 0xff)).pow(2);
        c(16) + c(8) + c(0)
    };
    (0..16u8).min_by_key(|&i| d(rgb, NAMED[i as usize].1)).unwrap_or(FG)
}

fn named(name: &str) -> Option<u8> {
    NAMED.iter().position(|n| n.0 == name).map(|i| i as u8)
}

/// One half of a colour value in text mode: `fg[/bg]`, or `#rrggbb/fg/bg` whose names count; a `#rrggbb` alone
/// is its nearest VGA colour as the foreground. An unknown name gives light gray on black. `None` when empty.
pub fn pair(part: &str) -> Option<Pair> {
    let part = part.split(',').next().unwrap_or("");
    if part.is_empty() {
        return None;
    }
    let mut names = part.split('/');
    let first = names.next().unwrap_or("");
    let fg = match first.strip_prefix('#') {
        Some(hex) => match names.next() {
            Some(n) => named(n),
            None => {
                let digits: String = hex.chars().take_while(char::is_ascii_hexdigit).take(6).collect();
                return Some(Pair { fg: Some(nearest(u32::from_str_radix(&digits, 16).unwrap_or(0))), bg: None });
            }
        },
        None => named(first),
    };
    let bg = names.next().map(named);
    match (fg, bg) {
        (Some(fg), None) => Some(Pair { fg: Some(fg), bg: None }),
        (Some(fg), Some(Some(bg))) => Some(Pair { fg: Some(fg), bg: Some(bg) }),
        _ => Some(Pair { fg: Some(FG), bg: Some(BG) }),
    }
}

/// The same for a fill (a panel's piece, a progress bar): a colour alone, with no `/`, is the background.
pub fn fill_pair(part: &str) -> Option<Pair> {
    let p = pair(part)?;
    let alone = !part.split(',').next().unwrap_or("").contains('/');
    Some(if alone && p.bg.is_none() { Pair { fg: None, bg: p.fg } } else { p })
}

/// A fill's code point as a character a terminal shows in one cell: ASCII, Latin-1, box drawing, blocks and
/// shapes; anything else is a space.
pub fn glyph(cp: u32) -> char {
    match cp {
        0x20..=0x7e | 0xa0..=0xff | 0x2500..=0x25ff => char::from_u32(cp).unwrap_or(' '),
        _ => ' ',
    }
}

/// A screen `w` by `h` cells, blank.
pub struct Cells {
    pub w: usize,
    pub h: usize,
    cells: Vec<Cell>,
}

impl Cells {
    pub fn new(w: usize, h: usize) -> Cells {
        let (w, h) = (w.min(SIDE_MAX), h.min(SIDE_MAX));
        Cells { w, h, cells: vec![BLANK; w * h] }
    }

    pub fn all(&self) -> Rect {
        Rect { x: 0, y: 0, w: self.w as i32, h: self.h as i32 }
    }

    #[cfg(test)]
    pub fn get(&self, x: usize, y: usize) -> Option<Cell> {
        (x < self.w).then(|| self.cells.get(y * self.w + x).copied()).flatten()
    }

    /// Whether row `y` is the same in `other`, a screen of the same size.
    pub fn same_row(&self, other: &Cells, y: usize) -> bool {
        let r = y * self.w..(y + 1) * self.w;
        self.w == other.w && self.cells.get(r.clone()) == other.cells.get(r)
    }

    /// The cell at (x, y), when it is inside `clip`: `ch` in it (`None` keeps its own) in the colours of `p`.
    pub fn put(&mut self, x: i32, y: i32, ch: Option<char>, p: Pair, clip: Rect) -> bool {
        let r = clip.intersect(self.all());
        if x < r.x || y < r.y || x >= r.right() || y >= r.bottom() {
            return false;
        }
        let c = &mut self.cells[y as usize * self.w + x as usize];
        c.ch = ch.unwrap_or(c.ch);
        c.fg = p.fg.unwrap_or(c.fg);
        c.bg = p.bg.unwrap_or(c.bg);
        true
    }

    /// Every cell of `r` inside `clip`.
    pub fn fill(&mut self, r: Rect, clip: Rect, ch: Option<char>, p: Pair) {
        let b = r.intersect(clip).intersect(self.all());
        for y in b.y..b.bottom() {
            for x in b.x..b.right() {
                self.put(x, y, ch, p, clip);
            }
        }
    }

    /// `s` from (x, y) along its row, inside `clip`: one cell a character, a control character a `?`, line breaks
    /// left out. Returns how many that are not spaces were put.
    pub fn text(&mut self, x: i32, y: i32, s: &str, p: Pair, clip: Rect) -> usize {
        let mut n = 0;
        let shown = s.chars().filter(|&c| c != '\n').take(SIDE_MAX);
        for (i, c) in shown.enumerate() {
            let c = if c.is_control() { '?' } else { c };
            if self.put(x.saturating_add(i as i32), y, Some(c), p, clip) && c != ' ' {
                n += 1;
            }
        }
        n
    }

    /// The characters alone, a line a row, without the spaces at their ends.
    #[cfg(test)]
    pub fn plain(&self) -> String {
        let rows = self.cells.chunks(self.w.max(1)).map(|r| r.iter().map(|c| c.ch).collect::<String>());
        rows.map(|r| r.trim_end().to_string()).collect::<Vec<_>>().join("\n")
    }

    /// The screen for a terminal, as psboot's text menu writes it: from the top left, the cursor hidden, each row
    /// in its colours with the rest of the line cleared, and nothing below the last row.
    pub fn ansi(&self) -> String {
        let mut s = String::from("\x1b[H\x1b[?25l");
        for (y, row) in self.cells.chunks(self.w.max(1)).enumerate().take(self.h) {
            if y > 0 {
                s.push('\n');
            }
            let mut was = None;
            for c in row {
                if was != Some((c.fg, c.bg)) {
                    s += &sgr(c.fg, c.bg);
                    was = Some((c.fg, c.bg));
                }
                s.push(c.ch);
            }
            s += "\x1b[0m\x1b[K";
        }
        s += "\x1b[J";
        s
    }
}

/// VGA's order of colours (blue before red) in ANSI's (red before blue).
const ANSI: [u8; 8] = [0, 4, 2, 6, 1, 5, 3, 7];

/// The escape that sets VGA colours `fg` and `bg`; the bright ones are ANSI's 90 to 97 and 100 to 107.
fn sgr(fg: u8, bg: u8) -> String {
    let code = |c: u8, base: u8| base + if c >= 8 { 60 } else { 0 } + ANSI[(c & 7) as usize];
    format!("\x1b[{};{}m", code(fg, 30), code(bg, 40))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(fg: u8, bg: u8) -> Option<Pair> {
        Some(Pair { fg: Some(fg), bg: Some(bg) })
    }

    #[test]
    fn names_take_the_vga_numbers() {
        assert_eq!(pair("cyan/blue"), p(3, 1));
        assert_eq!(pair("light-gray/black"), p(7, 0));
        assert_eq!(pair("white"), Some(Pair { fg: Some(15), bg: None }));
        assert_eq!(pair("yellow/dark-gray"), p(14, 8));
        assert_eq!(pair(""), None);
    }

    #[test]
    fn unknown_names_are_light_gray_on_black() {
        assert_eq!(pair("gray"), p(7, 0));
        assert_eq!(pair("gray/blue"), p(7, 0));
        assert_eq!(pair("white/grey"), p(7, 0));
        assert_eq!(pair("White"), p(7, 0));
    }

    #[test]
    fn a_hex_colour_with_names_takes_the_names() {
        assert_eq!(pair("#ffffff/blue/black"), p(1, 0));
        assert_eq!(pair("#123456/red"), Some(Pair { fg: Some(4), bg: None }));
    }

    #[test]
    fn a_hex_colour_alone_is_its_nearest_vga_colour() {
        assert_eq!(pair("#ffffff"), Some(Pair { fg: Some(15), bg: None }));
        assert_eq!(pair("#834668").and_then(|p| p.fg), Some(8));
        assert_eq!(pair("#0000a0").and_then(|p| p.fg), Some(1));
        assert_eq!(pair("#fe5050").and_then(|p| p.fg), Some(12));
        assert_eq!(pair("#zz").and_then(|p| p.fg), Some(0));
        assert_eq!(pair("#ffffffffffff").and_then(|p| p.fg), Some(15));
        for (i, (_, rgb)) in NAMED.iter().enumerate() {
            assert_eq!(nearest(*rgb), i as u8);
        }
    }

    #[test]
    fn a_fill_colour_alone_is_the_background() {
        assert_eq!(fill_pair("blue"), Some(Pair { fg: None, bg: Some(1) }));
        assert_eq!(fill_pair("#ffffff"), Some(Pair { fg: None, bg: Some(15) }));
        assert_eq!(fill_pair("white/blue"), p(15, 1));
        assert_eq!(fill_pair("white/"), p(7, 0));
        assert_eq!(fill_pair("gray"), p(7, 0));
    }

    #[test]
    fn fill_glyphs_a_terminal_shows() {
        assert_eq!(glyph(0x2554), '╔');
        assert_eq!(glyph(0x20), ' ');
        assert_eq!(glyph(u32::from(b'#')), '#');
        for odd in [0, 0x1b, 0x7f, 0x9b, 0x4e00, 0x1f600, 0xd800, u32::MAX] {
            assert_eq!(glyph(odd), ' ', "{odd:#x}");
        }
    }

    #[test]
    fn text_is_clipped_and_control_characters_are_marks() {
        let mut c = Cells::new(10, 2);
        let clip = Rect { x: 2, y: 0, w: 5, h: 1 };
        assert_eq!(c.text(1, 0, "ab\x1bcdefgh", Pair::default(), clip), 5);
        assert_eq!(c.plain(), "  b?cde\n");
        assert_eq!(c.text(0, 1, "x", Pair::default(), clip), 0);
        assert_eq!(c.text(i32::MAX - 1, 0, "xyz", Pair::default(), Rect { x: 0, y: 0, w: i32::MAX, h: 1 }), 0);
    }

    #[test]
    fn colours_kept_where_none_is_given() {
        let mut c = Cells::new(3, 1);
        c.fill(c.all(), c.all(), None, Pair { fg: None, bg: Some(1) });
        c.text(0, 0, "a", Pair { fg: Some(14), bg: None }, c.all());
        assert_eq!(c.get(0, 0), Some(Cell { ch: 'a', fg: 14, bg: 1 }));
        assert_eq!(c.get(1, 0), Some(Cell { ch: ' ', fg: 7, bg: 1 }));
        assert_eq!(c.get(3, 0), None);
    }

    #[test]
    fn the_screen_for_a_terminal() {
        let mut c = Cells::new(4, 2);
        c.text(0, 0, "ab", Pair { fg: Some(15), bg: Some(1) }, c.all());
        c.put(3, 1, Some('#'), Pair { fg: Some(4), bg: Some(12) }, c.all());
        assert_eq!(
            c.ansi(),
            concat!(
                "\x1b[H\x1b[?25l",
                "\x1b[97;44mab\x1b[37;40m  \x1b[0m\x1b[K\n",
                "\x1b[37;40m   \x1b[31;101m#\x1b[0m\x1b[K",
                "\x1b[J"
            )
        );
    }

    #[test]
    fn a_huge_terminal_is_cut() {
        let c = Cells::new(usize::MAX, 70000);
        assert_eq!((c.w, c.h), (SIDE_MAX, SIDE_MAX));
        assert_eq!(Cells::new(0, 5).ansi(), "\x1b[H\x1b[?25l\x1b[J");
    }
}

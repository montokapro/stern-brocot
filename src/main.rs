use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{read, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::Print,
    terminal::{disable_raw_mode, enable_raw_mode, Clear, ClearType},
};
use std::collections::VecDeque;
use std::io::{self, stdout, Stdout, Write};

// ---------------------------------------------------------------- matrices

#[derive(Clone, Copy)]
struct Mat {
    a: i64,
    b: i64,
    c: i64,
    d: i64,
}

fn dot(x1: i64, y1: i64, x2: i64, y2: i64) -> Option<i64> {
    x1.checked_mul(y1)?.checked_add(x2.checked_mul(y2)?)
}

impl Mat {
    const IDENTITY: Mat = Mat { a: 1, b: 0, c: 0, d: 1 };

    /// self * o, or None if any intermediate value overflows i64.
    fn checked_mul(self, o: Mat) -> Option<Mat> {
        Some(Mat {
            a: dot(self.a, o.a, self.b, o.c)?,
            b: dot(self.a, o.b, self.b, o.d)?,
            c: dot(self.c, o.a, self.d, o.c)?,
            d: dot(self.c, o.b, self.d, o.d)?,
        })
    }
}

const L: Mat = Mat { a: 1, b: 0, c: 1, d: 1 };
const R: Mat = Mat { a: 1, b: 1, c: 0, d: 1 };
const L_INV: Mat = Mat { a: 1, b: 0, c: -1, d: 1 };
const R_INV: Mat = Mat { a: 1, b: -1, c: 0, d: 1 };

const L_SWP: Mat = Mat { a: 1, b: 1, c: 1, d: 0 };
const R_SWP: Mat = Mat { a: 0, b: 1, c: 1, d: 1 };
const L_SWP_INV: Mat = Mat { a: 0, b: 1, c: 1, d: -1 };
const R_SWP_INV: Mat = Mat { a: -1, b: 1, c: 1, d: 0 };

// ------------------------------------------------------------ steps & moves

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

impl Side {
    fn flip(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// One factor of the path: L, R, or an inverse, in plain or swap flavor.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Step {
    side: Side, // which matrix: L or R
    swap: bool,
    inverse: bool,
}

impl Step {
    fn matrix(self) -> Mat {
        match (self.swap, self.side, self.inverse) {
            (false, Side::Left, false) => L,
            (false, Side::Right, false) => R,
            (false, Side::Left, true) => L_INV,
            (false, Side::Right, true) => R_INV,
            (true, Side::Left, false) => L_SWP,
            (true, Side::Right, false) => R_SWP,
            (true, Side::Left, true) => L_SWP_INV,
            (true, Side::Right, true) => R_SWP_INV,
        }
    }

    fn glyph(self) -> char {
        match (self.swap, self.side, self.inverse) {
            (false, Side::Left, false) => '←',  // L
            (false, Side::Right, false) => '→', // R
            (false, Side::Left, true) => '↚',   // L⁻¹
            (false, Side::Right, true) => '↛',  // R⁻¹
            (true, Side::Left, false) => '⇐',   // Ls
            (true, Side::Right, false) => '⇒',  // Rs
            (true, Side::Left, true) => '⇍',    // Ls⁻¹
            (true, Side::Right, true) => '⇏',   // Rs⁻¹
        }
    }

    /// True if self * other (in either order) is the identity.
    fn cancels(self, other: Step) -> bool {
        self.side == other.side && self.swap == other.swap && self.inverse != other.inverse
    }
}

#[derive(Clone, Copy)]
enum Dir {
    Up,
    Left,
    Right,
    Down,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    SternBrocot, // Left/Right: multiply on the right, append to the path
    CalkinWilf,  // Up/Down: multiply on the left, prepend to the path
}

/// A direction plus whether it takes the inverse matrix.
#[derive(Clone, Copy)]
struct Move {
    dir: Dir,
    inverse: bool,
}

impl Move {
    fn step(self, swap: bool) -> Step {
        self.dir.step(swap, self.inverse)
    }
}

impl Dir {
    fn axis(self) -> Axis {
        if self.prepends() {
            Axis::CalkinWilf
        } else {
            Axis::SternBrocot
        }
    }
}

impl Dir {
    const ALL: [Dir; 4] = [Dir::Up, Dir::Left, Dir::Right, Dir::Down];

    fn opposite(self) -> Dir {
        match self {
            Dir::Up => Dir::Down,
            Dir::Down => Dir::Up,
            Dir::Left => Dir::Right,
            Dir::Right => Dir::Left,
        }
    }

    /// Up/Down prepend to the path (Calkin-Wilf), Left/Right append (Stern-Brocot).
    fn prepends(self) -> bool {
        matches!(self, Dir::Up | Dir::Down)
    }

    /// The matrix a move uses.
    /// Horizontal moves: Left/Right use L/R. Inverse mode flips the arrows, so
    /// Left/Right use the inverse of the opposite side.
    /// Vertical moves (prepended, Calkin-Wilf) use the transpose of that matrix.
    /// Lᵀ = R and Rᵀ = L (inverses too), so plain mode flips L<->R. The swap
    /// matrices are symmetric, so swap mode keeps the letter.
    fn step(self, swap: bool, inverse: bool) -> Step {
        let horizontal = match (self, inverse) {
            (Dir::Left | Dir::Up, false) | (Dir::Right | Dir::Down, true) => Side::Left,
            _ => Side::Right,
        };
        let side = if self.prepends() && !swap {
            horizontal.flip()
        } else {
            horizontal
        };
        Step { side, swap, inverse }
    }
}

// ------------------------------------------------------------------- state

#[derive(Clone, Copy)]
enum View {
    Matrix,
    Rational,
    Decimal,
    Minkowski,
    Christoffel,
    ExplainPath,
    ExplainMatrix,
}

impl View {
    fn next(self) -> View {
        match self {
            View::Matrix => View::Rational,
            View::Rational => View::Decimal,
            View::Decimal => View::Minkowski,
	    View::Minkowski => View::Christoffel,
	    View::Christoffel => View::ExplainPath,
            View::ExplainPath => View::ExplainMatrix,
            View::ExplainMatrix => View::Matrix,
        }
    }

    fn name(self) -> &'static str {
        match self {
            View::Matrix => "matrix",
            View::Rational => "rational",
            View::Decimal => "decimal",
            View::Minkowski => "minkowski",
            View::Christoffel => "christoffel",
            View::ExplainPath => "explain path",
            View::ExplainMatrix => "explain matrix",
        }
    }
}

struct State {
    matrix: Mat,
    path: VecDeque<Step>,
    view: View,
    swap: bool,
    inverse: bool,
    diagonal: bool,
    axis: Axis, // the tree the diagonal layout shows: the axis of the last move
}

impl State {
    fn new() -> State {
        State {
            matrix: Mat::IDENTITY,
            path: VecDeque::new(),
            view: View::Matrix,
            swap: false,
            inverse: false,
            diagonal: false,
            axis: Axis::SternBrocot,
        }
    }

    /// Back to the root node. View, swap, inverse and diagonal settings are kept.
    fn reset(&mut self) {
        self.matrix = Mat::IDENTITY;
        self.path.clear();
        self.axis = Axis::SternBrocot;
    }

    /// The move a key press triggers. In diagonal mode Shift picks the inverse
    /// move; otherwise the I toggle does.
    fn key_move(&self, dir: Dir, shift: bool) -> Move {
        Move {
            dir,
            inverse: if self.diagonal { shift } else { self.inverse },
        }
    }

    /// The matrix reached by `mv`, or None on overflow.
    fn target(&self, mv: Move) -> Option<Mat> {
        let step = mv.step(self.swap).matrix();
        if mv.dir.prepends() {
            step.checked_mul(self.matrix)
        } else {
            self.matrix.checked_mul(step)
        }
    }

    fn go(&mut self, mv: Move) {
        let Some(next) = self.target(mv) else {
            return; // would overflow: ignore the move
        };
        let step = mv.step(self.swap);
        self.matrix = next;
        self.axis = mv.dir.axis();

        if mv.dir.prepends() {
            if self.path.front().is_some_and(|s| s.cancels(step)) {
                self.path.pop_front();
            } else {
                self.path.push_front(step);
            }
        } else if self.path.back().is_some_and(|s| s.cancels(step)) {
            self.path.pop_back();
        } else {
            self.path.push_back(step);
        }
    }
}

// ------------------------------------------------------- symbolic formulas

/// Coefficients of (a, b, c, d) for one matrix entry.
type Lin = [i64; 4];

/// The four entries of the neighbor in `dir`, as combinations of a, b, c, d.
fn symbolic_target(dir: Dir, swap: bool, inverse: bool) -> [Lin; 4] {
    let s = dir.step(swap, inverse).matrix();
    let (a, b, c, d): (Lin, Lin, Lin, Lin) =
        ([1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]);
    let comb = |k1: i64, x: Lin, k2: i64, y: Lin| -> Lin {
        let mut r = [0; 4];
        for i in 0..4 {
            r[i] = k1 * x[i] + k2 * y[i];
        }
        r
    };
    if dir.prepends() {
        // S * M
        [
            comb(s.a, a, s.b, c),
            comb(s.a, b, s.b, d),
            comb(s.c, a, s.d, c),
            comb(s.c, b, s.d, d),
        ]
    } else {
        // M * S
        [
            comb(s.a, a, s.c, b),
            comb(s.b, a, s.d, b),
            comb(s.a, c, s.c, d),
            comb(s.b, c, s.d, d),
        ]
    }
}

/// Formats a combination with positive terms first, e.g. "b - a", "a + c".
fn fmt_lin(l: Lin) -> String {
    const VARS: [char; 4] = ['a', 'b', 'c', 'd'];
    let mut terms: Vec<(i64, char)> = Vec::new();
    for i in 0..4 {
        if l[i] > 0 {
            terms.push((l[i], VARS[i]));
        }
    }
    for i in 0..4 {
        if l[i] < 0 {
            terms.push((l[i], VARS[i]));
        }
    }
    if terms.is_empty() {
        return "0".to_string();
    }
    let mut s = String::new();
    for (idx, (k, v)) in terms.iter().enumerate() {
        let coef = if k.abs() == 1 {
            String::new()
        } else {
            k.abs().to_string()
        };
        if idx == 0 {
            if *k < 0 {
                s.push('-');
            }
        } else if *k < 0 {
            s.push_str(" - ");
        } else {
            s.push_str(" + ");
        }
        s.push_str(&coef);
        s.push(*v);
    }
    s
}

// --------------------------------------------------------------- rendering

const OFFSET_X: usize = 4;
const OFFSET_Y: usize = 4;
const WIDTH: usize = 11;

fn center_pad(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width {
        return s.to_string();
    }
    let left = (width - len) / 2;
    let right = width - len - left;
    format!("{}{}{}", " ".repeat(left), s, " ".repeat(right))
}

/// (numerator, denominator) of (a+b)/(c+d), with the sign moved to the numerator.
fn frac(m: Mat) -> (i128, i128) {
    let n = m.a as i128 + m.b as i128;
    let d = m.c as i128 + m.d as i128;
    if d < 0 {
        (-n, -d)
    } else {
        (n, d)
    }
}

/// Largest precision (up to 9 places) that fits in the box, or None.
fn fmt_decimal(x: f64) -> Option<String> {
    (0..=9)
        .rev()
        .map(|prec| format!("{:.*}", prec, x))
        .find(|s| s.len() <= WIDTH)
}

fn too_large() -> Vec<String> {
    vec![" ".repeat(WIDTH), center_pad("too large", WIDTH), " ".repeat(WIDTH)]
}

/// Wraps a 3-line body in the box borders.
fn frame(body: Vec<String>, bold: bool) -> Vec<String> {
    let (tl, tr, bl, br) = if bold {
        ('┏', '┓', '┗', '┛')
    } else {
        ('┌', '┐', '└', '┘')
    };
    let gap = " ".repeat(WIDTH - 2);
    let mut lines = vec![format!("{tl}{gap}{tr}")];
    lines.extend(body);
    lines.push(format!("{bl}{gap}{br}"));
    lines
}

/// Two columns of cells, used by the matrix and explain-matrix views.
fn matrix_body(cells: [String; 4]) -> Vec<String> {
    let lw = (WIDTH - 1) / 2;
    let rw = WIDTH - 1 - lw;
    vec![
        format!("{} {}", center_pad(&cells[0], lw), center_pad(&cells[1], rw)),
        " ".repeat(WIDTH),
        format!("{} {}", center_pad(&cells[2], lw), center_pad(&cells[3], rw)),
    ]
}

/// Exact Minkowski question mark of num/den (den > 0) as p / 2^q in lowest terms.
/// Same continued-fraction formula as `minkowski`, scaled by 2^(S-1) so every
/// term is an integer, where S is the sum of the partial quotients.
/// None if the numerator doesn't fit in i128.
fn minkowski_dyadic(num: i128, den: i128) -> Option<(i128, u32)> {
    let int = num.div_euclid(den);
    let (mut a, mut b) = (den, num.rem_euclid(den));
    let mut sums: Vec<i128> = Vec::new(); // a1, a1+a2, a1+a2+a3, ...
    let mut s: i128 = 0;
    while b != 0 {
        s += a / b;
        sums.push(s);
        (a, b) = (b, a % b);
    }
    let Some(&total) = sums.last() else {
        return Some((int, 0)); // integer
    };
    let e = total - 1;
    if e > 125 {
        return None;
    }
    let mut p = int.checked_mul(1i128 << e)?;
    let mut sign: i128 = 1;
    for sk in sums {
        p = p.checked_add(sign * (1i128 << (total - sk)))?;
        sign = -sign;
    }
    let mut q = e as u32;
    while q > 0 && p % 2 == 0 {
        p /= 2;
        q -= 1;
    }
    Some((p, q))
}

/// Christoffel word of the pair (u, v) = (a+b, c+d), as (letter, negative) pairs,
/// plus the index where its standard factorization splits it into two Christoffel words.
/// 'x' is a horizontal step and 'y' a vertical one; a negative letter steps left or down.
/// The word traces the lattice path from (0, 0) to (u, v) that stays weakly below the
/// straight line between them and as close to it as possible.
/// None if the word wouldn't fit in a box.
fn christoffel(u: i128, v: i128) -> Option<(Vec<(char, bool)>, Option<usize>)> {
    let (n, m) = (u.abs(), v.abs());
    // Room for the separator column and a margin on each side.
    if n + m > (WIDTH - 3) as i128 {
        return None;
    }

    // Lower word of (n, m): take a y step whenever that still stays below the line.
    // The factorization splits at the one path point closest to the line,
    // where m*i - n*j = 1.
    let (mut i, mut j) = (0i128, 0i128);
    let mut word: Vec<char> = Vec::new();
    let mut split = None;
    while i < n || j < m {
        if j < m && (i == n || n * (j + 1) <= m * i) {
            word.push('y');
            j += 1;
        } else {
            word.push('x');
            i += 1;
        }
        if m * i - n * j == 1 {
            split = Some(word.len());
        }
    }

    // Below the line means smaller y, so a negative v runs the path in reverse.
    if v < 0 {
        word.reverse();
        split = split.map(|s| word.len() - s);
    }

    let letters = word
        .into_iter()
        .map(|c| (c, if c == 'x' { u < 0 } else { v < 0 }))
        .collect();
    Some((letters, split))
}

/// Positive letters go on the top row and negative letters on the bottom row.
/// The separator spans all three rows, like the rational bar turned on its side.
fn christoffel_body(m: Mat) -> Vec<String> {
    let u = m.a as i128 + m.b as i128;
    let v = m.c as i128 + m.d as i128;
    let Some((word, split)) = christoffel(u, v) else {
        return too_large();
    };

    let mut rows = [String::new(), String::new(), String::new()];
    for (idx, &(c, neg)) in word.iter().enumerate() {
        if split == Some(idx) {
            rows[0].push('╷');
            rows[1].push('│');
            rows[2].push('╵');
        }
        rows[0].push(if neg { ' ' } else { c });
        rows[1].push(' ');
        rows[2].push(if neg { c } else { ' ' });
    }
    rows.map(|r| center_pad(&r, WIDTH)).to_vec()
}

fn render_node(m: Option<Mat>, bold: bool, view: View) -> Vec<String> {
    let blank = " ".repeat(WIDTH);
    let single = |s: &str| vec![blank.clone(), center_pad(s, WIDTH), blank.clone()];

    let body = match (m, view) {
        (_, View::ExplainMatrix) => matrix_body(["a", "b", "c", "d"].map(String::from)),
        (_, View::ExplainPath) => single("M"),
        (None, _) => single("overflow"),
        (Some(m), View::Matrix) => {
            let cells = [m.a, m.b, m.c, m.d].map(|v| v.to_string());
            if cells.iter().any(|s| s.len() > (WIDTH - 1) / 2) {
                too_large()
            } else {
                matrix_body(cells)
            }
        },
	(Some(m), View::Christoffel) => christoffel_body(m),
        (Some(m), view) => {
            let (n, d) = frac(m);
            if d == 0 {
                single(if n < 0 { "-∞" } else { "∞" })
            } else {
                match view {
                    View::Decimal => match fmt_decimal(n as f64 / d as f64) {
                        Some(s) => single(&s),
                        None => too_large(),
                    },
                    View::Minkowski => match minkowski_dyadic(n, d) {
                        Some((p, q)) if p.to_string().len() <= WIDTH - 2 => {
                            if q == 0 {
                                single(&p.to_string())
                            } else {
                                vec![
                                    center_pad(&p.to_string(), WIDTH),
                                    format!("╶{}2ⁿ╴", "─".repeat(WIDTH - 4)),
                                    center_pad(&q.to_string(), WIDTH),
                                ]
                            }
                        }
                        _ => too_large(),
                    },
                    _ => {
                        let (ns, ds) = (n.to_string(), d.to_string());
                        if ns.len() > WIDTH - 2 || ds.len() > WIDTH - 2 {
                            too_large()
                        } else if d == 1 {
                            single(&ns)
                        } else {
                            vec![
                                center_pad(&ns, WIDTH),
                                format!("╶{}╴", "─".repeat(WIDTH - 2)),
                                center_pad(&ds, WIDTH),
                            ]
                        }
                    }
                }
            }
        }
    };

    frame(body, bold)
}

fn arrow(dir: Dir, swap: bool) -> char {
    match (dir, swap) {
        (Dir::Up, false) => '↑',
        (Dir::Down, false) => '↓',
        (Dir::Left, false) => '←',
        (Dir::Right, false) => '→',
        (Dir::Up, true) => '⇑',
        (Dir::Down, true) => '⇓',
        (Dir::Left, true) => '⇐',
        (Dir::Right, true) => '⇒',
    }
}

fn path_display(path: &VecDeque<Step>) -> String {
    let glyphs: Vec<String> = path.iter().map(|s| s.glyph().to_string()).collect();
    if glyphs.len() <= 40 {
        glyphs.join(" ")
    } else {
        // long paths: keep both ends, elide the middle
        let head = glyphs[..19].join(" ");
        let tail = glyphs[glyphs.len() - 20..].join(" ");
        format!("{head} … {tail}")
    }
}

fn put(out: &mut impl Write, x: usize, y: usize, s: &str) -> io::Result<()> {
    queue!(
        out,
        MoveTo((x + OFFSET_X) as u16, (y + OFFSET_Y) as u16),
        Print(s)
    )?;
    Ok(())
}

const COL: usize = WIDTH + 3; // x of the center column

/// Which corner a diagonal move is drawn in, as (right, bottom).
/// Stern-Brocot: Left/Right pick the column, and the row is the bottom when
/// inverse == swap. Calkin-Wilf: Up/Down pick the row, and the column is the
/// right when inverse == swap.
fn corner(mv: Move, swap: bool) -> (bool, bool) {
    let flip = mv.inverse == swap;
    match mv.dir {
        Dir::Left => (false, flip),
        Dir::Right => (true, flip),
        Dir::Up => (flip, false),
        Dir::Down => (flip, true),
    }
}

/// Diagonal arrow for a corner: pointing away from the center, or toward it for
/// inverse moves.
fn diagonal_arrow(right: bool, bottom: bool, inward: bool, swap: bool) -> char {
    let (right, bottom) = if inward { (!right, !bottom) } else { (right, bottom) };
    match (right, bottom, swap) {
        (false, false, false) => '↖',
        (true, false, false) => '↗',
        (false, true, false) => '↙',
        (true, true, false) => '↘',
        (false, false, true) => '⇖',
        (true, false, true) => '⇗',
        (false, true, true) => '⇙',
        (true, true, true) => '⇘',
    }
}

/// One neighbor on screen: its move, box position, and arrow (x, y, glyph).
struct Slot {
    mv: Move,
    pos: (usize, usize),
    arrow: (usize, usize, char),
}

fn slots(st: &State) -> Vec<Slot> {
    if st.diagonal {
        let dirs = match st.axis {
            Axis::SternBrocot => [Dir::Left, Dir::Right],
            Axis::CalkinWilf => [Dir::Up, Dir::Down],
        };
        dirs.into_iter()
            .flat_map(|dir| [false, true].map(|inverse| Move { dir, inverse }))
            .map(|mv| {
                let (right, bottom) = corner(mv, st.swap);
                Slot {
                    mv,
                    pos: (
                        if right { 2 * COL } else { 0 },
                        if bottom { 12 } else { 0 },
                    ),
                    arrow: (
                        if right { 2 * WIDTH + 4 } else { WIDTH + 1 },
                        if bottom { 11 } else { 5 },
                        diagonal_arrow(right, bottom, mv.inverse, st.swap),
                    ),
                }
            })
            .collect()
    } else {
        Dir::ALL
            .iter()
            .map(|&dir| {
                let mv = Move { dir, inverse: st.inverse };
                // Inverse mode flips the arrows
                let shown = if st.inverse { dir.opposite() } else { dir };
                let (pos, ax, ay) = match dir {
                    Dir::Up => ((COL, 0), COL + WIDTH / 2, 5),
                    Dir::Left => ((0, 6), WIDTH + 1, 8),
                    Dir::Right => ((2 * COL, 6), 2 * WIDTH + 4, 8),
                    Dir::Down => ((COL, 12), COL + WIDTH / 2, 11),
                };
                Slot { mv, pos, arrow: (ax, ay, arrow(shown, st.swap)) }
            })
            .collect()
    }
}

/// Diagonal mode marks the active tree: horizontal bars for Stern-Brocot,
/// vertical bars for Calkin-Wilf.
fn draw_axis_marks(out: &mut impl Write, axis: Axis) -> io::Result<()> {
    match axis {
        Axis::SternBrocot => {
            let bar = format!("╶{}╴", "─".repeat(WIDTH - 2));
            put(out, 0, 8, &bar)?;
            put(out, 2 * COL, 8, &bar)?;
        }
        Axis::CalkinWilf => {
            let x = COL + WIDTH / 2;
            for top in [0, 12] {
                put(out, x, top, "╷")?;
                for dy in 1..4 {
                    put(out, x, top + dy, "│")?;
                }
                put(out, x, top + 4, "╵")?;
            }
        }
    }
    Ok(())
}

fn draw(out: &mut Stdout, st: &State) -> io::Result<()> {
    queue!(out, Clear(ClearType::All))?;

    let on_off = |b: bool| if b { "on" } else { "off" };
    let inverse = if st.diagonal { "shift" } else { on_off(st.inverse) };
    let diagonal = match (st.diagonal, st.axis) {
        (false, _) => "off",
        (true, Axis::SternBrocot) => "SB",
        (true, Axis::CalkinWilf) => "CW",
    };
    queue!(
        out,
        MoveTo(OFFSET_X as u16, 0),
        Print(format!(
            "View: {} | Swap: {} | Inverse: {} | Diagonal: {}",
            st.view.name(),
            on_off(st.swap),
            inverse,
            diagonal
        ))
    )?;
    queue!(
        out,
        MoveTo(OFFSET_X as u16, 2),
        Print(format!("Path: {}", path_display(&st.path)))
    )?;

    if st.diagonal {
        draw_axis_marks(out, st.axis)?;
    }

    // Center node
    for (i, line) in render_node(Some(st.matrix), true, st.view).iter().enumerate() {
        put(out, COL, 6 + i, line)?;
    }

    // Neighbors and the arrows leading to them
    for slot in slots(st) {
        let (x, y) = slot.pos;
        let lines = match st.view {
            View::ExplainMatrix => {
                let cells =
                    symbolic_target(slot.mv.dir, st.swap, slot.mv.inverse).map(fmt_lin);
                frame(matrix_body(cells), false)
            }
            View::ExplainPath => {
                // Up/Down multiply on the left, Left/Right on the right
                let g = slot.mv.step(st.swap).glyph();
                let expr = if slot.mv.dir.prepends() {
                    format!("{g} × M")
                } else {
                    format!("M × {g}")
                };
                let blank = " ".repeat(WIDTH);
                frame(vec![blank.clone(), center_pad(&expr, WIDTH), blank], false)
            }
            _ => render_node(st.target(slot.mv), false, st.view),
        };
        for (i, line) in lines.iter().enumerate() {
            put(out, x, y + i, line)?;
        }
        let (ax, ay, glyph) = slot.arrow;
        put(out, ax, ay, &glyph.to_string())?;
    }

    queue!(
        out,
        MoveTo(OFFSET_X as u16, 22),
        Print("[←↑↓→] Move | [V] View | [S] Swap | [I] Inverse | [D] Diagonal")
    )?;
    queue!(
        out,
        MoveTo(OFFSET_X as u16, 23),
        Print(if st.diagonal {
            "[R] Reset | [Q] Quit | Hold Shift for inverse moves"
        } else {
            "[R] Reset | [Q] Quit"
        })
    )?;

    out.flush()
}

// -------------------------------------------------------------------- main

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(stdout(), Show, MoveTo(0, 0), Clear(ClearType::All));
        let _ = disable_raw_mode();
    }
}

fn main() -> io::Result<()> {
    let mut out = stdout();
    enable_raw_mode()?;
    execute!(out, Hide, Clear(ClearType::All))?;
    let _guard = TerminalGuard;

    let mut st = State::new();

    loop {
        draw(&mut out, &st)?;

        if let Event::Key(key) = read()? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            let shift = key.modifiers.contains(KeyModifiers::SHIFT);
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => break,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                KeyCode::Char('v') | KeyCode::Char('V') => st.view = st.view.next(),
                KeyCode::Char('s') | KeyCode::Char('S') => st.swap = !st.swap,
                KeyCode::Char('i') | KeyCode::Char('I') => {
                    // Shift picks the inverse move in diagonal mode, so the toggle is idle
                    if !st.diagonal {
                        st.inverse = !st.inverse;
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') => st.diagonal = !st.diagonal,
                KeyCode::Char('r') | KeyCode::Char('R') => st.reset(),
                KeyCode::Left => st.go(st.key_move(Dir::Left, shift)),
                KeyCode::Right => st.go(st.key_move(Dir::Right, shift)),
                KeyCode::Up => st.go(st.key_move(Dir::Up, shift)),
                KeyCode::Down => st.go(st.key_move(Dir::Down, shift)),
                _ => {}
            }
        }
    }

    Ok(())
}
// SPDX-License-Identifier: MPL-2.0 AND MIT
//! The two movie players. The first is DirectShow's multimedia stream, whose
//! frames the scripts ask for (05B5 to 05C3). The second is a filter graph
//! with a sample grabber (05C9 to 05D8), which draws by itself from 2.49 on.
//! Both draw into surfaces that the scripts go on to copy.

use std::rc::Rc;
use std::sync::Arc;

use super::surfaces::COUNT;
use super::{FAIL, Instruction, MovieFrame, NEXT, R, Table, Vm};

pub const SLOTS: i32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Running,
    Ended,
    Failed,
}

/// Movies of the host, by number. It owns their clock and their sound.
pub trait Player {
    /// Size of the picture, or None for a file it cannot play. The movie
    /// stands at its start.
    fn open(&mut self, id: i32, file: Arc<[u8]>) -> Option<(i32, i32)>;
    fn close(&mut self, id: i32);
    fn play(&mut self, id: i32, from_ms: u32);
    fn pause(&mut self, id: i32, on: bool);
    fn stop(&mut self, id: i32);
    /// 0 to 100.
    fn volume(&mut self, id: i32, volume: i32);
    /// The latest frame, unless it was taken before.
    fn frame(&mut self, id: i32) -> Option<MovieFrame>;
    fn progress(&self, id: i32) -> Progress;
    fn position(&self, id: i32) -> u32;
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Mode {
    #[default]
    None,
    Stopped,
    Paused,
    Running,
}

#[derive(Default)]
struct Movie {
    mode: Mode,
    name: String,
    looping: bool,
    loops: i32,
    surface: i32,
    size: (i32, i32),
    volume: Option<i32>,
    open: bool,
    /// Where the second player draws.
    target: bool,
    at: (i32, i32),
    direct: Option<i32>,
    /// Left, top, width, height in the window.
    area: Option<[i32; 4]>,
    last: Option<Rc<MovieFrame>>,
}

pub struct State {
    /// Slots of the first player and then of the second.
    movies: Vec<Movie>,
}

impl Default for State {
    fn default() -> Self {
        Self { movies: (0..2 * SLOTS).map(|_| Movie::default()).collect() }
    }
}

fn slot(n: i32) -> Option<usize> {
    (0..SLOTS).contains(&n).then_some(n as usize)
}
fn graph(n: i32) -> Option<usize> {
    slot(n).map(|n| n + SLOTS as usize)
}

impl Vm {
    fn movie(&mut self, m: usize) -> &mut Movie {
        &mut self.movies.movies[m]
    }

    fn open_movie(&mut self, m: usize) -> bool {
        let name = self.movie(m).name.clone();
        let mut names = vec![name.clone()];
        // Windows Media files come with an MPEG-1 one of the same name.
        if name.to_ascii_lowercase().ends_with(".wmv") {
            names.push(format!("{}.mpg", &name[..name.len() - 4]));
        }
        for name in names {
            let data = self.host.read_loose(&name).or_else(|| self.read_script_file(&name));
            let Some(data) = data else { continue };
            if let Some(size) = self.host.movies().open(m as i32, data) {
                let movie = self.movie(m);
                movie.size = size;
                movie.open = true;
                movie.mode = Mode::Stopped;
                let volume = movie.volume.unwrap_or(100);
                self.host.movies().volume(m as i32, volume);
                return true;
            }
        }
        self.host.note(&format!("movie {name} cannot be played"));
        false
    }
    fn close_movie(&mut self, m: usize) {
        let movie = self.movie(m);
        movie.mode = Mode::None;
        movie.target = false;
        movie.last = None;
        if std::mem::take(&mut movie.open) {
            self.host.movies().close(m as i32);
        }
    }
    fn run_movie(&mut self, m: usize) -> bool {
        if !self.movie(m).open && !self.open_movie(m) {
            return false;
        }
        match std::mem::replace(&mut self.movie(m).mode, Mode::Running) {
            Mode::Stopped | Mode::None => self.host.movies().play(m as i32, 0),
            Mode::Paused => self.host.movies().pause(m as i32, false),
            Mode::Running => {}
        }
        true
    }
    fn pause_movie(&mut self, m: usize) {
        match self.movie(m).mode {
            Mode::Stopped => self.host.movies().play(m as i32, 0),
            Mode::Running => {}
            _ => return,
        }
        self.host.movies().pause(m as i32, true);
        self.movie(m).mode = Mode::Paused;
    }

    /// Take a new frame. At the end a looping movie starts again; others
    /// stop, and the second player closes them.
    fn advance(&mut self, m: usize) -> bool {
        if self.movie(m).mode != Mode::Running {
            return false;
        }
        if let Some(frame) = self.host.movies().frame(m as i32) {
            self.movie(m).last = Some(Rc::new(frame));
            return true;
        }
        match self.host.movies().progress(m as i32) {
            Progress::Running => {}
            Progress::Ended if self.movie(m).looping => {
                self.movie(m).loops += 1;
                self.host.movies().play(m as i32, 0);
            }
            _ if m >= SLOTS as usize => self.close_movie(m),
            _ => {
                self.movie(m).mode = Mode::Stopped;
                self.host.movies().stop(m as i32);
            }
        }
        false
    }

    /// The last frame into a surface.
    fn draw_movie(&mut self, m: usize) {
        let movie = &self.movies.movies[m];
        let Some(frame) = movie.last.clone() else { return };
        let (n, at) = (movie.direct.unwrap_or(movie.surface), movie.at);
        if !(0..COUNT).contains(&n) {
            return;
        }
        let s = self.surface(n);
        let (x0, x1) = (at.0.max(0), (at.0 + frame.width).min(s.width));
        let (y0, y1) = (at.1.max(0), (at.1 + frame.height).min(s.height));
        if s.pixels == 0 || !matches!(s.bytes, 3 | 4) || x0 >= x1 {
            return;
        }
        let mut line = Vec::new();
        for y in y0..y1 {
            let from = (((y - at.1) * frame.width + x0 - at.0) * 3) as usize;
            let row = &frame.bgr[from..from + (x1 - x0) as usize * 3];
            let to = s.pixels + y * s.pitch + x0 * s.bytes;
            if s.bytes == 3 {
                self.mem.write(to, row);
            } else {
                line.clear();
                row.chunks_exact(3).for_each(|p| line.extend([p[0], p[1], p[2], 0]));
                self.mem.write(to, &line);
            }
        }
        if n == self.display() {
            self.shown = true;
        }
    }

    /// From 2.49 on the second player draws every new frame by itself.
    pub(crate) fn pump_movies(&mut self) {
        if self.version < 249 {
            return;
        }
        for m in SLOTS as usize..2 * SLOTS as usize {
            if self.movies.movies[m].target && self.advance(m) {
                self.draw_movie(m);
            }
        }
    }

    fn movie_position(&mut self, m: usize) -> i32 {
        match self.movie(m).mode {
            Mode::Running | Mode::Paused => self.host.movies().position(m as i32) as i32,
            _ => -1,
        }
    }
    /// A stopped movie stays where it is.
    fn seek_movie(&mut self, m: usize, ms: u32) {
        let mode = self.movie(m).mode;
        if matches!(mode, Mode::Paused | Mode::Running) {
            self.host.movies().play(m as i32, ms);
            if mode == Mode::Paused {
                self.host.movies().pause(m as i32, true);
            }
        }
    }
    fn start_together(&mut self, c: usize, i: &Instruction, of: Slot) -> R {
        for k in 0..i.args.len() {
            let n = self.v(c, i, k)?;
            if n == -1 {
                break;
            }
            if let Some(m) = of(n)
                && self.movie(m).open
            {
                self.run_movie(m);
            }
        }
        Ok(NEXT)
    }

    fn movie_volume(&mut self, m: usize, volume: i32) {
        let movie = self.movie(m);
        movie.volume = Some(volume);
        if movie.open {
            self.host.movies().volume(m as i32, volume.clamp(0, 100));
        }
    }
    fn movie_status(&self, m: usize) -> i32 {
        match self.movies.movies[m].mode {
            Mode::Paused => 0x211,
            Mode::Running => 0x20e,
            _ => 0x20d,
        }
    }

    /// A rectangle of a surface into a frame of a picture.
    fn surface_to_picture(&mut self, v: [i32; 9]) {
        let [n, frame, mut x, mut y, w, h, surface, sx, sy] = v;
        if !(0..COUNT).contains(&surface) {
            return;
        }
        let Some(f) = self.frame(self.picture(n), frame, false) else { return };
        let s = self.surface(surface);
        let mut rect = [sx, sy, sx.wrapping_add(w), sy.wrapping_add(h)];
        if s.pixels == 0 || !Self::clip(&mut rect, &mut [], s.width, s.height) {
            return;
        }
        x += rect[0] - sx;
        y += rect[1] - sy;
        if x < 0 || y < 0 {
            return;
        }
        let bytes = self.frame_bytes(&f);
        let width = rect[2] - rect[0];
        let rows = (rect[3] - rect[1]).min(f.height - y);
        let mut row = vec![0; width as usize * 3];
        for k in 0..rows {
            let from = s.pixels.wrapping_add((rect[1] + k) * s.pitch + rect[0] * bytes);
            let to = self.pixel(&f, x, y, bytes).wrapping_add(k * (f.width * bytes + 8));
            self.mem.read(from, &mut row);
            if bytes == 3 {
                self.mem.write(to, &row);
            } else {
                let wide: Vec<u8> =
                    row.chunks_exact(3).flat_map(|p| [0xff, p[0], p[1], p[2]]).collect();
                self.mem.write(to, &wide);
            }
        }
    }
}

type Slot = fn(i32) -> Option<usize>;

fn with(vm: &mut Vm, c: usize, i: &Instruction, of: Slot) -> R<Option<usize>> {
    Ok(of(vm.v(c, i, 0)?))
}

pub fn register(t: &mut Table) {
    // Open a movie that draws into a surface, and play it.
    t.on(0x05b5, |vm, c, i| open(vm, c, i, true));
    t.on(0x05bd, |vm, c, i| open(vm, c, i, false));
    // Where 05C1 shows the picture in the window.
    t.on(0x05b4, |vm, c, i| {
        let [_, x, y, w, h] = vm.vs(c, i)?;
        let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
        vm.movie(m).area = Some([x, y, w, h]);
        Ok(NEXT)
    });
    t.on(0x05ba, |vm, c, i| {
        let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
        let position = vm.movie_position(m);
        vm.set(c, i, 1, position)
    });
    t.on(0x05bb, |vm, c, i| {
        let ms = vm.v(c, i, 1)? as u32;
        let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
        vm.seek_movie(m, ms);
        Ok(NEXT)
    });
    t.on(0x05be, |vm, c, i| vm.start_together(c, i, slot));
    t.on(0x05c2, |vm, c, i| get_volume(vm, c, i, slot));
    t.on(0x05b6, |vm, c, i| {
        let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
        if matches!(vm.movie(m).mode, Mode::Paused | Mode::Running) {
            vm.movie(m).mode = Mode::Stopped;
            vm.host.movies().stop(m as i32);
        }
        vm.movie(m).loops = -1;
        Ok(NEXT)
    });
    t.on(0x05b7, |vm, c, i| {
        let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
        vm.pause_movie(m);
        Ok(NEXT)
    });
    t.on(0x05b8, |vm, c, i| {
        let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
        vm.run_movie(m);
        Ok(NEXT)
    });
    t.on(0x05b9, |vm, c, i| {
        let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
        vm.set(c, i, 1, vm.movie_status(m))
    });
    t.on(0x05bc, |vm, c, i| {
        let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
        let loops = vm.movie(m).loops;
        vm.set(c, i, 1, loops)
    });
    t.on(0x05bf, |vm, c, i| {
        let (w, h) = with(vm, c, i, slot)?.map_or((0, 0), |m| vm.movie(m).size);
        vm.set(c, i, 1, w)?;
        vm.set(c, i, 2, h)
    });
    // The frame that is due into the surface, and with 05C1 to the window.
    t.on(0x05c0, |vm, c, i| {
        if let Some(m) = with(vm, c, i, slot)?
            && vm.advance(m)
        {
            vm.draw_movie(m);
        }
        Ok(NEXT)
    });
    t.on(0x05c1, |vm, c, i| {
        if let Some(m) = with(vm, c, i, slot)? {
            if vm.advance(m) {
                vm.draw_movie(m);
            }
            if vm.movie(m).open {
                let ((w, h), surface) = (vm.movie(m).size, vm.movie(m).surface);
                let [x, y, wide, high] = vm.movie(m).area.unwrap_or([0, 0, w, h]);
                let to = [x, y, x.saturating_add(wide), y.saturating_add(high)];
                vm.blt_to_window(to, surface, [0, 0, w, h]);
            }
        }
        Ok(NEXT)
    });
    t.on(0x05c3, |vm, c, i| {
        let volume = vm.v(c, i, 1)?;
        if let Some(m) = with(vm, c, i, slot)? {
            vm.movie_volume(m, volume);
        }
        Ok(NEXT)
    });

    // Copies that the players of movies use.
    t.on(0x0514, |vm, c, i| {
        let [dst, x, y, w, h, src, sx, sy, rop] = vm.vs(c, i)?;
        if rop != 0x00cc_0020 {
            return Ok(FAIL);
        }
        let src = if src == -1 { vm.display() } else { src };
        vm.bit_blt(dst, x, y, w, h, src, sx, sy);
        if dst == vm.display() {
            vm.presented(x, y, x.wrapping_add(w), y.wrapping_add(h));
            vm.shown = true;
        }
        Ok(NEXT)
    });
    // DirectDraw's Blt; -1 is the window.
    t.on(0x0516, |vm, c, i| {
        let [dst, l, t, r, b, src, sl, st, sr, sb, flags, fx] = vm.vs(c, i)?;
        if flags & !0x0100_0000 != 0 || fx != 0 || !(0..COUNT).contains(&src) {
            return Ok(FAIL);
        }
        if dst == -1 {
            vm.blt_to_window([l, t, r, b], src, [sl, st, sr, sb]);
        } else if (0..COUNT).contains(&dst) {
            vm.stretch_copy(dst, [l, t, r - l, b - t], src, [sl, st, sr - sl, sb - st]);
            if dst == vm.display() {
                vm.shown = true;
            }
        } else {
            return Ok(FAIL);
        }
        Ok(NEXT)
    });
    t.on(0x055e, |vm, c, i| {
        let v = vm.vs(c, i)?;
        vm.surface_to_picture(v);
        Ok(NEXT)
    });

    // The second player. From 2.49 on a file of 0 keeps the one that is
    // open, and bit 31 of the flags draws into the surface of bits 16 to 23.
    t.on(0x05c9, |vm, c, i| {
        let [_, file, flags] = vm.vs(c, i)?;
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        let new = vm.version >= 249;
        let movie = vm.movie(m);
        movie.looping = if new { flags & 1 != 0 } else { flags != 0 };
        movie.direct = (new && flags < 0).then_some(flags >> 16 & 0xff);
        movie.loops = 0;
        if file != 0 || !new {
            let name = vm.page.decode(&vm.mem.cstr(file));
            vm.close_movie(m);
            vm.movie(m).name = name;
            if !vm.open_movie(m) {
                return Ok(FAIL);
            }
        }
        Ok(if vm.run_movie(m) { NEXT } else { FAIL })
    });
    t.on(0x05d1, |vm, c, i| {
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        let name = vm.text(c, i, 1)?;
        let looping = vm.v(c, i, 2)? != 0;
        vm.close_movie(m);
        let old = vm.version < 249;
        let movie = vm.movie(m);
        movie.name = name;
        if old {
            movie.looping = looping;
            movie.loops = 0;
        }
        Ok(if vm.open_movie(m) { NEXT } else { FAIL })
    });
    t.on(0x05ca, |vm, c, i| {
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        if matches!(vm.movie(m).mode, Mode::Paused | Mode::Running) {
            vm.close_movie(m);
        }
        vm.movie(m).loops = -1;
        Ok(NEXT)
    });
    t.on(0x05cb, |vm, c, i| {
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        vm.pause_movie(m);
        Ok(NEXT)
    });
    t.on(0x05cc, |vm, c, i| {
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        if !vm.movie(m).name.is_empty() {
            vm.run_movie(m);
        }
        Ok(NEXT)
    });
    t.on(0x05cd, |vm, c, i| {
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        vm.advance_unseen(m);
        vm.set(c, i, 1, vm.movie_status(m))
    });
    t.on(0x05ce, |vm, c, i| {
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        vm.advance_unseen(m);
        let position = vm.movie_position(m);
        vm.set(c, i, 1, position)
    });
    t.on(0x05cf, |vm, c, i| {
        let seconds = vm.v(c, i, 1)? as u32;
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        vm.seek_movie(m, seconds.saturating_mul(1000));
        Ok(NEXT)
    });
    t.on(0x05d0, |vm, c, i| {
        let Some(m) = with(vm, c, i, graph)? else { return Ok(FAIL) };
        let loops = vm.movie(m).loops;
        vm.set(c, i, 1, loops)
    });
    // Start several movies together.
    t.on(0x05d2, |vm, c, i| vm.start_together(c, i, graph));
    t.on(0x05d3, |vm, c, i| {
        let m = with(vm, c, i, graph)?.filter(|m| vm.movies.movies[*m].open);
        let (w, h) = m.map_or((0, 0), |m| vm.movie(m).size);
        vm.set(c, i, 1, w)?;
        vm.set(c, i, 2, h)
    });
    // The frame that is due. The original waits for it, so the frame ends
    // when there is none.
    t.on(0x05d4, |vm, c, i| {
        if let Some(m) = place(vm, c, i)? {
            if !vm.advance(m) {
                vm.shown = true;
            }
            vm.draw_movie(m);
        }
        Ok(NEXT)
    });
    // From 2.49 on where to draw, and the volume before.
    t.on(0x05d5, |vm, c, i| {
        if vm.version >= 249 {
            place(vm, c, i)?;
            return Ok(NEXT);
        }
        get_volume(vm, c, i, graph)
    });
    t.on(0x05d6, |vm, c, i| {
        if vm.version < 249 {
            return set_volume(vm, c, i);
        }
        if let Some(m) = with(vm, c, i, graph)?
            && matches!(vm.movie(m).mode, Mode::Paused | Mode::Running)
        {
            if !vm.advance(m) {
                vm.shown = true;
            } else if vm.movie(m).target {
                vm.draw_movie(m);
            }
        }
        Ok(NEXT)
    });
    t.on(0x05d7, |vm, c, i| get_volume(vm, c, i, graph));
    t.on(0x05d8, set_volume);
}

/// Open a movie that draws into a surface.
fn open(vm: &mut Vm, c: usize, i: &Instruction, play: bool) -> R {
    let Some(m) = with(vm, c, i, slot)? else { return Ok(FAIL) };
    let name = vm.text(c, i, 1)?;
    let (looping, surface) = (vm.v(c, i, 2)? != 0, vm.v(c, i, 3)?);
    let surface = if surface == -1 { vm.display() } else { surface };
    if !(0..COUNT).contains(&surface) || vm.surface(surface).pixels == 0 {
        return Ok(FAIL);
    }
    vm.close_movie(m);
    let volume = vm.movie(m).volume;
    *vm.movie(m) = Movie { name, looping, surface, volume, ..Default::default() };
    let done = if play { vm.run_movie(m) } else { vm.open_movie(m) };
    Ok(if done { NEXT } else { FAIL })
}

/// Set where the second player draws.
fn place(vm: &mut Vm, c: usize, i: &Instruction) -> R<Option<usize>> {
    let [n, surface, x, y] = vm.vs(c, i)?;
    let Some(m) = graph(n) else { return Ok(None) };
    let movie = vm.movie(m);
    if !matches!(movie.mode, Mode::Paused | Mode::Running) {
        return Ok(None);
    }
    movie.surface = surface;
    movie.at = (x, y);
    movie.target = true;
    Ok(Some(m))
}
fn get_volume(vm: &mut Vm, c: usize, i: &Instruction, of: Slot) -> R {
    let v = with(vm, c, i, of)?.map_or(0, |m| vm.movie(m).volume.unwrap_or(100));
    vm.set(c, i, 1, v)
}
fn set_volume(vm: &mut Vm, c: usize, i: &Instruction) -> R {
    let volume = vm.v(c, i, 1)?;
    if let Some(m) = with(vm, c, i, graph)? {
        vm.movie_volume(m, volume);
    }
    Ok(NEXT)
}

impl Vm {
    /// Notice the end of a movie without losing a frame for its target.
    fn advance_unseen(&mut self, m: usize) {
        if self.advance(m) && self.movie(m).target {
            self.draw_movie(m);
        }
    }
}

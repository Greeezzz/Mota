//! Where a frame's time goes, for the export card.
//!
//! The renderer marks the stretches that cost the most (drawing photos, the
//! round trip to the graphics card, stacking layers, text, fresh buffers) and
//! this adds up the wall time of each. A mark nests inside another, and the time
//! goes to the innermost, so the shares add up to the whole.
//!
//! Only a thread that switched it on counts, so the live preview, which also
//! renders frames, does not pour its own time into an export's numbers.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[derive(Clone, Copy)]
pub enum Part {
    Rest = 0,
    Photos = 1,
    /// 8-bit pixels into the graphics card's float format.
    Upload = 2,
    /// Building and queueing the effect passes.
    Passes = 3,
    /// Waiting for the card to finish, then back to 8-bit pixels.
    Readback = 4,
    Stacking = 5,
    Text = 6,
    Buffers = 7,
}

const PARTS: usize = 8;

pub const NAMES: [&str; PARTS] = [
    "other", "photos", "upload", "effect passes", "readback", "stacking", "text", "buffers",
];

/// What was measured since counting (re)started.
#[derive(Clone, Copy, Default)]
pub struct Profile {
    pub seconds: [f64; PARTS],
    /// Effect passes queued.
    pub passes: u64,
}

static TOTALS: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
static PASSES: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static STATE: RefCell<(Vec<usize>, Option<Instant>)> = const { RefCell::new((Vec::new(), None)) };
}

fn charge(state: &mut (Vec<usize>, Option<Instant>), now: Instant) {
    if let Some(since) = state.1 {
        let part = state.0.last().copied().unwrap_or(0);
        TOTALS[part].fetch_add((now - since).as_nanos() as u64, Ordering::Relaxed);
    }
    state.1 = Some(now);
}

/// Starts (or stops) counting on this thread, and clears the totals.
pub fn counting(on: bool) {
    ON.with(|c| c.set(on));
    STATE.with(|s| *s.borrow_mut() = (Vec::new(), on.then(Instant::now)));
    if on {
        clear();
    }
}

/// Counts on this thread too, for a worker that draws frames alongside the
/// one that started counting; the totals are shared and are not cleared.
pub fn join() {
    ON.with(|c| c.set(true));
    STATE.with(|s| *s.borrow_mut() = (Vec::new(), Some(Instant::now())));
}

/// Stops the clock on this thread while it waits for work: waiting is nobody's
/// cost.
pub fn pause() {
    if ON.with(|c| c.get()) {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            charge(&mut s, Instant::now());
            s.1 = None;
        });
    }
}

pub fn resume() {
    if ON.with(|c| c.get()) {
        STATE.with(|s| s.borrow_mut().1 = Some(Instant::now()));
    }
}

/// Forgets what was counted: the first frames pay for the graphics card's
/// warm-up, and would say nothing about the frames that follow.
pub fn clear() {
    for t in &TOTALS {
        t.store(0, Ordering::Relaxed);
    }
    PASSES.store(0, Ordering::Relaxed);
}

/// One effect pass was queued.
pub fn count_passes(n: usize) {
    if ON.with(|c| c.get()) {
        PASSES.fetch_add(n as u64, Ordering::Relaxed);
    }
}

pub fn profile() -> Profile {
    let mut out = Profile::default();
    for (o, t) in out.seconds.iter_mut().zip(&TOTALS) {
        *o = t.load(Ordering::Relaxed) as f64 / 1e9;
    }
    out.passes = PASSES.load(Ordering::Relaxed);
    out
}

/// Drop it to end the stretch.
pub struct Span(bool);

pub fn span(part: Part) -> Span {
    if !ON.with(|c| c.get()) {
        return Span(false);
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        charge(&mut s, Instant::now());
        s.0.push(part as usize);
    });
    Span(true)
}

impl Drop for Span {
    fn drop(&mut self) {
        if self.0 {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                charge(&mut s, Instant::now());
                s.0.pop();
            });
        }
    }
}

/// "readback 41% · upload 22% · photos 18%", biggest first, small ones left out.
pub fn describe(profile: &Profile) -> String {
    let total: f64 = profile.seconds.iter().sum();
    if total <= 0.0 {
        return String::new();
    }
    let mut order: Vec<usize> = (0..PARTS).collect();
    order.sort_by(|a, b| profile.seconds[*b].total_cmp(&profile.seconds[*a]));
    order
        .into_iter()
        .filter(|i| profile.seconds[*i] / total >= 0.03)
        .map(|i| format!("{} {:.0}%", NAMES[i], profile.seconds[i] / total * 100.0))
        .collect::<Vec<_>>()
        .join("  ·  ")
}

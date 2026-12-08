//! Decides which sample is heard when. Pure logic: no device, no clock, so it
//! can be tested to the sample.
//!
//! Resampling note: the plan names `rubato`, but its fixed-chunk API makes the
//! number of consumed source frames (which drift accounting needs exactly) and
//! the filter delay awkward. A 4-point Catmull-Rom interpolator with a
//! per-block step gives exact bookkeeping, no allocation, and is plenty for
//! the +-0.5% and 44.1 -> 48 kHz conversions we do.

use super::source::PcmSource;

/// Beyond this the source is jumped (dropped frames or inserted silence).
pub const HARD_CORRECT_MS: f64 = 200.0;
/// Within this the source is left alone.
pub const SOFT_DEADBAND_MS: f64 = 3.0;
/// The most the playback speed is bent to chase the clock.
pub const MAX_RATIO_ADJUST: f64 = 0.005;

/// Speed adjustment per millisecond of drift; saturates at 5 ms. With the
/// cap that is up to 5 ms of drift removed per second, so 50 ms takes ~10 s.
const SOFT_GAIN_PER_MS: f64 = 0.001;
/// Drift readings jitter with callback scheduling; the speed control follows a
/// low-passed value (the hard thresholds use the raw one).
const DRIFT_FILTER_TAU_S: f64 = 0.1;
/// Highest supported `source rate / output rate`.
const MAX_STEP: usize = 4;
const FINISHED_KEEP: usize = 8;

/// A source and the local time at which its frame 0 must be heard.
pub struct Scheduled {
    pub id: u64,
    pub source: Box<dyn PcmSource>,
    pub start_ns: i64,
}

#[derive(Clone, Debug, Default)]
pub struct MixerStats {
    pub playing_id: Option<u64>,
    /// Positive: the audio is ahead of where it should be.
    pub drift_ms: f64,
    /// Playback speed relative to nominal (1.0 = no correction).
    pub ratio: f64,
    pub hard_corrections: u64,
    pub underrun_frames: u64,
    /// The last 8 sources that ended or were replaced.
    pub finished_ids: Vec<u64>,
}

struct Active {
    id: u64,
    source: Box<dyn PcmSource>,
    start_ns: i64,
    src_rate: u32,
    /// Stereo frames `buf_first .. buf_first + buf_len` of the source.
    buf: Vec<f32>,
    buf_first: i64,
    buf_len: usize,
    /// Frames taken from the source so far.
    src_read: i64,
    eof: bool,
    started: bool,
    /// Source frame (fractional) of the next output frame.
    pos: f64,
    pending_silence: usize,
    drift_f: f64,
    engaged: bool,
    ratio: f64,
    reported_finished: bool,
    /// Set by an underrun: once data flows again, catch up at once instead of
    /// crawling back at 0.5%.
    resync: bool,
}

impl Active {
    fn new(s: Scheduled, buf: Vec<f32>) -> Active {
        Active {
            id: s.id,
            src_rate: s.source.sample_rate(),
            source: s.source,
            start_ns: s.start_ns,
            buf,
            buf_first: 0,
            buf_len: 0,
            src_read: 0,
            eof: false,
            started: false,
            pos: 0.0,
            pending_silence: 0,
            drift_f: 0.0,
            engaged: false,
            ratio: 1.0,
            reported_finished: false,
            resync: false,
        }
    }

    /// Makes frames up to `need_end` (exclusive) available, discarding what is
    /// before `first_keep`. Takes whatever the source has; never blocks.
    fn ensure(&mut self, first_keep: i64, need_end: i64) {
        let cap = (self.buf.len() / 2) as i64;
        loop {
            // Drop frames nobody needs any more.
            let have_end = self.buf_first + self.buf_len as i64;
            if first_keep > self.buf_first {
                let drop = (first_keep.min(have_end) - self.buf_first) as usize;
                if drop > 0 {
                    self.buf.copy_within(drop * 2..self.buf_len * 2, 0);
                    self.buf_len -= drop;
                    self.buf_first += drop as i64;
                }
            }
            if self.src_read >= need_end || self.eof {
                return;
            }
            let space = cap - self.buf_len as i64;
            if space <= 0 {
                return;
            }
            let want = space.min(need_end - self.src_read) as usize;
            let start = self.buf_len * 2;
            let n = self.source.read(&mut self.buf[start..start + want * 2]);
            if n == 0 {
                if self.source.finished() {
                    self.eof = true;
                }
                return;
            }
            self.buf_len += n;
            self.src_read += n as i64;
        }
    }

    fn frame(&self, j: i64) -> [f32; 2] {
        if j < self.buf_first || j >= self.buf_first + self.buf_len as i64 {
            return [0.0; 2];
        }
        let k = (j - self.buf_first) as usize * 2;
        [self.buf[k], self.buf[k + 1]]
    }
}

fn catmull_rom(p0: f32, p1: f32, p2: f32, p3: f32, f: f32) -> f32 {
    p1 + 0.5
        * f
        * (p2 - p0 + f * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + f * (3.0 * (p1 - p2) + p3 - p0)))
}

/// Renders `out` (interleaved stereo, already zeroed) for one source, whose
/// first frame is heard at `t_ns`.
fn render_active(
    a: &mut Active,
    out: &mut [f32],
    t_ns: i64,
    out_rate: u32,
    stats: &mut MixerStats,
) {
    let n = out.len() / 2;
    if n == 0 {
        return;
    }
    let npf = 1e9 / out_rate as f64;
    let at = |frame: usize| t_ns + (frame as f64 * npf) as i64;
    let mut o = 0usize;

    if !a.started {
        let delta = a.start_ns - t_ns;
        if delta as f64 > npf / 2.0 {
            let lead = (delta as f64 / npf).round() as usize;
            if lead >= n {
                return; // still waiting for the start; silence
            }
            o = lead;
        } else {
            // Late (or exactly on time): skip into the source.
            a.pos = ((-delta).max(0) as f64 * a.src_rate as f64 / 1e9).round();
        }
        a.started = true;
        a.drift_f = 0.0;
    }

    // Is data flowing right now? (Looking ahead at the nominal speed.)
    let nominal = a.src_rate as f64 / out_rate as f64;
    let probe_end = (a.pos + (n - o) as f64 * nominal).ceil() as i64 + 3;
    a.ensure((a.pos.floor() as i64 - 1).max(0), probe_end);
    let data_ok = a.eof || a.src_read >= probe_end;

    // Is the source where the clock says it should be?
    if a.pending_silence == 0 {
        let elapsed_ms = (at(o) - a.start_ns) as f64 / 1e6;
        let drift = a.pos / a.src_rate as f64 * 1e3 - elapsed_ms;
        stats.drift_ms = drift;
        let resync = a.resync && data_ok && drift < -SOFT_DEADBAND_MS;
        if drift.abs() > HARD_CORRECT_MS || resync {
            stats.hard_corrections += 1;
            a.drift_f = 0.0;
            a.engaged = false;
            a.resync = false;
            if drift > 0.0 {
                a.pending_silence = (drift * out_rate as f64 / 1e3).round() as usize;
            } else {
                a.pos += (-drift * a.src_rate as f64 / 1e3).round();
            }
        } else {
            let dt = (n - o) as f64 / out_rate as f64;
            a.drift_f += (1.0 - (-dt / DRIFT_FILTER_TAU_S).exp()) * (drift - a.drift_f);
            if a.engaged {
                if a.drift_f.abs() < SOFT_DEADBAND_MS / 2.0 {
                    a.engaged = false;
                }
            } else if a.drift_f.abs() > SOFT_DEADBAND_MS {
                a.engaged = true;
            }
        }
    }
    if a.pending_silence > 0 {
        let s = a.pending_silence.min(n - o);
        a.pending_silence -= s;
        o += s;
        if o >= n {
            return;
        }
    }

    // Speed: slow down when ahead, speed up when behind.
    let adj = if a.engaged {
        (SOFT_GAIN_PER_MS * a.drift_f).clamp(-MAX_RATIO_ADJUST, MAX_RATIO_ADJUST)
    } else {
        0.0
    };
    let step = nominal * (1.0 - adj);
    a.ratio = 1.0 - adj;
    if a.src_rate == out_rate && adj == 0.0 {
        a.pos = a.pos.round(); // exact 1:1 copy
    }

    let cnt = n - o;
    let first = a.pos.floor() as i64;
    let last = (a.pos + (cnt - 1) as f64 * step).floor() as i64;
    a.ensure((first - 1).max(0), last + 3);

    let mut made = 0usize;
    let mut underrun = false;
    for k in 0..cnt {
        let x = a.pos + k as f64 * step;
        let i = x.floor() as i64;
        let f = (x - i as f64) as f32;
        let need = if f == 0.0 { i } else { i + 2 };
        if need >= a.src_read && !a.eof {
            underrun = true;
            break;
        }
        let dst = (o + k) * 2;
        if f == 0.0 {
            let p = a.frame(i);
            out[dst] = p[0];
            out[dst + 1] = p[1];
        } else {
            let (p0, p1, p2, p3) = (a.frame(i - 1), a.frame(i), a.frame(i + 1), a.frame(i + 2));
            out[dst] = catmull_rom(p0[0], p1[0], p2[0], p3[0], f);
            out[dst + 1] = catmull_rom(p0[1], p1[1], p2[1], p3[1], f);
        }
        made += 1;
    }
    a.pos += made as f64 * step;
    if underrun {
        stats.underrun_frames += (cnt - made) as u64;
        a.resync = true;
    } else if data_ok {
        a.resync = false;
    }
    if a.eof && a.pos >= a.src_read as f64 {
        a.reported_finished = true;
    }
}

pub struct Mixer {
    out_rate: u32,
    max_block: usize,
    volume: f32,
    current: Option<Active>,
    next: Option<Active>,
    /// Spare source buffers, so nothing is allocated while rendering.
    pool: Vec<Vec<f32>>,
    /// Where finished sources go to be dropped off the audio thread.
    graveyard: Option<rtrb::Producer<Box<dyn PcmSource>>>,
    stats: MixerStats,
}

impl Mixer {
    /// `max_block_frames` is the largest chunk rendered in one go (bigger
    /// `render` calls are split).
    pub fn new(out_rate: u32, max_block_frames: usize) -> Mixer {
        let cap = (max_block_frames * MAX_STEP + 16) * 2;
        let mut stats = MixerStats {
            ratio: 1.0,
            ..MixerStats::default()
        };
        stats.finished_ids.reserve(FINISHED_KEEP + 1);
        Mixer {
            out_rate,
            max_block: max_block_frames.max(1),
            volume: 1.0,
            current: None,
            next: None,
            pool: (0..3).map(|_| vec![0.0; cap]).collect(),
            graveyard: None,
            stats,
        }
    }

    pub fn set_graveyard(&mut self, g: rtrb::Producer<Box<dyn PcmSource>>) {
        self.graveyard = Some(g);
    }

    fn activate(&mut self, s: Scheduled) -> Option<Active> {
        let rate = s.source.sample_rate();
        if rate == 0 || rate as usize > self.out_rate as usize * MAX_STEP {
            self.retire_source(s.source);
            return None;
        }
        let cap = (self.max_block * MAX_STEP + 16) * 2;
        let buf = self.pool.pop().unwrap_or_else(|| vec![0.0; cap]);
        Some(Active::new(s, buf))
    }

    fn retire_source(&mut self, source: Box<dyn PcmSource>) {
        match &mut self.graveyard {
            Some(g) => {
                // If the queue is full the source is dropped here after all.
                let _ = g.push(source);
            }
            None => drop(source),
        }
    }

    fn retire(&mut self, a: Active, note_finished: bool) {
        if note_finished {
            self.note_finished(a.id);
        }
        self.pool.push(a.buf);
        self.retire_source(a.source);
    }

    fn note_finished(&mut self, id: u64) {
        if self.stats.finished_ids.contains(&id) {
            return;
        }
        if self.stats.finished_ids.len() >= FINISHED_KEEP {
            self.stats.finished_ids.remove(0);
        }
        self.stats.finished_ids.push(id);
    }

    /// Replaces the playing source (and forgets the queued next one).
    pub fn set_current(&mut self, s: Scheduled) {
        if let Some(old) = self.current.take() {
            self.retire(old, false);
        }
        if let Some(old) = self.next.take() {
            self.retire(old, false);
        }
        self.current = self.activate(s);
        self.stats.playing_id = self.current.as_ref().map(|a| a.id);
    }

    /// Starts at its own `start_ns` whether or not the current one is done.
    pub fn set_next(&mut self, s: Scheduled) {
        if let Some(old) = self.next.take() {
            self.retire(old, false);
        }
        self.next = self.activate(s);
    }

    pub fn clear_next(&mut self) {
        if let Some(old) = self.next.take() {
            self.retire(old, false);
        }
    }

    pub fn clear(&mut self) {
        if let Some(old) = self.current.take() {
            self.retire(old, false);
        }
        if let Some(old) = self.next.take() {
            self.retire(old, false);
        }
        self.stats.playing_id = None;
        self.stats.ratio = 1.0;
        self.stats.drift_ms = 0.0;
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
    }

    pub fn stats(&self) -> &MixerStats {
        &self.stats
    }

    /// Fills `out` (interleaved stereo); `play_ns` is when its first frame
    /// will be heard.
    pub fn render(&mut self, out: &mut [f32], play_ns: i64) {
        out.fill(0.0);
        let npf = 1e9 / self.out_rate as f64;
        let total = out.len() / 2;
        let mut done = 0;
        while done < total {
            let n = self.max_block.min(total - done);
            let t = play_ns + (done as f64 * npf) as i64;
            self.render_chunk(&mut out[done * 2..(done + n) * 2], t);
            done += n;
        }
        if self.volume != 1.0 {
            for s in out.iter_mut() {
                *s *= self.volume;
            }
        }
        self.stats.playing_id = self.current.as_ref().map(|a| a.id);
        if let Some(a) = &self.current {
            self.stats.ratio = a.ratio;
        }
        if let Some(id) = self
            .current
            .as_ref()
            .filter(|a| a.reported_finished)
            .map(|a| a.id)
        {
            self.note_finished(id);
        }
    }

    fn render_chunk(&mut self, out: &mut [f32], t0: i64) {
        let n = out.len() / 2;
        let npf = 1e9 / self.out_rate as f64;
        let mut from = 0usize;
        if let Some(next) = &self.next {
            let delta = next.start_ns - t0;
            let b = if delta as f64 <= npf / 2.0 {
                0
            } else {
                (delta as f64 / npf).round() as usize
            };
            if b < n {
                if let (true, Some(cur)) = (b > 0, &mut self.current) {
                    render_active(cur, &mut out[..b * 2], t0, self.out_rate, &mut self.stats);
                }
                if let Some(old) = self.current.take() {
                    self.retire(old, true);
                }
                self.current = self.next.take();
                from = b;
            }
        }
        if let Some(cur) = &mut self.current {
            let t = t0 + (from as f64 * npf) as i64;
            render_active(cur, &mut out[from * 2..], t, self.out_rate, &mut self.stats);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    const OUT_RATE: u32 = 48000;
    const BLOCK: usize = 480;
    const MS: i64 = 1_000_000;

    /// Frame `i` has both samples equal to `base + i`.
    struct CounterSource {
        rate: u32,
        base: f32,
        pos: usize,
        len: Option<usize>,
        ready: Arc<AtomicBool>,
    }

    impl CounterSource {
        fn new(rate: u32, base: f32, len: Option<usize>) -> (Self, Arc<AtomicBool>) {
            let ready = Arc::new(AtomicBool::new(true));
            (
                CounterSource {
                    rate,
                    base,
                    pos: 0,
                    len,
                    ready: ready.clone(),
                },
                ready,
            )
        }
    }

    impl PcmSource for CounterSource {
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn read(&mut self, out: &mut [f32]) -> usize {
            if !self.ready.load(Ordering::SeqCst) {
                return 0;
            }
            let mut n = out.len() / 2;
            if let Some(len) = self.len {
                n = n.min(len - self.pos);
            }
            for i in 0..n {
                let v = self.base + (self.pos + i) as f32;
                out[2 * i] = v;
                out[2 * i + 1] = v;
            }
            self.pos += n;
            n
        }
        fn finished(&self) -> bool {
            self.len.is_some_and(|l| self.pos >= l)
        }
    }

    fn sched(id: u64, src: CounterSource, start_ns: i64) -> Scheduled {
        Scheduled {
            id,
            source: Box::new(src),
            start_ns,
        }
    }

    fn block_ns(frames: usize) -> i64 {
        (frames as f64 * 1e9 / OUT_RATE as f64) as i64
    }

    /// Renders `blocks` blocks back to back from `t0`; returns the left channel.
    fn run(m: &mut Mixer, t0: i64, blocks: usize) -> Vec<f32> {
        let mut all = Vec::new();
        let mut buf = vec![0.0f32; BLOCK * 2];
        for k in 0..blocks {
            m.render(&mut buf, t0 + k as i64 * 10 * MS);
            all.extend(buf.chunks(2).map(|f| f[0]));
        }
        all
    }

    #[test]
    fn silence_before_start_then_exact_first_frame() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (src, _) = CounterSource::new(OUT_RATE, 0.0, None);
        let start = 10 * MS + block_ns(5);
        m.set_current(sched(1, src, start));
        let out = run(&mut m, 0, 3);
        assert!(out[..485].iter().all(|&v| v == 0.0));
        assert_eq!(out[485], 0.0); // source frame 0
        assert_eq!(out[486], 1.0);
        assert_eq!(out[487], 2.0);
        assert_eq!(m.stats().playing_id, Some(1));
    }

    #[test]
    fn late_start_skips_ahead() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (src, _) = CounterSource::new(OUT_RATE, 0.0, None);
        let play = 5_000 * MS;
        m.set_current(sched(1, src, play - 1_000 * MS));
        let out = run(&mut m, play, 2);
        assert_eq!(out[0], 48000.0);
        assert_eq!(out[1], 48001.0);
        assert_eq!(m.stats().hard_corrections, 0);
    }

    #[test]
    fn next_starts_at_its_time_even_if_current_longer() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (cur, _) = CounterSource::new(OUT_RATE, 1.0, Some(96_000));
        let (next, _) = CounterSource::new(OUT_RATE, -1.0e6, None);
        m.set_current(sched(1, cur, 0));
        m.set_next(sched(2, next, 1_000 * MS));
        let out = run(&mut m, 0, 150);
        assert_eq!(out[47_999], 1.0 + 47_999.0);
        assert_eq!(out[48_000], -1.0e6);
        assert_eq!(out[48_001], -1.0e6 + 1.0);
        assert_eq!(m.stats().finished_ids, vec![1]);
        assert_eq!(m.stats().playing_id, Some(2));
    }

    #[test]
    fn gap_is_silence_when_current_shorter() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (cur, _) = CounterSource::new(OUT_RATE, 1.0, Some(24_000));
        let (next, _) = CounterSource::new(OUT_RATE, 1.0, None);
        m.set_current(sched(1, cur, 0));
        m.set_next(sched(2, next, 1_000 * MS));
        let out = run(&mut m, 0, 110);
        assert_eq!(out[23_999], 24_000.0);
        assert!(out[24_000..48_000].iter().all(|&v| v == 0.0));
        assert_eq!(out[48_000], 1.0);
        assert_eq!(
            m.stats().underrun_frames,
            0,
            "a finished source is not an underrun"
        );
    }

    #[test]
    fn cleared_next_never_starts() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (cur, _) = CounterSource::new(OUT_RATE, 1.0, Some(24_000));
        let (next, _) = CounterSource::new(OUT_RATE, 1.0, None);
        m.set_current(sched(1, cur, 0));
        m.set_next(sched(2, next, 1_000 * MS));
        m.clear_next();
        let out = run(&mut m, 0, 110);
        assert!(out[24_000..].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn underrun_then_hard_catch_up() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (src, ready) = CounterSource::new(OUT_RATE, 0.0, None);
        m.set_current(sched(1, src, 0));
        run(&mut m, 0, 10); // 100 ms fine
        ready.store(false, Ordering::SeqCst);
        run(&mut m, 100 * MS, 30); // 300 ms of nothing
        assert!(m.stats().underrun_frames > 0);
        ready.store(true, Ordering::SeqCst);
        run(&mut m, 400 * MS, 1);
        run(&mut m, 410 * MS, 10);
        assert!(m.stats().hard_corrections >= 1);
        assert!(
            m.stats().drift_ms.abs() < 5.0,
            "drift {}",
            m.stats().drift_ms
        );
    }

    #[test]
    fn soft_drift_converges_without_hard_jump() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (src, _) = CounterSource::new(44_100, 0.0, None);
        m.set_current(sched(1, src, 0));
        run(&mut m, 0, 1);
        // From now on the clock claims it is 50 ms earlier than the source
        // thinks: the source is 50 ms ahead.
        run(&mut m, 10 * MS - 50 * MS, 1);
        assert!(
            (m.stats().drift_ms - 50.0).abs() < 1.0,
            "drift {}",
            m.stats().drift_ms
        );
        run(&mut m, 20 * MS - 50 * MS, 1500); // 15 s
        assert!(
            m.stats().drift_ms.abs() < 3.0,
            "drift {}",
            m.stats().drift_ms
        );
        assert_eq!(m.stats().hard_corrections, 0);
        assert!(m.stats().ratio != 0.0);
    }

    #[test]
    fn volume_scales() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (src, _) = CounterSource::new(OUT_RATE, 2.0, None);
        m.set_current(sched(1, src, 0));
        m.set_volume(0.5);
        let out = run(&mut m, 0, 1);
        assert_eq!(out[0], 1.0);
        assert_eq!(out[10], 6.0);
    }

    #[test]
    fn resampled_output_has_the_right_pitch_and_length() {
        // A 44.1 kHz ramp played at 48 kHz must still be a ramp of slope 44.1/48.
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (src, _) = CounterSource::new(44_100, 0.0, None);
        m.set_current(sched(1, src, 0));
        let out = run(&mut m, 0, 5);
        for (k, &got) in out.iter().enumerate().take(1000).skip(100) {
            let expect = k as f32 * 44_100.0 / 48_000.0;
            assert!((got - expect).abs() < 0.01, "k={k} {} vs {}", got, expect);
        }
    }

    #[test]
    fn clear_stops_everything() {
        let mut m = Mixer::new(OUT_RATE, BLOCK);
        let (src, _) = CounterSource::new(OUT_RATE, 1.0, None);
        m.set_current(sched(1, src, 0));
        m.clear();
        let out = run(&mut m, 0, 1);
        assert!(out.iter().all(|&v| v == 0.0));
        assert_eq!(m.stats().playing_id, None);
    }
}

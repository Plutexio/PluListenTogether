/// A stream of decoded audio.
pub trait PcmSource: Send {
    fn sample_rate(&self) -> u32;
    /// Interleaved stereo f32. Returns frames written. Fewer than asked
    /// means "not ready yet" unless `finished()` is true.
    fn read(&mut self, out: &mut [f32]) -> usize;
    fn finished(&self) -> bool;
}

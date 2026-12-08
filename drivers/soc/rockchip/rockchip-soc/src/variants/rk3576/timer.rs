use crate::Mmio;

/// RK3576 TIMER_NS_0-CH0 register block (TRM 14.4.2).
pub const LOAD_COUNT0: u32 = 0x00;
pub const LOAD_COUNT1: u32 = 0x04;
pub const CURR_VALUE0: u32 = 0x08;
pub const CURR_VALUE1: u32 = 0x0c;
pub const CONTROL: u32 = 0x10;
pub const INT_STATUS: u32 = 0x18;
pub const REVISION: u32 = 0x1c;

/// TRM 14.4.3 `CONTROL` bits.
pub const CONTROL_ENABLE: u32 = 1 << 0;
pub const CONTROL_MODE_USER: u32 = 1 << 1;
pub const CONTROL_INT_EN: u32 = 1 << 2;
pub const CONTROL_COUNT_DOWN: u32 = 1 << 3;

pub type TimerResult<T> = Result<T, TimerError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerError {
    /// A requested one-shot delta is zero or does not fit in 32 bits.
    InvalidDelta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerMode {
    FreeRun,
    OneShot,
    Stopped,
}

/// Extends the 32-bit down-counter into a monotonic 64-bit tick count.
///
/// The BSP path (`timer-rockchip.c`) only reads `CURR_VALUE0`; the delta of
/// two samples is `last - current` modulo 2^32. A wrap from 0 to
/// `0xFFFF_FFFF` therefore adds one tick.
///
/// Consecutive samples must be closer than one full 32-bit wrap for the total
/// to match real elapsed ticks; a single 32-bit read cannot observe how many
/// wraps happened while it was not sampled.
#[derive(Clone, Copy, Debug, Default)]
pub struct DownCounter {
    last: u32,
    total: u64,
}

impl DownCounter {
    pub const fn new() -> Self {
        Self { last: 0, total: 0 }
    }

    /// Rebases the extension at `current` and clears the accumulated ticks.
    pub fn reset(&mut self, current: u32) {
        self.last = current;
        self.total = 0;
    }

    /// Adds the ticks elapsed since the previous sample and returns the total.
    pub fn sample(&mut self, current: u32) -> u64 {
        self.total = self
            .total
            .wrapping_add(u64::from(self.last.wrapping_sub(current)));
        self.last = current;
        self.total
    }

    pub const fn total(&self) -> u64 {
        self.total
    }
}

/// Free-running/one-shot access to one RK3576 timer channel.
///
/// Sampling mutates the wrap-extension state, so callers serialize access
/// (the driver holds the provider lock).
pub struct Rk3576Timer {
    base: Mmio,
    hz: u64,
    counter: DownCounter,
    mode: TimerMode,
}

impl Rk3576Timer {
    pub fn new(base: Mmio, hz: u64) -> Self {
        Self {
            base,
            hz,
            counter: DownCounter::new(),
            mode: TimerMode::Stopped,
        }
    }

    pub const fn tick_hz(&self) -> u64 {
        self.hz
    }

    pub const fn mode(&self) -> TimerMode {
        self.mode
    }

    pub fn revision(&self) -> u32 {
        self.read(REVISION)
    }

    pub fn read_current(&self) -> u32 {
        self.read(CURR_VALUE0)
    }

    /// Samples the running counter and returns the monotonic tick total.
    ///
    /// The delta is exact only when the previous sample was taken less than
    /// one wrap period ago (about 42.9 s at 100 MHz, 179 s at 24 MHz).
    pub fn read_monotonic(&mut self) -> u64 {
        let current = self.read_current();
        self.counter.sample(current)
    }

    /// Starts the free-running down-counter used as the monotonic time base.
    ///
    /// The monotonic total starts at zero but remains accurate only if it is
    /// sampled more often than once per 32-bit wrap.
    pub fn start_free_run(&mut self) {
        self.write(LOAD_COUNT0, u32::MAX);
        self.write(LOAD_COUNT1, 0);
        self.write(CONTROL, CONTROL_ENABLE | CONTROL_COUNT_DOWN);
        self.counter.reset(self.read_current());
        self.mode = TimerMode::FreeRun;
    }

    /// Programs a single user-defined down-count event.
    ///
    /// `delta` is expressed in timer ticks. The counter does not reload after
    /// expiry, so the channel stays in [`TimerMode::OneShot`] until stopped or
    /// restored.
    pub fn program_oneshot(&mut self, delta: u32) -> TimerResult<()> {
        if delta == 0 {
            return Err(TimerError::InvalidDelta);
        }
        self.write(CONTROL, 0);
        self.write(LOAD_COUNT0, delta);
        self.write(LOAD_COUNT1, 0);
        self.write(INT_STATUS, 1);
        self.write(
            CONTROL,
            CONTROL_ENABLE | CONTROL_MODE_USER | CONTROL_INT_EN | CONTROL_COUNT_DOWN,
        );
        self.mode = TimerMode::OneShot;
        Ok(())
    }

    pub fn pending(&self) -> bool {
        self.read(INT_STATUS) & 1 != 0
    }

    pub fn clear_pending(&mut self) {
        self.write(INT_STATUS, 1);
    }

    pub fn stop(&mut self) {
        self.write(CONTROL, 0);
        self.mode = TimerMode::Stopped;
    }

    /// Stops the current event and returns to free-running monotonic mode.
    pub fn restore_free_run(&mut self) {
        self.start_free_run();
    }

    /// Converts a microsecond delay into ticks for a `hz` timer.
    ///
    /// Rejects zero and values that do not fit the 32-bit load register.
    pub fn ticks_for_us(us: u64, hz: u64) -> TimerResult<u32> {
        if us == 0 || hz == 0 {
            return Err(TimerError::InvalidDelta);
        }
        let ticks = u128::from(us) * u128::from(hz) / 1_000_000;
        if ticks == 0 || ticks > u128::from(u32::MAX) {
            return Err(TimerError::InvalidDelta);
        }
        Ok(ticks as u32)
    }

    fn reg(&self, offset: u32) -> *mut u32 {
        (self.base.as_ptr() as usize + offset as usize) as *mut u32
    }

    fn read(&self, offset: u32) -> u32 {
        // SAFETY: `base` is the mapped CH0 register block and every offset is
        // one of the 32-bit registers declared above.
        unsafe { core::ptr::read_volatile(self.reg(offset)) }
    }

    fn write(&mut self, offset: u32, value: u32) {
        // SAFETY: `base` is the mapped CH0 register block and every offset is
        // one of the 32-bit registers declared above.
        unsafe { core::ptr::write_volatile(self.reg(offset), value) }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use core::ptr::NonNull;

    use super::*;

    const REGISTER_WORDS: usize = 0x20 / 4;

    fn register_offset(offset: u32) -> usize {
        offset as usize / 4
    }

    fn new_timer(registers: &mut [u32]) -> Rk3576Timer {
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        Rk3576Timer::new(base, 100_000_000)
    }

    /// Updates a register with a volatile store so it stays ordered with the
    /// timer's volatile reads.
    fn poke(registers: &mut [u32], offset: u32, value: u32) {
        // SAFETY: `register_offset` is in bounds for the test buffer.
        unsafe {
            core::ptr::write_volatile(
                registers.as_mut_ptr().add(register_offset(offset)),
                value,
            )
        };
    }

    #[test]
    fn down_counter_extends_wraps_monotonically() {
        let mut counter = DownCounter::new();

        counter.reset(0);
        assert_eq!(counter.sample(0xFFFF_FFFF), 1);
        assert_eq!(counter.sample(0), 0x1_0000_0000);
        assert_eq!(counter.sample(0xFFFF_FFFF), 0x1_0000_0001);

        counter.reset(0xFFFF_FFF0);
        assert_eq!(counter.sample(0xFFFF_FFE0), 16);
        assert_eq!(counter.sample(0xFFFF_FFD0), 32);

        counter.reset(0x10);
        assert_eq!(counter.sample(0xFFFF_FFFF), 17);
    }

    #[test]
    fn down_counter_reset_clears_total() {
        let mut counter = DownCounter::new();
        counter.reset(100);
        assert_eq!(counter.sample(90), 10);
        counter.reset(90);
        assert_eq!(counter.total(), 0);
        assert_eq!(counter.sample(80), 10);
    }

    #[test]
    fn free_run_programs_full_range_down_counter() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let mut timer = new_timer(&mut registers);

        timer.start_free_run();

        assert_eq!(registers[register_offset(LOAD_COUNT0)], u32::MAX);
        assert_eq!(registers[register_offset(LOAD_COUNT1)], 0);
        assert_eq!(
            registers[register_offset(CONTROL)],
            CONTROL_ENABLE | CONTROL_COUNT_DOWN
        );
        assert_eq!(timer.mode(), TimerMode::FreeRun);
    }

    #[test]
    fn read_monotonic_advances_with_register_value() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        registers[register_offset(CURR_VALUE0)] = 1000;
        let mut timer = new_timer(&mut registers);

        timer.start_free_run();
        assert_eq!(timer.read_monotonic(), 0);

        poke(&mut registers, CURR_VALUE0, 900);
        assert_eq!(timer.read_monotonic(), 100);

        poke(&mut registers, CURR_VALUE0, 800);
        assert_eq!(timer.read_monotonic(), 200);
    }

    #[test]
    fn oneshot_programs_user_defined_down_count() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let mut timer = new_timer(&mut registers);

        timer.program_oneshot(50_000).unwrap();

        assert_eq!(registers[register_offset(LOAD_COUNT0)], 50_000);
        assert_eq!(registers[register_offset(LOAD_COUNT1)], 0);
        assert_eq!(registers[register_offset(INT_STATUS)], 1);
        assert_eq!(
            registers[register_offset(CONTROL)],
            CONTROL_ENABLE
                | CONTROL_MODE_USER
                | CONTROL_INT_EN
                | CONTROL_COUNT_DOWN
        );
        assert_eq!(timer.mode(), TimerMode::OneShot);
    }

    #[test]
    fn oneshot_rejects_zero_delta_without_touching_registers() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let mut timer = new_timer(&mut registers);

        assert_eq!(timer.program_oneshot(0), Err(TimerError::InvalidDelta));
        assert!(registers.iter().all(|value| *value == 0));
        assert_eq!(timer.mode(), TimerMode::Stopped);
    }

    #[test]
    fn pending_and_stop_use_expected_registers() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let mut timer = new_timer(&mut registers);

        registers[register_offset(INT_STATUS)] = 1;
        assert!(timer.pending());

        poke(&mut registers, INT_STATUS, 0);
        assert!(!timer.pending());

        timer.clear_pending();
        assert_eq!(registers[register_offset(INT_STATUS)], 1);

        timer.stop();
        assert_eq!(registers[register_offset(CONTROL)], 0);
        assert_eq!(timer.mode(), TimerMode::Stopped);
    }

    #[test]
    fn ticks_for_us_converts_and_rejects_out_of_range() {
        assert_eq!(
            Rk3576Timer::ticks_for_us(1_000, 100_000_000),
            Ok(100_000)
        );
        assert_eq!(Rk3576Timer::ticks_for_us(1_000, 24_000_000), Ok(24_000));
        assert_eq!(
            Rk3576Timer::ticks_for_us(0, 100_000_000),
            Err(TimerError::InvalidDelta)
        );
        assert_eq!(
            Rk3576Timer::ticks_for_us(1, 0),
            Err(TimerError::InvalidDelta)
        );
        assert_eq!(
            Rk3576Timer::ticks_for_us(100_000_000, 100_000_000),
            Err(TimerError::InvalidDelta)
        );
    }
}
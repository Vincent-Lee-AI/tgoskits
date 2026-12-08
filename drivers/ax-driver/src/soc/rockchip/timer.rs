// Copyright 2025 The Axvisor Team
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#[cfg(feature = "rk3576-test")]
use ax_sync::RawSpinLock;
#[cfg(feature = "rk3576-test")]
use core::sync::atomic::{AtomicUsize, Ordering};
use log::info;
use rdrive::{probe::OnProbeError, register::ProbeFdt};
use rockchip_soc::Rk3576Timer;
#[cfg(feature = "rk3576-test")]
use rockchip_soc::rk3576::timer::INT_STATUS;
#[cfg(feature = "rk3576-test")]
use rockchip_soc::{TimerError, TimerMode};

use crate::mmio::iomap;

/// `CLK_TIMER0_ROOT` (gate 17/5) is the parent of the DT-provided
/// `CLK_TIMER0` (176). Linux propagates enables to parents; the Starry CRU
/// model does not, so the root gate is enabled explicitly.
const CLK_TIMER0_ROOT: usize = 175;
const CRU_CLOCK_NAME: &str = "rk3576-cru-clock";

/// CH0 base mapped by the probe, used for lock-free IRQ acknowledgement.
#[cfg(feature = "rk3576-test")]
static TIMER_IRQ_BASE: AtomicUsize = AtomicUsize::new(0);

crate::model_register!(
    name: "Rockchip RK3576 Timer",
    level: ProbeLevel::PostKernel,
    priority: ProbePriority::TIMER,
    probe_kinds: &[
        ProbeKind::Fdt {
            compatibles: &["rockchip,rk3576-timer"],
            on_probe: probe
        }
    ],
);

fn probe(probe: ProbeFdt<'_>) -> Result<(), OnProbeError> {
    let (info, plat_dev) = probe.into_parts();
    let base_reg = info.node.regs().into_iter().next().ok_or_else(|| {
        OnProbeError::other(alloc::format!("[{}] has no reg", info.node.name()))
    })?;

    let pclk = info.find_clock_line_by_name("pclk")?.ok_or_else(|| {
        OnProbeError::other(alloc::format!(
            "[{}] clock-names has no pclk entry",
            info.node.name()
        ))
    })?;
    let timer_clk = info.find_clock_line_by_name("timer")?.ok_or_else(|| {
        OnProbeError::other(alloc::format!(
            "[{}] clock-names has no timer entry",
            info.node.name()
        ))
    })?;

    pclk.enable()?;
    enable_cru_clock(CLK_TIMER0_ROOT)?;
    timer_clk.enable()?;
    let hz = timer_clk.rate()?;

    #[cfg(feature = "rk3576-test")]
    let (irq_domain, irq) = resolve_irq(&info)?;
    #[cfg(not(feature = "rk3576-test"))]
    let (_, irq) = resolve_irq(&info)?;
    let base = base_reg.address as usize;
    let size = base_reg.size.unwrap_or(0x20) as usize;
    let mmio = iomap(base, size)?;
    #[cfg(feature = "rk3576-test")]
    let mmio_ptr = mmio.as_ptr() as usize;

    let mut timer = Rk3576Timer::new(mmio, hz);
    let revision = timer.revision();
    timer.start_free_run();

    info!(
        "RK3576 timer: base={base:#x}, hz={hz}, irq={irq}, revision={revision:#010x}"
    );

    #[cfg(feature = "rk3576-test")]
    plat_dev.register(Rk3576TimerTest::new(
        "rk3576-timer-test",
        timer,
        base,
        hz,
        irq_domain,
        irq,
        revision,
    ));
    #[cfg(feature = "rk3576-test")]
    TIMER_IRQ_BASE.store(mmio_ptr, Ordering::Relaxed);
    #[cfg(not(feature = "rk3576-test"))]
    drop(plat_dev);

    Ok(())
}

/// Enables one gate on the Rockchip CRU clock provider.
fn enable_cru_clock(id: usize) -> Result<(), OnProbeError> {
    for clock in rdrive::get_list::<rdif_clk::Clk>() {
        let Ok(mut clock) = clock.lock() else {
            continue;
        };
        if clock.name() != CRU_CLOCK_NAME {
            continue;
        }
        return clock
            .enable(rdif_clk::ClockId::from(id))
            .map_err(|error| {
                OnProbeError::other(alloc::format!(
                    "failed to enable CRU timer clock {id}: {error:?}"
                ))
            });
    }
    Err(OnProbeError::other(alloc::format!(
        "CRU clock provider {CRU_CLOCK_NAME} not found"
    )))
}

/// Translates the DT interrupt through the registered interrupt controller.
fn resolve_irq(info: &rdrive::register::FdtInfo<'_>) -> Result<(u16, u32), OnProbeError> {
    let interrupt = info.interrupts().into_iter().next().ok_or_else(|| {
        OnProbeError::other(alloc::format!(
            "[{}] has no interrupts",
            info.node.name()
        ))
    })?;
    let controller = info
        .phandle_to_device_id(interrupt.interrupt_parent)
        .ok_or_else(|| {
            OnProbeError::other(alloc::format!(
                "[{}] interrupt parent {} is not registered",
                info.node.name(),
                interrupt.interrupt_parent
            ))
        })?;
    let intc = rdrive::get::<rdif_intc::Intc>(controller).map_err(|error| {
        OnProbeError::other(alloc::format!(
            "[{}] interrupt parent is not an intc provider: {error:?}",
            info.node.name()
        ))
    })?;
    let intc = intc.lock().map_err(|error| {
        OnProbeError::other(alloc::format!(
            "[{}] failed to lock interrupt controller: {error:?}",
            info.node.name()
        ))
    })?;
    intc.translate_fdt(&interrupt.specifier)
        .map(|translation| (translation.id.domain.0, translation.id.hwirq.0))
        .map_err(|error| {
            OnProbeError::other(alloc::format!(
                "[{}] failed to translate interrupt: {error:?}",
                info.node.name()
            ))
        })
}

/// Test-only provider exposing the probed timer to the debugfs bridge.
#[cfg(feature = "rk3576-test")]
pub(crate) struct Rk3576TimerTest {
    name: &'static str,
    inner: RawSpinLock<Rk3576Timer>,
    base: usize,
    hz: u64,
    irq_domain: u16,
    irq: u32,
    revision: u32,
}

#[cfg(feature = "rk3576-test")]
pub struct Rk3576TimerInfo {
    pub base: usize,
    pub hz: u64,
    pub source: &'static str,
    pub irq_domain: u16,
    pub irq: u32,
    pub mode: &'static str,
    pub revision: u32,
}

#[cfg(feature = "rk3576-test")]
impl Rk3576TimerTest {
    fn new(
        name: &'static str,
        timer: Rk3576Timer,
        base: usize,
        hz: u64,
        irq_domain: u16,
        irq: u32,
        revision: u32,
    ) -> Self {
        Self {
            name,
            inner: RawSpinLock::new(timer),
            base,
            hz,
            irq_domain,
            irq,
            revision,
        }
    }

    fn lock(&self) -> ax_sync::RawSpinLockUnpinnedGuard<'_, Rk3576Timer> {
        // SAFETY: the bridge serializes timer commands and excludes same-CPU
        // re-entry around MMIO transactions.
        unsafe { self.inner.lock_raw() }
    }

    fn info(&self) -> Rk3576TimerInfo {
        Rk3576TimerInfo {
            base: self.base,
            hz: self.hz,
            source: timer_source(self.hz),
            irq_domain: self.irq_domain,
            irq: self.irq,
            mode: timer_mode_name(self.lock().mode()),
            revision: self.revision,
        }
    }

    fn read(&self) -> u64 {
        self.lock().read_monotonic()
    }

    /// Programs a user-defined down-count event and returns its tick delta.
    fn oneshot(&self, us: u64) -> Result<u32, &'static str> {
        let delta = Rk3576Timer::ticks_for_us(us, self.hz).map_err(timer_error)?;
        self.lock().program_oneshot(delta).map_err(timer_error)?;
        Ok(delta)
    }

    fn pending(&self) -> bool {
        self.lock().pending()
    }

    fn clear_pending(&self) {
        self.lock().clear_pending();
    }

    fn stop(&self) {
        self.lock().stop();
    }

    fn restore(&self) {
        self.lock().restore_free_run();
    }

    fn mode(&self) -> &'static str {
        timer_mode_name(self.lock().mode())
    }
}

#[cfg(feature = "rk3576-test")]
impl rdrive::DriverGeneric for Rk3576TimerTest {
    fn name(&self) -> &str {
        self.name
    }
}

#[cfg(feature = "rk3576-test")]
unsafe impl Send for Rk3576TimerTest {}

#[cfg(feature = "rk3576-test")]
fn timer_source(hz: u64) -> &'static str {
    match hz {
        100_000_000 => "cpll_div10",
        24_000_000 => "xin24m",
        _ => "unknown",
    }
}

#[cfg(feature = "rk3576-test")]
fn timer_mode_name(mode: TimerMode) -> &'static str {
    match mode {
        TimerMode::FreeRun => "free-run",
        TimerMode::OneShot => "oneshot",
        TimerMode::Stopped => "stopped",
    }
}

#[cfg(feature = "rk3576-test")]
fn timer_error(error: TimerError) -> &'static str {
    match error {
        TimerError::InvalidDelta => "EINVAL timer range",
    }
}

#[cfg(feature = "rk3576-test")]
fn with_timer_test<T>(
    f: impl FnOnce(&Rk3576TimerTest) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let device = rdrive::get_one::<Rk3576TimerTest>()
        .ok_or("EIO timer provider not found")?;
    let driver = device.lock().map_err(|_| "EIO timer lock failed")?;
    f(&driver)
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_info() -> Result<Rk3576TimerInfo, &'static str> {
    with_timer_test(|timer| Ok(timer.info()))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_read() -> Result<u64, &'static str> {
    with_timer_test(|timer| Ok(timer.read()))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_oneshot(us: u64) -> Result<u32, &'static str> {
    with_timer_test(|timer| timer.oneshot(us))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_pending() -> Result<bool, &'static str> {
    with_timer_test(|timer| Ok(timer.pending()))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_clear_pending() -> Result<(), &'static str> {
    with_timer_test(|timer| {
        timer.clear_pending();
        Ok(())
    })
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_stop() -> Result<(), &'static str> {
    with_timer_test(|timer| {
        timer.stop();
        Ok(())
    })
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_restore() -> Result<(), &'static str> {
    with_timer_test(|timer| {
        timer.restore();
        Ok(())
    })
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_mode() -> Result<&'static str, &'static str> {
    with_timer_test(|timer| Ok(timer.mode()))
}

/// Acknowledges the timer event from IRQ context.
///
/// This only performs the W1C write to `INT_STATUS`; it must not take the
/// provider lock because the interrupted context may already hold it.
#[cfg(feature = "rk3576-test")]
pub fn rk3576_timer_ack_irq() {
    let base = TIMER_IRQ_BASE.load(Ordering::Relaxed);
    if base != 0 {
        // SAFETY: the probe mapped the CH0 block and this is the documented
        // write-one-to-clear status register.
        unsafe {
            core::ptr::write_volatile((base + INT_STATUS as usize) as *mut u32, 1);
        }
    }
}
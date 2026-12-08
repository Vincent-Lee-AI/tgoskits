use alloc::{sync::Arc, vec::Vec};

use ax_sync::{RawSpinLock, RawSpinLockUnpinnedGuard};
use rdrive::{DriverGeneric, KError};
use rockchip_soc::{
    ClkId, ClockAssignmentProtection, ClockMmioWriteProtection, ClockOp, Cru, RstId,
};

mod rk3568;
mod rk3576;
mod rk3588;

type SharedCru = Arc<RawSpinLock<Cru>>;

fn lock_cru(cru: &SharedCru) -> RawSpinLockUnpinnedGuard<'_, Cru> {
    // SAFETY: CRU operations are serialized by the platform discovery/control
    // path, which excludes same-CPU re-entry around register transactions.
    unsafe { cru.lock_raw() }
}

pub struct ClkDrv {
    name: &'static str,
    inner: SharedCru,
}

impl ClkDrv {
    pub fn new(name: &'static str, cru: SharedCru) -> Self {
        Self { name, inner: cru }
    }
}

pub struct ResetDrv {
    name: &'static str,
    inner: SharedCru,
}

impl ResetDrv {
    pub fn new(name: &'static str, cru: SharedCru) -> Self {
        Self { name, inner: cru }
    }
}

impl DriverGeneric for ResetDrv {
    fn name(&self) -> &str {
        self.name
    }
}

unsafe impl Send for ClkDrv {}
unsafe impl Send for ResetDrv {}

impl DriverGeneric for ClkDrv {
    fn name(&self) -> &str {
        self.name
    }
}

impl rdif_clk::Interface for ClkDrv {
    fn perper_enable(&mut self) {}

    fn enable(&mut self, id: rdif_clk::ClockId) -> Result<(), KError> {
        lock_cru(&self.inner)
            .clk_enable(clock_id(id))
            .map_err(|_| KError::InvalidArg { name: "clock_id" })
    }

    fn get_rate(&self, id: rdif_clk::ClockId) -> Result<u64, KError> {
        lock_cru(&self.inner)
            .clk_get_rate(clock_id(id))
            .map_err(|_| KError::InvalidArg { name: "clock_id" })
    }

    fn set_rate(&mut self, id: rdif_clk::ClockId, rate: u64) -> Result<(), KError> {
        lock_cru(&self.inner)
            .clk_set_rate(clock_id(id), rate)
            .map_err(|_| KError::InvalidArg { name: "clock_id" })?;
        Ok(())
    }

    fn assignment_mmio_write_protection(
        &self,
        id: rdif_clk::ClockId,
    ) -> Option<Vec<rdif_clk::ClockMmioWriteProtection>> {
        lock_cru(&self.inner)
            .assignment_mmio_write_protection(clock_id(id))
            .map(|protections| {
                protections
                    .into_iter()
                    .map(clock_mmio_write_protection)
                    .collect()
            })
    }
}

impl rdif_reset::Interface for ResetDrv {
    fn assert(&mut self, id: rdif_reset::ResetId) -> Result<(), rdif_reset::ResetError> {
        lock_cru(&self.inner)
            .reset_assert_checked(reset_id(id))
            .map_err(|_| rdif_reset::ResetError::Unsupported)
    }

    fn deassert(&mut self, id: rdif_reset::ResetId) -> Result<(), rdif_reset::ResetError> {
        lock_cru(&self.inner)
            .reset_deassert_checked(reset_id(id))
            .map_err(|_| rdif_reset::ResetError::Unsupported)
    }
}

fn clock_id(id: rdif_clk::ClockId) -> ClkId {
    let id: usize = id.into();
    ClkId::from(id)
}

fn clock_mmio_write_protection(
    protection: ClockMmioWriteProtection,
) -> rdif_clk::ClockMmioWriteProtection {
    match protection {
        ClockMmioWriteProtection::Deny { offset, length } => {
            rdif_clk::ClockMmioWriteProtection::Deny { offset, length }
        }
        ClockMmioWriteProtection::MaskedWrite32 {
            offset,
            value_mask,
            write_enable_mask,
        } => rdif_clk::ClockMmioWriteProtection::MaskedWrite32 {
            offset,
            value_mask,
            write_enable_mask,
        },
    }
}

fn reset_id(id: rdif_reset::ResetId) -> RstId {
    RstId::from(id.raw())
}

/// Reads the RK3576 UART2 baud clock through the production
/// `rdrive -> ClkDrv -> Cru` path.
///
/// This is used by the feature-gated read-only debugfs bridge so the test
/// observes exactly the clock the UART driver consumes.
#[cfg(feature = "rk3576-test")]
pub fn rk3576_uart2_clock_hz() -> Option<u64> {
    const SCLK_UART2: usize = 147;
    const CRU_CLOCK_NAME: &str = "rk3576-cru-clock";

    // `get_one` may return any clock provider (e.g. the SCMI provider), so
    // select the Rockchip CRU by its registered driver name.
    for clock in rdrive::get_list::<rdif_clk::Clk>() {
        let Ok(clock) = clock.lock() else {
            continue;
        };
        if clock.name() != CRU_CLOCK_NAME {
            continue;
        }
        return clock.get_rate(rdif_clk::ClockId::from(SCLK_UART2)).ok();
    }
    None
}

/// Reads a PMU0 GRF register through the test-only `Rk3576Sysreg` provider.
#[cfg(feature = "rk3576-test")]
pub fn rk3576_sysreg_read(offset: usize) -> Result<u32, &'static str> {
    let device =
        rdrive::get_one::<rk3576::Rk3576Sysreg>().ok_or("EIO sysreg provider not found")?;
    let driver = device.lock().map_err(|_| "EIO sysreg lock failed")?;
    driver.read32(offset).map_err(|err| match err {
        rockchip_soc::SysconError::Unaligned => "EINVAL unaligned offset",
        rockchip_soc::SysconError::OutOfBounds => "EPERM offset not whitelisted",
        rockchip_soc::SysconError::Unsupported => "EIO sysreg unsupported",
    })
}

#[cfg(feature = "rk3576-test")]
fn clock_error(err: rockchip_soc::ClockError) -> &'static str {
    match err {
        rockchip_soc::ClockError::UnsupportedClock { .. } => "EINVAL unsupported clock",
        rockchip_soc::ClockError::InvalidRate { .. } => "EINVAL rate not allowed",
        _ => "EIO clock operation failed",
    }
}

#[cfg(feature = "rk3576-test")]
fn reset_error(_: rockchip_soc::ResetError) -> &'static str {
    "EINVAL unsupported reset"
}

#[cfg(feature = "rk3576-test")]
fn with_cru_test<T>(
    f: impl FnOnce(&rk3576::Rk3576CruTest) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let device = rdrive::get_one::<rk3576::Rk3576CruTest>()
        .ok_or("EIO CRU test provider not found")?;
    let driver = device.lock().map_err(|_| "EIO CRU test lock failed")?;
    f(&driver)
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_clk_enable(id: usize) -> Result<(), &'static str> {
    with_cru_test(|cru| cru.clk_enable(id).map_err(clock_error))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_clk_disable(id: usize) -> Result<(), &'static str> {
    with_cru_test(|cru| cru.clk_disable(id).map_err(clock_error))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_clk_is_enabled(id: usize) -> Result<bool, &'static str> {
    with_cru_test(|cru| cru.clk_is_enabled(id).map_err(clock_error))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_clk_get_rate(id: usize) -> Result<u64, &'static str> {
    with_cru_test(|cru| cru.clk_get_rate(id).map_err(clock_error))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_clk_set_rate(id: usize, hz: u64) -> Result<u64, &'static str> {
    with_cru_test(|cru| cru.clk_set_rate(id, hz).map_err(clock_error))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_reset_deassert(id: u64) -> Result<(), &'static str> {
    with_cru_test(|cru| cru.reset_deassert(id).map_err(reset_error))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_reset_is_asserted(id: u64) -> Result<bool, &'static str> {
    with_cru_test(|cru| cru.reset_is_asserted(id).map_err(reset_error))
}

#[cfg(feature = "rk3576-test")]
pub fn rk3576_pll_info(name: &str) -> Result<rockchip_soc::rk3576::PllInfo, &'static str> {
    with_cru_test(|cru| cru.pll_info(name))
}

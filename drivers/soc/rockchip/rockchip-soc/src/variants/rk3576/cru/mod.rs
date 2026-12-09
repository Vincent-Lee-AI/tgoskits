use crate::{
    ClockError, ClockResult, Mmio, ResetError, ResetResult, ResetRockchip, RstId, Syscon,
    SysconError,
    clock::{ClkId, ClockOp, ResetOp},
};

mod assignment;
mod pll;

pub use pll::{PllId, PllInfo};

const OSC_HZ: u64 = 24_000_000;

const CLKSEL_CON_OFFSET: u32 = 0x0300;
const CLKGATE_CON_OFFSET: u32 = 0x0800;
const SOFTRST_CON_OFFSET: u32 = 0x0a00;

const CCLK_SRC_SDMMC0: ClkId = ClkId::new(303);
const HCLK_SDMMC0: ClkId = ClkId::new(304);

/// `SRST_H_SDMMC0` from `rockchip,rk3576-cru.h`; the only reset with a
/// board-proven consumer in this phase.
const RST_SDMMC0: RstId = RstId::new(690);

const SDMMC_CLKSEL_INDEX: u32 = 105;
const SDMMC_MUX_SHIFT: u32 = 13;
const SDMMC_MUX_MASK: u32 = 0x3 << SDMMC_MUX_SHIFT;
const SDMMC_DIV_SHIFT: u32 = 7;
const SDMMC_DIV_MASK: u32 = 0x3f << SDMMC_DIV_SHIFT;
const SDMMC_GATE_INDEX: u32 = 43;
const CCLK_SDMMC_GATE: u32 = 1 << 1;
const HCLK_SDMMC_GATE: u32 = 1 << 2;

const PCLK_UART2: ClkId = ClkId::new(136);
const SCLK_UART2: ClkId = ClkId::new(147);

const PCLK_BUSTIMER0: ClkId = ClkId::new(173);
const CLK_TIMER0_ROOT: ClkId = ClkId::new(175);
const CLK_TIMER0: ClkId = ClkId::new(176);

/// `CLKSEL_CON(71)` bit 14 selects `clk_timer0_root`:
/// 0 = `clk_cpll_div10`, 1 = `xin24m` (BSP `clk-rk3576.c`).
const TIMER0_CLKSEL_INDEX: u32 = 71;
const TIMER0_MUX_SHIFT: u32 = 14;
const TIMER0_MUX_MASK: u32 = 0x1 << TIMER0_MUX_SHIFT;
const TIMER0_PARENT_CPLL_DIV10: u32 = 0;
const TIMER0_PARENT_XIN24M: u32 = 1;
const TIMER0_GATE_INDEX: u32 = 17;
const PCLK_BUSTIMER0_GATE: u32 = 1 << 3;
const CLK_TIMER0_ROOT_GATE: u32 = 1 << 5;
const CLK_TIMER0_GATE: u32 = 1 << 6;

const UART2_CLKSEL_INDEX: u32 = 61;
const UART2_MUX_SHIFT: u32 = 8;
const UART2_MUX_MASK: u32 = 0x7 << UART2_MUX_SHIFT;
const UART2_DIV_MASK: u32 = 0xff;
const UART2_XIN24M_SELECTOR: u32 = 3;
const UART2_DIV_1: u32 = 1;
const UART2_PCLK_GATE_INDEX: u32 = 13;
const UART2_PCLK_GATE: u32 = 1 << 11;
const UART2_SCLK_GATE_INDEX: u32 = 14;
const UART2_SCLK_GATE: u32 = 1 << 6;

/// PMU0 GRF size from the Rock 4D DTB (`syscon@26024000`).
const RK3576_PMU0_GRF_SIZE: usize = 0x1000;

#[derive(Clone, Copy)]
enum ClockSource {
    Oscillator,
    Pll(PllId),
}

#[derive(Clone, Copy)]
struct ClockParent {
    selector: u32,
    source: ClockSource,
}

const CLOCK_PARENTS: [ClockParent; 3] = [
    ClockParent {
        selector: 0,
        source: ClockSource::Pll(PllId::GPLL),
    },
    ClockParent {
        selector: 1,
        source: ClockSource::Pll(PllId::CPLL),
    },
    ClockParent {
        selector: 2,
        source: ClockSource::Oscillator,
    },
];

/// UART2 mux selectors from `CLKSEL_CON(61)[10:8]` (BSP `clk-rk3576.c`).
fn uart2_parent_source(selector: u32) -> Option<ClockSource> {
    match selector {
        0 => Some(ClockSource::Pll(PllId::GPLL)),
        1 => Some(ClockSource::Pll(PllId::CPLL)),
        2 => Some(ClockSource::Pll(PllId::AUPLL)),
        3 => Some(ClockSource::Oscillator),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct RateConfig {
    parent: ClockParent,
    divider: u32,
    rate_hz: u64,
}

#[derive(Clone)]
pub struct Cru {
    base: usize,
    sys_grf: Syscon,
    reset: ResetRockchip,
}

impl Cru {
    pub fn new(base: Mmio, sys_grf: Mmio) -> Self {
        let base = base.as_ptr() as usize;
        Self {
            base,
            sys_grf: Syscon::new(sys_grf, RK3576_PMU0_GRF_SIZE),
            reset: ResetRockchip::new(base + SOFTRST_CON_OFFSET as usize, 524_408),
        }
    }

    /// Reads a PMU0 GRF register through the bounded [`Syscon`] view.
    pub fn sysreg_read32(&self, offset: usize) -> Result<u32, SysconError> {
        self.sys_grf.read32(offset)
    }

    /// Resolves a clock source to its current frequency. PLL-backed sources
    /// are decoded from the running registers so that CRU consumers never
    /// carry a second copy of the PLL frequency.
    fn source_rate(&self, source: ClockSource) -> ClockResult<u64> {
        match source {
            ClockSource::Oscillator => Ok(OSC_HZ),
            ClockSource::Pll(id) => self.pll_get_rate(id),
        }
    }

    fn gate(id: ClkId) -> Option<(u32, u32)> {
        match id {
            CCLK_SRC_SDMMC0 => Some((SDMMC_GATE_INDEX, CCLK_SDMMC_GATE)),
            HCLK_SDMMC0 => Some((SDMMC_GATE_INDEX, HCLK_SDMMC_GATE)),
            PCLK_UART2 => Some((UART2_PCLK_GATE_INDEX, UART2_PCLK_GATE)),
            SCLK_UART2 => Some((UART2_SCLK_GATE_INDEX, UART2_SCLK_GATE)),
            PCLK_BUSTIMER0 => Some((TIMER0_GATE_INDEX, PCLK_BUSTIMER0_GATE)),
            CLK_TIMER0_ROOT => Some((TIMER0_GATE_INDEX, CLK_TIMER0_ROOT_GATE)),
            CLK_TIMER0 => Some((TIMER0_GATE_INDEX, CLK_TIMER0_GATE)),
            _ => None,
        }
    }

    fn clk_enable(&mut self, id: ClkId) -> ClockResult<()> {
        let (index, mask) = Self::gate(id).ok_or_else(|| ClockError::unsupported(id))?;
        self.write_mask(clkgate_con(index), mask, 0);
        Ok(())
    }

    fn clk_disable(&mut self, id: ClkId) -> ClockResult<()> {
        let (index, mask) = Self::gate(id).ok_or_else(|| ClockError::unsupported(id))?;
        self.write_mask(clkgate_con(index), mask, mask);
        Ok(())
    }

    fn clk_is_enabled(&self, id: ClkId) -> ClockResult<bool> {
        let (index, mask) = Self::gate(id).ok_or_else(|| ClockError::unsupported(id))?;
        Ok(self.read(clkgate_con(index)) & mask == 0)
    }

    fn clk_get_rate(&self, id: ClkId) -> ClockResult<u64> {
        if let Some(pll) = PllId::from_clk_id(id) {
            return self.pll_get_rate(pll);
        }
        match id {
            CCLK_SRC_SDMMC0 => {
                let value = self.read(clksel_con(SDMMC_CLKSEL_INDEX));
                let selector = (value & SDMMC_MUX_MASK) >> SDMMC_MUX_SHIFT;
                let divider = ((value & SDMMC_DIV_MASK) >> SDMMC_DIV_SHIFT) + 1;
                let parent = CLOCK_PARENTS
                    .into_iter()
                    .find(|parent| parent.selector == selector)
                    .ok_or_else(|| ClockError::invalid_clock_source(id, selector))?;
                Ok(self.source_rate(parent.source)? / u64::from(divider))
            }
            SCLK_UART2 => {
                let value = self.read(clksel_con(UART2_CLKSEL_INDEX));
                let selector = (value & UART2_MUX_MASK) >> UART2_MUX_SHIFT;
                let divider = (value & UART2_DIV_MASK) + 1;
                let source = uart2_parent_source(selector).ok_or_else(|| {
                    ClockError::rate_read_failed(id, "fractional UART parent is not modeled")
                })?;
                Ok(self.source_rate(source)? / u64::from(divider))
            }
            CLK_TIMER0_ROOT | CLK_TIMER0 => {
                let value = self.read(clksel_con(TIMER0_CLKSEL_INDEX));
                let selector = (value & TIMER0_MUX_MASK) >> TIMER0_MUX_SHIFT;
                match selector {
                    TIMER0_PARENT_CPLL_DIV10 => {
                        Ok(self.source_rate(ClockSource::Pll(PllId::CPLL))? / 10)
                    }
                    TIMER0_PARENT_XIN24M => Ok(OSC_HZ),
                    _ => Err(ClockError::invalid_clock_source(id, selector)),
                }
            }
            _ => Err(ClockError::unsupported(id)),
        }
    }

    fn clk_set_rate(&mut self, id: ClkId, rate_hz: u64) -> ClockResult<u64> {
        match id {
            CCLK_SRC_SDMMC0 => {
                let config = self
                    .select_rate(rate_hz)?
                    .ok_or_else(|| ClockError::invalid_rate(id, rate_hz))?;
                let value = (config.parent.selector << SDMMC_MUX_SHIFT)
                    | ((config.divider - 1) << SDMMC_DIV_SHIFT);
                self.write_mask(
                    clksel_con(SDMMC_CLKSEL_INDEX),
                    SDMMC_MUX_MASK | SDMMC_DIV_MASK,
                    value,
                );
                Ok(config.rate_hz)
            }
            SCLK_UART2 => {
                if rate_hz != OSC_HZ {
                    return Err(ClockError::invalid_rate(id, rate_hz));
                }
                let value = (UART2_XIN24M_SELECTOR << UART2_MUX_SHIFT) | (UART2_DIV_1 - 1);
                self.write_mask(
                    clksel_con(UART2_CLKSEL_INDEX),
                    UART2_MUX_MASK | UART2_DIV_MASK,
                    value,
                );
                let actual = self.clk_get_rate(id)?;
                if actual != rate_hz {
                    return Err(ClockError::invalid_rate(id, rate_hz));
                }
                Ok(actual)
            }
            _ => Err(ClockError::unsupported(id)),
        }
    }

    fn reset_supported(id: RstId) -> bool {
        id == RST_SDMMC0
    }

    pub(crate) fn reset_assert_checked(&mut self, id: RstId) -> ResetResult<()> {
        if !Self::reset_supported(id) {
            return Err(ResetError::Unsupported);
        }
        self.reset.reset_assert(id);
        Ok(())
    }

    pub(crate) fn reset_deassert_checked(&mut self, id: RstId) -> ResetResult<()> {
        if !Self::reset_supported(id) {
            return Err(ResetError::Unsupported);
        }
        self.reset.reset_deassert(id);
        Ok(())
    }

    pub(crate) fn reset_is_asserted(&self, id: RstId) -> ResetResult<bool> {
        if !Self::reset_supported(id) {
            return Err(ResetError::Unsupported);
        }
        Ok(self.reset.reset_is_asserted(id))
    }

    fn reg(&self, offset: u32) -> *mut u32 {
        (self.base + offset as usize) as *mut u32
    }

    fn read(&self, offset: u32) -> u32 {
        // SAFETY: `base` comes from the CRU MMIO mapping and every caller uses an
        // aligned register offset within that mapping.
        unsafe { core::ptr::read_volatile(self.reg(offset)) }
    }

    fn write_mask(&mut self, offset: u32, mask: u32, value: u32) {
        // SAFETY: `base` comes from the CRU MMIO mapping and every caller uses an
        // aligned register offset within that mapping. Exclusive `&mut self` access
        // serializes register updates through the provider lock.
        unsafe { core::ptr::write_volatile(self.reg(offset), (mask << 16) | value) }
    }
}

impl ResetOp for Cru {
    fn reset_assert(&mut self, id: RstId) {
        self.reset.reset_assert(id);
    }

    fn reset_deassert(&mut self, id: RstId) {
        self.reset.reset_deassert(id);
    }
}

impl ClockOp for Cru {
    fn clk_enable(&mut self, id: ClkId) -> ClockResult<()> {
        self.clk_enable(id)
    }

    fn clk_disable(&mut self, id: ClkId) -> ClockResult<()> {
        self.clk_disable(id)
    }

    fn clk_is_enabled(&self, id: ClkId) -> ClockResult<bool> {
        self.clk_is_enabled(id)
    }

    fn clk_get_rate(&self, id: ClkId) -> ClockResult<u64> {
        self.clk_get_rate(id)
    }

    fn clk_set_rate(&mut self, id: ClkId, rate_hz: u64) -> ClockResult<u64> {
        self.clk_set_rate(id, rate_hz)
    }
}

impl Cru {
    fn select_rate(&self, request_hz: u64) -> ClockResult<Option<RateConfig>> {
        let mut best = None;
        for parent in CLOCK_PARENTS {
            let parent_hz = self.source_rate(parent.source)?;
            for divider in 1..=64 {
                let rate_hz = parent_hz / u64::from(divider);
                if rate_hz > request_hz {
                    continue;
                }
                if best
                    .as_ref()
                    .is_none_or(|current: &RateConfig| rate_hz > current.rate_hz)
                {
                    best = Some(RateConfig {
                        parent,
                        divider,
                        rate_hz,
                    });
                }
            }
        }
        Ok(best)
    }
}

const fn clksel_con(index: u32) -> u32 {
    CLKSEL_CON_OFFSET + index * 4
}

const fn clkgate_con(index: u32) -> u32 {
    CLKGATE_CON_OFFSET + index * 4
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use core::ptr::NonNull;

    use super::{pll::set_pll_registers, *};

    const REGISTER_WORDS: usize = 0x5_0000 / 4;

    fn register_offset(offset: u32) -> usize {
        offset as usize / 4
    }

    /// Programs the PLLs with the U-Boot handoff values used on Rock 4D:
    /// GPLL 1188 MHz, CPLL 1000 MHz, AUPLL 786.432 MHz (hardware K = 9438).
    fn program_handoff_plls(registers: &mut [u32]) {
        set_pll_registers(registers, PllId::GPLL, 198, 2, 1, 0);
        set_pll_registers(registers, PllId::CPLL, 500, 3, 2, 0);
        set_pll_registers(registers, PllId::AUPLL, 262, 2, 2, 9438);
    }

    #[test]
    fn uart2_set_rate_24mhz_programmes_xin24m_div1() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        assert_eq!(cru.clk_set_rate(SCLK_UART2, OSC_HZ).unwrap(), OSC_HZ);
        assert_eq!(
            registers[register_offset(clksel_con(UART2_CLKSEL_INDEX))],
            (UART2_MUX_MASK | UART2_DIV_MASK) << 16
                | (UART2_XIN24M_SELECTOR << UART2_MUX_SHIFT)
                | (UART2_DIV_1 - 1)
        );
    }

    #[test]
    fn uart2_get_rate_decodes_xin24m_divider() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        registers[register_offset(clksel_con(UART2_CLKSEL_INDEX))] =
            UART2_XIN24M_SELECTOR << UART2_MUX_SHIFT;
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let cru = Cru::new(base, base);

        assert_eq!(cru.clk_get_rate(SCLK_UART2).unwrap(), OSC_HZ);

        registers[register_offset(clksel_con(UART2_CLKSEL_INDEX))] =
            (UART2_XIN24M_SELECTOR << UART2_MUX_SHIFT) | (8 - 1);
        assert_eq!(cru.clk_get_rate(SCLK_UART2).unwrap(), OSC_HZ / 8);
    }

    #[test]
    fn uart2_get_rate_uses_decoded_pll_parents() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        program_handoff_plls(&mut registers);
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let cru = Cru::new(base, base);
        let clksel = register_offset(clksel_con(UART2_CLKSEL_INDEX));

        registers[clksel] = 0 << UART2_MUX_SHIFT;
        assert_eq!(cru.clk_get_rate(SCLK_UART2).unwrap(), 1_188_000_000);

        registers[clksel] = 1 << UART2_MUX_SHIFT;
        assert_eq!(cru.clk_get_rate(SCLK_UART2).unwrap(), 1_000_000_000);

        // AUPLL is decoded from registers, including the hardware K = 9438.
        registers[clksel] = 2 << UART2_MUX_SHIFT;
        assert_eq!(cru.clk_get_rate(SCLK_UART2).unwrap(), 786_432_037);

        registers[clksel] = 3 << UART2_MUX_SHIFT;
        assert_eq!(cru.clk_get_rate(SCLK_UART2).unwrap(), OSC_HZ);
    }

    #[test]
    fn uart2_fractional_parent_is_rejected() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let cru = Cru::new(base, base);
        registers[register_offset(clksel_con(UART2_CLKSEL_INDEX))] = 4 << UART2_MUX_SHIFT;

        assert!(matches!(
            cru.clk_get_rate(SCLK_UART2),
            Err(ClockError::RateReadFailed { .. })
        ));
    }

    #[test]
    fn uart2_set_rate_rejects_other_rates_without_touching_registers() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        assert!(matches!(
            cru.clk_set_rate(SCLK_UART2, 48_000_000),
            Err(ClockError::InvalidRate { clk_id, .. }) if clk_id == SCLK_UART2
        ));
        assert_eq!(
            registers[register_offset(clksel_con(UART2_CLKSEL_INDEX))],
            0
        );
    }

    #[test]
    fn uart2_gates_are_active_low_and_independent() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        registers[register_offset(clkgate_con(UART2_PCLK_GATE_INDEX))] = UART2_PCLK_GATE;
        registers[register_offset(clkgate_con(UART2_SCLK_GATE_INDEX))] = UART2_SCLK_GATE;
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        assert!(!cru.clk_is_enabled(PCLK_UART2).unwrap());
        assert!(!cru.clk_is_enabled(SCLK_UART2).unwrap());

        cru.clk_enable(PCLK_UART2).unwrap();
        assert!(cru.clk_is_enabled(PCLK_UART2).unwrap());
        assert!(!cru.clk_is_enabled(SCLK_UART2).unwrap());

        cru.clk_enable(SCLK_UART2).unwrap();
        assert!(cru.clk_is_enabled(SCLK_UART2).unwrap());

        cru.clk_disable(SCLK_UART2).unwrap();
        assert!(!cru.clk_is_enabled(SCLK_UART2).unwrap());
    }

    #[test]
    fn uart2_clock_ids_are_only_implemented_for_expected_operations() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        assert!(matches!(
            cru.clk_get_rate(PCLK_UART2),
            Err(ClockError::UnsupportedClock { .. })
        ));
        assert!(matches!(
            cru.clk_enable(ClkId::new(999)),
            Err(ClockError::UnsupportedClock { .. })
        ));
    }

    #[test]
    fn sdmmc0_gate_masks_are_distinct_and_active_low() {
        assert_eq!(
            Cru::gate(CCLK_SRC_SDMMC0),
            Some((SDMMC_GATE_INDEX, CCLK_SDMMC_GATE))
        );
        assert_eq!(
            Cru::gate(HCLK_SDMMC0),
            Some((SDMMC_GATE_INDEX, HCLK_SDMMC_GATE))
        );
        assert_ne!(CCLK_SDMMC_GATE, HCLK_SDMMC_GATE);

        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let cru = Cru::new(base, base);

        registers[register_offset(clkgate_con(SDMMC_GATE_INDEX))] =
            CCLK_SDMMC_GATE | HCLK_SDMMC_GATE;
        assert!(!cru.clk_is_enabled(CCLK_SRC_SDMMC0).unwrap());
        assert!(!cru.clk_is_enabled(HCLK_SDMMC0).unwrap());

        registers[register_offset(clkgate_con(SDMMC_GATE_INDEX))] = CCLK_SDMMC_GATE;
        assert!(!cru.clk_is_enabled(CCLK_SRC_SDMMC0).unwrap());
        assert!(cru.clk_is_enabled(HCLK_SDMMC0).unwrap());

        registers[register_offset(clkgate_con(SDMMC_GATE_INDEX))] = HCLK_SDMMC_GATE;
        assert!(cru.clk_is_enabled(CCLK_SRC_SDMMC0).unwrap());
        assert!(!cru.clk_is_enabled(HCLK_SDMMC0).unwrap());
    }

    #[test]
    fn sdmmc0_enable_and_disable_only_assert_own_gate() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        cru.clk_enable(CCLK_SRC_SDMMC0).unwrap();
        assert!(cru.clk_is_enabled(CCLK_SRC_SDMMC0).unwrap());

        cru.clk_disable(CCLK_SRC_SDMMC0).unwrap();
        assert!(!cru.clk_is_enabled(CCLK_SRC_SDMMC0).unwrap());

        cru.clk_enable(HCLK_SDMMC0).unwrap();
        assert!(cru.clk_is_enabled(HCLK_SDMMC0).unwrap());

        cru.clk_disable(HCLK_SDMMC0).unwrap();
        assert!(!cru.clk_is_enabled(HCLK_SDMMC0).unwrap());
    }

    #[test]
    fn sdmmc0_get_rate_decodes_selector_and_divider() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        program_handoff_plls(&mut registers);
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let cru = Cru::new(base, base);

        assert_eq!(cru.clk_get_rate(CCLK_SRC_SDMMC0).unwrap(), 1_188_000_000);

        registers[register_offset(clksel_con(SDMMC_CLKSEL_INDEX))] = 2 << SDMMC_MUX_SHIFT;
        assert_eq!(cru.clk_get_rate(CCLK_SRC_SDMMC0).unwrap(), OSC_HZ);

        registers[register_offset(clksel_con(SDMMC_CLKSEL_INDEX))] =
            2 << SDMMC_MUX_SHIFT | (8 - 1) << SDMMC_DIV_SHIFT;
        assert_eq!(cru.clk_get_rate(CCLK_SRC_SDMMC0).unwrap(), OSC_HZ / 8);
    }

    #[test]
    fn sdmmc0_set_rate_selects_nearest_supported_rate() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        program_handoff_plls(&mut registers);
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        assert_eq!(
            cru.clk_set_rate(CCLK_SRC_SDMMC0, 50_000_000).unwrap(),
            50_000_000
        );
        assert_eq!(
            registers[register_offset(clksel_con(SDMMC_CLKSEL_INDEX))],
            (SDMMC_MUX_MASK | SDMMC_DIV_MASK) << 16
                | (1 << SDMMC_MUX_SHIFT)
                | (20 - 1) << SDMMC_DIV_SHIFT
        );
        assert_eq!(cru.clk_get_rate(CCLK_SRC_SDMMC0).unwrap(), 50_000_000);
    }

    #[test]
    fn sdmmc0_parent_rate_and_selection_track_decoded_gpll() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        program_handoff_plls(&mut registers);
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        assert_eq!(cru.clk_get_rate(CCLK_SRC_SDMMC0).unwrap(), 1_188_000_000);

        // GPLL M=100, P=2, S=1 -> 600 MHz. The CRU must follow the decoded
        // rate instead of a stale 1188 MHz constant.
        set_pll_registers(&mut registers, PllId::GPLL, 100, 2, 1, 0);
        assert_eq!(cru.clk_get_rate(CCLK_SRC_SDMMC0).unwrap(), 600_000_000);

        // 600 MHz / 2 is the closest rate not above 300 MHz; with the old
        // constant the CRU would have chosen 1188 MHz / 4 = 297 MHz.
        assert_eq!(
            cru.clk_set_rate(CCLK_SRC_SDMMC0, 300_000_000).unwrap(),
            300_000_000
        );
        assert_eq!(
            registers[register_offset(clksel_con(SDMMC_CLKSEL_INDEX))],
            (SDMMC_MUX_MASK | SDMMC_DIV_MASK) << 16
                | (0 << SDMMC_MUX_SHIFT)
                | (2 - 1) << SDMMC_DIV_SHIFT
        );
    }

    #[test]
    fn sdmmc0_parent_decode_failure_is_reported() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        program_handoff_plls(&mut registers);
        // Break GPLL's P field while leaving it in normal mode.
        set_pll_registers(&mut registers, PllId::GPLL, 198, 0, 1, 0);
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);
        let clksel = register_offset(clksel_con(SDMMC_CLKSEL_INDEX));
        let before = registers[clksel];

        assert!(matches!(
            cru.clk_get_rate(CCLK_SRC_SDMMC0),
            Err(ClockError::RateReadFailed { .. })
        ));
        assert!(matches!(
            cru.clk_set_rate(CCLK_SRC_SDMMC0, 50_000_000),
            Err(ClockError::RateReadFailed { .. })
        ));
        assert_eq!(registers[clksel], before);
    }

    #[test]
    fn sdmmc0_unknown_clock_id_is_unsupported() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        assert!(matches!(
            cru.clk_get_rate(ClkId::new(305)),
            Err(ClockError::UnsupportedClock { .. })
        ));
        assert!(matches!(
            cru.clk_enable(ClkId::new(305)),
            Err(ClockError::UnsupportedClock { .. })
        ));
    }

    #[test]
    fn sdmmc0_reset_is_whitelisted_and_state_is_readable() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);
        let reset_word = register_offset(SOFTRST_CON_OFFSET + 43 * 4);

        assert!(!cru.reset_is_asserted(RST_SDMMC0).unwrap());

        cru.reset_deassert_checked(RST_SDMMC0).unwrap();
        assert_eq!(registers[reset_word], 1 << (690 % 16) << 16);
        assert!(!cru.reset_is_asserted(RST_SDMMC0).unwrap());

        cru.reset_assert_checked(RST_SDMMC0).unwrap();
        assert_eq!(
            registers[reset_word],
            (1 << (690 % 16)) | (1 << (690 % 16)) << 16
        );
        assert!(cru.reset_is_asserted(RST_SDMMC0).unwrap());

        cru.reset_deassert_checked(RST_SDMMC0).unwrap();
        assert!(!cru.reset_is_asserted(RST_SDMMC0).unwrap());
    }

    #[test]
    fn sdmmc0_unknown_reset_does_not_touch_registers() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);
        let reset_word = register_offset(SOFTRST_CON_OFFSET + 43 * 4);
        let before = registers[reset_word];

        assert_eq!(
            cru.reset_assert_checked(RstId::new(691)),
            Err(ResetError::Unsupported)
        );
        assert_eq!(
            cru.reset_deassert_checked(RstId::new(691)),
            Err(ResetError::Unsupported)
        );
        assert_eq!(
            cru.reset_is_asserted(RstId::new(691)),
            Err(ResetError::Unsupported)
        );
        assert_eq!(registers[reset_word], before);
    }

    #[test]
    fn timer0_gates_share_register_with_distinct_bits() {
        assert_eq!(
            Cru::gate(PCLK_BUSTIMER0),
            Some((TIMER0_GATE_INDEX, 1 << 3))
        );
        assert_eq!(
            Cru::gate(CLK_TIMER0_ROOT),
            Some((TIMER0_GATE_INDEX, 1 << 5))
        );
        assert_eq!(Cru::gate(CLK_TIMER0), Some((TIMER0_GATE_INDEX, 1 << 6)));

        let mut registers = vec![0_u32; REGISTER_WORDS];
        let gate_word = register_offset(clkgate_con(TIMER0_GATE_INDEX));
        registers[gate_word] = PCLK_BUSTIMER0_GATE | CLK_TIMER0_ROOT_GATE | CLK_TIMER0_GATE;
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);

        assert!(!cru.clk_is_enabled(PCLK_BUSTIMER0).unwrap());
        assert!(!cru.clk_is_enabled(CLK_TIMER0_ROOT).unwrap());
        assert!(!cru.clk_is_enabled(CLK_TIMER0).unwrap());

        // Enabling writes the active-low clear bit through the write-mask half,
        // so gates sharing the register are unaffected on hardware.
        cru.clk_enable(PCLK_BUSTIMER0).unwrap();
        assert_eq!(registers[gate_word], PCLK_BUSTIMER0_GATE << 16);
        cru.clk_enable(CLK_TIMER0_ROOT).unwrap();
        assert_eq!(registers[gate_word], CLK_TIMER0_ROOT_GATE << 16);
        cru.clk_enable(CLK_TIMER0).unwrap();
        assert_eq!(registers[gate_word], CLK_TIMER0_GATE << 16);

        cru.clk_disable(PCLK_BUSTIMER0).unwrap();
        assert_eq!(
            registers[gate_word],
            PCLK_BUSTIMER0_GATE | (PCLK_BUSTIMER0_GATE << 16)
        );

        // Decode each gate bit independently from a freshly initialized view:
        // a set bit means the gate is closed (clock disabled).
        let mut registers = vec![0_u32; REGISTER_WORDS];
        registers[gate_word] = CLK_TIMER0_ROOT_GATE;
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let cru = Cru::new(base, base);

        assert!(cru.clk_is_enabled(PCLK_BUSTIMER0).unwrap());
        assert!(!cru.clk_is_enabled(CLK_TIMER0_ROOT).unwrap());
        assert!(cru.clk_is_enabled(CLK_TIMER0).unwrap());
    }

    #[test]
    fn timer0_get_rate_decodes_source_selection() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        program_handoff_plls(&mut registers);
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let cru = Cru::new(base, base);

        assert_eq!(cru.clk_get_rate(CLK_TIMER0).unwrap(), 100_000_000);
        assert_eq!(cru.clk_get_rate(CLK_TIMER0_ROOT).unwrap(), 100_000_000);

        registers[register_offset(clksel_con(TIMER0_CLKSEL_INDEX))] =
            TIMER0_PARENT_XIN24M << TIMER0_MUX_SHIFT;
        assert_eq!(cru.clk_get_rate(CLK_TIMER0).unwrap(), OSC_HZ);
        assert_eq!(cru.clk_get_rate(CLK_TIMER0_ROOT).unwrap(), OSC_HZ);
    }

    #[test]
    fn timer0_get_rate_tracks_decoded_cpll() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        program_handoff_plls(&mut registers);
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let cru = Cru::new(base, base);

        assert_eq!(cru.clk_get_rate(CLK_TIMER0).unwrap(), 100_000_000);

        // CPLL M=250, P=3, S=2 -> 500 MHz, so the div-10 timer root is 50 MHz.
        set_pll_registers(&mut registers, PllId::CPLL, 250, 3, 2, 0);
        assert_eq!(cru.clk_get_rate(CLK_TIMER0).unwrap(), 50_000_000);
        assert_eq!(cru.clk_get_rate(CLK_TIMER0_ROOT).unwrap(), 50_000_000);
    }

    #[test]
    fn timer0_clocks_are_read_only() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        let mut cru = Cru::new(base, base);
        let before = registers[register_offset(clksel_con(TIMER0_CLKSEL_INDEX))];

        assert!(matches!(
            cru.clk_set_rate(CLK_TIMER0, OSC_HZ),
            Err(ClockError::UnsupportedClock { .. })
        ));
        assert!(matches!(
            cru.clk_set_rate(CLK_TIMER0_ROOT, OSC_HZ),
            Err(ClockError::UnsupportedClock { .. })
        ));
        assert_eq!(
            registers[register_offset(clksel_con(TIMER0_CLKSEL_INDEX))],
            before
        );
    }
}

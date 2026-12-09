//! RK3576 PLL observation.
//!
//! Register offsets come from the RK3576 TRM (CRU / CCICRU / BIGCORECRU /
//! LITCORECRU / PPLL_CRU chapters) and the BSP `clk-rk3576.c` /
//! `clk_rk3576.c` tables. This stage only decodes the running PLLs; no
//! register write path is exposed.

use super::{Cru, OSC_HZ};
use crate::clock::{ClkId, ClockError, ClockResult};

const PLL_MODE_MASK: u32 = 0x3;
const PLL_MODE_SLOW: u32 = 0;
const PLL_MODE_NORMAL: u32 = 1;
const PLL_MODE_DEEP: u32 = 2;

const PLLCON0_M_MASK: u32 = 0x3ff;
const PLLCON1_P_MASK: u32 = 0x3f;
const PLLCON1_S_SHIFT: u32 = 6;
const PLLCON1_S_MASK: u32 = 0x7;
const PLLCON1_PWRDOWN: u32 = 1 << 13;
const PLLCON2_K_MASK: u32 = 0xffff;
const PLLCON6_LOCK_SHIFT: u32 = 15;

const PLL_CON1_OFFSET: u32 = 4;
const PLL_CON2_OFFSET: u32 = 8;
const PLL_CON6_OFFSET: u32 = 0x18;

/// RK3576 PLL IDs follow `rockchip,rk3576-cru.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum PllId {
    /// Big-core PLL (CON registers at CRU offset 0x0).
    BPLL  = 1,
    /// Little-core PLL (CCICRU + 0x40).
    LPLL  = 3,
    /// Video PLL.
    VPLL  = 4,
    /// Audio PLL.
    AUPLL = 5,
    /// Center PLL.
    CPLL  = 6,
    /// General PLL.
    GPLL  = 7,
    /// PMU/DDR PLL (output is doubled).
    PPLL  = 9,
}

/// Every PLL exposed by this stage, in TRM order.
pub const ALL_PLLS: [PllId; 7] = [
    PllId::BPLL,
    PllId::LPLL,
    PllId::VPLL,
    PllId::AUPLL,
    PllId::CPLL,
    PllId::GPLL,
    PllId::PPLL,
];

impl PllId {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::BPLL => "bpll",
            Self::LPLL => "lpll",
            Self::VPLL => "vpll",
            Self::AUPLL => "aupll",
            Self::CPLL => "cpll",
            Self::GPLL => "gpll",
            Self::PPLL => "ppll",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        ALL_PLLS.into_iter().find(|pll| pll.name() == name)
    }

    #[must_use]
    pub fn from_clk_id(id: ClkId) -> Option<Self> {
        ALL_PLLS
            .into_iter()
            .find(|pll| pll.clk_id().value() == id.value())
    }

    #[must_use]
    pub const fn clk_id(self) -> ClkId {
        ClkId::new(self as u64)
    }
}

/// Decoded PLL state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PllInfo {
    pub rate_hz: u64,
    pub mode: u32,
    pub locked: bool,
    pub powered_down: bool,
    pub m: u32,
    pub p: u32,
    pub s: u32,
    pub k: u32,
}

struct PllConfig {
    con_offset: u32,
    /// `(offset, shift)` of the 2-bit mode field; `None` for PPLL, which has
    /// no mode register in the TRM and is always treated as normal.
    mode: Option<(u32, u32)>,
    /// PPLL is a DDR-type PLL; its documented output is twice the raw value.
    ddr_double: bool,
}

const fn config(id: PllId) -> PllConfig {
    match id {
        // CRU_BPLL_CON0 is at offset 0x0; BIGCORECRU only holds its mode.
        PllId::BPLL => PllConfig {
            con_offset: 0x0000,
            mode: Some((0x38280, 0)),
            ddr_double: false,
        },
        // CCICRU_LPLL_CON0 = 0x48000 + 0x40; LITCORECRU holds its mode.
        PllId::LPLL => PllConfig {
            con_offset: 0x48040,
            mode: Some((0x40280, 0)),
            ddr_double: false,
        },
        PllId::VPLL => PllConfig {
            con_offset: 0x0160,
            mode: Some((0x00280, 4)),
            ddr_double: false,
        },
        PllId::AUPLL => PllConfig {
            con_offset: 0x0180,
            mode: Some((0x00280, 6)),
            ddr_double: false,
        },
        PllId::CPLL => PllConfig {
            con_offset: 0x01a0,
            mode: Some((0x00280, 8)),
            ddr_double: false,
        },
        PllId::GPLL => PllConfig {
            con_offset: 0x01c0,
            mode: Some((0x00280, 2)),
            ddr_double: false,
        },
        PllId::PPLL => PllConfig {
            con_offset: 0x8200,
            mode: None,
            ddr_double: true,
        },
    }
}

impl Cru {
    /// Reads and decodes one PLL without touching any register.
    pub fn pll_info(&self, id: PllId) -> ClockResult<PllInfo> {
        let cfg = config(id);
        let con0 = self.read(cfg.con_offset);
        let con1 = self.read(cfg.con_offset + PLL_CON1_OFFSET);
        let con2 = self.read(cfg.con_offset + PLL_CON2_OFFSET);
        let con6 = self.read(cfg.con_offset + PLL_CON6_OFFSET);

        let mode = match cfg.mode {
            Some((offset, shift)) => (self.read(offset) >> shift) & PLL_MODE_MASK,
            None => PLL_MODE_NORMAL,
        };
        let m = con0 & PLLCON0_M_MASK;
        let p = con1 & PLLCON1_P_MASK;
        let s = (con1 & (PLLCON1_S_MASK << PLLCON1_S_SHIFT)) >> PLLCON1_S_SHIFT;
        let k = con2 & PLLCON2_K_MASK;

        let rate_hz = match mode {
            PLL_MODE_SLOW => OSC_HZ,
            PLL_MODE_DEEP => 32768,
            PLL_MODE_NORMAL => decode_rate(m, p, s, k, cfg.ddr_double)
                .map_err(|reason| ClockError::rate_read_failed(id.clk_id(), reason))?,
            _ => {
                return Err(ClockError::rate_read_failed(
                    id.clk_id(),
                    "reserved pll mode",
                ));
            }
        };

        Ok(PllInfo {
            rate_hz,
            mode,
            locked: (con6 >> PLLCON6_LOCK_SHIFT) & 1 != 0,
            powered_down: con1 & PLLCON1_PWRDOWN != 0,
            m,
            p,
            s,
            k,
        })
    }

    /// Returns the decoded output frequency of one PLL.
    pub fn pll_get_rate(&self, id: PllId) -> ClockResult<u64> {
        self.pll_info(id).map(|info| info.rate_hz)
    }
}

/// RK3576 PLL output: `((OSC / P) * M +/- OSC * K / (P * 65536)) >> S`,
/// doubled for the DDR-type PPLL.
fn decode_rate(m: u32, p: u32, s: u32, k: u32, ddr_double: bool) -> Result<u64, &'static str> {
    if p == 0 {
        return Err("pll p is zero");
    }
    if s > 6 {
        return Err("pll s out of range");
    }

    let p = u64::from(p);
    let mut rate = (OSC_HZ / p) * u64::from(m);

    if k & 0x8000 != 0 {
        let magnitude = u64::from((!k).wrapping_add(1) & PLLCON2_K_MASK);
        rate -= OSC_HZ * magnitude / (p * 65536);
    } else {
        rate += OSC_HZ * u64::from(k) / (p * 65536);
    }

    rate >>= s;
    Ok(if ddr_double { rate * 2 } else { rate })
}

/// Programs one PLL's registers into normal mode for host tests. Kept out of
/// production builds; CRU parent-rate tests use it to model the handoff state.
#[cfg(test)]
pub(super) fn set_pll_registers(registers: &mut [u32], id: PllId, m: u32, p: u32, s: u32, k: u32) {
    let cfg = config(id);
    let index = |offset: u32| offset as usize / 4;
    registers[index(cfg.con_offset)] = m;
    registers[index(cfg.con_offset + PLL_CON1_OFFSET)] = (s << PLLCON1_S_SHIFT) | p;
    registers[index(cfg.con_offset + PLL_CON2_OFFSET)] = k;
    registers[index(cfg.con_offset + PLL_CON6_OFFSET)] = 1 << PLLCON6_LOCK_SHIFT;
    if let Some((offset, shift)) = cfg.mode {
        registers[index(offset)] |= PLL_MODE_NORMAL << shift;
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use core::ptr::NonNull;

    use super::*;

    const REGISTER_WORDS: usize = 0x5_0000 / 4;

    fn index(offset: u32) -> usize {
        offset as usize / 4
    }

    fn set_pll(registers: &mut [u32], id: PllId, m: u32, p: u32, s: u32, k: u32) {
        set_pll_registers(registers, id, m, p, s, k);
    }

    fn cru_with(registers: &mut [u32]) -> Cru {
        let base = NonNull::new(registers.as_mut_ptr().cast()).unwrap();
        Cru::new(base, base)
    }

    #[test]
    fn decodes_handoff_rates_for_all_plls() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        set_pll(&mut registers, PllId::BPLL, 272, 2, 2, 0);
        set_pll(&mut registers, PllId::LPLL, 272, 2, 2, 0);
        set_pll(&mut registers, PllId::VPLL, 198, 2, 2, 0);
        set_pll(&mut registers, PllId::AUPLL, 262, 2, 2, 9437);
        set_pll(&mut registers, PllId::CPLL, 500, 3, 2, 0);
        set_pll(&mut registers, PllId::GPLL, 198, 2, 1, 0);
        set_pll(&mut registers, PllId::PPLL, 325, 3, 2, 0);
        let cru = cru_with(&mut registers);

        assert_eq!(cru.pll_get_rate(PllId::BPLL).unwrap(), 816_000_000);
        assert_eq!(cru.pll_get_rate(PllId::LPLL).unwrap(), 816_000_000);
        assert_eq!(cru.pll_get_rate(PllId::VPLL).unwrap(), 594_000_000);
        assert_eq!(cru.pll_get_rate(PllId::AUPLL).unwrap(), 786_431_991);
        assert_eq!(cru.pll_get_rate(PllId::CPLL).unwrap(), 1_000_000_000);
        assert_eq!(cru.pll_get_rate(PllId::GPLL).unwrap(), 1_188_000_000);
        assert_eq!(cru.pll_get_rate(PllId::PPLL).unwrap(), 1_300_000_000);
    }

    #[test]
    fn reports_lock_and_power_state() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        set_pll(&mut registers, PllId::GPLL, 198, 2, 1, 0);
        let cfg = config(PllId::GPLL);
        registers[index(cfg.con_offset + PLL_CON1_OFFSET)] |= PLLCON1_PWRDOWN;
        let cru = cru_with(&mut registers);

        let info = cru.pll_info(PllId::GPLL).unwrap();
        assert!(info.locked);
        assert!(info.powered_down);
        assert_eq!(info.mode, PLL_MODE_NORMAL);
        assert_eq!((info.m, info.p, info.s, info.k), (198, 2, 1, 0));
    }

    #[test]
    fn slow_and_deep_modes_return_fixed_rates() {
        let mut registers = vec![0_u32; REGISTER_WORDS];
        set_pll(&mut registers, PllId::CPLL, 500, 3, 2, 0);
        let cfg = config(PllId::CPLL);
        let Some((offset, shift)) = cfg.mode else {
            unreachable!();
        };
        registers[index(offset)] = PLL_MODE_SLOW << shift;
        let cru = cru_with(&mut registers);
        assert_eq!(cru.pll_get_rate(PllId::CPLL).unwrap(), OSC_HZ);

        registers[index(offset)] = PLL_MODE_DEEP << shift;
        assert_eq!(cru.pll_get_rate(PllId::CPLL).unwrap(), 32768);
    }

    #[test]
    fn negative_fraction_is_subtracted() {
        // K = 0xffff = -1; 1188 MHz - (24 MHz / (2 * 65536)) / 2.
        assert_eq!(
            decode_rate(198, 2, 1, 0xffff, false).unwrap(),
            1_187_999_908
        );
    }

    #[test]
    fn invalid_parameters_are_rejected() {
        assert_eq!(decode_rate(198, 0, 1, 0, false), Err("pll p is zero"));
        assert_eq!(decode_rate(198, 2, 7, 0, false), Err("pll s out of range"));

        let mut registers = vec![0_u32; REGISTER_WORDS];
        set_pll(&mut registers, PllId::GPLL, 198, 2, 1, 0);
        let cfg = config(PllId::GPLL);
        registers[index(cfg.con_offset + PLL_CON1_OFFSET)] = 0;
        let cru = cru_with(&mut registers);
        assert!(matches!(
            cru.pll_get_rate(PllId::GPLL),
            Err(ClockError::RateReadFailed { .. })
        ));
    }

    #[test]
    fn ids_round_trip_through_names_and_clk_ids() {
        for id in ALL_PLLS {
            assert_eq!(PllId::from_name(id.name()), Some(id));
            assert_eq!(PllId::from_clk_id(id.clk_id()), Some(id));
        }
        assert_eq!(PllId::from_name("spll"), None);
        assert_eq!(PllId::from_clk_id(ClkId::new(8)), None);
    }
}

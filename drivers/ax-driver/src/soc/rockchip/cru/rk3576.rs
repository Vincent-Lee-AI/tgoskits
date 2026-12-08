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

use ax_sync::RawSpinLock;
use fdt_edit::Phandle;
use log::info;
use rdrive::{probe::OnProbeError, register::ProbeFdt};
use rockchip_soc::{Cru, SocType};

use super::{ClkDrv, ResetDrv};
use crate::{
    mmio::iomap,
    soc::rockchip::pinctrl::{live_fdt, map_phandle_reg},
};

crate::model_register!(
    name: "Rockchip RK3576 CRU",
    level: ProbeLevel::PostKernel,
    priority: ProbePriority::CLK,
    probe_kinds: &[
        ProbeKind::Fdt {
            compatibles: &["rockchip,rk3576-cru"],
            on_probe: probe
        }
    ],
);

fn probe(probe: ProbeFdt<'_>) -> Result<(), OnProbeError> {
    let (info, plat_dev) = probe.into_parts();
    let base_reg =
        info.node.regs().into_iter().next().ok_or_else(|| {
            OnProbeError::other(alloc::format!("[{}] has no reg", info.node.name()))
        })?;

    let fdt = live_fdt()?;
    let grf_phandle = info
        .node
        .as_node()
        .get_property("rockchip,grf")
        .and_then(|prop| prop.get_u32())
        .map(Phandle::from)
        .ok_or_else(|| {
            OnProbeError::other(alloc::format!("[{}] has no rockchip,grf", info.node.name()))
        })?;
    let grf_base = map_phandle_reg(fdt, grf_phandle, "cru rockchip,grf")?;

    info!(
        "RK3576 CRU reg: addr={:#x}, size={:#x}, rockchip,grf={:?}, grf_addr={:#x}",
        base_reg.address as usize,
        base_reg.size.unwrap_or(0),
        grf_phandle,
        grf_base.as_ptr() as usize
    );

    let mmio_base = iomap(
        base_reg.address as usize,
        base_reg.size.unwrap_or(0x50000) as usize,
    )?;
    let cru = alloc::sync::Arc::new(RawSpinLock::new(Cru::new(
        SocType::Rk3576,
        mmio_base,
        grf_base,
    )));

    #[cfg(feature = "rk3576-test")]
    plat_dev.register(Rk3576Sysreg::new("rk3576-sysreg", cru.clone()));

    plat_dev.register(rdif_reset::Reset::new(ResetDrv::new(
        "rk3576-cru-reset",
        cru.clone(),
    )));
    plat_dev.register(rdif_clk::Clk::new(ClkDrv::new("rk3576-cru-clock", cru)));
    info!("RK3576 CRU clock/reset registered successfully");
    Ok(())
}

/// Test-only provider exposing the CRU's bounded PMU0 GRF view.
#[cfg(feature = "rk3576-test")]
pub(crate) struct Rk3576Sysreg {
    name: &'static str,
    inner: alloc::sync::Arc<RawSpinLock<Cru>>,
}

#[cfg(feature = "rk3576-test")]
impl Rk3576Sysreg {
    pub(crate) fn new(name: &'static str, inner: alloc::sync::Arc<RawSpinLock<Cru>>) -> Self {
        Self { name, inner }
    }

    pub(crate) fn read32(&self, offset: usize) -> Result<u32, rockchip_soc::SysconError> {
        super::lock_cru(&self.inner).sysreg_read32(offset)
    }
}

#[cfg(feature = "rk3576-test")]
impl rdrive::DriverGeneric for Rk3576Sysreg {
    fn name(&self) -> &str {
        self.name
    }
}

#[cfg(feature = "rk3576-test")]
unsafe impl Send for Rk3576Sysreg {}

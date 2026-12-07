use alloc::format;
use core::sync::atomic::{AtomicBool, Ordering};

use fdt_edit::Fdt;
use log::info;
#[cfg(target_arch = "x86_64")]
use rdrive::probe::acpi::AcpiResourceAddress;
use rdrive::{
    probe::{
        OnProbeError,
        acpi::{AcpiId, AcpiInfo, ProbeAcpi},
    },
    register::ProbeFdt,
};
use some_serial::ns16550 as serial_ns16550;

#[cfg(target_arch = "x86_64")]
use super::BindingIrq;
use super::{
    PlatformSerialDevice, ProbedUart, acpi_serial_device_info, erase_uart, prop_u32,
    serial_device_info,
};

const ACPI_NS16550_CLOCK: u32 = 1_843_200;
const ACPI_NS16550_REG_WIDTH: usize = 1;
const RK3576_UART_CLOCK: u32 = 24_000_000;
#[cfg(target_arch = "x86_64")]
const LEGACY_COM1_PORT: u16 = 0x3f8;
#[cfg(target_arch = "x86_64")]
const LEGACY_COM1_ISA_IRQ: u8 = 4;

static CONSOLE_PATH_WARNED: AtomicBool = AtomicBool::new(false);

model_register!(
    name: "NS16550 serial (pre-kernel console)",
    level: ProbeLevel::PreKernel,
    priority: ProbePriority::DEFAULT,
    probe_kinds: &[
        ProbeKind::Fdt {
            compatibles: &["snps,dw-apb-uart", "ns16550a", "ns16550"],
            on_probe: probe_pre_kernel
        },
        ProbeKind::Acpi {
            ids: &[
                AcpiId {
                    hid: "PNP0501",
                    cids: &[],
                },
                AcpiId {
                    hid: "PNP0500",
                    cids: &[],
                },
            ],
            on_probe: probe_acpi
        },
        #[cfg(target_arch = "x86_64")]
        ProbeKind::Acpi {
            ids: &[],
            on_probe: probe_legacy_com1
        },
    ],
);

model_register!(
    name: "NS16550 serial (post-kernel)",
    level: ProbeLevel::PostKernel,
    priority: ProbePriority::DEFAULT,
    probe_kinds: &[ProbeKind::Fdt {
        compatibles: &["rockchip,rk3576-uart"],
        on_probe: probe_post_kernel
    }],
);

#[cfg(target_arch = "x86_64")]
fn probe_legacy_com1(probe: ProbeAcpi<'_>) -> Result<(), OnProbeError> {
    let route = probe
        .info()
        .root
        .routing()
        .resolve_isa_irq(LEGACY_COM1_ISA_IRQ)
        .ok_or_else(|| OnProbeError::other("legacy COM1 IRQ4 has no ACPI I/O APIC route"))?;
    let serial = erase_uart(serial_ns16550::Ns16550::new_port(
        LEGACY_COM1_PORT,
        ACPI_NS16550_CLOCK,
    ));

    info!("Legacy x86 COM1 fallback registered successfully");
    probe.register_root_resource_device(
        AcpiResourceAddress::io(u64::from(LEGACY_COM1_PORT)),
        PlatformSerialDevice::new(
            serial,
            "legacy/com1".into(),
            Some(0),
            usize::from(LEGACY_COM1_PORT),
            Some(BindingIrq::from(route)),
        ),
    );
    Ok(())
}

fn probe_pre_kernel(probe: ProbeFdt<'_>) -> Result<(), OnProbeError> {
    let info = probe.info();
    if !is_console_node(info) && is_rk3576_uart(info) {
        return Err(OnProbeError::NotMatch);
    }
    probe_serial(probe, false)
}

fn probe_post_kernel(probe: ProbeFdt<'_>) -> Result<(), OnProbeError> {
    let info = probe.info();
    if is_console_node(info) || !is_rk3576_uart(info) {
        return Err(OnProbeError::NotMatch);
    }
    probe_serial(probe, true)
}

fn is_rk3576_uart(info: &rdrive::register::FdtInfo<'_>) -> bool {
    info.node
        .as_node()
        .compatibles()
        .any(|compatible| compatible == "rockchip,rk3576-uart")
}

fn is_console_node(info: &rdrive::register::FdtInfo<'_>) -> bool {
    let path = info.node.path();
    rdrive::with_fdt(|fdt| console_node_path(fdt).is_some_and(|console| console == path))
        .unwrap_or_else(|| {
            if !CONSOLE_PATH_WARNED.swap(true, Ordering::Relaxed) {
                log::warn!("cannot resolve console UART path from FDT; treating all UARTs as non-console");
            }
            false
        })
}

/// Resolves the console UART path from `/chosen/stdout-path`, falling back to
/// the `serial0` alias. Options after `:` are ignored, and alias-style values
/// are resolved through `/aliases`.
fn console_node_path(fdt: &Fdt) -> Option<alloc::string::String> {
    let chosen_path = (|| {
        let chosen = fdt.get_by_path("/chosen")?;
        let stdout_path = chosen.as_node().get_property("stdout-path")?.as_str()?;
        let token = stdout_path.split(':').next().unwrap_or(stdout_path);
        resolve_fdt_path(fdt, token)
    })();
    chosen_path.or_else(|| resolve_fdt_path(fdt, "serial0"))
}

fn resolve_fdt_path(fdt: &Fdt, token: &str) -> Option<alloc::string::String> {
    if token.starts_with('/') {
        return Some(token.into());
    }
    let aliases = fdt.get_by_path("/aliases")?;
    let path = aliases.as_node().get_property(token)?.as_str()?;
    Some(path.into())
}

fn probe_serial(probe: ProbeFdt<'_>, use_clock_provider: bool) -> Result<(), OnProbeError> {
    let (info, plat_dev) = probe.into_parts();

    info!("Probing NS16550 serial device: {}", info.node.name());
    let base_reg = info
        .node
        .regs()
        .into_iter()
        .next()
        .ok_or_else(|| OnProbeError::other(format!("[{}] has no reg", info.node.name())))?;

    let mmio_size = base_reg.size.unwrap_or(0x1000) as usize;
    let mmio_base = crate::mmio::iomap(base_reg.address as usize, mmio_size)?;
    let node = info.node.as_node();
    let reg_width = prop_u32(node, "reg-io-width").unwrap_or(1) as usize;
    let reg_shift = prop_u32(node, "reg-shift").map(|shift| 1usize << shift);
    let ns16550_width = reg_shift.unwrap_or(reg_width);
    let mut serial: Option<ProbedUart> = None;

    for compatible in node.compatibles() {
        if compatible == "snps,dw-apb-uart" {
            let clock_freq = if use_clock_provider {
                resolve_rk3576_uart_clock(&info)?
            } else {
                let default_clock = if node.compatibles().any(|compatible| {
                    matches!(compatible, "rockchip,rk3588-uart" | "rockchip,rk3576-uart")
                }) {
                    RK3576_UART_CLOCK
                } else {
                    serial_ns16550::dw_apb::SG2002_UART_CLOCK
                };
                prop_u32(node, "clock-frequency").unwrap_or(default_clock)
            };
            let mut raw = serial_ns16550::DwApbUart::new_raw(mmio_base, clock_freq);
            if use_clock_provider {
                info!(
                    "[{}] RK3576 UART clock_hz={}",
                    info.node.path(),
                    clock_freq
                );
                raw.init_with_baud_clk(serial_ns16550::dw_apb::DEFAULT_BAUDRATE, clock_freq);
            }
            serial = Some(erase_uart(raw));
            break;
        }

        if matches!(compatible, "ns16550a" | "ns16550") {
            let clock_freq = prop_u32(node, "clock-frequency").unwrap_or(24_000_000);
            let raw = serial_ns16550::Ns16550::new_mmio(mmio_base, clock_freq, ns16550_width);
            serial = Some(erase_uart(raw));
            break;
        }
    }

    let serial = serial.ok_or(OnProbeError::NotMatch)?;
    let device_info = serial_device_info(&info, &base_reg);

    info!(
        "NS16550 serial@{:#x} registered successfully",
        serial.hardware.register_base
    );
    plat_dev.register(PlatformSerialDevice::new(
        serial,
        device_info.path,
        device_info.alias_index,
        device_info.paddr,
        device_info.irq,
    ));
    Ok(())
}

/// Resolves the UART input clock through `rdif_clk`, enables the declared
/// clocks, and makes sure the baud clock is exactly 24 MHz before the UART is
/// initialized.
fn resolve_rk3576_uart_clock(info: &rdrive::register::FdtInfo<'_>) -> Result<u32, OnProbeError> {
    let node = info.node.as_node();
    if node.get_property("clock-names").is_none() {
        return Ok(RK3576_UART_CLOCK);
    }

    let report = info.prepare_resources(
        rdrive::probe::fdt::ResourcePrepareConfig::default()
            .with_named_clock_rate("baudclk"),
    )?;
    let mut rate = report.clock_rate("baudclk").ok_or_else(|| {
        OnProbeError::other(format!(
            "[{}] clock-names has no baudclk entry",
            info.node.name()
        ))
    })?;

    if rate != u64::from(RK3576_UART_CLOCK) {
        let clock = info.find_clock_line_by_name("baudclk")?.ok_or_else(|| {
            OnProbeError::other(format!(
                "[{}] baudclk has no rdrive clock provider",
                info.node.name()
            ))
        })?;
        clock.set_rate(u64::from(RK3576_UART_CLOCK))?;
        rate = clock.rate()?;
        if rate != u64::from(RK3576_UART_CLOCK) {
            return Err(OnProbeError::other(format!(
                "[{}] baudclk is {rate} Hz after set_rate, expected {RK3576_UART_CLOCK}",
                info.node.name()
            )));
        }
    }

    u32::try_from(rate).map_err(|_| {
        OnProbeError::other(format!(
            "[{}] baudclk rate {rate} does not fit into u32",
            info.node.name()
        ))
    })
}

struct AcpiSerialResource {
    serial: ProbedUart,
    paddr: usize,
}

fn probe_acpi(probe: ProbeAcpi<'_>) -> Result<(), OnProbeError> {
    let info = probe.info();

    info!("Probing ACPI NS16550 serial device: {}", info.path);
    let resource = if let Some(resource) = acpi_io_serial(info)? {
        resource
    } else {
        acpi_mmio_serial(info)?
    };
    let device_info = acpi_serial_device_info(info, resource.paddr);
    let plat_dev = probe.into_platform_device();

    info!(
        "ACPI NS16550 serial@{:#x} registered successfully",
        resource.paddr
    );
    plat_dev.register(PlatformSerialDevice::new(
        resource.serial,
        device_info.path,
        device_info.alias_index,
        device_info.paddr,
        device_info.irq,
    ));
    Ok(())
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn acpi_io_serial(info: &AcpiInfo<'_>) -> Result<Option<AcpiSerialResource>, OnProbeError> {
    let Some(range) = info.io_ranges().first() else {
        return Ok(None);
    };
    let port = u16::try_from(range.base).map_err(|_| {
        OnProbeError::other(format!(
            "{} has invalid ACPI serial I/O base {:#x}",
            info.path, range.base
        ))
    })?;
    let raw = serial_ns16550::Ns16550::new_port(port, ACPI_NS16550_CLOCK);
    let serial = erase_uart(raw);
    Ok(Some(AcpiSerialResource {
        serial,
        paddr: usize::from(port),
    }))
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
fn acpi_io_serial(_info: &AcpiInfo<'_>) -> Result<Option<AcpiSerialResource>, OnProbeError> {
    Ok(None)
}

fn acpi_mmio_serial(info: &AcpiInfo<'_>) -> Result<AcpiSerialResource, OnProbeError> {
    let range = info.memory_ranges().first().ok_or_else(|| {
        OnProbeError::other(format!(
            "{} has no ACPI serial I/O port or MMIO resource",
            info.path
        ))
    })?;
    let paddr = usize::try_from(range.base).map_err(|_| {
        OnProbeError::other(format!(
            "{} has invalid ACPI serial MMIO base {:#x}",
            info.path, range.base
        ))
    })?;
    let mmio_size = usize::try_from(range.size).unwrap_or(0x1000).max(0x1000);
    let mmio_base = crate::mmio::iomap(paddr, mmio_size)?;
    let raw =
        serial_ns16550::Ns16550::new_mmio(mmio_base, ACPI_NS16550_CLOCK, ACPI_NS16550_REG_WIDTH);
    let serial = erase_uart(raw);
    Ok(AcpiSerialResource { serial, paddr })
}

#[cfg(test)]
mod tests {
    use fdt_edit::{Fdt, Node, Property};

    use super::*;

    #[test]
    fn console_path_resolves_alias_stdout_path_and_ignores_options() {
        let fdt = fdt_with_chosen(Some("serial2:1500000n8"));
        assert_eq!(
            console_node_path(&fdt).as_deref(),
            Some("/serial@2ad50000")
        );
    }

    #[test]
    fn console_path_accepts_absolute_stdout_path() {
        let fdt = fdt_with_chosen(Some("/serial@2ad50000:115200n8"));
        assert_eq!(
            console_node_path(&fdt).as_deref(),
            Some("/serial@2ad50000")
        );
    }

    #[test]
    fn console_path_falls_back_to_serial0_alias() {
        let fdt = fdt_with_chosen(None);
        assert_eq!(
            console_node_path(&fdt).as_deref(),
            Some("/serial@2ad40000")
        );
    }

    #[test]
    fn console_path_falls_back_to_serial0_when_stdout_path_is_unresolvable() {
        let fdt = fdt_with_chosen(Some("uart9:115200n8"));
        assert_eq!(
            console_node_path(&fdt).as_deref(),
            Some("/serial@2ad40000")
        );
    }

    fn fdt_with_chosen(chosen: Option<&str>) -> Fdt {
        let mut fdt = Fdt::new();
        let root = fdt.root_id();
        let aliases = fdt.add_node(root, Node::new("aliases"));
        fdt.node_mut(aliases)
            .unwrap()
            .set_property(prop_str("serial0", "/serial@2ad40000"));
        fdt.node_mut(aliases)
            .unwrap()
            .set_property(prop_str("serial2", "/serial@2ad50000"));
        if let Some(value) = chosen {
            let chosen = fdt.add_node(root, Node::new("chosen"));
            fdt.node_mut(chosen)
                .unwrap()
                .set_property(prop_str("stdout-path", value));
        }
        fdt
    }

    fn prop_str(name: &str, value: &str) -> Property {
        let mut data = alloc::vec::Vec::new();
        data.extend_from_slice(value.as_bytes());
        data.push(0);
        Property::new(name, data)
    }
}

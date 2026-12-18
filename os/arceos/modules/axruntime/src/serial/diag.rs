//! Feature-gated throughput diagnostics for one serial runtime.
//!
//! Counters observe the existing worker/service path without changing any
//! decision in it. Enabled only by `serial-diag` (test-kernel builds); the
//! production preset compiles this module out entirely.

use core::sync::atomic::{AtomicU64, Ordering};

/// Relaxed atomic diagnostic counters for one UART runtime.
pub(super) struct SerialDiag {
    tx_calls: AtomicU64,
    tx_zero_calls: AtomicU64,
    tx_bytes: AtomicU64,
    tx_burst_lt8: AtomicU64,
    tx_burst_lt16: AtomicU64,
    tx_burst_eq16: AtomicU64,
    tx_burst_lt32: AtomicU64,
    tx_burst_lt64: AtomicU64,
    tx_burst_ge64: AtomicU64,
    tx_space_events: AtomicU64,
    tx_gap_count: AtomicU64,
    tx_gap_us_sum: AtomicU64,
    tx_gap_us_max: AtomicU64,
    tx_budget_yields: AtomicU64,
    rx_calls: AtomicU64,
    rx_samples: AtomicU64,
    rx_budget_yields: AtomicU64,
    loop_iters: AtomicU64,
    wait_calls: AtomicU64,
    tx_wouldblock: AtomicU64,
}

/// Point-in-time copy of the diagnostic counters.
#[derive(Clone, Copy, Debug, Default)]
pub struct SerialDiagSnapshot {
    pub tx_calls: u64,
    pub tx_zero_calls: u64,
    pub tx_bytes: u64,
    pub tx_burst_lt8: u64,
    pub tx_burst_lt16: u64,
    pub tx_burst_eq16: u64,
    pub tx_burst_lt32: u64,
    pub tx_burst_lt64: u64,
    pub tx_burst_ge64: u64,
    pub tx_space_events: u64,
    pub tx_gap_count: u64,
    pub tx_gap_us_sum: u64,
    pub tx_gap_us_max: u64,
    pub tx_budget_yields: u64,
    pub rx_calls: u64,
    pub rx_samples: u64,
    pub rx_budget_yields: u64,
    pub loop_iters: u64,
    pub wait_calls: u64,
    pub tx_wouldblock: u64,
}

impl SerialDiag {
    pub(super) const fn new() -> Self {
        Self {
            tx_calls: AtomicU64::new(0),
            tx_zero_calls: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
            tx_burst_lt8: AtomicU64::new(0),
            tx_burst_lt16: AtomicU64::new(0),
            tx_burst_eq16: AtomicU64::new(0),
            tx_burst_lt32: AtomicU64::new(0),
            tx_burst_lt64: AtomicU64::new(0),
            tx_burst_ge64: AtomicU64::new(0),
            tx_space_events: AtomicU64::new(0),
            tx_gap_count: AtomicU64::new(0),
            tx_gap_us_sum: AtomicU64::new(0),
            tx_gap_us_max: AtomicU64::new(0),
            tx_budget_yields: AtomicU64::new(0),
            rx_calls: AtomicU64::new(0),
            rx_samples: AtomicU64::new(0),
            rx_budget_yields: AtomicU64::new(0),
            loop_iters: AtomicU64::new(0),
            wait_calls: AtomicU64::new(0),
            tx_wouldblock: AtomicU64::new(0),
        }
    }

    pub(super) fn record_tx_call(&self, written: usize) {
        self.tx_calls.fetch_add(1, Ordering::Relaxed);
        match written {
            0 => self.tx_zero_calls.fetch_add(1, Ordering::Relaxed),
            1..=7 => self.tx_burst_lt8.fetch_add(1, Ordering::Relaxed),
            8..=15 => self.tx_burst_lt16.fetch_add(1, Ordering::Relaxed),
            16 => self.tx_burst_eq16.fetch_add(1, Ordering::Relaxed),
            17..=31 => self.tx_burst_lt32.fetch_add(1, Ordering::Relaxed),
            32..=63 => self.tx_burst_lt64.fetch_add(1, Ordering::Relaxed),
            _ => self.tx_burst_ge64.fetch_add(1, Ordering::Relaxed),
        };
        if written != 0 {
            self.tx_bytes.fetch_add(written as u64, Ordering::Relaxed);
        }
    }

    pub(super) fn record_tx_space_event(&self) {
        self.tx_space_events.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_tx_gap(&self, gap_us: u64) {
        self.tx_gap_count.fetch_add(1, Ordering::Relaxed);
        self.tx_gap_us_sum.fetch_add(gap_us, Ordering::Relaxed);
        self.tx_gap_us_max.fetch_max(gap_us, Ordering::Relaxed);
    }

    pub(super) fn record_tx_budget_yield(&self) {
        self.tx_budget_yields.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_rx_service(&self, samples: usize) {
        self.rx_calls.fetch_add(1, Ordering::Relaxed);
        self.rx_samples.fetch_add(samples as u64, Ordering::Relaxed);
    }

    pub(super) fn record_rx_budget_yield(&self) {
        self.rx_budget_yields.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_loop(&self) {
        self.loop_iters.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_wait(&self) {
        self.wait_calls.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_tx_wouldblock(&self) {
        self.tx_wouldblock.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn snapshot(&self) -> SerialDiagSnapshot {
        SerialDiagSnapshot {
            tx_calls: self.tx_calls.load(Ordering::Relaxed),
            tx_zero_calls: self.tx_zero_calls.load(Ordering::Relaxed),
            tx_bytes: self.tx_bytes.load(Ordering::Relaxed),
            tx_burst_lt8: self.tx_burst_lt8.load(Ordering::Relaxed),
            tx_burst_lt16: self.tx_burst_lt16.load(Ordering::Relaxed),
            tx_burst_eq16: self.tx_burst_eq16.load(Ordering::Relaxed),
            tx_burst_lt32: self.tx_burst_lt32.load(Ordering::Relaxed),
            tx_burst_lt64: self.tx_burst_lt64.load(Ordering::Relaxed),
            tx_burst_ge64: self.tx_burst_ge64.load(Ordering::Relaxed),
            tx_space_events: self.tx_space_events.load(Ordering::Relaxed),
            tx_gap_count: self.tx_gap_count.load(Ordering::Relaxed),
            tx_gap_us_sum: self.tx_gap_us_sum.load(Ordering::Relaxed),
            tx_gap_us_max: self.tx_gap_us_max.load(Ordering::Relaxed),
            tx_budget_yields: self.tx_budget_yields.load(Ordering::Relaxed),
            rx_calls: self.rx_calls.load(Ordering::Relaxed),
            rx_samples: self.rx_samples.load(Ordering::Relaxed),
            rx_budget_yields: self.rx_budget_yields.load(Ordering::Relaxed),
            loop_iters: self.loop_iters.load(Ordering::Relaxed),
            wait_calls: self.wait_calls.load(Ordering::Relaxed),
            tx_wouldblock: self.tx_wouldblock.load(Ordering::Relaxed),
        }
    }

    pub(super) fn reset(&self) {
        self.tx_calls.store(0, Ordering::Relaxed);
        self.tx_zero_calls.store(0, Ordering::Relaxed);
        self.tx_bytes.store(0, Ordering::Relaxed);
        self.tx_burst_lt8.store(0, Ordering::Relaxed);
        self.tx_burst_lt16.store(0, Ordering::Relaxed);
        self.tx_burst_eq16.store(0, Ordering::Relaxed);
        self.tx_burst_lt32.store(0, Ordering::Relaxed);
        self.tx_burst_lt64.store(0, Ordering::Relaxed);
        self.tx_burst_ge64.store(0, Ordering::Relaxed);
        self.tx_space_events.store(0, Ordering::Relaxed);
        self.tx_gap_count.store(0, Ordering::Relaxed);
        self.tx_gap_us_sum.store(0, Ordering::Relaxed);
        self.tx_gap_us_max.store(0, Ordering::Relaxed);
        self.tx_budget_yields.store(0, Ordering::Relaxed);
        self.rx_calls.store(0, Ordering::Relaxed);
        self.rx_samples.store(0, Ordering::Relaxed);
        self.rx_budget_yields.store(0, Ordering::Relaxed);
        self.loop_iters.store(0, Ordering::Relaxed);
        self.wait_calls.store(0, Ordering::Relaxed);
        self.tx_wouldblock.store(0, Ordering::Relaxed);
    }
}

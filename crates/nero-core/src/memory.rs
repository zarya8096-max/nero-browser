use crate::intern::{interner_stats, InternerStats};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryPressure {
    Normal,
    Soft,
    Hard,
    Critical,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MemoryBudget {
    /// Soft RAM budget ceiling in bytes (default: adaptive 25% of host RAM, clamped 1–4 GiB).
    pub max_bytes: usize,
    /// Fraction of budget at which Hot tabs are demoted to Warm (default: 0.60).
    pub soft_ratio: f64,
    /// Fraction of budget at which Warm tabs are LZ4-frozen (default: 0.80).
    pub hard_ratio: f64,
    /// Maximum number of simultaneously Hot (unpacked + layout/AX cached) tabs.
    pub max_hot_tabs: usize,
    /// Maximum number of simultaneously Warm (unpacked DOM, evicted layout/AX) tabs.
    pub max_warm_tabs: usize,
}

fn read_host_total_ram_mb() -> Option<usize> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
            for line in meminfo.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    let kb: usize = rest.split_whitespace().next()?.parse().ok()?;
                    return Some(kb / 1024);
                }
            }
        }
    }
    None
}

impl Default for MemoryBudget {
    fn default() -> Self {
        Self::adaptive()
    }
}

impl MemoryBudget {
    /// Adaptive soft budget: 25% of host RAM on Linux/Android, clamped to [1024, 4096] MiB.
    /// Idle tabs still LZ4-freeze and release JS heaps automatically, keeping usage minimal.
    pub fn adaptive() -> Self {
        let total_mb = read_host_total_ram_mb().unwrap_or(8192);
        let max_mb = (total_mb / 4).clamp(1024, 4096);
        Self {
            max_bytes: max_mb * 1024 * 1024,
            soft_ratio: 0.60,
            hard_ratio: 0.80,
            max_hot_tabs: 96,
            max_warm_tabs: 512,
        }
    }

    pub fn with_max_mb(mb: usize) -> Self {
        if mb == 0 {
            return Self::adaptive();
        }
        let max_bytes = mb.max(32) * 1024 * 1024;
        Self {
            max_bytes,
            ..Self::adaptive()
        }
    }

    pub fn classify(&self, current_bytes: usize) -> MemoryPressure {
        let ratio = current_bytes as f64 / self.max_bytes.max(1) as f64;
        if ratio >= 0.95 {
            MemoryPressure::Critical
        } else if ratio >= self.hard_ratio {
            MemoryPressure::Hard
        } else if ratio >= self.soft_ratio {
            MemoryPressure::Soft
        } else {
            MemoryPressure::Normal
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct SystemMemory {
    pub rss_bytes: usize,
    pub vsize_bytes: usize,
}

impl SystemMemory {
    /// Reads real OS Resident Set Size (RSS) of the current process.
    /// Uses `/proc/self/statm` on Linux/Android for accurate, zero-allocation live tracking.
    pub fn sample() -> Self {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
                let mut parts = statm.split_whitespace();
                let vsize_pages: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let rss_pages: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let page_size = 4096usize;
                return Self {
                    rss_bytes: rss_pages.saturating_mul(page_size),
                    vsize_bytes: vsize_pages.saturating_mul(page_size),
                };
            }
        }
        Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryReport {
    pub process_rss_bytes: usize,
    pub process_rss_mb: f64,
    pub budget_bytes: usize,
    pub budget_mb: f64,
    pub utilization_pct: f64,
    pub pressure: MemoryPressure,
    pub total_tabs: usize,
    pub hot_tabs: usize,
    pub warm_tabs: usize,
    pub frozen_tabs: usize,
    pub escalated_tabs: usize,
    pub accounted_tab_bytes: usize,
    pub avg_bytes_per_tab: usize,
    pub avg_rss_bytes_per_tab: usize,
    pub shared_css_entries: usize,
    pub shared_resource_entries: usize,
    pub interner: InternerStats,
}

impl MemoryReport {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        budget: &MemoryBudget,
        hot_tabs: usize,
        warm_tabs: usize,
        frozen_tabs: usize,
        escalated_tabs: usize,
        accounted_tab_bytes: usize,
        shared_css_entries: usize,
        shared_resource_entries: usize,
    ) -> Self {
        let sys = SystemMemory::sample();
        let effective = sys.rss_bytes.max(accounted_tab_bytes);
        let total_tabs = hot_tabs + warm_tabs + frozen_tabs + escalated_tabs;
        let denom = total_tabs.max(1);
        Self {
            process_rss_bytes: sys.rss_bytes,
            process_rss_mb: sys.rss_bytes as f64 / (1024.0 * 1024.0),
            budget_bytes: budget.max_bytes,
            budget_mb: budget.max_bytes as f64 / (1024.0 * 1024.0),
            utilization_pct: (effective as f64 / budget.max_bytes.max(1) as f64) * 100.0,
            pressure: budget.classify(effective),
            total_tabs,
            hot_tabs,
            warm_tabs,
            frozen_tabs,
            escalated_tabs,
            accounted_tab_bytes,
            avg_bytes_per_tab: accounted_tab_bytes / denom,
            avg_rss_bytes_per_tab: sys.rss_bytes / denom,
            shared_css_entries,
            shared_resource_entries,
            interner: interner_stats(),
        }
    }
}

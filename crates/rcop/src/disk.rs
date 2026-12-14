use std::path::PathBuf;
use std::process::ExitCode;

use rcop_core::{AllowlistRoot, CacheCategory, DeletionOutcome, SafetyGateError};
#[cfg(unix)]
use rcop_linux::disk::{allowlist_roots_from_options, scan_disk, DiskScanOptions};
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use rcop_linux::hygiene::{default_allowlist_roots, safe_delete_path};
#[cfg(target_os = "macos")]
use rcop_macos::hygiene::{default_macos_allowlist_roots, safe_delete_macos_path};
#[cfg(target_os = "windows")]
use rcop_windows::hygiene::{default_windows_allowlist_roots, safe_delete_windows_path};
use serde::Serialize;

pub struct DiskScanArgs {
    pub cache_roots: Vec<PathBuf>,
    pub dev_roots: Vec<PathBuf>,
    pub min_age_secs: u64,
    pub json: bool,
}

pub struct CleanArgs {
    pub paths: Vec<PathBuf>,
    pub cache_roots: Vec<PathBuf>,
    pub dev_roots: Vec<PathBuf>,
    pub dry_run: bool,
    pub allowlist_only: bool,
    pub yes: bool,
    pub json: bool,
}

#[derive(Debug, Serialize)]
struct CleanBlockedEntry {
    path: String,
    reason: String,
    error: SafetyGateError,
}

#[derive(Debug, Serialize)]
struct CleanReport {
    schema_version: u32,
    dry_run: bool,
    allowlist_only: bool,
    deleted_count: usize,
    deleted_bytes: u64,
    would_free_bytes: u64,
    blocked_count: usize,
    cleaned: Vec<DeletionOutcome>,
    blocked: Vec<CleanBlockedEntry>,
}

#[cfg(unix)]
fn build_scan_options(
    cache_roots: Vec<PathBuf>,
    dev_roots: Vec<PathBuf>,
    min_age_secs: u64,
) -> DiskScanOptions {
    if cache_roots.is_empty() && dev_roots.is_empty() {
        DiskScanOptions {
            min_age_secs,
            ..Default::default()
        }
    } else {
        DiskScanOptions {
            proc_root: PathBuf::from("/proc"),
            cache_roots: cache_roots
                .into_iter()
                .map(|p| (p, CacheCategory::UserCache))
                .collect(),
            dev_roots,
            include_system_probes: false,
            min_age_secs,
        }
    }
}

pub fn execute_disk_scan(args: DiskScanArgs) -> ExitCode {
    #[cfg(unix)]
    {
        let opts = build_scan_options(args.cache_roots, args.dev_roots, args.min_age_secs);
        let report = scan_disk(&opts);

        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("DiskScanReport serializes")
            );
        } else {
            println!(
                "reclaimable: {:.1} MiB ({} items) | safe: {:.1} MiB",
                report.total_reclaimable_bytes as f64 / (1024.0 * 1024.0),
                report.items.len(),
                report.safe_reclaimable_bytes as f64 / (1024.0 * 1024.0),
            );
            for m in &report.ram_mounts {
                println!(
                    "  mount {}: {:.1}/{:.1} MiB ({:.1}%){}",
                    m.mount,
                    m.used_bytes as f64 / (1024.0 * 1024.0),
                    m.total_bytes as f64 / (1024.0 * 1024.0),
                    m.used_percent,
                    if m.threshold_exceeded { " [WARN]" } else { "" }
                );
            }
            for item in report.items.iter().take(25) {
                println!(
                    "  {:>8.2} MiB  [{:>14}]  {}  ({})",
                    item.bytes as f64 / (1024.0 * 1024.0),
                    item.category.as_str(),
                    item.path,
                    item.lock_status
                );
            }
        }
        ExitCode::SUCCESS
    }
    #[cfg(not(unix))]
    {
        let _ = (args.cache_roots, args.dev_roots, args.min_age_secs);
        if args.json {
            println!("{{\"schema_version\":1,\"items\":[],\"total_reclaimable_bytes\":0}}");
        } else {
            println!("reclaimable: 0.0 MiB (0 items; pass --paths to `rcop clean` on Windows)");
        }
        ExitCode::SUCCESS
    }
}

pub fn execute_clean(args: CleanArgs) -> ExitCode {
    // Report-first default: dry_run is true unless --yes is passed without --dry-run.
    let effective_dry_run = args.dry_run || !args.yes;
    let proc_root = PathBuf::from("/proc");

    let (targets, allowlist_roots): (Vec<PathBuf>, Vec<AllowlistRoot>) = if !args.paths.is_empty() {
        let roots = if args.cache_roots.is_empty() && args.dev_roots.is_empty() {
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                default_allowlist_roots(&args.dev_roots)
            }
            #[cfg(target_os = "macos")]
            {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/tmp"));
                default_macos_allowlist_roots(&home, None)
            }
            #[cfg(target_os = "windows")]
            {
                let local_app_data = std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir);
                let user_profile = std::env::var_os("USERPROFILE")
                    .map(PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir);
                default_windows_allowlist_roots(&local_app_data, &user_profile, None)
            }
        } else {
            let mut r: Vec<AllowlistRoot> =
                args.dev_roots.iter().map(AllowlistRoot::dev_root).collect();
            for c in &args.cache_roots {
                r.push(AllowlistRoot::cache_root(c, CacheCategory::UserCache));
            }
            r
        };
        (args.paths, roots)
    } else {
        #[cfg(unix)]
        {
            let opts = build_scan_options(args.cache_roots, args.dev_roots, 0);
            let roots = allowlist_roots_from_options(&opts);
            let report = scan_disk(&opts);
            let targets = report
                .items
                .into_iter()
                .map(|i| PathBuf::from(i.path))
                .collect();
            (targets, roots)
        }
        #[cfg(not(unix))]
        {
            (Vec::new(), Vec::new())
        }
    };

    let mut cleaned = Vec::new();
    let mut blocked = Vec::new();
    let mut deleted_bytes = 0u64;
    let mut would_free_bytes = 0u64;

    let _ = &proc_root;
    for target in targets {
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let res = safe_delete_path(&target, &allowlist_roots, &proc_root, effective_dry_run);
        #[cfg(target_os = "macos")]
        let res = safe_delete_macos_path(&target, &allowlist_roots, effective_dry_run);
        #[cfg(target_os = "windows")]
        let res = safe_delete_windows_path(&target, &allowlist_roots, effective_dry_run);
        match res {
            Ok(outcome) => {
                if outcome.deleted {
                    deleted_bytes = deleted_bytes.saturating_add(outcome.bytes);
                } else {
                    would_free_bytes = would_free_bytes.saturating_add(outcome.bytes);
                }
                cleaned.push(outcome);
            }
            Err(err) => {
                blocked.push(CleanBlockedEntry {
                    path: target.display().to_string(),
                    reason: err.to_string(),
                    error: err,
                });
            }
        }
    }

    let deleted_count = cleaned.iter().filter(|c| c.deleted).count();
    let blocked_count = blocked.len();

    let report = CleanReport {
        schema_version: 1,
        dry_run: effective_dry_run,
        allowlist_only: args.allowlist_only || true,
        deleted_count,
        deleted_bytes,
        would_free_bytes,
        blocked_count,
        cleaned,
        blocked,
    };

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("CleanReport serializes")
        );
    } else {
        println!(
            "clean ({}): deleted={} ({} B) | would_free={} B | blocked={}",
            if effective_dry_run { "dry-run" } else { "live" },
            report.deleted_count,
            report.deleted_bytes,
            report.would_free_bytes,
            report.blocked_count
        );
        for b in &report.blocked {
            eprintln!("BLOCKED: {}", b.reason);
        }
    }

    if report.blocked_count > 0 {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(target_os = "linux")]
pub fn execute_inventory(destination: &std::path::Path, json: bool) -> ExitCode {
    match rcop_linux::inventory::inventory(destination) {
        Ok(report) => {
            if json {
                match serde_json::to_string(&report) {
                    Ok(payload) => println!("{payload}"),
                    Err(err) => return crate::print_cli_error(&err.to_string(), json),
                }
            } else {
                for item in report.items {
                    println!(
                        "{}\t{}\t{}",
                        item.classification,
                        item.bytes,
                        item.path.display()
                    );
                }
                println!("Reclaimable bytes: {}", report.reclaimable_bytes);
            }
            ExitCode::SUCCESS
        }
        Err(err) => crate::print_cli_error(&err.to_string(), json),
    }
}

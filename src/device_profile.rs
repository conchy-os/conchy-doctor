//! Read-only generator for `conchy-os/device-profiles/<vendor>/<product>.kdl` drafts.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// Hardware identity read from `/sys/class/dmi/id`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DmiIdentity {
    pub sys_vendor: Option<String>,
    pub product_name: Option<String>,
    pub product_family: Option<String>,
    pub board_name: Option<String>,
}

/// Reads DMI identity fields under `<root>/sys/class/dmi/id`.
pub fn read_dmi_identity(root: &Path) -> DmiIdentity {
    let base = root.join("sys/class/dmi/id");
    DmiIdentity {
        sys_vendor: read_trimmed(&base.join("sys_vendor")),
        product_name: read_trimmed(&base.join("product_name")),
        product_family: read_trimmed(&base.join("product_family")),
        board_name: read_trimmed(&base.join("board_name")),
    }
}

/// Extracts a leading alphabetic model-family prefix (e.g. `macbookpro16-1` -> `macbookpro`).
pub(crate) fn leading_alpha_prefix(slug: &str) -> Option<String> {
    let prefix: String = slug
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    if prefix.len() >= 3 && prefix.len() < slug.len() {
        Some(prefix)
    } else {
        None
    }
}

/// Finds the best matching `<vendor>/<product>.kdl` device profile for `dmi` under `profiles_dir`.
///
/// Follows the same lookup order as `conchy-system`:
/// 1. `<vendor>/<product_name>.kdl`
/// 2. `<vendor>/<product_prefix>.kdl`
/// 3. `<vendor>/<product_family>.kdl`
/// 4. `<vendor>/<board_name>.kdl`
/// 5. `<vendor>/default.kdl`
pub fn find_matching_profile(profiles_dir: &Path, dmi: &DmiIdentity) -> Option<PathBuf> {
    if !profiles_dir.is_dir() {
        return None;
    }
    let raw_vendor = dmi.sys_vendor.as_deref()?;
    let mut vendors = Vec::new();
    let short_vendor = normalize_vendor(raw_vendor);
    let full_vendor = normalize_slug(raw_vendor);
    if !short_vendor.is_empty() && short_vendor != "unknown" {
        vendors.push(short_vendor);
    }
    if !full_vendor.is_empty() && full_vendor != "unknown" && !vendors.contains(&full_vendor) {
        vendors.push(full_vendor);
    }

    let mut products = Vec::new();
    if let Some(prod) = dmi.product_name.as_deref() {
        let slug = normalize_slug(prod);
        if !slug.is_empty() && slug != "unknown" {
            products.push(slug.clone());
            if let Some(prefix) = leading_alpha_prefix(&slug)
                && !products.contains(&prefix)
            {
                products.push(prefix);
            }
        }
    }
    if let Some(family) = dmi.product_family.as_deref() {
        let slug = normalize_slug(family);
        if !slug.is_empty() && slug != "unknown" && !products.contains(&slug) {
            products.push(slug);
        }
    }
    if let Some(board) = dmi.board_name.as_deref() {
        let slug = normalize_slug(board);
        if !slug.is_empty() && slug != "unknown" && !products.contains(&slug) {
            products.push(slug);
        }
    }
    products.push("default".to_string());

    for vendor in &vendors {
        let vendor_dir = profiles_dir.join(vendor);
        if !vendor_dir.is_dir() {
            continue;
        }
        for product in &products {
            let candidate = vendor_dir.join(format!("{product}.kdl"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Draft device profile generated from local DMI, sleep, input, and battery sysfs metadata.
#[derive(Debug, Clone, Serialize)]
pub struct DeviceProfileDraft {
    pub vendor: String,
    pub product: String,
    pub suggested_path: String,
    pub sleep_mode: Option<String>,
    pub touchpad_drivers: Vec<String>,
    pub charge_limit_supported: bool,
    pub charge_end_threshold: Option<u8>,
    pub kdl: String,
}

/// Inspects `<root>/sys` and `<root>/proc` (read-only) and produces a PR-ready KDL profile draft.
pub fn generate_draft(root: &Path) -> DeviceProfileDraft {
    let dmi = root.join("sys/class/dmi/id");
    let raw_vendor = read_trimmed(&dmi.join("sys_vendor")).unwrap_or_else(|| "unknown".into());
    let raw_product = read_trimmed(&dmi.join("product_name")).unwrap_or_else(|| "generic".into());

    let vendor_slug = normalize_vendor(&raw_vendor);
    let product_slug = normalize_slug(&raw_product);
    let suggested_path = format!("device-profiles/{vendor_slug}/{product_slug}.kdl");

    let sleep_mode = read_active_mem_sleep(&root.join("sys/power/mem_sleep"));
    let touchpad_drivers = detect_touchpad_drivers(&root.join("proc/bus/input/devices"));
    let (charge_limit_supported, charge_end_threshold) =
        detect_battery_charge_limit(&root.join("sys/class/power_supply"));

    let mut kdl = String::new();
    kdl.push_str(&format!(
        "// Draft device profile for {raw_vendor} {raw_product}\n"
    ));
    kdl.push_str(&format!("// Suggested path: {suggested_path}\n"));
    kdl.push_str(&format!(
        "device-match vendor=\"{}\" product=\"{}\"\n",
        escape_kdl(&raw_vendor),
        escape_kdl(&raw_product)
    ));

    if let Some(mode) = &sleep_mode {
        kdl.push_str(&format!(
            "\n// Active sleep mode detected: {mode}\n// kernel-param \"mem_sleep_default\" value=\"{mode}\"\n"
        ));
    }

    if !touchpad_drivers.is_empty() {
        kdl.push_str(&format!(
            "\n// Detected touchpad/input hints: {}\n",
            touchpad_drivers.join(", ")
        ));
        if touchpad_drivers.iter().any(|d| d == "bcm5974") {
            kdl.push_str(
                "udev-rule \"90-conchy-macbook-bcm5974\" rule=\"ACTION==\\\"add|change\\\", SUBSYSTEM==\\\"input\\\", ATTRS{name}==\\\"*bcm5974*\\\", ENV{LIBINPUT_ATTR_PRESSURE_RANGE}=\\\"10:8\\\"\"\n",
            );
        }
    }

    if charge_limit_supported {
        let current = charge_end_threshold.unwrap_or(80);
        kdl.push_str(&format!(
            "\n// Battery charge limit supported by firmware (current end threshold: {current}%)\n// udev-rule \"90-conchy-charge-limit\" rule=\"ACTION==\\\"add|change\\\", SUBSYSTEM==\\\"power_supply\\\", KERNEL==\\\"BAT*\\\", ATTR{{charge_control_end_threshold}}=\\\"{current}\\\"\"\n"
        ));
    } else {
        kdl.push_str("\n// Battery charge_control_end_threshold not exposed by firmware\n");
    }

    DeviceProfileDraft {
        vendor: raw_vendor,
        product: raw_product,
        suggested_path,
        sleep_mode,
        touchpad_drivers,
        charge_limit_supported,
        charge_end_threshold,
        kdl,
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_active_mem_sleep(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for tok in raw.split_whitespace() {
        if let Some(inner) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            return Some(inner.to_string());
        }
    }
    None
}

pub(crate) fn detect_touchpad_drivers(path: &Path) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let lower = raw.to_ascii_lowercase();
    let mut found = Vec::new();
    for needle in [
        "bcm5974",
        "elan",
        "synaptics",
        "alps",
        "i2c-hid",
        "magic trackpad",
    ] {
        if lower.contains(needle) {
            found.push(needle.to_string());
        }
    }
    found
}

fn detect_battery_charge_limit(power_supply_dir: &Path) -> (bool, Option<u8>) {
    let Ok(entries) = fs::read_dir(power_supply_dir) else {
        return (false, None);
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("BAT") {
            continue;
        }
        let end_path = entry.path().join("charge_control_end_threshold");
        if end_path.is_file() {
            let val = read_trimmed(&end_path).and_then(|s| s.parse::<u8>().ok());
            return (true, val);
        }
    }
    (false, None)
}

fn normalize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "unknown".into()
    } else {
        out
    }
}

fn normalize_vendor(raw: &str) -> String {
    let mut slug = normalize_slug(raw);
    for suffix in [
        "-co-ltd",
        "-incorporated",
        "-corporation",
        "-computer",
        "-computers",
        "-limited",
        "-corp",
        "-inc",
        "-ltd",
        "-llc",
    ] {
        if let Some(stripped) = slug.strip_suffix(suffix)
            && !stripped.is_empty()
        {
            slug = stripped.to_string();
            break;
        }
    }
    slug
}

fn escape_kdl(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

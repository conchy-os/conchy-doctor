//! GPU and Vulkan: is the desktop drawn by a GPU, or by the CPU?
//!
//! conchy-wm and conchy-shell render through Vulkan (wgpu/GPUI). Without a
//! GPU driver — typically a virtual machine without 3D acceleration — Mesa
//! falls back to llvmpipe/lavapipe, which works but is slow. The check asks
//! the Vulkan loader for its devices and reads the kernel's DRM drivers, so it
//! can say so in plain words.

use std::ffi::CStr;

use ash::vk;

use crate::ctx::Ctx;
use crate::report::{Check, Status};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Integrated,
    Discrete,
    /// A paravirtual GPU with 3D (e.g. virtio-gpu with Venus).
    Virtual,
    /// Software rendering (llvmpipe, lavapipe, SwiftShader).
    Cpu,
    Other,
}

#[derive(Debug, Clone)]
pub struct Device {
    pub name: String,
    pub kind: Kind,
    pub driver: Option<String>,
    pub api: String,
}

impl Device {
    fn is_software(&self) -> bool {
        self.kind == Kind::Cpu || {
            let n = format!(
                "{} {}",
                self.name.to_lowercase(),
                self.driver.as_deref().unwrap_or("").to_lowercase()
            );
            n.contains("llvmpipe") || n.contains("lavapipe") || n.contains("swiftshader")
        }
    }

    fn describe(&self) -> String {
        let kind = match self.kind {
            Kind::Integrated => "integrated",
            Kind::Discrete => "discrete",
            Kind::Virtual => "virtual",
            Kind::Cpu => "CPU",
            Kind::Other => "other",
        };
        match &self.driver {
            Some(d) => format!("{} ({kind}, driver {d}, Vulkan {})", self.name, self.api),
            None => format!("{} ({kind}, Vulkan {})", self.name, self.api),
        }
    }
}

/// A DRM card and its kernel driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    pub driver: String,
}

/// Kernel display drivers that cannot accelerate 3D: with only these, every
/// frame is drawn by the CPU. (`virtio_gpu` is left out: with virgl or Venus
/// it does accelerate, and Vulkan tells which.)
const NO_3D_DRIVERS: &[&str] = &[
    "simpledrm",
    "simple-framebuffer",
    "bochs-drm",
    "bochs",
    "cirrus",
    "cirrus-qemu",
    "qxl",
    "hyperv_drm",
    "efidrm",
    "vesadrm",
];

const SOFTWARE_HINT: &str = "The desktop is drawn by the CPU (llvmpipe/lavapipe), not by a GPU. \
It works, but animations stutter, video and games are slow, and the CPU stays busy.\n\
In a virtual machine, turn on 3D acceleration: QEMU/virt-manager — virtio-vga-gl (or virtio-gpu-gl) \
with an OpenGL display; VirtualBox — VMSVGA with 3D acceleration; VMware — \"Accelerate 3D graphics\".\n\
On real hardware, install the GPU driver: mesa-dri and mesa-vulkan-radeon / mesa-vulkan-intel, \
or the NVIDIA driver.";

pub fn check(ctx: &Ctx) -> Check {
    let vulkan = if ctx.live() {
        vulkan_devices()
    } else {
        Err("not probed".to_string())
    };
    evaluate(vulkan, drm_cards(ctx), shell_adapter(ctx))
}

/// Decide from what was found; pure, for tests.
pub fn evaluate(
    vulkan: Result<Vec<Device>, String>,
    cards: Vec<Card>,
    shell_adapter: Option<String>,
) -> Check {
    let mut c = Check::new("gpu", "GPU");
    for card in &cards {
        c.detail(format!("DRM {}: kernel driver {}", card.name, card.driver));
    }
    let drm_without_3d = !cards.is_empty()
        && cards
            .iter()
            .all(|k| NO_3D_DRIVERS.contains(&k.driver.as_str()));

    match vulkan {
        Ok(devices) => {
            for d in &devices {
                c.detail(format!("Vulkan: {}", d.describe()));
            }
            let hardware: Vec<&Device> = devices.iter().filter(|d| !d.is_software()).collect();
            if let Some(best) = hardware.first() {
                c.raise(Status::Ok);
                c.summary = format!("{} — GPU rendering", best.name);
            } else if let Some(sw) = devices.first() {
                c.raise(Status::Warn);
                c.summary = format!("Software rendering: {} (no GPU acceleration)", sw.name);
                c.hint(SOFTWARE_HINT);
            } else {
                c.raise(Status::Fail);
                c.summary = "Vulkan sees no device".into();
                c.hint(
                    "conchy-wm and conchy-shell need Vulkan. Install the Mesa Vulkan driver \
                     for your GPU (mesa-vulkan-radeon, mesa-vulkan-intel), or mesa-vulkan-lavapipe \
                     as a software fallback.",
                );
            }
        }
        Err(err) if err == "not probed" => {
            c.raise(Status::Skip);
            c.summary = "Vulkan not probed".into();
        }
        Err(err) => {
            c.detail(format!("Vulkan: {err}"));
            c.raise(Status::Fail);
            c.summary = "Vulkan is not available".into();
            c.hint(
                "conchy-wm and conchy-shell render through Vulkan. Install vulkan-loader and the \
                 Mesa Vulkan driver for your GPU.",
            );
        }
    }

    // The kernel side agrees that nothing can accelerate: say it even when
    // Vulkan could not be asked.
    if drm_without_3d && c.status != Status::Warn {
        c.raise(Status::Warn);
        c.summary = "Software rendering: the display driver has no 3D acceleration".into();
        c.hint(SOFTWARE_HINT);
    }

    if let Some(adapter) = shell_adapter {
        let lower = adapter.to_lowercase();
        c.detail(format!("conchy-shell renders with: {adapter}"));
        if (lower.contains("llvmpipe") || lower.contains("lavapipe")) && c.status == Status::Ok {
            c.raise(Status::Warn);
            c.summary = format!("conchy-shell renders on the CPU ({adapter})");
            c.hint(SOFTWARE_HINT);
        }
    }
    c
}

/// Ask the Vulkan loader for its physical devices.
fn vulkan_devices() -> Result<Vec<Device>, String> {
    // SAFETY: loading the system Vulkan loader; its functions are only used
    // through ash's checked wrappers below.
    let entry = unsafe { ash::Entry::load() }
        .map_err(|e| format!("cannot load the Vulkan loader (libvulkan.so.1): {e}"))?;
    let app = vk::ApplicationInfo::default()
        .application_name(c"conchy-doctor")
        .api_version(vk::API_VERSION_1_1);
    let info = vk::InstanceCreateInfo::default().application_info(&app);
    // SAFETY: valid create info; the instance is destroyed below.
    let instance = unsafe { entry.create_instance(&info, None) }
        .map_err(|e| format!("cannot create a Vulkan instance: {e}"))?;
    // SAFETY: the instance is alive for these calls.
    let result = unsafe { instance.enumerate_physical_devices() }
        .map_err(|e| format!("cannot list Vulkan devices: {e}"))
        .map(|handles| {
            handles
                .into_iter()
                .map(|pd| {
                    // SAFETY: `pd` comes from this instance.
                    let props = unsafe { instance.get_physical_device_properties(pd) };
                    let name = props
                        .device_name_as_c_str()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| "unknown".into());
                    let kind = match props.device_type {
                        vk::PhysicalDeviceType::INTEGRATED_GPU => Kind::Integrated,
                        vk::PhysicalDeviceType::DISCRETE_GPU => Kind::Discrete,
                        vk::PhysicalDeviceType::VIRTUAL_GPU => Kind::Virtual,
                        vk::PhysicalDeviceType::CPU => Kind::Cpu,
                        _ => Kind::Other,
                    };
                    let api = format!(
                        "{}.{}",
                        vk::api_version_major(props.api_version),
                        vk::api_version_minor(props.api_version)
                    );
                    let driver = if props.api_version >= vk::API_VERSION_1_2 {
                        let mut drv = vk::PhysicalDeviceDriverProperties::default();
                        let mut props2 =
                            vk::PhysicalDeviceProperties2::default().push_next(&mut drv);
                        // SAFETY: core in Vulkan 1.1, which the instance asked for.
                        unsafe { instance.get_physical_device_properties2(pd, &mut props2) };
                        drv.driver_name_as_c_str()
                            .ok()
                            .map(CStr::to_string_lossy)
                            .map(|s| s.into_owned())
                            .filter(|s| !s.is_empty())
                    } else {
                        None
                    };
                    Device {
                        name,
                        kind,
                        driver,
                        api,
                    }
                })
                .collect()
        });
    // SAFETY: nothing created from the instance outlives it.
    unsafe { instance.destroy_instance(None) };
    result
}

/// `/sys/class/drm/card*` and the driver bound to each.
pub(crate) fn drm_cards(ctx: &Ctx) -> Vec<Card> {
    let Ok(entries) = std::fs::read_dir(ctx.sys("/sys/class/drm")) else {
        return Vec::new();
    };
    let mut cards: Vec<Card> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            // `card1-eDP-1` and the like are connectors, not cards.
            if !name.starts_with("card") || name.contains('-') {
                return None;
            }
            let driver = std::fs::read_link(e.path().join("device/driver"))
                .ok()?
                .file_name()?
                .to_string_lossy()
                .into_owned();
            Some(Card { name, driver })
        })
        .collect();
    cards.sort_by(|a, b| a.name.cmp(&b.name));
    cards
}

/// The adapter conchy-shell chose, from its log.
fn shell_adapter(ctx: &Ctx) -> Option<String> {
    let log = std::fs::read_to_string(ctx.logs_dir()?.join("conchy-shell.log")).ok()?;
    let marker = "Selected GPU adapter: \"";
    log.lines().rev().find_map(|line| {
        let rest = &line[line.find(marker)? + marker.len()..];
        Some(rest[..rest.find('"')?].to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, kind: Kind, driver: Option<&str>) -> Device {
        Device {
            name: name.into(),
            kind,
            driver: driver.map(Into::into),
            api: "1.3".into(),
        }
    }

    fn card(driver: &str) -> Card {
        Card {
            name: "card0".into(),
            driver: driver.into(),
        }
    }

    #[test]
    fn a_real_gpu_is_ok() {
        let c = evaluate(
            Ok(vec![
                dev(
                    "AMD Radeon Graphics (RADV RENOIR)",
                    Kind::Integrated,
                    Some("radv"),
                ),
                dev(
                    "llvmpipe (LLVM 19.1.7, 256 bits)",
                    Kind::Cpu,
                    Some("llvmpipe"),
                ),
            ]),
            vec![card("amdgpu")],
            None,
        );
        assert_eq!(c.status, Status::Ok);
        assert!(c.summary.starts_with("AMD Radeon"));
        assert!(c.hint.is_none());
    }

    #[test]
    fn a_vm_without_3d_is_called_software_rendering_and_explained() {
        let c = evaluate(
            Ok(vec![dev(
                "llvmpipe (LLVM 19.1.7, 256 bits)",
                Kind::Cpu,
                Some("llvmpipe"),
            )]),
            vec![card("virtio_gpu")],
            None,
        );
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("Software rendering"), "{}", c.summary);
        let hint = c.hint.unwrap();
        assert!(hint.contains("drawn by the CPU"));
        assert!(hint.contains("3D acceleration"));
    }

    #[test]
    fn the_display_driver_alone_tells_when_vulkan_cannot_be_asked() {
        let c = evaluate(Err("not probed".into()), vec![card("bochs-drm")], None);
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("no 3D acceleration"));
        let c = evaluate(Err("not probed".into()), vec![card("amdgpu")], None);
        assert_eq!(c.status, Status::Skip);
    }

    #[test]
    fn missing_vulkan_is_a_problem() {
        let c = evaluate(Err("cannot load the Vulkan loader".into()), vec![], None);
        assert_eq!(c.status, Status::Fail);
        let c = evaluate(Ok(vec![]), vec![], None);
        assert_eq!(c.status, Status::Fail);
    }

    #[test]
    fn the_shell_on_llvmpipe_is_reported_even_beside_a_gpu() {
        let c = evaluate(
            Ok(vec![dev(
                "Intel(R) UHD Graphics",
                Kind::Integrated,
                Some("anv"),
            )]),
            vec![card("i915")],
            Some("llvmpipe (LLVM 19.1.7, 256 bits)".into()),
        );
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("conchy-shell renders on the CPU"));
    }

    #[test]
    fn drm_cards_and_the_shell_adapter_are_read_from_disk() {
        let root = tempfile::tempdir().unwrap();
        let drm = root.path().join("sys/class/drm");
        let pci = root.path().join("sys/devices/pci/0000:00:02.0");
        std::fs::create_dir_all(pci.join("driver_target")).unwrap();
        std::fs::create_dir_all(drm.join("card0")).unwrap();
        std::fs::create_dir_all(drm.join("card0-Virtual-1")).unwrap();
        std::os::unix::fs::symlink(&pci, drm.join("card0/device")).unwrap();
        let drivers = root.path().join("sys/bus/pci/drivers/bochs-drm");
        std::fs::create_dir_all(&drivers).unwrap();
        std::os::unix::fs::symlink(&drivers, pci.join("driver")).unwrap();

        let logs = root.path().join("state/conchy/logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(
            logs.join("conchy-shell.log"),
            "x INFO gpui_wgpu::wgpu_context: Selected GPU adapter: \"llvmpipe (LLVM 19)\" (Vulkan)\n",
        )
        .unwrap();

        let state = root.path().join("state");
        let ctx = Ctx::fake(root.path(), &[("XDG_STATE_HOME", state.to_str().unwrap())]);
        assert_eq!(
            drm_cards(&ctx),
            vec![Card {
                name: "card0".into(),
                driver: "bochs-drm".into()
            }]
        );
        assert_eq!(shell_adapter(&ctx).as_deref(), Some("llvmpipe (LLVM 19)"));
        assert_eq!(check(&ctx).status, Status::Warn);
    }
}

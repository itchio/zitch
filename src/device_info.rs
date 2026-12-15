//! What kind of device this is, for the sign-in to report when the user
//! allows it. Best effort: anything unknown is left out, nothing here
//! can fail the sign-in.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};

use crate::handheld;

/// The screen the interface last drew to, width in the high word, height
/// in the low, or 0 before the first frame. Set by the interface thread,
/// read by the backend's.
static RESOLUTION: AtomicU64 = AtomicU64::new(0);

/// The running butler's version, or None before it has answered.
static BUTLER_VERSION: Mutex<Option<String>> = Mutex::new(None);

/// Records the version of the butler zitch is talking to.
pub fn set_butler_version(version: &str) {
    *BUTLER_VERSION.lock().unwrap() = Some(version.to_string());
}

/// Records the screen size the interface is laid out for, in pixels.
pub fn set_resolution(width: f32, height: f32) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let packed = ((width.round() as u64) << 32) | (height.round() as u64 & 0xffff_ffff);
    RESOLUTION.store(packed, Ordering::Relaxed);
}

fn resolution() -> Option<String> {
    let packed = RESOLUTION.load(Ordering::Relaxed);
    (packed != 0).then(|| format!("{}x{}", packed >> 32, packed & 0xffff_ffff))
}

/// A compact JSON object describing this device, for `device_info`.
pub fn gather() -> String {
    Value::Object(fields()).to_string()
}

/// [`gather`] plus the LÖVE here, for a compatibility report.
pub fn for_report() -> String {
    let mut info = fields();
    if let Some(love) = handheld::love_version() {
        info.insert("love".into(), json!(love));
    }
    Value::Object(info).to_string()
}

fn fields() -> Map<String, Value> {
    let mut info = Map::new();
    info.insert("zitch".into(), json!(env!("ZITCH_VERSION")));
    if let Some(version) = BUTLER_VERSION.lock().unwrap().as_deref() {
        info.insert("butler".into(), json!(version));
    }
    let firmware = handheld::firmware();
    info.insert(
        "platform".into(),
        json!(firmware.map_or("desktop", |f| f.name())),
    );
    info.insert("os".into(), json!(std::env::consts::OS));
    info.insert("arch".into(), json!(std::env::consts::ARCH));
    if let Some(firmware) = firmware {
        for (key, value) in firmware.details() {
            info.insert(key.into(), json!(value));
        }
        let (major, minor) = handheld::glibc_version();
        info.insert("glibc".into(), json!(format!("{major}.{minor}")));
    }
    if let Some(resolution) = resolution() {
        info.insert("resolution".into(), json!(resolution));
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test: they share the statics.
    #[test]
    fn gathers_what_is_known() {
        RESOLUTION.store(0, Ordering::Relaxed);
        let info: Value = serde_json::from_str(&gather()).unwrap();
        assert!(info.get("resolution").is_none());
        assert!(info.get("butler").is_none());
        assert_eq!(info["zitch"], env!("ZITCH_VERSION"));
        set_resolution(0.0, 480.0);
        assert_eq!(resolution(), None);

        set_resolution(640.0, 480.0);
        set_butler_version("15.24.0");
        let info: Value = serde_json::from_str(&gather()).unwrap();
        assert_eq!(info["os"], std::env::consts::OS);
        assert_eq!(info["arch"], std::env::consts::ARCH);
        assert_eq!(info["resolution"], "640x480");
        assert_eq!(info["butler"], "15.24.0");
        let report: Value = serde_json::from_str(&for_report()).unwrap();
        assert_eq!(report["zitch"], env!("ZITCH_VERSION"));
        assert_eq!(report["butler"], "15.24.0");
        // Off-device the firmware fields stay out rather than default.
        if info["platform"] == "desktop" {
            assert!(info.get("board").is_none());
            assert!(info.get("release").is_none());
            assert!(info.get("glibc").is_none());
        }
    }
}

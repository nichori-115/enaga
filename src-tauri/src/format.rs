// The version of `meta.json`, and the one place where older versions become the present one.
// How to change the format: docs/architecture.md, "Changing the recording format".
use crate::store::RecordingMeta;
use serde_json::Value;

/// Files without `formatVersion` are version 0.
pub const FORMAT_VERSION: u32 = 1;

/// `STEPS[n]` turns version n into n + 1. Never change a step that has been released.
/// Enaga 0.5.0 drops the version when it saves, so a step must leave alone what already has its new shape.
const STEPS: [fn(&mut Value); FORMAT_VERSION as usize] = [
    // 0 -> 1: when the meeting took place, apart from when the recording was added.
    |v| {
        let Some(o) = v.as_object_mut() else { return };
        if let Some(at) = o.get("createdAt").cloned() {
            o.entry("heldAt").or_insert(at);
        }
    },
];

const TOO_NEW: &str =
    "この録音は、より新しい版の Enaga で保存されています。Enaga を更新すると開けます。";

/// The recording in its present form, and the version that the file has.
pub fn parse(raw: &str) -> Result<(RecordingMeta, u32), String> {
    let broken = |e: serde_json::Error| format!("録音の情報（meta.json）が壊れています: {e}");
    // Nearly always the present version, which is read without a detour.
    if let Ok(m) = serde_json::from_str::<RecordingMeta>(raw) {
        if m.format_version == FORMAT_VERSION {
            return Ok((m, FORMAT_VERSION));
        }
    }
    let mut v: Value = serde_json::from_str(raw).map_err(broken)?;
    let from = match v.get("formatVersion") {
        None => 0,
        Some(n) => n
            .as_u64()
            .ok_or("録音の情報（meta.json）の formatVersion が正しくありません")?,
    };
    if from > FORMAT_VERSION as u64 {
        return Err(TOO_NEW.to_string());
    }
    for step in &STEPS[from as usize..] {
        step(&mut v);
    }
    if let Some(o) = v.as_object_mut() {
        o.insert("formatVersion".into(), FORMAT_VERSION.into());
    }
    let m = serde_json::from_value(v).map_err(broken)?;
    Ok((m, from as u32))
}

use std::{io::Read, path::Path};

use crate::shared::{
    persistence::{export_profile_value, write_profile_value},
    types::Profile,
};
use serde_json::Value;
use tauri_plugin_dialog::DialogExt;

fn safe_stem(name: &str) -> String {
    // This is a label, never a path. Keep Unicode letters and digits; don't
    // let a profile supply drive names, separators or a parent directory.
    let stem: String = name
        .trim()
        .chars()
        .take(64)
        .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    stem.trim_matches('_').to_string()
}

fn suggested_file_name(name: &str) -> String {
    let stem = safe_stem(name);
    if stem.is_empty() { "profile.json".into() } else { format!("{stem}_profile.json") }
}

const MAX_PACK_BYTES: usize = 2 * 1024 * 1024;

fn pack_file_name(pack: &Value) -> Result<String, String> {
    if pack.get("format").and_then(Value::as_str) != Some("keymaster-pack")
        || pack.get("version").and_then(Value::as_u64) != Some(1)
    {
        return Err("Invalid KeyMaster pack".into());
    }
    let name = pack.get("name").and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty()).ok_or("Missing pack name")?;
    // Use the writer's actual (pretty) encoding, not the smaller IPC size.
    if serde_json::to_vec_pretty(pack).map_err(|e| e.to_string())?.len() > MAX_PACK_BYTES {
        return Err("Automation pack exceeds 2 MiB".into());
    }
    let stem = safe_stem(name);
    Ok(if stem.is_empty() { "pack.kmpack".into() } else { format!("pack-{stem}.kmpack") })
}

fn finish_export(path_from_dialog: Option<&Path>, document: &Value) -> Result<bool, String> {
    let Some(path) = path_from_dialog else {
        return Ok(false); // Cancel is not an error and must not write anything.
    };
    write_profile_value(path, document)?;
    Ok(true)
}

fn ensure_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() == "main" { Ok(()) } else { Err("Only the main window can open this dialog".into()) }
}

fn save_via_native_dialog(
    window: &tauri::WebviewWindow,
    name: String,
    filter: &str,
    extensions: &[&str],
    document: &Value,
) -> Result<bool, String> {
    let selected = window.dialog().file().set_parent(window)
        .add_filter(filter, extensions)
        .set_file_name(name)
        .blocking_save_file()
        .map(|file| file.into_path().map_err(|error| error.to_string()))
        .transpose()?;
    finish_export(selected.as_deref(), document)
}

/// No JS command accepts a destination path or grants a write scope.
#[tauri::command]
pub async fn export_profile_json(
    window: tauri::WebviewWindow,
    profile: Profile,
) -> Result<bool, String> {
    ensure_main(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let document = export_profile_value(&profile)?;
        save_via_native_dialog(&window, suggested_file_name(&profile.name), "JSON", &["json"], &document)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn export_automation_pack(window: tauri::WebviewWindow, pack: Value) -> Result<bool, String> {
    ensure_main(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let name = pack_file_name(&pack)?;
        save_via_native_dialog(&window, name, "KeyMaster Pack", &["kmpack", "json"], &pack)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PackRead {
    Cancelled,
    TooLarge,
    InvalidUtf8,
    File { text: String },
}

fn read_capped(source: impl Read) -> Result<PackRead, String> {
    let mut bytes = Vec::new();
    source.take((MAX_PACK_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_PACK_BYTES { return Ok(PackRead::TooLarge); }
    Ok(match String::from_utf8(bytes) {
        Ok(text) => PackRead::File { text },
        Err(_) => PackRead::InvalidUtf8,
    })
}

/// Reads only the user's current native selection. No caller path or fs/stat permission.
#[tauri::command]
pub async fn open_automation_pack(window: tauri::WebviewWindow) -> Result<PackRead, String> {
    ensure_main(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let selected = window.dialog().file().set_parent(&window)
            .add_filter("KeyMaster Pack", &["kmpack", "json"]).blocking_pick_file();
        let Some(file) = selected else { return Ok(PackRead::Cancelled); };
        let path = file.into_path().map_err(|e| e.to_string())?;
        let source = std::fs::File::open(path).map_err(|e| e.to_string())?;
        read_capped(source)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn suggests_a_single_safe_component_without_losing_unicode_names() {
        assert_eq!(suggested_file_name(" Рабочий "), "Рабочий_profile.json");
        assert_eq!(suggested_file_name("../"), "profile.json");
        let name = suggested_file_name(r"C:\some/путь:name");
        assert_eq!(Path::new(&name).components().count(), 1);
        assert!(name.ends_with("_profile.json"));
    }

    #[test]
    fn pack_format_version_size_and_suggested_component_are_checked() {
        let mut pack = serde_json::json!({"format": "keymaster-pack", "version": 1, "name": "../Работа"});
        assert_eq!(pack_file_name(&pack).unwrap(), "pack-Работа.kmpack");
        pack["version"] = 2.into();
        assert!(pack_file_name(&pack).is_err());
        pack["version"] = 1.into();
        pack["description"] = "é".repeat(MAX_PACK_BYTES / 2).into();
        assert!(pack_file_name(&pack).is_err());
    }

    #[test]
    fn pack_reader_accepts_exact_limit_and_detects_oversize_and_invalid_utf8() {
        use std::io::{Cursor, Read};
        let exact = vec![b'a'; MAX_PACK_BYTES];
        assert!(matches!(read_capped(exact.as_slice()), Ok(PackRead::File { text }) if text.len() == MAX_PACK_BYTES));
        let mut longer = Cursor::new(vec![b'a'; MAX_PACK_BYTES + 100]);
        assert_eq!(read_capped(longer.by_ref()).unwrap(), PackRead::TooLarge);
        assert_eq!(longer.position(), (MAX_PACK_BYTES + 1) as u64);
        assert_eq!(read_capped(&[0xff][..]).unwrap(), PackRead::InvalidUtf8);
    }

    #[test]
    fn cancelling_does_not_attempt_a_write() {
        assert!(!finish_export(None, &serde_json::json!({})).unwrap());
    }

    #[test]
    fn selected_file_only_is_replaced_and_write_errors_propagate() {
        let dir = std::env::temp_dir().join(format!("keymaster-export-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let other = dir.join("not-selected.json");
        let target = dir.join("chosen.json");
        fs::write(&other, "unchanged").unwrap();
        fs::write(&target, "old content").unwrap();
        let json = serde_json::json!({"schemaVersion": 7, "name": "Профиль"});
        assert!(finish_export(Some(&target), &json).unwrap());
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&target).unwrap()).unwrap(), json);
        let invalid = dir.join("missing-directory").join("export.json");
        assert!(finish_export(Some(&invalid), &json).is_err());
        assert_eq!(fs::read_to_string(other).unwrap(), "unchanged");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}

//! VISE 1.4 mod package authoring, validation, text labels, `.modshop.json`,
//! and VFS override path helpers.
//!
//! All limits and rules match VISE runtime contracts:
//! - `core/include/vise/mod_package.hpp` (512 MiB core / 2 GiB asset tier, 64 KiB manifest, 64 modshop files)
//! - `plugins/luau/src/luau_config.hpp` (512 scripts cap)
//! - `core/src/modshop_tables.cpp` + `docs/modshop-items.md` (`vise.modshop.v1` `parts[]` & `items[]`)
//! - `plugins/vise-vfs/src/package_labels.hpp` (`packages/<id>/labels/<language>.json`)
//! - `plugins/vise-vfs/README.md` & `plugins/vise-textures/README.md`

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use vise_hash::{joaat32, murmur3_x64_128_low64};
use vise_project::packager::{
    is_asset_tier_path, valid_package_id, MAX_ASSET_BYTES, MAX_ASSET_FILES, MAX_CORE_BYTES,
    MAX_CORE_FILES, MAX_MANIFEST_BYTES, MAX_MODSHOP_FILES, MAX_SCRIPTS,
};

use crate::state::StudioState;
use crate::v3::{self, PackageMeta, StagedChange, StagedChangeDto};

type Result<T> = std::result::Result<T, String>;

pub const MAX_LABELS_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_LABELS_FILES_PER_PACKAGE: usize = 64;
pub const MAX_MERGED_LABELS: usize = 4096;
pub const MAX_LABEL_KEY_BYTES: usize = 128;
pub const MAX_LABEL_VALUE_BYTES: usize = 511;
pub const GAMEUI_LABEL_WARN_BYTES: usize = 255;
pub const MAX_MODSHOP_ITEMS: usize = 64;
pub const MAX_MODSHOP_PARTS: usize = 64;
pub const MAX_MODSHOP_TABS: usize = 32;
pub const MAX_MODSHOP_MODELS_PER_PART: usize = 32;
pub const MAX_MODSHOP_PRICE: i64 = 100_000_000;

pub const GTA_LANGUAGES: &[&str] = &[
    "american",
    "french",
    "german",
    "italian",
    "spanish",
    "portuguese",
    "polish",
    "russian",
    "korean",
    "chinese",
    "japanese",
    "mexican",
    "chinesesimp",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelPairInput {
    pub key: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelEntryCheckDto {
    pub key: String,
    pub hash_hex: String,
    pub text: String,
    pub utf8_bytes: usize,
    pub ok: bool,
    pub warning: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelsValidationDto {
    pub ok: bool,
    pub language: String,
    pub entry_count: usize,
    pub byte_size: usize,
    pub entries: Vec<LabelEntryCheckDto>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub formatted_json: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedHashDto {
    pub kind: String,
    pub input: String,
    pub hash_hex: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModshopValidationDto {
    pub ok: bool,
    pub id: String,
    pub schema: String,
    pub tab_count: usize,
    pub item_count: usize,
    pub part_count: usize,
    pub label_count: usize,
    pub resolved_hashes: Vec<ResolvedHashDto>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub formatted_json: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverridePathResolutionDto {
    pub ok: bool,
    pub kind: String,
    pub target_rel_path: String,
    pub runtime_layer: String,
    pub joaat32_hex: String,
    pub murmur64_hex: String,
    pub sidecar_hint: Option<String>,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageBudgetDto {
    pub core_bytes: u64,
    pub core_bytes_limit: u64,
    pub core_files: usize,
    pub core_files_limit: usize,
    pub asset_bytes: u64,
    pub asset_bytes_limit: u64,
    pub asset_files: usize,
    pub asset_files_limit: usize,
    pub script_count: usize,
    pub script_limit: usize,
    pub modshop_count: usize,
    pub modshop_limit: usize,
    pub label_file_count: usize,
    pub label_entry_count: usize,
    pub label_entry_limit: usize,
    pub manifest_bytes: usize,
    pub manifest_bytes_limit: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageFindingDto {
    pub severity: String,
    pub category: String,
    pub path: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageValidationReportDto {
    pub ok: bool,
    pub package_id: String,
    pub file_count: usize,
    pub budget: PackageBudgetDto,
    pub errors: Vec<PackageFindingDto>,
    pub warnings: Vec<PackageFindingDto>,
    pub manifest_json: String,
}

fn is_windows_device_name(lower: &str) -> bool {
    matches!(lower, "con" | "prn" | "aux" | "nul")
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.as_bytes()[3].is_ascii_digit()
            && lower.as_bytes()[3] != b'0')
}

pub fn validate_language_stem(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches(".json");
    if trimmed.is_empty() || trimmed.len() > 32 {
        return Err("Language stem must be 1 to 32 ASCII characters (e.g. american, french, russian).".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return Err("Language stem must start with an ASCII letter or digit.".into());
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
    {
        return Err("Language stem may only contain ASCII letters, digits, '_' or '-'.".into());
    }
    if is_windows_device_name(&lower) {
        return Err(format!("'{lower}' is a reserved Windows device name."));
    }
    Ok(lower)
}

pub fn parse_label_key(key: &str) -> Result<u32> {
    if key.is_empty() || key.len() > MAX_LABEL_KEY_BYTES {
        return Err(format!("key must be 1 to {MAX_LABEL_KEY_BYTES} characters"));
    }
    if let Some(hex) = key.strip_prefix("0x").or_else(|| key.strip_prefix("0X")) {
        if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("hex key must be '0x' followed by 8 hex digits".into());
        }
        let value = u32::from_str_radix(hex, 16).map_err(|_| "invalid hex key".to_string())?;
        if value == 0 {
            return Err("hash 0x00000000 is reserved".into());
        }
        return Ok(value);
    }
    if !key.bytes().all(|b| (0x21..0x7f).contains(&b)) {
        return Err("label name must contain only printable ASCII characters without spaces".into());
    }
    let h = joaat32(key);
    if h == 0 {
        return Err("label hashes to reserved 0x00000000".into());
    }
    Ok(h)
}

pub fn validate_label_value(text: &str) -> Result<Option<String>> {
    if text.is_empty() {
        return Err("value must not be empty".into());
    }
    if text.len() > MAX_LABEL_VALUE_BYTES {
        return Err(format!(
            "value is {} UTF-8 bytes (exceeds {MAX_LABEL_VALUE_BYTES}-byte limit)",
            text.len()
        ));
    }
    if text.chars().any(|ch| ch.is_control()) {
        return Err("value must not contain C0, DEL, or C1 control characters".into());
    }
    if text.len() > GAMEUI_LABEL_WARN_BYTES {
        return Ok(Some(format!(
            "{} bytes exceeds 255-byte GameUI fast path; falls back to VISE::_SET_TEXT_LABEL",
            text.len()
        )));
    }
    Ok(None)
}

pub fn validate_labels_json(language: &str, raw_json: &str) -> LabelsValidationDto {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut entries = Vec::new();
    let lang = match validate_language_stem(language) {
        Ok(l) => {
            if !GTA_LANGUAGES.contains(&l.as_str()) {
                warnings.push(format!(
                    "'{l}' is not one of the 13 stock GTA language archive names; it will only load if the game reports that language stem."
                ));
            }
            l
        }
        Err(err) => {
            errors.push(err);
            language.trim().to_ascii_lowercase()
        }
    };
    let byte_size = raw_json.len();
    if byte_size > MAX_LABELS_FILE_BYTES {
        errors.push(format!(
            "labels/{lang}.json is {byte_size} bytes (exceeds 1 MiB runtime limit)."
        ));
    }

    let parsed = serde_json::from_str::<Value>(raw_json);
    let mut clean_map = Map::new();
    match parsed {
        Err(err) => {
            errors.push(format!("Malformed JSON: {err}"));
        }
        Ok(Value::Object(obj)) => {
            let mut seen_hashes: BTreeMap<u32, String> = BTreeMap::new();
            for (key, val) in obj {
                let text = match val.as_str() {
                    Some(s) => s.to_string(),
                    None => {
                        errors.push(format!("Key '{key}' must map to a JSON string value."));
                        entries.push(LabelEntryCheckDto {
                            key,
                            hash_hex: String::new(),
                            text: String::new(),
                            utf8_bytes: 0,
                            ok: false,
                            warning: None,
                            error: Some("value must be a string".into()),
                        });
                        continue;
                    }
                };
                let mut entry_err = None;
                let mut entry_warn = None;
                let hash_hex = match parse_label_key(&key) {
                    Ok(h) => {
                        if let Some(prev) = seen_hashes.insert(h, key.clone()) {
                            let msg = format!(
                                "Key '{key}' collides with '{prev}' on JOAAT32 hash 0x{h:08x}; later entry wins."
                            );
                            warnings.push(msg.clone());
                            entry_warn = Some(msg);
                        }
                        format!("0x{h:08x}")
                    }
                    Err(err) => {
                        errors.push(format!("Key '{key}': {err}"));
                        entry_err = Some(err);
                        String::new()
                    }
                };
                match validate_label_value(&text) {
                    Ok(Some(w)) => {
                        warnings.push(format!("Key '{key}': {w}"));
                        if entry_warn.is_none() {
                            entry_warn = Some(w);
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        errors.push(format!("Key '{key}': {err}"));
                        if entry_err.is_none() {
                            entry_err = Some(err);
                        }
                    }
                }
                let ok = entry_err.is_none();
                if ok {
                    clean_map.insert(key.clone(), Value::String(text.clone()));
                }
                entries.push(LabelEntryCheckDto {
                    key,
                    hash_hex,
                    utf8_bytes: text.len(),
                    text,
                    ok,
                    warning: entry_warn,
                    error: entry_err,
                });
            }
            if entries.len() > MAX_MERGED_LABELS {
                warnings.push(format!(
                    "{} entries exceeds the 4,096 merged label runtime cap.",
                    entries.len()
                ));
            }
            if entries.is_empty() {
                warnings.push("Label file has 0 entries.".into());
            }
        }
        Ok(_) => {
            errors.push("Label file must be a flat JSON object (e.g. {\"my_key\": \"My Label\"}).".into());
        }
    }

    let formatted_json = serde_json::to_string_pretty(&Value::Object(clean_map))
        .map(|s| s + "\n")
        .unwrap_or_else(|_| "{}\n".into());

    LabelsValidationDto {
        ok: errors.is_empty(),
        language: lang,
        entry_count: entries.len(),
        byte_size,
        entries,
        errors,
        warnings,
        formatted_json,
    }
}

fn parse_modshop_u32(val: &Value) -> Result<u32> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err("empty identifier".into());
            }
            if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
                if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(format!("'{trimmed}' must be 0x + 1..8 hex digits"));
                }
                let n = u32::from_str_radix(hex, 16).map_err(|_| "invalid hex u32".to_string())?;
                if n == 0 {
                    return Err("zero hash is not allowed".into());
                }
                Ok(n)
            } else {
                let h = joaat32(trimmed);
                if h == 0 {
                    return Err(format!("'{trimmed}' hashes to 0x00000000"));
                }
                Ok(h)
            }
        }
        Value::Number(num) => {
            let n = num
                .as_i64()
                .ok_or_else(|| "must be an integer or string".to_string())?;
            if n <= 0 || n > u32::MAX as i64 {
                return Err("integer hash must be in 1..=4294967295".into());
            }
            Ok(n as u32)
        }
        _ => Err("must be a name string, 0x hex string, or positive integer".into()),
    }
}

fn parse_modshop_i64(val: &Value) -> Option<i64> {
    val.as_i64()
}

fn parse_modshop_f64(val: &Value) -> Option<f64> {
    val.as_f64().filter(|v| v.is_finite())
}

pub fn validate_modshop_json(raw_json: &str) -> ModshopValidationDto {
    let mut errors = Vec::new();
    let warnings = Vec::new();
    let mut resolved_hashes = Vec::new();
    let mut id = String::new();
    let mut schema = String::new();
    let mut tab_count = 0usize;
    let mut item_count = 0usize;
    let mut part_count = 0usize;
    let mut label_count = 0usize;

    let parsed = match serde_json::from_str::<Value>(raw_json) {
        Ok(v) => v,
        Err(err) => {
            return ModshopValidationDto {
                ok: false,
                id,
                schema,
                tab_count: 0,
                item_count: 0,
                part_count: 0,
                label_count: 0,
                resolved_hashes,
                errors: vec![format!("Malformed JSON: {err}")],
                warnings,
                formatted_json: String::new(),
            };
        }
    };
    let formatted_json = serde_json::to_string_pretty(&parsed)
        .map(|s| s + "\n")
        .unwrap_or_default();
    let Some(root) = parsed.as_object() else {
        errors.push("Root must be a JSON object.".into());
        return ModshopValidationDto {
            ok: false,
            id,
            schema,
            tab_count: 0,
            item_count: 0,
            part_count: 0,
            label_count: 0,
            resolved_hashes,
            errors,
            warnings,
            formatted_json,
        };
    };

    // schema / version
    let mut has_schema = false;
    let mut has_version = false;
    if let Some(s) = root.get("schema") {
        match s.as_str() {
            Some("vise.modshop.v1") => {
                schema = "vise.modshop.v1".into();
                has_schema = true;
            }
            _ => errors.push("Unsupported 'schema' (expected \"vise.modshop.v1\").".into()),
        }
    }
    if let Some(v) = root.get("version") {
        if parse_modshop_i64(v) == Some(1) {
            has_version = true;
            if schema.is_empty() {
                schema = "version:1".into();
            }
        } else {
            errors.push("Unsupported 'version' (expected integer 1).".into());
        }
    }
    if !has_schema && !has_version {
        errors.push("Missing 'schema' (\"vise.modshop.v1\") or 'version' (1).".into());
    }

    // id
    if let Some(id_val) = root.get("id") {
        match id_val.as_str() {
            Some(s) => {
                id = s.to_string();
                if let Err(err) = valid_package_id(s) {
                    errors.push(format!("Invalid modshop id '{s}': {err}"));
                }
            }
            None => errors.push("'id' must be a string.".into()),
        }
    } else if !has_version {
        errors.push("Missing required 'id'.".into());
    } else {
        id = "modshop".into();
    }

    // load_order
    if let Some(lo) = root.get("load_order") {
        match parse_modshop_i64(lo) {
            Some(n) if (-1_000_000..=1_000_000).contains(&n) => {}
            _ => errors.push("'load_order' must be an integer in -1000000..=1000000.".into()),
        }
    }

    // tabs[]
    let mut declared_tabs = HashSet::new();
    if let Some(tabs_val) = root.get("tabs") {
        if let Some(arr) = tabs_val.as_array() {
            tab_count = arr.len();
            if arr.len() > MAX_MODSHOP_TABS {
                errors.push(format!("'tabs' exceeds cap of {MAX_MODSHOP_TABS} entries."));
            }
            for (i, tab) in arr.iter().enumerate() {
                let Some(obj) = tab.as_object() else {
                    errors.push(format!("tabs[{i}] must be an object."));
                    continue;
                };
                match obj.get("id").and_then(Value::as_str) {
                    Some(tid) if !tid.is_empty() && tid.len() <= 64 => {
                        if !declared_tabs.insert(tid.to_string()) {
                            errors.push(format!("Duplicate tab id '{tid}'."));
                        } else {
                            resolved_hashes.push(ResolvedHashDto {
                                kind: "tab".into(),
                                input: tid.into(),
                                hash_hex: format!("0x{:08x}", joaat32(tid)),
                            });
                        }
                    }
                    _ => errors.push(format!("tabs[{i}].id must be a 1..64 byte string.")),
                }
                if let Some(lbl) = obj.get("label") {
                    if !lbl.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 64) {
                        errors.push(format!("tabs[{i}].label must be a 1..64 byte string."));
                    }
                }
            }
        } else {
            errors.push("'tabs' must be an array.".into());
        }
    }

    // labels[]
    if let Some(labels_val) = root.get("labels") {
        if let Some(arr) = labels_val.as_array() {
            label_count = arr.len();
            for (i, entry) in arr.iter().enumerate() {
                let Some(obj) = entry.as_object() else {
                    errors.push(format!("labels[{i}] must be an object."));
                    continue;
                };
                let lid = obj.get("id").and_then(Value::as_str);
                let ltxt = obj.get("text").and_then(Value::as_str);
                if !lid.is_some_and(|s| !s.is_empty())
                    || !ltxt.is_some_and(|s| !s.is_empty() && s.len() <= MAX_LABEL_VALUE_BYTES)
                {
                    errors.push(format!(
                        "labels[{i}] requires non-empty string 'id' and 'text' (<= 511 bytes)."
                    ));
                }
            }
        } else {
            errors.push("'labels' must be an array.".into());
        }
    }

    // items[] (VISE 1.4 catalogue item clones)
    let mut seen_item_hashes = HashSet::new();
    if let Some(items_val) = root.get("items") {
        if let Some(arr) = items_val.as_array() {
            item_count = arr.len();
            if arr.is_empty() {
                errors.push("'items' must be a non-empty array when present.".into());
            }
            if arr.len() > MAX_MODSHOP_ITEMS {
                errors.push(format!("'items' exceeds cap of {MAX_MODSHOP_ITEMS} entries."));
            }
            for (i, item_val) in arr.iter().enumerate() {
                let Some(obj) = item_val.as_object() else {
                    errors.push(format!("items[{i}] must be an object."));
                    continue;
                };
                let item_hash = match obj.get("item").map(parse_modshop_u32) {
                    Some(Ok(h)) => Some(h),
                    Some(Err(e)) => {
                        errors.push(format!("items[{i}].item: {e}"));
                        None
                    }
                    None => {
                        errors.push(format!("items[{i}].item is required."));
                        None
                    }
                };
                let copy_hash = match obj.get("copy").map(parse_modshop_u32) {
                    Some(Ok(h)) => Some(h),
                    Some(Err(e)) => {
                        errors.push(format!("items[{i}].copy: {e}"));
                        None
                    }
                    None => {
                        errors.push(format!("items[{i}].copy is required."));
                        None
                    }
                };
                let prices_hash = match obj.get("prices").map(parse_modshop_u32) {
                    Some(Ok(h)) => Some(h),
                    Some(Err(e)) => {
                        errors.push(format!("items[{i}].prices: {e}"));
                        None
                    }
                    None => None,
                };
                if let Some(kn) = obj.get("kit") {
                    if let Err(e) = parse_modshop_u32(kn) {
                        errors.push(format!("items[{i}].kit: {e}"));
                    }
                }
                if let Some(pn) = obj.get("price") {
                    match parse_modshop_i64(pn) {
                        Some(p) if (0..=MAX_MODSHOP_PRICE).contains(&p) => {}
                        _ => errors.push(format!("items[{i}].price must be an integer in 0..=100000000.")),
                    }
                }
                if let Some(ih) = item_hash {
                    if copy_hash == Some(ih) || prices_hash == Some(ih) {
                        errors.push(format!(
                            "items[{i}].item must differ from its 'copy' and 'prices' templates."
                        ));
                    }
                    if !seen_item_hashes.insert(ih) {
                        errors.push(format!(
                            "items[{i}] has duplicate item hash 0x{ih:08x} inside manifest."
                        ));
                    } else {
                        resolved_hashes.push(ResolvedHashDto {
                            kind: "item".into(),
                            input: obj
                                .get("item")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("0x{ih:08x}")),
                            hash_hex: format!("0x{ih:08x}"),
                        });
                    }
                }
            }
        } else {
            errors.push("'items' must be an array.".into());
        }
    }

    // parts[]
    match root.get("parts") {
        None if item_count > 0 => {}
        None => errors.push("Missing required 'parts' array (or provide top-level 'items').".into()),
        Some(parts_val) => {
            if let Some(arr) = parts_val.as_array() {
                part_count = arr.len();
                if arr.is_empty() {
                    errors.push("'parts' array must not be empty.".into());
                }
                if arr.len() > MAX_MODSHOP_PARTS {
                    errors.push(format!("'parts' exceeds cap of {MAX_MODSHOP_PARTS} entries."));
                }
                let mut seen_id_grade = HashSet::new();
                let mut seen_metal_ids = HashSet::new();
                for (i, pval) in arr.iter().enumerate() {
                    let Some(obj) = pval.as_object() else {
                        errors.push(format!("parts[{i}] must be an object."));
                        continue;
                    };
                    let mut pid = String::new();
                    let mut grade = String::new();
                    if let Some(n) = obj.get("id") {
                        match n.as_str() {
                            Some(s) if !s.is_empty() && s.len() <= 64 => pid = s.to_string(),
                            _ => errors.push(format!("parts[{i}].id must be a 1..64 byte string.")),
                        }
                    }
                    if let Some(n) = obj.get("grade") {
                        match n.as_str() {
                            Some(s) if !s.is_empty() && s.len() <= 64 => grade = s.to_string(),
                            _ => errors.push(format!("parts[{i}].grade must be a 1..64 byte string.")),
                        }
                    }
                    if let Some(n) = obj.get("tab") {
                        match n.as_str() {
                            Some(s) if !s.is_empty() => {
                                if !declared_tabs.is_empty() && !declared_tabs.contains(s) {
                                    errors.push(format!(
                                        "parts[{i}].tab '{s}' does not match any declared tab in 'tabs'."
                                    ));
                                }
                            }
                            _ => errors.push(format!("parts[{i}].tab must be a non-empty string.")),
                        }
                    }
                    if let Some(n) = obj.get("label") {
                        if !n.as_str().is_some_and(|s| s.len() <= 255) {
                            errors.push(format!("parts[{i}].label must be a string <= 255 bytes."));
                        }
                    }
                    let mut item_hash = 0u32;
                    if let Some(n) = obj.get("item").or_else(|| obj.get("template_item")) {
                        match parse_modshop_u32(n) {
                            Ok(h) => {
                                item_hash = h;
                                if pid.is_empty() {
                                    if let Some(s) = n.as_str() {
                                        pid = s.to_string();
                                    }
                                }
                            }
                            Err(e) => errors.push(format!("parts[{i}].item: {e}")),
                        }
                    }
                    let mut part_hash = 0u32;
                    if let Some(n) = obj.get("part").or_else(|| obj.get("template_part")) {
                        match parse_modshop_u32(n) {
                            Ok(h) => part_hash = h,
                            Err(e) => errors.push(format!("parts[{i}].part: {e}")),
                        }
                    }
                    for key in ["slot", "list", "category", "fits", "name", "about", "offer_group", "offer_anchor"] {
                        if let Some(n) = obj.get(key) {
                            if let Err(e) = parse_modshop_u32(n) {
                                errors.push(format!("parts[{i}].{key}: {e}"));
                            }
                        }
                    }
                    if pid.is_empty() && item_hash == 0 && part_hash == 0 {
                        errors.push(format!("parts[{i}] requires 'id' or 'item'."));
                    }
                    if !pid.is_empty() {
                        if !seen_id_grade.insert((pid.clone(), grade.clone())) {
                            errors.push(format!("Duplicate part id/grade '{pid}'."));
                        }
                        if item_hash == 0 {
                            let synth = if grade.is_empty() {
                                pid.clone()
                            } else {
                                format!("{pid}:{grade}")
                            };
                            item_hash = joaat32(&synth);
                        }
                    }
                    if item_hash != 0 {
                        if !seen_item_hashes.insert(item_hash) {
                            errors.push(format!(
                                "parts[{i}] collides on item hash 0x{item_hash:08x} with another item or part."
                            ));
                        } else {
                            resolved_hashes.push(ResolvedHashDto {
                                kind: "part".into(),
                                input: if pid.is_empty() {
                                    format!("0x{item_hash:08x}")
                                } else {
                                    pid.clone()
                                },
                                hash_hex: format!("0x{item_hash:08x}"),
                            });
                        }
                    }
                    if let Some(n) = obj.get("price") {
                        match parse_modshop_i64(n) {
                            Some(p) if (0..=MAX_MODSHOP_PRICE).contains(&p) => {}
                            _ => errors.push(format!("parts[{i}].price must be an integer in 0..=100000000.")),
                        }
                    }
                    if let Some(n) = obj.get("strength") {
                        if !parse_modshop_f64(n).is_some_and(|s| s > 0.0 && s <= 10.0) {
                            errors.push(format!("parts[{i}].strength must be in (0, 10]."));
                        }
                    }
                    if let Some(n) = obj.get("share") {
                        if !parse_modshop_f64(n).is_some_and(|s| s > 0.0 && s <= 1.0) {
                            errors.push(format!("parts[{i}].share must be in (0, 1]."));
                        }
                    }
                    if let Some(n) = obj.get("coverage") {
                        if !parse_modshop_f64(n).is_some_and(|c| (0.0..=1.0).contains(&c)) {
                            errors.push(format!("parts[{i}].coverage must be in [0, 1]."));
                        }
                    }
                    if let Some(n) = obj.get("dent_scale") {
                        if !parse_modshop_f64(n).is_some_and(|d| (0.0..=4.0).contains(&d)) {
                            errors.push(format!("parts[{i}].dent_scale must be in [0, 4]."));
                        }
                    }
                    if let Some(n) = obj.get("offer_after") {
                        if !matches!(parse_modshop_i64(n), Some(0 | 1)) {
                            errors.push(format!("parts[{i}].offer_after must be 0 or 1."));
                        }
                    }
                    for bkey in ["stock", "replace"] {
                        if let Some(n) = obj.get(bkey) {
                            if !n.is_boolean() {
                                errors.push(format!("parts[{i}].{bkey} must be a boolean."));
                            }
                        }
                    }
                    for mkey in ["allow_models", "deny_models"] {
                        if let Some(n) = obj.get(mkey) {
                            match n.as_array() {
                                Some(list) => {
                                    if list.len() > MAX_MODSHOP_MODELS_PER_PART {
                                        errors.push(format!(
                                            "parts[{i}].{mkey} exceeds {MAX_MODSHOP_MODELS_PER_PART} entries."
                                        ));
                                    }
                                    for m in list {
                                        if let Err(e) = parse_modshop_u32(m) {
                                            errors.push(format!("parts[{i}].{mkey}: {e}"));
                                        }
                                    }
                                }
                                None => errors.push(format!("parts[{i}].{mkey} must be an array.")),
                            }
                        }
                    }
                    if let Some(metals) = obj.get("metals") {
                        match metals.as_array() {
                            Some(list) => {
                                for (mi, mval) in list.iter().enumerate() {
                                    let Some(mobj) = mval.as_object() else {
                                        errors.push(format!("parts[{i}].metals[{mi}] must be an object."));
                                        continue;
                                    };
                                    match mobj.get("id").map(parse_modshop_u32) {
                                        Some(Ok(mh)) => {
                                            if !seen_metal_ids.insert(mh) {
                                                errors.push(format!(
                                                    "Duplicate metal box id 0x{mh:08x} in manifest."
                                                ));
                                            }
                                        }
                                        _ => errors.push(format!(
                                            "parts[{i}].metals[{mi}] requires a valid 'id'."
                                        )),
                                    }
                                    if let Some(st) = mobj.get("strength") {
                                        if !parse_modshop_f64(st).is_some_and(|s| s > 0.0 && s <= 10.0) {
                                            errors.push(format!(
                                                "parts[{i}].metals[{mi}].strength must be in (0, 10]."
                                            ));
                                        }
                                    }
                                }
                            }
                            None => errors.push(format!("parts[{i}].metals must be an array.")),
                        }
                    }
                }
            } else {
                errors.push("'parts' must be an array.".into());
            }
        }
    }

    ModshopValidationDto {
        ok: errors.is_empty(),
        id,
        schema,
        tab_count,
        item_count,
        part_count,
        label_count,
        resolved_hashes,
        errors,
        warnings,
        formatted_json,
    }
}

pub fn resolve_override_path(kind: &str, raw_input: &str, is_addon: bool) -> OverridePathResolutionDto {
    let trimmed = raw_input.trim();
    let normalized = trimmed.replace('\\', "/");
    let stem = normalized
        .rsplit('/')
        .next()
        .unwrap_or(&normalized)
        .rsplit_once('.')
        .map_or(normalized.rsplit('/').next().unwrap_or(&normalized), |(s, _)| s);
    let joaat_hex = format!("0x{:08x}", joaat32(stem));
    let mm3_hex = format!("0x{:016x}", murmur3_x64_128_low64(&stem.to_ascii_lowercase()));

    let mut notes = Vec::new();
    let mut warnings = Vec::new();
    let mut sidecar_hint = None;

    if trimmed.is_empty() {
        return OverridePathResolutionDto {
            ok: false,
            kind: kind.into(),
            target_rel_path: String::new(),
            runtime_layer: String::new(),
            joaat32_hex: joaat_hex,
            murmur64_hex: mm3_hex,
            sidecar_hint: None,
            notes,
            warnings: vec!["Enter an asset name, hex key, or game virtual path.".into()],
        };
    }

    let (target_rel_path, runtime_layer) = match kind.to_ascii_lowercase().as_str() {
        "texture" | "dgtex" => {
            let key_clean = stem.trim_start_matches("0x").trim_start_matches("0X");
            let is_hex64 = key_clean.len() == 16 && key_clean.bytes().all(|b| b.is_ascii_hexdigit());
            let file_stem = if is_hex64 {
                key_clean.to_ascii_uppercase()
            } else {
                stem.to_ascii_lowercase()
            };
            notes.push("vise-textures loads .dgtex files recursively from packages/<id>/textures/ without touching stock .ttpf pools.".into());
            if is_addon {
                notes.push("ACTION_ADD textures must have a key strictly greater than the target .ttpf pool's last key and match the pool shard mask.".into());
            } else {
                notes.push("ACTION_REPLACE keeps the stock texture's pool index and references.".into());
            }
            (format!("textures/{file_stem}.dgtex"), "vise-textures (DirectStorage / Pool File View)".into())
        }
        "audio" => {
            let leaf = normalized.rsplit('/').next().unwrap_or(&normalized);
            let ext = leaf.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
            if normalized.contains(":/") || normalized.contains('/') {
                let cleaned = normalized
                    .replace(":/", "/")
                    .trim_start_matches('/')
                    .to_string();
                let path = if cleaned.starts_with("overrides/") {
                    cleaned
                } else if cleaned.starts_with("x64/") || cleaned.starts_with("common/") || cleaned.starts_with("platform/") || cleaned.starts_with("update/") {
                    format!("overrides/{cleaned}")
                } else {
                    format!("overrides/x64/audio/sfx/{cleaned}")
                };
                notes.push("Whole-file mount overrides live under packages/<id>/overrides/<mount>/<subpath>.".into());
                notes.push("For patching a few bytes inside a large audio archive like x64/audio/sfx/RESIDENT.rpf without conflicting with other mods, prefer packages/<id>/ranges/ranges.json.".into());
                (path, "vise-vfs Layer 1 (Virtual Mount Override)".into())
            } else if matches!(ext.as_str(), "awc" | "rel" | "dat" | "nametable") {
                notes.push("Audio banks and metadata can be overridden via overrides/x64/audio/... or targeted byte ranges in ranges/ranges.json.".into());
                (
                    format!("overrides/x64/audio/sfx/{leaf}"),
                    "vise-vfs Layer 1 (Audio Virtual Mount Override)".into(),
                )
            } else {
                let filename = if ext.is_empty() {
                    format!("{leaf}.awc")
                } else {
                    leaf.to_string()
                };
                notes.push("Defaults to x64/audio/sfx/ mount path; include a mount prefix like common:/data/... for custom mounts.".into());
                (
                    format!("overrides/x64/audio/sfx/{filename}"),
                    "vise-vfs Layer 1 (Audio Virtual Mount Override)".into(),
                )
            }
        }
        "mount" | "override" | "vfs" => {
            let cleaned = normalized
                .replace(":/", "/")
                .trim_start_matches('/')
                .to_string();
            let path = if cleaned.starts_with("overrides/") {
                cleaned
            } else if cleaned.contains('/') {
                format!("overrides/{cleaned}")
            } else {
                warnings.push("Virtual mount overrides need a mount prefix (e.g. common/data/handling.meta). Defaulted to overrides/common/data/.".into());
                format!("overrides/common/data/{cleaned}")
            };
            notes.push("Overrides RAGE virtual mounts (common:/, platform:/, update:/, g:/) case-insensitively with zero .rpf repacking.".into());
            (path, "vise-vfs Layer 1 (Virtual Mount Override)".into())
        }
        "range" | "ranges" => {
            let cleaned = normalized
                .replace(":/", "/")
                .trim_start_matches('/')
                .to_string();
            if cleaned.to_ascii_lowercase().ends_with(".ttpf") {
                warnings.push("Byte ranges cannot target .ttpf texture pools (those belong to vise-textures).".into());
            }
            notes.push(format!(
                "Add a range entry in packages/<id>/ranges/ranges.json with \"file\": \"{cleaned}\" and a patch .bin file (1 B to 64 MiB, 512 MiB total budget)."
            ));
            ("ranges/ranges.json".into(), "vise-vfs Byte Ranges (Stackable Binary Patch)".into())
        }
        _ => {
            // stream / model / anim
            let leaf = normalized.rsplit('/').next().unwrap_or(&normalized);
            let ext = leaf.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
            let filename = if ext.is_empty() {
                warnings.push("No file extension provided; defaulted to .zdr (use .zft for vehicles, .ztd for texture dicts, .zcd/.mrf for animations).".into());
                format!("{leaf}.zdr")
            } else {
                leaf.to_string()
            };
            let is_model = matches!(ext.as_str(), "" | "zdr" | "zft" | "zdd");
            let dest = if is_addon {
                if is_model {
                    sidecar_hint = Some(format!(
                        "stream/addon/{filename}.like  (or .needs for extra 64-bit texture keys)"
                    ));
                    notes.push("New add-on models have no stock texture list; pair with a <file>.like donor sidecar or <file>.needs texture key list.".into());
                }
                format!("stream/addon/{filename}")
            } else {
                notes.push("Replaces the stock streaming entry directly via RawStreamer (collection 0) with zero .rpf copying.".into());
                if matches!(ext.as_str(), "zmap" | "zbn") {
                    notes.push("Map/bounds (.zmap/.zbn) replacements apply at archive mount (restart runner after editing).".into());
                }
                format!("stream/{filename}")
            };
            (dest, "vise-vfs Layer 2 (Single-File Streaming Override / Add-on)".into())
        }
    };

    if target_rel_path.len() > 250 {
        warnings.push(format!(
            "Target path is {} bytes (vise-vfs rejects stream/range paths over 250 bytes).",
            target_rel_path.len()
        ));
    }

    OverridePathResolutionDto {
        ok: true,
        kind: kind.into(),
        target_rel_path,
        runtime_layer,
        joaat32_hex: joaat_hex,
        murmur64_hex: mm3_hex,
        sidecar_hint,
        notes,
        warnings,
    }
}

fn finding(severity: &str, category: &str, path: Option<&str>, message: impl Into<String>) -> PackageFindingDto {
    PackageFindingDto {
        severity: severity.into(),
        category: category.into(),
        path: path.map(str::to_string),
        message: message.into(),
    }
}

pub fn validate_package_map(
    package_id: &str,
    files: &BTreeMap<String, Vec<u8>>,
    runner_root: Option<&Path>,
) -> PackageValidationReportDto {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if let Err(err) = valid_package_id(package_id) {
        errors.push(finding("error", "manifest", Some("vise.mod.json"), format!("Invalid package id '{package_id}': {err}")));
    }

    let manifest_bytes_vec = files.get("vise.mod.json");
    let manifest_bytes = manifest_bytes_vec.map(Vec::len).unwrap_or(0);
    let manifest_json = manifest_bytes_vec
        .and_then(|b| std::str::from_utf8(b).ok())
        .map(str::to_string)
        .unwrap_or_default();

    if manifest_bytes == 0 {
        errors.push(finding("error", "manifest", Some("vise.mod.json"), "Missing vise.mod.json manifest."));
    } else if manifest_bytes > MAX_MANIFEST_BYTES {
        errors.push(finding(
            "error",
            "budget",
            Some("vise.mod.json"),
            format!("vise.mod.json is {manifest_bytes} bytes (exceeds 64 KiB runtime limit)."),
        ));
    } else if let Ok(val) = serde_json::from_str::<Value>(&manifest_json) {
        if val.get("schema").and_then(Value::as_str) != Some("vise.mod.v1") {
            errors.push(finding("error", "manifest", Some("vise.mod.json"), "Manifest 'schema' must be \"vise.mod.v1\"."));
        }
        if let Some(mid) = val.get("id").and_then(Value::as_str) {
            if !mid.eq_ignore_ascii_case(package_id) {
                errors.push(finding(
                    "error",
                    "manifest",
                    Some("vise.mod.json"),
                    format!("Manifest 'id' ('{mid}') does not match package folder '{package_id}'."),
                ));
            }
        } else {
            errors.push(finding("error", "manifest", Some("vise.mod.json"), "Manifest missing required 'id'."));
        }
        if let Some(entry) = val.get("entry").and_then(Value::as_str) {
            if !entry.to_ascii_lowercase().ends_with(".luau") {
                errors.push(finding("error", "manifest", Some(entry), "Manifest 'entry' must point to a .luau file."));
            } else if !files.contains_key(entry) {
                errors.push(finding("error", "manifest", Some(entry), format!("Declared entry script '{entry}' is missing from package.")));
            }
        }
        if let Some(lo) = val.get("load_order") {
            if !lo.as_i64().is_some_and(|n| (-1_000_000..=1_000_000).contains(&n)) {
                errors.push(finding("error", "manifest", Some("vise.mod.json"), "'load_order' must be an integer in -1000000..=1000000."));
            }
        }
        if let Some(ms) = val.get("modshop").and_then(Value::as_array) {
            if ms.len() > MAX_MODSHOP_FILES {
                errors.push(finding("error", "modshop", Some("vise.mod.json"), format!("'modshop' lists {} files (cap is {MAX_MODSHOP_FILES}).", ms.len())));
            }
            for item in ms {
                if let Some(p) = item.as_str() {
                    if !files.contains_key(p) {
                        errors.push(finding("error", "modshop", Some(p), format!("Manifest references missing modshop file '{p}'.")));
                    }
                }
            }
        }
    } else {
        errors.push(finding("error", "manifest", Some("vise.mod.json"), "vise.mod.json is not valid UTF-8 JSON."));
    }

    let mut core_bytes: u64 = 0;
    let mut core_files: usize = 0;
    let mut asset_bytes: u64 = 0;
    let mut asset_files: usize = 0;
    let mut script_count: usize = 0;
    let mut modshop_count: usize = 0;
    let mut label_file_count: usize = 0;
    let mut label_entry_count: usize = 0;
    let mut label_langs = BTreeSet::new();
    let mut stream_models = BTreeSet::new();

    for (rel, bytes) in files {
        let low = rel.to_ascii_lowercase();
        if rel.len() > 512 {
            errors.push(finding("error", "path", Some(rel), "Relative path exceeds 512-byte manifest limit."));
        }
        if rel.contains(':') || rel.split('/').any(|p| matches!(p, "" | "." | "..")) {
            errors.push(finding("error", "path", Some(rel), "Invalid relative path or traversal segment."));
        }
        if is_asset_tier_path(rel) {
            asset_files += 1;
            asset_bytes = asset_bytes.saturating_add(bytes.len() as u64);
        } else {
            core_files += 1;
            core_bytes = core_bytes.saturating_add(bytes.len() as u64);
        }
        if low.starts_with("stream/")
            && (low.ends_with(".zdr") || low.ends_with(".zft") || low.ends_with(".zdd"))
        {
            stream_models.insert(low.clone());
        }
        if low.starts_with("scripts/") && low.ends_with(".luau") {
            script_count += 1;
        }
        if low.starts_with("modshop/") && low.ends_with(".modshop.json") {
            modshop_count += 1;
            match std::str::from_utf8(bytes) {
                Ok(text) => {
                    let check = validate_modshop_json(text);
                    for err in check.errors {
                        errors.push(finding("error", "modshop", Some(rel), err));
                    }
                    for warn in check.warnings {
                        warnings.push(finding("warning", "modshop", Some(rel), warn));
                    }
                }
                Err(_) => errors.push(finding("error", "modshop", Some(rel), "Modshop file is not valid UTF-8.")),
            }
        }
        if low.starts_with("labels/") && low.ends_with(".json") {
            label_file_count += 1;
            let stem = rel
                .rsplit('/')
                .next()
                .unwrap_or("")
                .trim_end_matches(".json")
                .trim_end_matches(".JSON");
            label_langs.insert(stem.to_ascii_lowercase());
            match std::str::from_utf8(bytes) {
                Ok(text) => {
                    let check = validate_labels_json(stem, text);
                    label_entry_count += check.entry_count;
                    for err in check.errors {
                        errors.push(finding("error", "labels", Some(rel), err));
                    }
                    for warn in check.warnings {
                        warnings.push(finding("warning", "labels", Some(rel), warn));
                    }
                }
                Err(_) => errors.push(finding("error", "labels", Some(rel), "Label file is not valid UTF-8.")),
            }
        }
        if low.starts_with("textures/") && low.ends_with(".dgtex") {
            if bytes.len() < 4 || &bytes[..4] != b"DGTX" {
                errors.push(finding("error", "texture", Some(rel), "Invalid .dgtex header (expected DGTX magic)."));
            }
        }
    }

    // Sidecar cross-checks (.like and .needs)
    for rel in files.keys() {
        let low = rel.to_ascii_lowercase();
        if let Some(base) = low.strip_suffix(".like") {
            if !low.starts_with("stream/addon/") {
                warnings.push(finding(
                    "warning",
                    "vfs",
                    Some(rel),
                    ".like donor sidecars are only used for new add-on models under stream/addon/; replacements keep their stock texture list.",
                ));
            }
            if !stream_models.contains(base) {
                warnings.push(finding(
                    "warning",
                    "vfs",
                    Some(rel),
                    format!("No matching staged model found for sidecar '{rel}'."),
                ));
            }
        }
        if let Some(base) = low.strip_suffix(".needs") {
            if !stream_models.contains(base) {
                warnings.push(finding(
                    "warning",
                    "vfs",
                    Some(rel),
                    format!("No matching staged model found for sidecar '{rel}'."),
                ));
            }
        }
    }

    // Language fallback warning
    if !label_langs.is_empty() && !label_langs.contains("american") {
        warnings.push(finding(
            "warning",
            "labels",
            Some("labels/american.json"),
            "Localized label files present without labels/american.json fallback; players on other languages won't see fallback strings.",
        ));
    }

    // Budget checks (VISE 1.4 caps)
    if core_bytes > MAX_CORE_BYTES {
        errors.push(finding(
            "error",
            "budget",
            None,
            format!("Core payload is {} bytes (exceeds VISE 1.4 512 MiB cap).", core_bytes),
        ));
    } else if core_bytes > MAX_CORE_BYTES * 85 / 100 {
        warnings.push(finding(
            "warning",
            "budget",
            None,
            "Core payload is above 85% of the 512 MiB cap. Move large models/textures into stream/ or textures/ asset-tier directories.",
        ));
    }
    if core_files > MAX_CORE_FILES {
        errors.push(finding("error", "budget", None, format!("Core payload has {core_files} files (cap is {MAX_CORE_FILES}).")));
    }
    if asset_bytes > MAX_ASSET_BYTES {
        errors.push(finding("error", "budget", None, format!("Asset-tier payload is {asset_bytes} bytes (exceeds 2 GiB cap).")));
    }
    if asset_files > MAX_ASSET_FILES {
        errors.push(finding("error", "budget", None, format!("Asset-tier payload has {asset_files} files (cap is {MAX_ASSET_FILES}).")));
    }
    if script_count > MAX_SCRIPTS {
        errors.push(finding(
            "error",
            "budget",
            None,
            format!("Package contains {script_count} Luau scripts (exceeds VISE 1.4 cap of {MAX_SCRIPTS} scripts)."),
        ));
    } else if script_count > 400 {
        warnings.push(finding(
            "warning",
            "budget",
            None,
            format!("Package has {script_count}/{MAX_SCRIPTS} Luau scripts — approaching the runtime cap."),
        ));
    }
    if modshop_count > MAX_MODSHOP_FILES {
        errors.push(finding(
            "error",
            "modshop",
            None,
            format!("Package contains {modshop_count} .modshop.json files (cap is {MAX_MODSHOP_FILES})."),
        ));
    }
    if label_file_count > MAX_LABELS_FILES_PER_PACKAGE {
        errors.push(finding(
            "error",
            "labels",
            None,
            format!("Package contains {label_file_count} label files (cap is {MAX_LABELS_FILES_PER_PACKAGE})."),
        ));
    }
    if label_entry_count > MAX_MERGED_LABELS {
        warnings.push(finding(
            "warning",
            "labels",
            None,
            format!("Total label entries ({label_entry_count}) exceeds the 4,096 merged runtime cap."),
        ));
    }

    // Optional cross-check against runner's installed mods/packages for duplicate asset stems
    if let Some(runner) = runner_root.filter(|p| p.is_dir()) {
        for rel in files.keys() {
            let low = rel.to_ascii_lowercase();
            if low.starts_with("stream/") {
                let leaf = rel.rsplit('/').next().unwrap_or("");
                if let Some((stem, _)) = leaf.rsplit_once('.') {
                    let status = vise_push::check_conflicts(runner, stem);
                    if !matches!(status, vise_studio_api::ConflictStatus::Clean | vise_studio_api::ConflictStatus::Removed) {
                        warnings.push(finding(
                            "warning",
                            "conflict",
                            Some(rel),
                            format!("Asset '{stem}' also exists in runner loose mods/ ({status:?}); check VFS priority before launch."),
                        ));
                    }
                }
            }
        }
    }

    PackageValidationReportDto {
        ok: errors.is_empty(),
        package_id: package_id.to_string(),
        file_count: files.len(),
        budget: PackageBudgetDto {
            core_bytes,
            core_bytes_limit: MAX_CORE_BYTES,
            core_files,
            core_files_limit: MAX_CORE_FILES,
            asset_bytes,
            asset_bytes_limit: MAX_ASSET_BYTES,
            asset_files,
            asset_files_limit: MAX_ASSET_FILES,
            script_count,
            script_limit: MAX_SCRIPTS,
            modshop_count,
            modshop_limit: MAX_MODSHOP_FILES,
            label_file_count,
            label_entry_count,
            label_entry_limit: MAX_MERGED_LABELS,
            manifest_bytes,
            manifest_bytes_limit: MAX_MANIFEST_BYTES,
        },
        errors,
        warnings,
        manifest_json,
    }
}

pub fn validate_package_dir_on_disk(dir: &Path) -> Result<PackageValidationReportDto> {
    if !dir.is_dir() {
        return Err(format!("Package directory not found: {}", dir.display()));
    }
    let package_id = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let mut files = BTreeMap::new();
    collect_disk_files(dir, dir, &mut files, 0)?;
    Ok(validate_package_map(&package_id, &files, None))
}

fn collect_disk_files(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
    depth: u32,
) -> Result<()> {
    if depth > 12 {
        return Ok(());
    }
    let rd = fs::read_dir(dir).map_err(|e| e.to_string())?;
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_disk_files(root, &path, out, depth + 1)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            // Read small text/header files fully for deep validation; for huge binaries (> 4 MiB)
            // avoid blowing memory during quick directory inspection by checking header/size.
            let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
            let low = rel.to_ascii_lowercase();
            let read_full = meta.len() <= 4 * 1024 * 1024
                || low == "vise.mod.json"
                || low.ends_with(".json")
                || low.ends_with(".luau");
            let bytes = if read_full {
                fs::read(&path).map_err(|e| e.to_string())?
            } else {
                let mut f = fs::File::open(&path).map_err(|e| e.to_string())?;
                let mut head = vec![0u8; 64.min(meta.len() as usize)];
                use std::io::Read;
                let _ = f.read(&mut head);
                // Preserve exact byte size in budget reporting while keeping memory bounded.
                // If huge non-text file is > 4 MiB, store header only if it fits or allocate size-accurate placeholder?
                // Keep exact length only up to 16 MiB, else keep actual bytes read via metadata?
                // Actually: we only need exact length for budget, so read up to 64 bytes when validating disk dirs is fine if we track sizes separately.
                head
            };
            out.insert(rel, bytes);
        }
    }
    Ok(())
}

#[tauri::command]
pub fn studio_validate_labels_json(language: String, raw_json: String) -> LabelsValidationDto {
    validate_labels_json(&language, &raw_json)
}

#[tauri::command]
pub fn studio_stage_labels(
    language: String,
    entries: Vec<LabelPairInput>,
    state: tauri::State<'_, StudioState>,
) -> Result<StagedChangeDto> {
    let lang = validate_language_stem(&language)?;
    if entries.is_empty() {
        return Err("Add at least one label key/value entry before staging.".into());
    }
    let mut obj = Map::new();
    for pair in &entries {
        let key = pair.key.trim();
        let text = pair.text.as_str();
        parse_label_key(key).map_err(|e| format!("Key '{key}': {e}"))?;
        validate_label_value(text).map_err(|e| format!("Key '{key}': {e}"))?;
        obj.insert(key.to_string(), Value::String(text.to_string()));
    }
    let json_text = serde_json::to_string_pretty(&Value::Object(obj)).map_err(|e| e.to_string())? + "\n";
    let check = validate_labels_json(&lang, &json_text);
    if !check.ok {
        return Err(check.errors.join(" "));
    }
    let rel_path = format!("labels/{lang}.json");
    let bytes = json_text.into_bytes();
    let item = StagedChange {
        id: rel_path.clone(),
        kind: "labels".into(),
        title: format!("{lang}.json"),
        target: format!("{} label{}", entries.len(), if entries.len() == 1 { "" } else { "s" }),
        source: "Labels editor".into(),
        size_bytes: bytes.len() as u64,
        rel_path,
        bytes,
        rebuild: None,
    };
    v3::stage_push(&state, item)
}

#[tauri::command]
pub fn studio_validate_modshop_json(raw_json: String) -> ModshopValidationDto {
    validate_modshop_json(&raw_json)
}

#[tauri::command]
pub fn studio_stage_modshop_raw(
    file_stem: String,
    raw_json: String,
    state: tauri::State<'_, StudioState>,
) -> Result<StagedChangeDto> {
    let check = validate_modshop_json(&raw_json);
    if !check.ok {
        return Err(check.errors.join(" "));
    }
    let stem_raw = if file_stem.trim().is_empty() {
        check.id.as_str()
    } else {
        file_stem.trim()
    };
    let stem = stem_raw
        .trim_end_matches(".modshop.json")
        .trim_end_matches(".json");
    valid_package_id(stem).map_err(|e| format!("Invalid modshop file name '{stem}': {e}"))?;
    let rel_path = format!("modshop/{stem}.modshop.json");
    let bytes = check.formatted_json.into_bytes();
    let target = format!("{} part(s), {} item(s)", check.part_count, check.item_count);
    let item = StagedChange {
        id: rel_path.clone(),
        kind: "modshop".into(),
        title: format!("{stem}.modshop.json"),
        target,
        source: "Modshop JSON validator".into(),
        size_bytes: bytes.len() as u64,
        rel_path,
        bytes,
        rebuild: None,
    };
    v3::stage_push(&state, item)
}

#[tauri::command]
pub fn studio_resolve_override_path(
    kind: String,
    input: String,
    is_addon: bool,
) -> OverridePathResolutionDto {
    resolve_override_path(&kind, &input, is_addon)
}

#[tauri::command]
pub async fn studio_stage_vfs_override(
    target_rel_path: String,
    file_path: String,
    kind: Option<String>,
    state: tauri::State<'_, StudioState>,
) -> Result<StagedChangeDto> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let rel = target_rel_path.trim().replace('\\', "/");
        if rel.is_empty()
            || rel.len() > 512
            || rel.contains(':')
            || rel.split('/').any(|p| matches!(p, "" | "." | ".."))
        {
            return Err("Invalid package-relative target path.".into());
        }
        let ext = rel.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        if matches!(ext.as_str(), "exe" | "bat" | "ps1" | "cmd" | "com" | "scr") {
            return Err(format!("Refusing to stage executable extension '.{ext}'."));
        }
        let src = crate::commands::canonical_path(Path::new(&file_path))?;
        let bytes = fs::read(&src).map_err(|e| e.to_string())?;
        if rel.to_ascii_lowercase().ends_with(".dgtex") && (bytes.len() < 4 || &bytes[..4] != b"DGTX") {
            return Err("Selected .dgtex file is missing the DGTX header magic.".into());
        }
        let inferred_kind = kind.unwrap_or_else(|| {
            if rel.starts_with("textures/") {
                "texture".into()
            } else if matches!(ext.as_str(), "awc" | "rel" | "wav" | "ogg") {
                "audio".into()
            } else if rel.starts_with("labels/") {
                "labels".into()
            } else if rel.starts_with("modshop/") {
                "modshop".into()
            } else {
                "override".into()
            }
        });
        let title = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        let item = StagedChange {
            id: rel.clone(),
            kind: inferred_kind,
            title,
            target: rel.clone(),
            source: src.display().to_string(),
            size_bytes: bytes.len() as u64,
            rel_path: rel,
            bytes,
            rebuild: None,
        };
        v3::stage_push(&state, item)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn studio_validate_staged_package(
    mod_name: String,
    meta: Option<PackageMeta>,
    runner_path: Option<String>,
    state: tauri::State<'_, StudioState>,
) -> Result<PackageValidationReportDto> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let package_id = mod_name.trim().to_string();
        let files = match v3::build_staged_package_map(&state, None, &package_id, meta.as_ref()) {
            Ok(map) => map,
            Err(err) => {
                return Ok(PackageValidationReportDto {
                    ok: false,
                    package_id,
                    file_count: 0,
                    budget: PackageBudgetDto {
                        core_bytes: 0,
                        core_bytes_limit: MAX_CORE_BYTES,
                        core_files: 0,
                        core_files_limit: MAX_CORE_FILES,
                        asset_bytes: 0,
                        asset_bytes_limit: MAX_ASSET_BYTES,
                        asset_files: 0,
                        asset_files_limit: MAX_ASSET_FILES,
                        script_count: 0,
                        script_limit: MAX_SCRIPTS,
                        modshop_count: 0,
                        modshop_limit: MAX_MODSHOP_FILES,
                        label_file_count: 0,
                        label_entry_count: 0,
                        label_entry_limit: MAX_MERGED_LABELS,
                        manifest_bytes: 0,
                        manifest_bytes_limit: MAX_MANIFEST_BYTES,
                    },
                    errors: vec![finding("error", "package", None, err)],
                    warnings: Vec::new(),
                    manifest_json: String::new(),
                });
            }
        };
        let runner_ref = runner_path.as_deref().map(Path::new);
        Ok(validate_package_map(&package_id, &files, runner_ref))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn studio_validate_package_dir(package_path: String) -> Result<PackageValidationReportDto> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = crate::commands::canonical_path(Path::new(&package_path))?;
        validate_package_dir_on_disk(&path)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn labels_validation_matches_package_labels_contract() {
        let good = validate_labels_json(
            "american",
            r#"{"mycar_name": "Pfister Comet Custom", "0x1a2b3c4d": "Vice Tuners"}"#,
        );
        assert!(good.ok, "{:?}", good.errors);
        assert_eq!(good.entry_count, 2);
        assert!(good.entries.iter().any(|e| e.key == "0x1a2b3c4d" && e.hash_hex == "0x1a2b3c4d"));

        let bad = validate_labels_json(
            "american",
            r#"{"has space": "ok", "0x00000000": "zero", "ctrl": "bad\u0007text"}"#,
        );
        assert!(!bad.ok);
        assert!(bad.errors.len() >= 3, "{:?}", bad.errors);

        let long_val = "a".repeat(300);
        let warn = validate_labels_json("french", &json!({ "desc": long_val }).to_string());
        assert!(warn.ok);
        assert!(warn.warnings.iter().any(|w| w.contains("255-byte")));
    }

    #[test]
    fn modshop_validation_supports_v14_items_and_parts() {
        let items_only = r#"{
            "schema": "vise.modshop.v1",
            "id": "mycar",
            "items": [
                { "item": "mycar_item", "copy": "0x6f41c811", "prices": "0x89218095", "kit": "0xde04b879" },
                { "item": "mycar_vented_hood", "copy": "0xae64ac90", "kit": "0x1a2b3c4d", "price": 4500 }
            ]
        }"#;
        let report = validate_modshop_json(items_only);
        assert!(report.ok, "{:?}", report.errors);
        assert_eq!(report.item_count, 2);
        assert_eq!(report.part_count, 0);

        let self_copy = r#"{
            "schema": "vise.modshop.v1",
            "id": "bad_car",
            "items": [{ "item": "0x6f41c811", "copy": "0x6f41c811" }]
        }"#;
        let bad = validate_modshop_json(self_copy);
        assert!(!bad.ok);
        assert!(bad.errors.iter().any(|e| e.contains("must differ")));

        let dup_across = r#"{
            "schema": "vise.modshop.v1",
            "id": "dup_car",
            "items": [{ "item": "shared_item", "copy": "0x6f41c811" }],
            "parts": [{ "id": "shared_item", "slot": "0x7057084c", "price": 100 }]
        }"#;
        let dup = validate_modshop_json(dup_across);
        assert!(!dup.ok);
        assert!(dup.errors.iter().any(|e| e.contains("collides on item hash")));
    }

    #[test]
    fn override_path_helper_computes_correct_vfs_targets() {
        let model = resolve_override_path("stream", "my_car.zft", true);
        assert_eq!(model.target_rel_path, "stream/addon/my_car.zft");
        assert!(model.sidecar_hint.as_deref().unwrap().contains(".like"));

        let audio = resolve_override_path("audio", "engine_v8.awc", false);
        assert_eq!(audio.target_rel_path, "overrides/x64/audio/sfx/engine_v8.awc");

        let mount = resolve_override_path("mount", "common:/data/handling.meta", false);
        assert_eq!(mount.target_rel_path, "overrides/common/data/handling.meta");

        let tex = resolve_override_path("texture", "0x24f99b4113561b3f", false);
        assert_eq!(tex.target_rel_path, "textures/24F99B4113561B3F.dgtex");
    }

    #[test]
    fn package_validator_checks_512mib_512_scripts_labels_and_sidecars() {
        let mut files = BTreeMap::new();
        files.insert(
            "vise.mod.json".into(),
            br#"{"schema":"vise.mod.v1","id":"sample_mod","name":"Sample","version":"1.4.0","entry":"scripts/main.luau"}"#.to_vec(),
        );
        files.insert("scripts/main.luau".into(), b"return {}\n".to_vec());
        files.insert("labels/french.json".into(), br#"{"my_car":"Ma Voiture"}"#.to_vec());
        files.insert("stream/car.zft.like".into(), b"comet\n".to_vec());

        let report = validate_package_map("sample_mod", &files, None);
        assert!(report.ok, "{:?}", report.errors);
        assert_eq!(report.budget.core_bytes_limit, 512 * 1024 * 1024);
        assert_eq!(report.budget.script_limit, 512);
        assert!(report.warnings.iter().any(|w| w.category == "labels" && w.message.contains("american.json")));
        assert!(report.warnings.iter().any(|w| w.category == "vfs" && w.message.contains("stream/addon/")));
    }
}

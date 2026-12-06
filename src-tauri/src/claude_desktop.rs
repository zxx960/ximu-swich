use serde_json::Value;
use std::{fs, path::{Path, PathBuf}};

const CONFIG_ID: &str = "8f6c2d4e-3b1a-4c5d-9e7f-58696d750001";
const CONFIG_NAME: &str = "西牧swich";
const INVALID_META: &str = "Claude 配置列表无效，请修复后重试。";

pub fn config_dir(app_id: &str) -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let family = app_id.split('!').next().filter(|family| !family.is_empty())
            .ok_or("无法识别 Claude 客户端安装信息。")?;
        let local = dirs::data_local_dir().ok_or("无法定位 Claude 配置目录。")?;
        let virtualized = local.join("Packages").join(family).join("LocalCache").join("Local").join("Claude-3p");
        let base = if virtualized.exists() { virtualized } else { local.join("Claude-3p") };
        return Ok(base.join("configLibrary"));
    }
    #[cfg(target_os = "macos")]
    {
        let _ = app_id;
        return Ok(dirs::home_dir().ok_or("无法定位用户主目录。")?
            .join("Library/Application Support/Claude-3p/configLibrary"));
    }
}

fn read_meta(path: &Path) -> Result<Value, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::json!({ "entries": [] })),
        Err(_) => return Err("无法读取 Claude 配置列表，请检查文件访问权限。".to_owned()),
    };
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let meta: Value = serde_json::from_slice(bytes).map_err(|_| INVALID_META.to_owned())?;
    if !meta.is_object() || meta.get("entries").is_some_and(|entries| !entries.is_array()) {
        return Err(INVALID_META.to_owned());
    }
    Ok(meta)
}

pub(crate) fn ordered_models(selected: &str, available: Vec<String>) -> Option<Vec<String>> {
    if !available.iter().any(|model| model == selected) {
        return None;
    }
    let mut ordered = vec![selected.to_owned()];
    for model in available {
        if model != selected && !ordered.contains(&model) {
            ordered.push(model);
        }
    }
    Some(ordered)
}

pub fn write_config(dir: &Path, api_key: &str, models: &[String]) -> Result<(), String> {
    if models.is_empty() {
        return Err("请选择模型。".to_owned());
    }
    fs::create_dir_all(dir).map_err(|_| "无法创建 Claude 配置目录。")?;
    let meta_path = dir.join("_meta.json");
    let mut meta = read_meta(&meta_path)?;

    let config = serde_json::json!({
        "inferenceProvider": "gateway",
        "inferenceGatewayBaseUrl": super::CODEX_BASE_URL,
        "inferenceGatewayAuthScheme": "bearer",
        "inferenceGatewayApiKey": api_key,
        "inferenceModels": models,
        "alwaysStartWithDefaultModel": true,
        "disableDeploymentModeChooser": true
    });
    let config_bytes = serde_json::to_vec_pretty(&config).map_err(|_| "无法生成 Claude 配置。")?;
    crate::files::write(&dir.join(format!("{CONFIG_ID}.json")), &config_bytes, "quick-connect.tmp")?;

    let root = meta.as_object_mut().ok_or_else(|| INVALID_META.to_owned())?;
    let entries = root.entry("entries").or_insert_with(|| serde_json::json!([]))
        .as_array_mut().ok_or_else(|| INVALID_META.to_owned())?;
    let mut found = false;
    for entry in entries.iter_mut() {
        if entry.get("id").and_then(Value::as_str) == Some(CONFIG_ID) {
            if let Some(object) = entry.as_object_mut() {
                object.insert("name".to_owned(), Value::String(CONFIG_NAME.to_owned()));
            }
            found = true;
        }
    }
    if !found {
        entries.push(serde_json::json!({ "id": CONFIG_ID, "name": CONFIG_NAME }));
    }
    root.insert("appliedId".to_owned(), Value::String(CONFIG_ID.to_owned()));
    let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|_| "无法生成 Claude 配置列表。")?;
    crate::files::write(&meta_path, &meta_bytes, "quick-connect.tmp")
}

pub fn restore_config(dir: &Path) -> Result<(), String> {
    let meta_path = dir.join("_meta.json");
    let mut meta = read_meta(&meta_path)?;
    let root = meta.as_object_mut().ok_or_else(|| INVALID_META.to_owned())?;
    let mut changed = false;
    if let Some(entries) = root.get_mut("entries").and_then(Value::as_array_mut) {
        let before = entries.len();
        entries.retain(|entry| entry.get("id").and_then(Value::as_str) != Some(CONFIG_ID));
        changed = entries.len() != before;
    }
    if root.get("appliedId").and_then(Value::as_str) == Some(CONFIG_ID) {
        root.remove("appliedId");
        changed = true;
    }
    if changed {
        let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|_| "无法生成 Claude 配置列表。")?;
        crate::files::write(&meta_path, &meta_bytes, "quick-connect.tmp")?;
    }
    match fs::remove_file(dir.join(format!("{CONFIG_ID}.json"))) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("无法删除 Claude 配置文件，请检查文件访问权限。".to_owned()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::ResetTestDir;

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn test_models() -> Vec<String> {
        vec!["claude-sonnet-5".to_owned(), "claude-opus-5-5".to_owned()]
    }

    #[test]
    fn empty_directory_creates_gateway_config_and_meta() {
        let dir = ResetTestDir::new();
        let models = test_models();
        write_config(&dir.0, "sk-test-only", &models).unwrap();
        let config = read_json(&dir.0.join(format!("{CONFIG_ID}.json")));
        assert_eq!(config["inferenceProvider"], "gateway");
        assert_eq!(config["inferenceGatewayBaseUrl"], super::super::CODEX_BASE_URL);
        assert_eq!(config["inferenceGatewayAuthScheme"], "bearer");
        assert_eq!(config["inferenceGatewayApiKey"], "sk-test-only");
        assert_eq!(config["inferenceModels"], serde_json::json!(models));
        assert_eq!(config["disableDeploymentModeChooser"], true);
        assert_eq!(config["alwaysStartWithDefaultModel"], true);
        let meta = read_json(&dir.0.join("_meta.json"));
        assert_eq!(meta["appliedId"], CONFIG_ID);
        assert_eq!(meta["entries"][0]["id"], CONFIG_ID);
        assert_eq!(meta["entries"][0]["name"], CONFIG_NAME);
    }

    #[test]
    fn existing_entries_and_fields_are_preserved_without_duplicates() {
        let dir = ResetTestDir::new();
        let existing_id = "existing-entry";
        fs::write(dir.0.join("_meta.json"), serde_json::to_vec(&serde_json::json!({
            "entries": [{ "id": existing_id, "name": "CC Switch", "custom": true }],
            "appliedId": existing_id,
            "other": "keep"
        })).unwrap()).unwrap();
        write_config(&dir.0, "sk-test-only", &test_models()).unwrap();
        write_config(&dir.0, "sk-test-only", &test_models()).unwrap();
        let meta = read_json(&dir.0.join("_meta.json"));
        assert_eq!(meta["other"], "keep");
        assert_eq!(meta["appliedId"], CONFIG_ID);
        let entries = meta["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["id"], existing_id);
        assert_eq!(entries[0]["name"], "CC Switch");
        assert_eq!(entries[0]["custom"], true);
        assert_eq!(entries[1]["id"], CONFIG_ID);
        assert_eq!(entries[1]["name"], CONFIG_NAME);
    }

    #[test]
    fn invalid_meta_does_not_write_gateway_config() {
        let dir = ResetTestDir::new();
        fs::write(dir.0.join("_meta.json"), br#"{"entries":{}}"#).unwrap();
        assert!(write_config(&dir.0, "sk-test-only", &test_models()).is_err());
        assert!(!dir.0.join(format!("{CONFIG_ID}.json")).exists());
    }

    #[test]
    fn restore_removes_our_entry_and_file_keeping_others() {
        let dir = ResetTestDir::new();
        fs::write(dir.0.join("_meta.json"), serde_json::to_vec(&serde_json::json!({
            "entries": [{ "id": "other-entry", "name": "CC Switch", "custom": true }],
            "appliedId": "other-entry",
            "other": "keep"
        })).unwrap()).unwrap();
        write_config(&dir.0, "sk-test-only", &test_models()).unwrap();
        restore_config(&dir.0).unwrap();
        let meta = read_json(&dir.0.join("_meta.json"));
        let entries = meta["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], "other-entry");
        assert_eq!(entries[0]["custom"], true);
        assert_eq!(meta["other"], "keep");
        assert!(meta.get("appliedId").is_none());
        assert!(!dir.0.join(format!("{CONFIG_ID}.json")).exists());
    }

    #[test]
    fn restore_keeps_other_applied_id() {
        let dir = ResetTestDir::new();
        fs::write(dir.0.join("_meta.json"), serde_json::to_vec(&serde_json::json!({
            "entries": [
                { "id": "other-entry", "name": "CC Switch" },
                { "id": CONFIG_ID, "name": CONFIG_NAME }
            ],
            "appliedId": "other-entry"
        })).unwrap()).unwrap();
        fs::write(dir.0.join(format!("{CONFIG_ID}.json")), b"{}").unwrap();
        restore_config(&dir.0).unwrap();
        let meta = read_json(&dir.0.join("_meta.json"));
        assert_eq!(meta["appliedId"], "other-entry");
        assert_eq!(meta["entries"].as_array().unwrap().len(), 1);
        assert!(!dir.0.join(format!("{CONFIG_ID}.json")).exists());
    }

    #[test]
    fn restore_missing_directory_and_invalid_meta() {
        let dir = ResetTestDir::new();
        let missing = dir.0.join("nope");
        restore_config(&missing).unwrap();
        assert!(!missing.join("_meta.json").exists());
        fs::write(dir.0.join("_meta.json"), "broken").unwrap();
        fs::write(dir.0.join(format!("{CONFIG_ID}.json")), b"{}").unwrap();
        assert!(restore_config(&dir.0).is_err());
        assert!(dir.0.join(format!("{CONFIG_ID}.json")).exists());
    }

    #[test]
    fn selected_model_is_first_and_remaining_models_are_unique_in_order() {
        let available = vec![
            "claude-opus-5-5".to_owned(),
            "claude-sonnet-5".to_owned(),
            "claude-fable-5-1".to_owned(),
            "claude-opus-5-5".to_owned(),
        ];
        assert_eq!(ordered_models("claude-sonnet-5", available), Some(vec![
            "claude-sonnet-5".to_owned(),
            "claude-opus-5-5".to_owned(),
            "claude-fable-5-1".to_owned(),
        ]));
        assert_eq!(ordered_models("missing", vec!["claude-opus-5-5".to_owned()]), None);
    }
}

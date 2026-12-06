use reqwest::{Client, RequestBuilder, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::{fs, path::{Path, PathBuf}};
use tauri::State;
use tokio::sync::Mutex;

mod client;
mod claude;
mod claude_desktop;
mod storage;
mod files;

const API_BASE: &str = "https://codex.ximuai.com/api/v1";
const CODEX_BASE_URL: &str = "https://codex.ximuai.com";
const KEY_NAME: &str = "西牧ai";

#[derive(Default)] struct AppState { session: Mutex<Option<Session>> }
#[derive(Deserialize, Serialize)]
struct Session {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(skip)]
    pending_save: bool,
}
#[derive(Clone, Deserialize, Serialize)] struct Account { email: String, balance: f64 }
#[derive(Clone, Deserialize, Serialize)] struct SavedCredentials { email: String, password: String }
#[derive(Deserialize)] struct ApiKey {
    id: i64,
    key: String,
    name: String,
    group_id: Option<i64>,
    status: String,
    expires_at: Option<String>,
    #[serde(default)] quota: f64,
    #[serde(default)] quota_used: f64,
}
#[derive(Deserialize)] struct KeyPage { items: Vec<ApiKey>, pages: u64 }
#[derive(Serialize)] struct AvailableKey { id: i64, name: String, preview: String }
#[derive(Clone, Deserialize, Serialize)] struct AvailableGroup { id: i64, name: String, platform: String }
#[derive(Serialize)] struct CreateKeyRequest<'a> { name: &'a str, group_id: i64 }
#[derive(Deserialize, Serialize)] struct ProvisionedKey { id: i64, secret: String, #[serde(default)] group_id: Option<i64> }
#[derive(Serialize)] struct EnableResult { balance: f64, key: AvailableKey, launch_error: Option<String> }
#[derive(Serialize)] struct ResetLoginResult { launch_error: Option<String> }
#[derive(Serialize)] struct ConfigureClaudeResult { balance: f64, key: AvailableKey }
#[derive(Serialize)] struct CreateKeyResult { key: AvailableKey, key_created: bool }
#[derive(Deserialize)] struct ModelEntry { id: String }
#[derive(Deserialize)] struct ModelList { data: Vec<ModelEntry> }

fn err(message: impl Into<String>) -> String { message.into() }

impl ApiKey {
    fn usable_for_group(&self, group_id: i64) -> bool {
        self.id > 0 && self.group_id == Some(group_id) && self.status == "active"
            && !self.key.trim().is_empty()
            && (self.quota <= 0.0 || self.quota_used < self.quota)
            && self.expires_at.as_deref().map_or(true, |expires_at| {
                chrono::DateTime::parse_from_rfc3339(expires_at)
                    .map(|expires_at| expires_at > chrono::Utc::now()).unwrap_or(false)
            })
    }

    fn available(&self) -> AvailableKey {
        let suffix: String = self.key.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        AvailableKey {
            id: self.id,
            name: self.name.clone(),
            preview: if self.key.chars().count() > 8 { format!("••••{suffix}") } else { "••••".to_owned() },
        }
    }
}

enum RequestError {
    Unauthorized(String),
    Other(String),
}

impl From<String> for RequestError {
    fn from(message: String) -> Self { Self::Other(message) }
}

impl From<RequestError> for String {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::Unauthorized(message) | RequestError::Other(message) => message,
        }
    }
}

async fn request_json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, RequestError> {
    let response = request.send().await.map_err(|_| err("无法连接到中转站，请检查网络后重试。"))?;
    let status = response.status();
    let body = response.text().await.map_err(|_| err("无法读取中转站响应。"))?;
    let value: Value = serde_json::from_str(&body).map_err(|_| err("中转站返回了无法识别的数据。"))?;

    let message = || value.get("message").and_then(Value::as_str).filter(|text| !text.trim().is_empty()).map(str::to_owned).unwrap_or_else(|| err("中转站请求失败。"));
    if status == StatusCode::UNAUTHORIZED { return Err(RequestError::Unauthorized(message())); }
    if !status.is_success() { return Err(message().into()); }

    // The relay's current API returns successful objects directly. Older deployments
    // wrap them as { code, message, data }, so accept both response shapes.
    if let Some(code) = value.get("code").and_then(Value::as_i64) {
        if code != 0 { return Err(message().into()); }
        if let Some(data) = value.get("data") {
            return serde_json::from_value(data.clone()).map_err(|_| err("中转站返回了无法识别的数据。").into());
        }
    }
    serde_json::from_value(value).map_err(|_| err("中转站返回了无法识别的数据。").into())
}

async fn request_with_session<T: DeserializeOwned>(
    client: &Client,
    session: &mut Session,
    request: impl Fn() -> RequestBuilder,
) -> Result<T, RequestError> {
    // Callers hold the session lock so concurrent requests cannot reuse a rotated token.
    if session.pending_save {
        save_session(session)?;
        session.pending_save = false;
    }

    match request_json(request().bearer_auth(&session.access_token)).await {
        Err(RequestError::Unauthorized(_)) => {}
        result => return result,
    }

    let expired = || RequestError::Unauthorized(err("登录会话已失效，请退出后重新登录。"));
    let refresh_token = session.refresh_token.as_deref()
        .filter(|token| !token.is_empty())
        .ok_or_else(expired)?;
    let renewed: Session = request_json(client.post(format!("{API_BASE}/auth/refresh"))
        .json(&serde_json::json!({ "refresh_token": refresh_token }))).await
        .map_err(|error| match error {
            RequestError::Unauthorized(_) => expired(),
            other => other,
        })?;
    if renewed.access_token.is_empty() || renewed.refresh_token.as_deref().unwrap_or_default().is_empty() {
        return Err(err("中转站未返回完整的续期令牌，请重新登录。").into());
    }

    // Keep the new pair in memory even if saving fails, so the next request can retry the save.
    *session = renewed;
    session.pending_save = true;
    save_session(session)?;
    session.pending_save = false;
    request_json(request().bearer_auth(&session.access_token)).await
}

async fn get_account(client: &Client, session: &mut Session) -> Result<Account, RequestError> {
    request_with_session(client, session, || client.get(format!("{API_BASE}/auth/me"))).await
}

async fn get_group_keys(client: &Client, session: &mut Session, group_id: i64) -> Result<Vec<ApiKey>, String> {
    let mut keys = Vec::new();
    let mut page = 1_u64;
    loop {
        let result: KeyPage = request_with_session(client, session, || client.get(format!("{API_BASE}/keys"))
            .query(&[("page", page.to_string()), ("page_size", "100".to_owned()), ("group_id", group_id.to_string())])).await?;
        keys.extend(result.items.into_iter().filter(|key| key.usable_for_group(group_id)));
        if page >= result.pages { break; }
        page += 1;
    }
    Ok(keys)
}

fn save_record(record: &ProvisionedKey) -> Result<(), String> { storage::save("provisioning", record) }
fn load_session() -> Result<Option<Session>, String> { storage::load("session") }
fn save_session(session: &Session) -> Result<(), String> { storage::save("session", session) }
fn clear_session() -> Result<(), String> { storage::delete("session") }
fn load_saved_credentials() -> Result<Option<SavedCredentials>, String> { storage::load("credentials") }
fn save_credentials(credentials: &SavedCredentials) -> Result<(), String> { storage::save("credentials", credentials) }
fn clear_saved_credentials() -> Result<(), String> { storage::delete("credentials") }
fn codex_paths() -> Result<(PathBuf, PathBuf), String> { let dir = dirs::home_dir().ok_or_else(|| err("无法定位用户主目录。"))?.join(".codex"); Ok((dir.join("auth.json"), dir.join("config.toml"))) }
fn snapshot(path: &Path) -> Result<Option<Vec<u8>>, String> { if path.exists() { fs::read(path).map(Some).map_err(|_| err("无法读取现有 Codex 配置。")) } else { Ok(None) } }
fn restore(path: &Path, old: &Option<Vec<u8>>) -> Result<(), String> { match old { Some(bytes) => files::write(path, bytes, "quick-connect.restore.tmp"), None => { if path.exists() { fs::remove_file(path).map_err(|_| err("无法清理未完成的 Codex 配置。"))?; } Ok(()) } } }
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> { files::write(path, bytes, "quick-connect.tmp") }

fn reset_login_files(
    auth_path: &Path,
    config_path: &Path,
    stop_client: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let old_auth = snapshot(auth_path)?;
    let old_config = snapshot(config_path)?;
    stop_client()?;
    fs::create_dir_all(config_path.parent().ok_or_else(|| err("无法定位客户端配置目录。"))?)
        .map_err(|_| err("无法创建客户端配置目录。"))?;
    // Explicit file storage prevents a previous OS-keyring login from being reused.
    let result = restore(auth_path, &None)
        .and_then(|_| write_file(config_path, b"cli_auth_credentials_store = \"file\"\n"));
    if let Err(error) = result {
        let auth_restored = restore(auth_path, &old_auth);
        let config_restored = restore(config_path, &old_config);
        if auth_restored.is_err() || config_restored.is_err() {
            return Err(format!("{error} 自动还原失败，请检查客户端配置文件的访问权限。"));
        }
        return Err(format!("{error} 已还原操作前的配置，请重新打开客户端。"));
    }
    Ok(())
}

pub(crate) fn valid_model_name(model: &str) -> bool {
    !model.is_empty() && model.chars().count() <= 128
        && model.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '/' | '-'))
}

fn codex_config(model: &str) -> Result<String, String> {
    if !valid_model_name(model) { return Err(err("请选择有效的模型。")); }
    let platform_config = if cfg!(windows) { "windows_wsl_setup_acknowledged = true\n" } else { "cli_auth_credentials_store = \"file\"\n" };
    let config = format!("model_provider = \"custom\"\nmodel = \"{model}\"\nreview_model = \"{model}\"\nmodel_reasoning_effort = \"high\"\ndisable_response_storage = true\nnetwork_access = \"enabled\"\n{platform_config}\n[model_providers.custom]\nname = \"custom\"\nbase_url = \"{CODEX_BASE_URL}\"\nwire_api = \"responses\"\nrequires_openai_auth = true\n\n[features]\ngoals = true\n");
    toml::from_str::<toml::Table>(&config).map_err(|_| err("生成的 Codex 配置无效。"))?;
    Ok(config)
}

fn write_codex(key: &str, config: &str) -> Result<(), String> {
    let (auth_path, config_path) = codex_paths()?;
    write_codex_files(&auth_path, &config_path, key, config)
}

fn write_codex_files(auth_path: &Path, config_path: &Path, key: &str, config: &str) -> Result<(), String> {
    fs::create_dir_all(auth_path.parent().unwrap()).map_err(|_| err("无法创建 Codex 配置目录。"))?;
    let old_auth = snapshot(auth_path)?; let old_config = snapshot(config_path)?;
    let auth = serde_json::json!({ "OPENAI_API_KEY": key });
    let result = write_file(auth_path, serde_json::to_string_pretty(&auth).map_err(|_| err("无法生成认证配置。"))?.as_bytes()).and_then(|_| write_file(config_path, config.as_bytes()));
    if let Err(error) = result {
        let auth_restored = restore(auth_path, &old_auth);
        let config_restored = restore(config_path, &old_config);
        if auth_restored.is_err() || config_restored.is_err() {
            return Err(format!("{error} 自动还原失败，请检查客户端配置文件的访问权限。"));
        }
        return Err(error);
    }
    Ok(())
}

#[tauri::command]
async fn login(state: State<'_, AppState>, email: String, password: String, remember_credentials: bool) -> Result<Account, String> {
    let credentials = SavedCredentials { email, password };
    let client = Client::new();
    let mut current = state.session.lock().await;
    let session: Session = request_json(client.post(format!("{API_BASE}/auth/login"))
        .json(&serde_json::json!({ "email": &credentials.email, "password": &credentials.password }))).await?;
    let account = request_json(client.get(format!("{API_BASE}/auth/me")).bearer_auth(&session.access_token)).await?;
    if remember_credentials { save_credentials(&credentials)?; } else { clear_saved_credentials()?; }
    save_session(&session)?;
    *current = Some(session);
    Ok(account)
}

#[tauri::command]
fn get_saved_credentials() -> Result<Option<SavedCredentials>, String> { load_saved_credentials() }

#[tauri::command]
fn forget_saved_credentials() -> Result<(), String> { clear_saved_credentials() }

#[tauri::command]
async fn reset_chatgpt_login() -> Result<ResetLoginResult, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let app_id = client::find_client(client::ClientKind::ChatGpt)?;
        let (auth_path, config_path) = codex_paths()?;
        reset_login_files(&auth_path, &config_path, || client::stop_client(client::ClientKind::ChatGpt, &app_id))?;
        let launch_error = client::launch_client(client::ClientKind::ChatGpt, app_id).err();
        Ok(ResetLoginResult { launch_error })
    }).await.map_err(|_| err("ChatGPT 登录重置任务异常。"))?
}

#[tauri::command]
async fn restore_claude_code() -> Result<bool, String> {
    let path = claude::settings_path()?;
    tauri::async_runtime::spawn_blocking(move || claude::restore_settings(&path))
        .await.map_err(|_| err("Claude Code 配置恢复任务异常。"))?
}

#[tauri::command]
async fn restore_claude_desktop() -> Result<ResetLoginResult, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let app_id = client::find_client(client::ClientKind::ClaudeDesktop)?;
        let dir = claude_desktop::config_dir(&app_id)?;
        client::stop_client(client::ClientKind::ClaudeDesktop, &app_id)?;
        claude_desktop::restore_config(&dir)?;
        let launch_error = client::launch_client(client::ClientKind::ClaudeDesktop, app_id).err();
        Ok(ResetLoginResult { launch_error })
    }).await.map_err(|_| err("Claude 配置恢复任务异常。"))?
}

#[tauri::command]
async fn restore_session(state: State<'_, AppState>) -> Result<Option<Account>, String> {
    let mut current = state.session.lock().await;
    if current.is_none() {
        *current = load_session()?;
    }
    let Some(session) = current.as_mut() else { return Ok(None); };
    match get_account(&Client::new(), session).await {
        Ok(account) => Ok(Some(account)),
        Err(RequestError::Unauthorized(_)) => {
            clear_session()?;
            *current = None;
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

#[tauri::command]
async fn refresh_balance(state: State<'_, AppState>) -> Result<f64, String> {
    let mut current = state.session.lock().await;
    let session = current.as_mut().ok_or_else(|| err("请先登录。"))?;
    let account = get_account(&Client::new(), session).await?;
    Ok(account.balance)
}

#[tauri::command]
async fn list_available_groups(state: State<'_, AppState>) -> Result<Vec<AvailableGroup>, String> {
    let mut current = state.session.lock().await;
    let session = current.as_mut().ok_or_else(|| err("请先登录。"))?;
    let client = Client::new();
    Ok(request_with_session(&client, session, || client.get(format!("{API_BASE}/groups/available"))).await?)
}

#[tauri::command]
async fn list_group_keys(state: State<'_, AppState>, group_id: i64) -> Result<Vec<AvailableKey>, String> {
    if group_id <= 0 { return Err(err("请选择有效的密钥分组。")); }
    let mut current = state.session.lock().await;
    let session = current.as_mut().ok_or_else(|| err("请先登录。"))?;
    let keys = get_group_keys(&Client::new(), session, group_id).await?;
    Ok(keys.iter().map(ApiKey::available).collect())
}

#[tauri::command]
async fn configure_claude(state: State<'_, AppState>, group_id: i64, key_id: i64, model: String) -> Result<ConfigureClaudeResult, String> {
    let model = model.trim().to_owned();
    claude::validate_model(&model)?;
    let settings_path = claude::settings_path()?;
    let mut current = state.session.lock().await;
    let session = current.as_mut().ok_or_else(|| err("请先登录。"))?;
    let client = Client::new();
    let account = get_account(&client, session).await?;
    let api_key = resolve_group_key(&client, session, group_id, key_id, "anthropic").await?;
    drop(current);
    let key = api_key.available();
    tauri::async_runtime::spawn_blocking(move || claude::write_settings(&settings_path, &api_key.key, &model)).await
        .map_err(|_| err("Claude Code 配置保存任务异常。"))??;
    Ok(ConfigureClaudeResult { balance: account.balance, key })
}

async fn validate_group(client: &Client, session: &mut Session, group_id: i64, platform: &str) -> Result<(), String> {
    if group_id <= 0 { return Err(err("请选择有效的密钥分组。")); }
    let groups: Vec<AvailableGroup> = request_with_session(client, session, || client.get(format!("{API_BASE}/groups/available"))).await?;
    if !groups.iter().any(|group| group.id == group_id && group.platform.trim().eq_ignore_ascii_case(platform)) {
        return Err(err("所选分组不可用或不支持当前客户端，请重新加载分组。"));
    }
    Ok(())
}

async fn resolve_group_key(client: &Client, session: &mut Session, group_id: i64, key_id: i64, platform: &str) -> Result<ApiKey, String> {
    validate_group(client, session, group_id, platform).await?;
    if key_id <= 0 { return Err(err("请选择有效的 API 密钥。")); }
    let key: ApiKey = request_with_session(client, session, || client.get(format!("{API_BASE}/keys/{key_id}"))).await?;
    if key.id != key_id || !key.usable_for_group(group_id) {
        return Err(err("所选密钥不属于当前分组或已不可用，请重新加载密钥。"));
    }
    Ok(key)
}

#[tauri::command]
async fn create_group_key(state: State<'_, AppState>, group_id: i64, platform: String) -> Result<CreateKeyResult, String> {
    let platform = platform.trim();
    if platform != "openai" && platform != "anthropic" { return Err(err("不支持的客户端类型。")); }
    let mut current = state.session.lock().await;
    let session = current.as_mut().ok_or_else(|| err("请先登录。"))?;
    let client = Client::new();
    validate_group(&client, session, group_id, platform).await?;

    // Recheck the group's keys to avoid creating another dedicated key after a failed local write.
    let existing = get_group_keys(&client, session, group_id).await?
        .into_iter().find(|key| key.name == KEY_NAME);
    let (api_key, key_created) = match existing {
        Some(key) => (key, false),
        None => {
            let key: ApiKey = request_with_session(&client, session, || client.post(format!("{API_BASE}/keys"))
                .json(&CreateKeyRequest { name: KEY_NAME, group_id })).await?;
            if !key.usable_for_group(group_id) { return Err(err("新建密钥不可用，请重新加载密钥后重试。")); }
            (key, true)
        }
    };
    Ok(CreateKeyResult { key: api_key.available(), key_created })
}

async fn fetch_models(client: &Client, secret: &str) -> Result<Vec<String>, String> {
    let list: ModelList = request_json(client.get(format!("{CODEX_BASE_URL}/v1/models")).bearer_auth(secret)).await?;
    let mut models = Vec::new();
    for entry in list.data {
        if valid_model_name(&entry.id) && !models.contains(&entry.id) {
            models.push(entry.id);
        }
    }
    if models.is_empty() { return Err(err("该密钥暂无可用模型。")); }
    Ok(models)
}

#[tauri::command]
async fn list_models(state: State<'_, AppState>, group_id: i64, key_id: i64, platform: String) -> Result<Vec<String>, String> {
    let platform = platform.trim();
    if platform != "openai" && platform != "anthropic" { return Err(err("不支持的客户端类型。")); }
    let mut current = state.session.lock().await;
    let session = current.as_mut().ok_or_else(|| err("请先登录。"))?;
    let client = Client::new();
    let api_key = resolve_group_key(&client, session, group_id, key_id, platform).await?;
    drop(current);
    fetch_models(&client, &api_key.key).await
}

#[tauri::command]
async fn enable_codex(state: State<'_, AppState>, group_id: i64, key_id: i64, model: String) -> Result<EnableResult, String> {
    let config = codex_config(&model)?;
    if group_id <= 0 { return Err(err("请选择有效的密钥分组。")); }
    let mut current = state.session.lock().await;
    let session = current.as_mut().ok_or_else(|| err("请先登录。"))?;
    let app_id = tauri::async_runtime::spawn_blocking(|| client::find_client(client::ClientKind::ChatGpt)).await
        .map_err(|_| err("ChatGPT 客户端检测任务异常。"))??;
    let client = Client::new();
    let account = get_account(&client, session).await?;
    let api_key = resolve_group_key(&client, session, group_id, key_id, "openai").await?;
    drop(current);
    let key = api_key.available();
    let record = ProvisionedKey { id: api_key.id, secret: api_key.key, group_id: Some(group_id) };
    write_codex(&record.secret, &config)?;
    save_record(&record)?;
    let launch_error = match tauri::async_runtime::spawn_blocking(move || {
        client::stop_client(client::ClientKind::ChatGpt, &app_id)?;
        client::launch_client(client::ClientKind::ChatGpt, app_id)
    }).await {
        Ok(result) => result.err(),
        Err(_) => Some(err("ChatGPT 客户端重启任务异常。")),
    };
    Ok(EnableResult { balance: account.balance, key, launch_error })
}

#[tauri::command]
async fn enable_claude_desktop(state: State<'_, AppState>, group_id: i64, key_id: i64, model: String) -> Result<EnableResult, String> {
    let model = model.trim().to_owned();
    if !valid_model_name(&model) { return Err(err("请选择有效的模型。")); }
    if group_id <= 0 { return Err(err("请选择有效的密钥分组。")); }
    let app_id = tauri::async_runtime::spawn_blocking(|| client::find_client(client::ClientKind::ClaudeDesktop)).await
        .map_err(|_| err("Claude 客户端检测任务异常。"))??;
    let mut current = state.session.lock().await;
    let session = current.as_mut().ok_or_else(|| err("请先登录。"))?;
    let client = Client::new();
    let account = get_account(&client, session).await?;
    let api_key = resolve_group_key(&client, session, group_id, key_id, "anthropic").await?;
    drop(current);
    let available_models = fetch_models(&client, &api_key.key).await?;
    let models = claude_desktop::ordered_models(&model, available_models)
        .ok_or_else(|| err("所选模型已不可用，请点击 API 密钥右侧的“刷新”后重新选择。"))?;
    let key = api_key.available();
    let write_app_id = app_id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dir = claude_desktop::config_dir(&write_app_id)?;
        claude_desktop::write_config(&dir, &api_key.key, &models)
    }).await.map_err(|_| err("Claude 桌面版配置保存任务异常。"))??;
    let launch_error = match tauri::async_runtime::spawn_blocking(move || {
        client::stop_client(client::ClientKind::ClaudeDesktop, &app_id)?;
        client::launch_client(client::ClientKind::ClaudeDesktop, app_id)
    }).await {
        Ok(result) => result.err(),
        Err(_) => Some(err("Claude 客户端重启任务异常。")),
    };
    Ok(EnableResult { balance: account.balance, key, launch_error })
}

#[tauri::command]
async fn logout(state: State<'_, AppState>) -> Result<(), String> {
    let mut current = state.session.lock().await;
    clear_session()?;
    *current = None;
    clear_saved_credentials()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() { tauri::Builder::default().plugin(tauri_plugin_opener::init()).manage(AppState::default()).invoke_handler(tauri::generate_handler![login, get_saved_credentials, forget_saved_credentials, reset_chatgpt_login, restore_claude_code, restore_claude_desktop, restore_session, refresh_balance, list_available_groups, list_group_keys, create_group_key, list_models, enable_codex, enable_claude_desktop, configure_claude, logout]).run(tauri::generate_context!()).expect("Tauri application failed"); }

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) struct ResetTestDir(pub(super) PathBuf);

    impl ResetTestDir {
        pub(super) fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("quick-connect-reset-test-{}-{}-{sequence}", std::process::id(), chrono::Utc::now().timestamp_nanos_opt().unwrap()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for ResetTestDir {
        fn drop(&mut self) {
            if self.0.starts_with(std::env::temp_dir())
                && self.0.file_name().unwrap().to_string_lossy().starts_with("quick-connect-reset-test-") {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn login_reset_clears_auth_without_creating_backups() {
        let dir = ResetTestDir::new();
        let auth = dir.0.join("auth.json");
        let config = dir.0.join("config.toml");
        fs::write(&auth, br#"{"OPENAI_API_KEY":"test-only"}"#).unwrap();
        fs::write(&config, codex_config("gpt-6.1-sol").unwrap()).unwrap();
        fs::write(dir.0.join("history.jsonl"), "test history").unwrap();
        reset_login_files(&auth, &config, || Ok(())).unwrap();
        assert!(!auth.exists());
        let reset: toml::Table = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(reset["cli_auth_credentials_store"].as_str(), Some("file"));
        assert!(!reset.contains_key("model_providers"));
        assert_eq!(fs::read_to_string(dir.0.join("history.jsonl")).unwrap(), "test history");
        let mut files: Vec<_> = fs::read_dir(&dir.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        files.sort();
        assert_eq!(files, vec![std::ffi::OsString::from("config.toml"), std::ffi::OsString::from("history.jsonl")]);
    }

    #[test]
    fn login_reset_initializes_missing_files() {
        let dir = ResetTestDir::new();
        let auth = dir.0.join("client/auth.json");
        let config = dir.0.join("client/config.toml");
        assert!(reset_login_files(&auth, &config, || Ok(())).is_ok());
        assert!(!auth.exists());
        assert!(config.is_file());
    }

    #[test]
    fn failed_client_shutdown_keeps_auth_and_config() {
        let dir = ResetTestDir::new();
        let auth = dir.0.join("auth.json");
        let config = dir.0.join("config.toml");
        fs::write(&auth, "old auth").unwrap();
        fs::write(&config, "old config").unwrap();
        assert!(reset_login_files(&auth, &config, || Err("test stop failure".to_owned())).is_err());
        assert_eq!(fs::read_to_string(&auth).unwrap(), "old auth");
        assert_eq!(fs::read_to_string(&config).unwrap(), "old config");
    }

    #[test]
    fn failed_login_reset_restores_removed_auth() {
        let dir = ResetTestDir::new();
        let auth = dir.0.join("auth.json");
        let config = dir.0.join("config.toml");
        fs::write(&auth, "old auth").unwrap();
        fs::write(&config, "old config").unwrap();
        fs::create_dir(config.with_extension("quick-connect.tmp")).unwrap();
        assert!(reset_login_files(&auth, &config, || Ok(())).is_err());
        assert_eq!(fs::read_to_string(&auth).unwrap(), "old auth");
        assert_eq!(fs::read_to_string(&config).unwrap(), "old config");
    }

    #[test]
    fn startup_writes_only_current_config_files() {
        let dir = ResetTestDir::new();
        let auth = dir.0.join("auth.json");
        let config = dir.0.join("config.toml");
        fs::write(&auth, "old auth").unwrap();
        fs::write(&config, "old config").unwrap();
        write_codex_files(&auth, &config, "test-only", &codex_config("gpt-6.1-sol").unwrap()).unwrap();
        let saved_auth: Value = serde_json::from_slice(&fs::read(&auth).unwrap()).unwrap();
        assert_eq!(saved_auth["OPENAI_API_KEY"], "test-only");
        let saved_config: toml::Table = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(saved_config["model"].as_str(), Some("gpt-6.1-sol"));
        let mut files: Vec<_> = fs::read_dir(&dir.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        files.sort();
        assert_eq!(files, vec![std::ffi::OsString::from("auth.json"), std::ffi::OsString::from("config.toml")]);
    }

    #[test]
    fn startup_write_failure_restores_previous_config_from_memory() {
        let dir = ResetTestDir::new();
        let auth = dir.0.join("auth.json");
        let config = dir.0.join("config.toml");
        fs::write(&auth, "old auth").unwrap();
        fs::write(&config, "old config").unwrap();
        fs::create_dir(config.with_extension("quick-connect.tmp")).unwrap();
        assert!(write_codex_files(&auth, &config, "test-only", &codex_config("gpt-6.1-sol").unwrap()).is_err());
        assert_eq!(fs::read_to_string(&auth).unwrap(), "old auth");
        assert_eq!(fs::read_to_string(&config).unwrap(), "old config");
    }

    #[test]
    fn selected_model_is_used_for_both_model_settings() {
        for model in ["gpt-6.1-sol", "gpt-5.6-terra", "claude-sonnet-5"] {
            let config: toml::Table = toml::from_str(&codex_config(model).unwrap()).unwrap();
            assert_eq!(config["model"].as_str(), Some(model));
            assert_eq!(config["review_model"].as_str(), Some(model));
            assert_eq!(config["model_reasoning_effort"].as_str(), Some("high"));
            let provider = config["model_provider"].as_str().unwrap();
            assert_eq!(provider, "custom");
            assert_eq!(config["model_providers"][provider]["wire_api"].as_str(), Some("responses"));
            assert_eq!(config.contains_key("windows_wsl_setup_acknowledged"), cfg!(windows));
            #[cfg(target_os = "macos")]
            assert_eq!(config["cli_auth_credentials_store"].as_str(), Some("file"));
        }
    }

    #[test]
    fn unsupported_models_are_rejected() {
        assert!(codex_config("").is_err());
        assert!(codex_config("unknown-model").is_ok());
        assert!(codex_config("gpt-6.1-sol\"\nnetwork_access = \"disabled").is_err());
        assert!(codex_config("a b").is_err());
        assert!(codex_config("x\"y").is_err());
        assert!(codex_config(&"x".repeat(129)).is_err());
    }

    #[test]
    fn model_list_response_parses_ids() {
        let list: ModelList = serde_json::from_value(serde_json::json!({"object":"list","data":[{"id":"gpt-x","object":"model"}]})).unwrap();
        assert_eq!(list.data[0].id, "gpt-x");
    }

    #[test]
    #[ignore = "Requires a saved login and CODEX_QUICK_CONNECT_TEST_GROUP; may renew the saved session"]
    fn live_group_keys_contract() {
        let group_id: i64 = std::env::var("CODEX_QUICK_CONNECT_TEST_GROUP").expect("Set a group containing an existing key").parse().unwrap();
        let mut session = load_session().unwrap().expect("Sign in to the desktop app first");
        let keys = tauri::async_runtime::block_on(get_group_keys(&Client::new(), &mut session, group_id)).unwrap();
        assert!(!keys.is_empty(), "Expected an existing usable key in the test group");
        assert!(keys.iter().all(|key| key.usable_for_group(group_id)));
        println!("Read-only group lookup returned {} usable key(s)", keys.len());
    }

    fn active_key() -> ApiKey {
        serde_json::from_value(serde_json::json!({
            "id": 12, "name": "test", "key": "sk-test-only-1234", "group_id": 7,
            "status": "active", "expires_at": null, "quota": 0, "quota_used": 0
        })).unwrap()
    }

    #[test]
    fn rejects_keys_outside_the_selected_group() {
        let mut key = active_key();
        assert!(key.usable_for_group(7));
        assert!(!key.usable_for_group(8));
        key.group_id = None;
        assert!(!key.usable_for_group(7));
    }

    #[test]
    fn rejects_disabled_expired_or_exhausted_keys() {
        let mut key = active_key();
        key.status = "inactive".to_owned();
        assert!(!key.usable_for_group(7));
        key.status = "active".to_owned();
        key.expires_at = Some((chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339());
        assert!(!key.usable_for_group(7));
        key.expires_at = Some((chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339());
        assert!(key.usable_for_group(7));
        key.quota = 10.0;
        key.quota_used = 10.0;
        assert!(!key.usable_for_group(7));
        key.quota_used = 9.0;
        assert!(key.usable_for_group(7));
    }

    #[test]
    fn rejects_missing_secrets_and_invalid_expiration() {
        let mut key = active_key();
        key.key = " ".to_owned();
        assert!(!key.usable_for_group(7));
        key.key = "sk-test-only-1234".to_owned();
        key.expires_at = Some("invalid".to_owned());
        assert!(!key.usable_for_group(7));
    }

    #[test]
    fn key_list_does_not_expose_the_secret() {
        let mut key = active_key();
        let visible = serde_json::to_value(key.available()).unwrap();
        assert_eq!(visible["preview"], "••••1234");
        assert!(visible.get("key").is_none());
        assert!(!visible.to_string().contains(&key.key));
        key.key = "short".to_owned();
        assert_eq!(key.available().preview, "••••");
    }
}

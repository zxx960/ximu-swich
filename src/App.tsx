import { FormEvent, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { isValidModelName, loadSelection, saveSelection, type Selection, type ConnectionTarget } from "./selection";
import "./App.css";

type Account = { email: string; balance: number };
type AvailableKey = { id: number; name: string; preview: string };
type EnableResult = { balance: number; key: AvailableKey; launch_error: string | null };
type ResetLoginResult = { launch_error: string | null };
type ConfigureClaudeResult = { balance: number; key: AvailableKey };
type CreateKeyResult = { key: AvailableKey; key_created: boolean };
type KeyGroup = { id: number; name: string; platform: string };
type SavedCredentials = { email: string; password: string };

function formatBalance(value: number) {
  return new Intl.NumberFormat("zh-CN", { style: "currency", currency: "USD" }).format(value);
}

export default function App() {
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [account, setAccount] = useState<Account | null>(null);
  const [balanceRefreshing, setBalanceRefreshing] = useState(false);
  const [balanceError, setBalanceError] = useState("");
  const [target, setTarget] = useState<ConnectionTarget>("chatgpt");
  const [busy, setBusy] = useState(false);
  const [creatingKey, setCreatingKey] = useState(false);
  const [status, setStatus] = useState("");
  const [error, setError] = useState("");
  const [groups, setGroups] = useState<KeyGroup[]>([]);
  const [selectedGroupId, setSelectedGroupId] = useState("");
  const [groupsLoading, setGroupsLoading] = useState(false);
  const [groupError, setGroupError] = useState("");
  const [groupLoadAttempt, setGroupLoadAttempt] = useState(0);
  const [groupKeys, setGroupKeys] = useState<AvailableKey[]>([]);
  const [selectedKeyId, setSelectedKeyId] = useState("");
  const [loadedKeyGroupId, setLoadedKeyGroupId] = useState("");
  const [keysLoading, setKeysLoading] = useState(false);
  const [keyError, setKeyError] = useState("");
  const [keyLoadAttempt, setKeyLoadAttempt] = useState(0);
  const [selectedModel, setSelectedModel] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelNotice, setModelNotice] = useState("");
  const [modelError, setModelError] = useState("");
  const [groupNotice, setGroupNotice] = useState("");
  const [keyNotice, setKeyNotice] = useState("");
  const [selectionError, setSelectionError] = useState("");
  const savedSelection = useRef<Selection | null>(null);
  const modelRequest = useRef(0);
  const [restoringSession, setRestoringSession] = useState(true);
  const [rememberCredentials, setRememberCredentials] = useState(false);
  const selectedModelRef = useRef(selectedModel);
  selectedModelRef.current = selectedModel;
  const accountEmail = account?.email;
  const isClaude = target === "claude";
  const isClaudeDesktop = target === "claude-desktop";
  const platform = isClaude || isClaudeDesktop ? "anthropic" : "openai";
  const platformLabel = isClaude || isClaudeDesktop ? "Claude" : "OpenAI";
  const keysReady = !!selectedGroupId && loadedKeyGroupId === selectedGroupId && !keysLoading && !keyError;
  const modelOptions = selectedModel && !models.includes(selectedModel) ? [selectedModel, ...models] : models;

  function rememberSelection(selection: Selection) {
    if (!accountEmail) return;
    savedSelection.current = selection;
    try {
      saveSelection(window.localStorage, accountEmail, selection, target);
      setSelectionError("");
    } catch {
      setSelectionError("本次选择可正常使用，但无法保存，下次打开时需要重新选择。");
    }
  }

  useEffect(() => {
    const request = ++modelRequest.current;
    const groupId = selectedGroupId;
    const keyId = selectedKeyId;
    setModels([]);
    setModelNotice("");
    setModelError("");
    if (!accountEmail || !keysReady || !keyId) {
      setModelsLoading(false);
      return;
    }
    setModelsLoading(true);

    async function loadModels() {
      try {
        const list = await invoke<string[]>("list_models", { groupId: Number(groupId), keyId: Number(keyId), platform });
        if (request !== modelRequest.current) return;
        setModels(list);
        const current = selectedModelRef.current;
        const nextModel = list.includes(current) ? current : list[0];
        if (nextModel !== current) {
          setSelectedModel(nextModel);
          if (current) setModelNotice(`上次选择的模型已不可用，已选择 ${nextModel}，请确认。`);
        }
        rememberSelection({ groupId, keyId, model: nextModel });
      } catch (reason) {
        if (request === modelRequest.current) setModelError(String(reason));
      } finally {
        if (request === modelRequest.current) setModelsLoading(false);
      }
    }

    void loadModels();
  }, [accountEmail, selectedGroupId, selectedKeyId, keysReady, target]);

  useEffect(() => {
    let active = true;
    async function restoreSession() {
      try {
        const [restoredAccount, savedCredentials] = await Promise.all([
          invoke<Account | null>("restore_session"),
          invoke<SavedCredentials | null>("get_saved_credentials"),
        ]);
        if (active && savedCredentials) { setEmail(savedCredentials.email); setPassword(savedCredentials.password); setRememberCredentials(true); }
        if (active && restoredAccount) { setAccount(restoredAccount); setStatus("已恢复登录会话。"); }
      } catch {
        // Leave the user on the login screen when a stored session cannot be restored.
      } finally {
        if (active) setRestoringSession(false);
      }
    }
    void restoreSession();
    return () => { active = false; };
  }, []);

  useEffect(() => {
    if (!accountEmail) return;
    let active = true;
    setGroups([]);
    setSelectedGroupId("");
    setGroupError("");
    setGroupNotice("");
    setSelectionError("");
    savedSelection.current = null;
    try {
      savedSelection.current = loadSelection(window.localStorage, accountEmail, target);
    } catch {
      setSelectionError("无法读取上次选择，请重新选择分组、密钥和模型。");
    }
    setSelectedModel(savedSelection.current?.model ?? "");
    setGroupsLoading(true);

    async function loadGroups() {
      try {
        const availableGroups = await invoke<KeyGroup[]>("list_available_groups");
        if (!active) return;
        const matchingGroups = availableGroups.filter((group) => group.platform.trim().toLowerCase() === platform);
        setGroups(matchingGroups);
        if (matchingGroups.length === 0) {
          setGroupError(`当前账户没有可用的 ${platformLabel} 密钥分组，请先在中转站后台配置分组权限。`);
        }
        const saved = savedSelection.current;
        if (saved?.groupId) {
          if (matchingGroups.some((group) => String(group.id) === saved.groupId)) {
            setSelectedGroupId(saved.groupId);
          } else {
            setGroupNotice("上次选择的分组已不可用，请重新选择分组。");
          }
        }
      } catch (reason) {
        if (active) setGroupError(String(reason));
      } finally {
        if (active) setGroupsLoading(false);
      }
    }

    void loadGroups();
    return () => { active = false; };
  }, [accountEmail, groupLoadAttempt, target]);

  useEffect(() => {
    let active = true;
    setGroupKeys([]);
    setSelectedKeyId("");
    setLoadedKeyGroupId("");
    setKeyError("");
    setKeyNotice("");
    setKeysLoading(false);
    if (!accountEmail || !selectedGroupId) return;
    setKeysLoading(true);

    async function loadKeys() {
      try {
        const keys = await invoke<AvailableKey[]>("list_group_keys", { groupId: Number(selectedGroupId) });
        if (!active) return;
        setGroupKeys(keys);
        setLoadedKeyGroupId(selectedGroupId);
        const saved = savedSelection.current;
        const savedKeyId = saved?.groupId === selectedGroupId ? saved.keyId : "";
        const restoredKey = keys.find((key) => String(key.id) === savedKeyId);
        const preferred = restoredKey ?? keys.find((key) => key.name === "西牧ai") ?? keys[0];
        const keyId = preferred ? String(preferred.id) : "";
        setSelectedKeyId(keyId);
        if (savedKeyId && !restoredKey) {
          setKeyNotice(keys.length ? "上次选择的密钥已不可用，已选择其他可用密钥，请确认。" : "上次选择的密钥已不可用，请创建密钥。");
        }
        rememberSelection({ groupId: selectedGroupId, keyId, model: saved?.model ?? "" });
      } catch (reason) {
        if (active) setKeyError(String(reason));
      } finally {
        if (active) setKeysLoading(false);
      }
    }

    void loadKeys();
    return () => { active = false; };
  }, [accountEmail, selectedGroupId, keyLoadAttempt, target]);

  function switchTarget(next: ConnectionTarget) {
    if (busy || next === target) return;
    setTarget(next);
    setGroups([]); setSelectedGroupId(""); setGroupKeys([]); setSelectedKeyId(""); setLoadedKeyGroupId("");
    setGroupsLoading(true); setKeysLoading(false); setGroupError(""); setKeyError("");
    setGroupNotice(""); setKeyNotice(""); setSelectionError(""); setStatus(""); setError("");
    setSelectedModel("");
    modelRequest.current += 1; setModels([]); setModelsLoading(false); setModelNotice(""); setModelError("");
    savedSelection.current = null;
  }

  async function signIn(event: FormEvent) {
    event.preventDefault();
    if (!email.trim() || !password) { setError("请输入邮箱和密码。"); return; }
    setBusy(true); setError(""); setStatus("正在登录...");
    try {
      const result = await invoke<Account>("login", { email: email.trim(), password, rememberCredentials });
      setAccount(result); setBalanceError(""); setPassword(""); setStatus("已连接到账户。");
    } catch (reason) { setPassword(""); setStatus(""); setError(String(reason)); }
    finally { setBusy(false); }
  }

  async function toggleRememberCredentials(checked: boolean) {
    setRememberCredentials(checked);
    if (!checked) {
      try { await invoke("forget_saved_credentials"); }
      catch (reason) { setError(String(reason)); }
    }
  }

  async function createKey() {
    if (busy) return;
    const groupId = selectedGroupId;
    setBusy(true); setCreatingKey(true); setError(""); setStatus("正在创建密钥...");
    try {
      const result = await invoke<CreateKeyResult>("create_group_key", { groupId: Number(groupId), platform });
      setGroupKeys((current) => [...current.filter((key) => key.id !== result.key.id), result.key]);
      setSelectedKeyId(String(result.key.id));
      setKeyNotice("");
      rememberSelection({ groupId, keyId: String(result.key.id), model: selectedModel });
      setStatus(result.key_created ? "已创建“西牧ai”密钥。" : "已存在“西牧ai”密钥，已自动选中。");
    } catch (reason) { setStatus(""); setError(String(reason)); }
    finally { setBusy(false); setCreatingKey(false); }
  }

  async function enable() {
    if (busy || groupsLoading || !keysReady) return;
    const groupId = Number(selectedGroupId);
    if (!groups.some((group) => group.id === groupId)) { setError("请选择密钥分组。"); return; }
    const keyId = Number(selectedKeyId);
    if (!groupKeys.some((key) => key.id === keyId)) {
      setError("请选择当前分组的 API 密钥。"); return;
    }
    const model = selectedModel.trim();
    if (!isValidModelName(model)) { setError("请选择模型。"); return; }
    setBusy(true); setError(""); setStatus(isClaude ? "正在保存 Claude Code 配置..." : isClaudeDesktop ? "正在保存配置并重新启动 Claude..." : "正在保存配置并重新启动 ChatGPT...");
    try {
      const result = isClaude
        ? await invoke<ConfigureClaudeResult>("configure_claude", { groupId, keyId, model })
        : isClaudeDesktop
          ? await invoke<EnableResult>("enable_claude_desktop", { groupId, keyId, model })
          : await invoke<EnableResult>("enable_codex", { groupId, keyId, model });
      setAccount((current) => current ? { ...current, balance: result.balance } : current);
      setGroupKeys((current) => [...current.filter((key) => key.id !== result.key.id), result.key]);
      setSelectedKeyId(String(result.key.id));
      setKeyNotice("");
      setSelectedModel(model);
      rememberSelection({ groupId: selectedGroupId, keyId: String(result.key.id), model });
      if (isClaude) {
        setStatus("Claude Code 配置已保存，请重新打开 CLI 后使用。");
      } else if ("launch_error" in result && result.launch_error) {
        setStatus("");
        setError(`配置已保存，但客户端未能按新配置启动：${result.launch_error}`);
      } else {
        setStatus(isClaudeDesktop ? "Claude 已启动，已使用所选密钥。" : "ChatGPT 已启动，已使用所选密钥。");
      }
    } catch (reason) { setStatus(""); setError(String(reason)); }
    finally { setBusy(false); }
  }

  async function resetChatGPTLogin() {
    if (!window.confirm("将关闭并重新打开 ChatGPT，清除客户端当前登录信息并恢复默认连接设置。客户端中正在进行的任务会中断，共用该登录缓存的 CLI/IDE 后续也需要重新登录。是否继续？")) return;
    setBusy(true); setError(""); setStatus("正在重置 ChatGPT 登录状态...");
    try {
      const result = await invoke<ResetLoginResult>("reset_chatgpt_login");
      if (result.launch_error) {
        setStatus("");
        setError(`登录状态已重置，请手动打开 ChatGPT 重新登录：${result.launch_error}`);
      } else {
        setStatus("ChatGPT 登录状态已重置，客户端已重新打开，请重新登录。");
      }
    } catch (reason) { setStatus(""); setError(String(reason)); }
    finally { setBusy(false); }
  }

  async function restoreClaudeCode() {
    if (!window.confirm("将从 Claude Code 用户配置中移除西牧ai 的中转地址、密钥和模型设置，其他设置保持不变。是否继续？")) return;
    setBusy(true); setError(""); setStatus("正在恢复 Claude Code 配置...");
    try {
      const restored = await invoke<boolean>("restore_claude_code");
      setStatus(restored ? "Claude Code 配置已恢复，请重新打开 CLI 后生效。" : "Claude Code 未使用西牧ai 配置，无需恢复。");
    } catch (reason) { setStatus(""); setError(String(reason)); }
    finally { setBusy(false); }
  }

  async function restoreClaudeDesktop() {
    if (!window.confirm("将关闭并重新打开 Claude，移除西牧swich 配置并恢复客户端原有连接设置。客户端中正在进行的任务会中断。是否继续？")) return;
    setBusy(true); setError(""); setStatus("正在恢复 Claude 配置...");
    try {
      const result = await invoke<ResetLoginResult>("restore_claude_desktop");
      if (result.launch_error) {
        setStatus("");
        setError(`配置已恢复，请手动打开 Claude：${result.launch_error}`);
      } else {
        setStatus("Claude 配置已恢复，客户端已重新打开。");
      }
    } catch (reason) { setStatus(""); setError(String(reason)); }
    finally { setBusy(false); }
  }

  async function signOut() { await invoke("logout"); setAccount(null); setPassword(""); setStatus(""); setError(""); setGroups([]); setSelectedGroupId(""); setGroupError(""); setGroupNotice(""); setGroupsLoading(false); setGroupKeys([]); setSelectedKeyId(""); setLoadedKeyGroupId(""); setKeyError(""); setKeyNotice(""); setSelectionError(""); savedSelection.current = null; setKeysLoading(false); setSelectedModel(""); modelRequest.current += 1; setModels([]); setModelsLoading(false); setModelNotice(""); setModelError(""); }

  async function openPurchase() {
    try { await openUrl("https://codex.ximuai.com/purchase"); }
    catch { setStatus(""); setError("无法打开默认浏览器，请手动访问 https://codex.ximuai.com/purchase 充值。"); }
  }

  async function refreshBalance() {
    if (!account || busy || balanceRefreshing) return;
    const email = account.email;
    setBalanceRefreshing(true);
    setBalanceError("");
    try {
      const balance = await invoke<number>("refresh_balance");
      setAccount((current) => current?.email === email ? { ...current, balance } : current);
    } catch (reason) {
      setBalanceError(`余额刷新失败：${String(reason)}`);
    } finally {
      setBalanceRefreshing(false);
    }
  }

  return <main className="app-shell">
    {restoringSession ? <section className="content login-view"><div className="eyebrow">XIMUAI CODEX</div><h1>正在恢复登录...</h1><p className="subtle">正在验证本机加密会话。</p></section> : !account ? <section className="content login-view" aria-labelledby="login-title"><div className="eyebrow">XIMUAI CODEX</div><h1 id="login-title">连接你的 Codex</h1><p className="subtle">登录后选择密钥分组，一键配置本机 Codex。</p><form onSubmit={signIn} className="form-stack"><label>邮箱<input type="email" autoComplete="username" value={email} onChange={(e) => setEmail(e.target.value)} disabled={busy} /></label><label>密码<input type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} disabled={busy} /></label><label className="remember-option"><input type="checkbox" checked={rememberCredentials} onChange={(event) => void toggleRememberCredentials(event.target.checked)} disabled={busy} />保存账号和密码</label><button className="primary-button" disabled={busy} type="submit">{busy ? "正在连接..." : "登录"}</button></form></section> : <section className="content connected-view" aria-labelledby="account-title">
      <div className="account-bar"><div className="connection-chip">已连接</div><button className="logout-button" type="button" onClick={signOut} disabled={balanceRefreshing} aria-label="退出登录">退出</button></div>
      <h1 id="account-title">{account.email}</h1>
      <div className="balance-panel">
        <span>API 账户余额</span>
        <div className="balance-amount" aria-busy={balanceRefreshing}>
          <strong>{formatBalance(account.balance)}</strong>
          <button className="refresh-balance-button" type="button" onClick={() => void refreshBalance()} disabled={busy || balanceRefreshing} aria-label={balanceRefreshing ? "正在刷新余额" : "刷新余额"} title={balanceRefreshing ? "正在刷新余额" : "刷新余额"}>
            <svg className={balanceRefreshing ? "is-refreshing" : undefined} width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M20 7v5h-5" />
              <path d="M4 17v-5h5" />
              <path d="M6.1 6.1a8 8 0 0 1 13.2 3.1L20 12M4 12l.7 2.8a8 8 0 0 0 13.2 3.1" />
            </svg>
          </button>
          <button className="recharge-button" type="button" onClick={() => void openPurchase()}>充值</button>
        </div>
        {balanceError && <p className="balance-error" role="alert">{balanceError}</p>}
      </div>
      <div className="client-tabs" role="tablist" aria-label="客户端配置" onKeyDown={(event) => {
        if (busy || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
        event.preventDefault();
        const order: ConnectionTarget[] = ["chatgpt", "claude", "claude-desktop"];
        const index = order.indexOf(target);
        const next = event.key === "Home" ? order[0] : event.key === "End" ? order[order.length - 1]
          : order[(index + (event.key === "ArrowRight" ? 1 : order.length - 1)) % order.length];
        switchTarget(next);
        document.getElementById(`tab-${next}`)?.focus();
      }}>
        <button id="tab-chatgpt" role="tab" type="button" aria-selected={target === "chatgpt"} aria-controls="connection-panel" tabIndex={target === "chatgpt" ? 0 : -1} disabled={busy} onClick={() => switchTarget("chatgpt")}>ChatGPT</button>
        <button id="tab-claude" role="tab" type="button" aria-selected={isClaude} aria-controls="connection-panel" tabIndex={isClaude ? 0 : -1} disabled={busy} onClick={() => switchTarget("claude")}>Claude Code</button>
        <button id="tab-claude-desktop" role="tab" type="button" aria-selected={isClaudeDesktop} aria-controls="connection-panel" tabIndex={isClaudeDesktop ? 0 : -1} disabled={busy} onClick={() => switchTarget("claude-desktop")}>Claude客户端</button>
      </div>
      <div id="connection-panel" role="tabpanel" aria-labelledby={`tab-${target}`}>
      <div className="group-field" aria-busy={groupsLoading}>
        <label id="key-group-label">密钥分组</label>
        <select
          id="key-group"
          aria-labelledby="key-group-label"
          value={selectedGroupId}
          onChange={(event) => { const groupId = event.target.value; setSelectedGroupId(groupId); setSelectedKeyId(""); setGroupNotice(""); setError(""); setStatus(""); rememberSelection({ groupId, keyId: "", model: selectedModel }); }}
          disabled={busy || groupsLoading || groups.length === 0}
          aria-describedby={groupError ? "group-error" : undefined}
        >
          <option value="" disabled>{groupsLoading ? "正在加载分组..." : groups.length === 0 ? `暂无可用 ${platformLabel} 分组` : "请选择分组"}</option>
          {groups.map((group) => <option key={group.id} value={group.id}>{group.name}</option>)}
        </select>
        {groupNotice && <p className="subtle key-hint" role="status">{groupNotice}</p>}
        {groupError && <div className="group-feedback">
          <p id="group-error" role="alert">{groupError}</p>
          <button className="quiet-button" type="button" onClick={() => setGroupLoadAttempt((attempt) => attempt + 1)} disabled={busy || groupsLoading}>重新加载分组</button>
        </div>}
      </div>
      {selectedGroupId && <div className="group-field" aria-busy={keysLoading}>
        <div className="field-heading">
          <label id="api-key-label">API 密钥</label>
          <button className="quiet-button refresh-keys" type="button" onClick={() => setKeyLoadAttempt((attempt) => attempt + 1)} disabled={busy || keysLoading} aria-label="重新加载密钥">{keyError ? "重新加载" : "刷新"}</button>
        </div>
        <select id="api-key" aria-labelledby="api-key-label" value={selectedKeyId} onChange={(event) => { const keyId = event.target.value; setSelectedKeyId(keyId); setKeyNotice(""); rememberSelection({ groupId: selectedGroupId, keyId, model: selectedModel }); }} disabled={busy || !keysReady || groupKeys.length === 0} aria-describedby={keyError ? "key-error" : groupKeys.length === 0 && keysReady ? "key-hint" : undefined}>
          {!keysReady && <option value="" disabled>{keyError ? "密钥加载失败" : "正在加载密钥..."}</option>}
          {keysReady && groupKeys.length === 0 && <option value="" disabled>当前分组暂无密钥</option>}
          {keysReady && groupKeys.map((key) => <option key={key.id} value={key.id}>{key.name || "未命名密钥"}（{key.preview}）</option>)}
        </select>
        {keyError && <div className="group-feedback"><p id="key-error" role="alert">{keyError}</p></div>}
        {keyNotice && <p className="subtle key-hint" role="status">{keyNotice}</p>}
        {keysReady && groupKeys.length === 0 && <>
          <p id="key-hint" className="subtle key-hint">当前分组没有可用密钥，请先创建密钥。</p>
          <button className="secondary-button create-key-button" type="button" onClick={() => void createKey()} disabled={busy}>{creatingKey ? "正在创建..." : "创建密钥"}</button>
        </>}
      </div>}
      {selectedGroupId && <div className="group-field" aria-busy={modelsLoading}>
        <label id="codex-model-label">模型</label>
        <select id="codex-model" aria-labelledby="codex-model-label" value={selectedModel} onChange={(event) => { const model = event.target.value; setSelectedModel(model); rememberSelection({ groupId: selectedGroupId, keyId: selectedKeyId || (savedSelection.current?.groupId === selectedGroupId ? savedSelection.current.keyId : ""), model }); }} disabled={busy || modelsLoading || modelOptions.length === 0}>
          {modelOptions.length === 0 && <option value="" disabled>{modelsLoading ? "正在获取模型..." : modelError ? "模型获取失败" : "请先选择 API 密钥"}</option>}
          {modelOptions.map((model) => <option key={model} value={model}>{model}</option>)}
        </select>
        {modelError && <div className="group-feedback"><p role="alert">{modelError.replace(/[。.]$/, "")}，可点击 API 密钥右侧的“刷新”重试。</p></div>}
        {modelNotice && <p className="subtle key-hint" role="status">{modelNotice}</p>}
      </div>}
      {selectionError && <p className="subtle key-hint" role="alert">{selectionError}</p>}
      <button className="primary-button enable-button" onClick={enable} disabled={busy || groupsLoading || modelsLoading || !keysReady || !selectedKeyId || !selectedModel.trim()} type="button">{busy ? "正在处理..." : isClaude ? "保存 Claude Code 配置" : isClaudeDesktop ? "启动 Claude" : "启动ChatGPT"}</button>
      <p className="subtle configuration-note">{isClaude ? "保存到 Claude Code 用户配置，重新打开 CLI 后生效。" : isClaudeDesktop ? "保存配置后会重新启动 Claude。" : "保存配置后会重新启动 ChatGPT。"}</p>
      {target === "chatgpt" && <button className="secondary-button restore-button" onClick={() => void resetChatGPTLogin()} disabled={busy} type="button">恢复原 ChatGPT 配置</button>}
      {isClaude && <button className="secondary-button restore-button" onClick={() => void restoreClaudeCode()} disabled={busy} type="button">恢复原 Claude Code 配置</button>}
      {isClaudeDesktop && <button className="secondary-button restore-button" onClick={() => void restoreClaudeDesktop()} disabled={busy} type="button">恢复原 Claude 配置</button>}
      </div>
    </section>}
    <footer aria-live="polite" className={error ? "message error" : "message"}>{error || status || "https://codex.ximuai.com"}</footer>
  </main>;
}

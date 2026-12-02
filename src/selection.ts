export type ConnectionTarget = "chatgpt" | "claude" | "claude-desktop";

export type Selection = { groupId: string; keyId: string; model: string };

export function isValidModelName(model: string) {
  return /^[A-Za-z0-9._:\/-]{1,128}$/.test(model);
}

function storageKey(email: string, target: ConnectionTarget) {
  // Preserve the existing ChatGPT storage key when adding a separate Claude profile.
  const prefix = target === "claude" ? "claude:" : target === "claude-desktop" ? "claude-desktop:" : "";
  return `quick-connect.selection.v1:${prefix}${email.trim().toLowerCase()}`;
}

export function loadSelection(storage: Pick<Storage, "getItem">, email: string, target: ConnectionTarget = "chatgpt"): Selection | null {
  const raw = storage.getItem(storageKey(email, target));
  if (!raw) return null;
  try {
    const value: unknown = JSON.parse(raw);
    if (!value || typeof value !== "object") return null;
    const saved = value as Partial<Selection>;
    return {
      groupId: typeof saved.groupId === "string" && /^[1-9]\d*$/.test(saved.groupId) ? saved.groupId : "",
      keyId: typeof saved.keyId === "string" && /^[1-9]\d*$/.test(saved.keyId) ? saved.keyId : "",
      model: typeof saved.model === "string" && isValidModelName(saved.model) ? saved.model : "",
    };
  } catch {
    return null;
  }
}

export function saveSelection(storage: Pick<Storage, "setItem">, email: string, selection: Selection, target: ConnectionTarget = "chatgpt") {
  // Store only selection IDs and the model, never credentials or API key secrets.
  storage.setItem(storageKey(email, target), JSON.stringify(selection));
}
